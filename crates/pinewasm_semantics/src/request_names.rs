//! Requests that depend on something that a loop around them changes.
//!
//! A requested expression runs once for each requested bar, not once for each
//! pass of a loop around the call. Every pass would therefore get the same
//! values, so a request that depends on something that the loop changes is
//! refused.
//!
//! The analyzed expression does not tell what it depends on. A length, a source,
//! an offset, a timeframe or the title of an enum member is worked out from what
//! is known at the call, and a `:=` further down in the loop comes later. The
//! variable is then gone from the result. Its name is not: the analyzer finds
//! every variable by its name ([`Analyzer::lookup_variable`]) before it can use
//! anything that it knows about it, also in the functions that the expression
//! calls. So the names that were looked up for an expression are all that it can
//! depend on, whatever became of them, and those that were looked up for the value
//! of a variable are all that this value can depend on.
//!
//! What a loop changes is in its source: its counter, and what a `:=` in it
//! assigns to. A `var` of a function that it calls counts as well. The names are
//! not resolved further, so a request can be refused for a variable that has the
//! same name as another one that the loop changes, or for one that its values do
//! not need. A change to a collection or an object has no such name. Only a program
//! can depend on one, and `request_program.rs` finds it in the program's own code.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};

use pinewasm_hir::{HirExpr, HirExprKind, HirStmt, Qualifier, SymbolId, Type};
use pinewasm_span::Span;
use pinewasm_syntax as ast;

use crate::{
    request_program::Refusal,
    temporal_fixedness::{loop_written_symbols, visit_expr},
    Analyzer,
};

/// How a refusal tells of something that a loop changes.
pub(crate) const IN_A_LOOP: &str = "changes in the loop around the call";

/// A position in the current statement. An input call can leave no
/// variable behind, for example when a helper folds it into a length.
#[derive(Clone, Copy)]
pub(crate) struct NameMark {
    names: usize,
    inputs: usize,
}

#[derive(Clone, Copy)]
pub(crate) enum ExportDependency {
    Object(SymbolId),
    Input(Span),
}

/// The variables that were looked up by name.
#[derive(Default)]
pub(crate) struct NamesFound {
    /// Those of the statement that is being analyzed, in order.
    found: RefCell<Vec<SymbolId>>,
    /// For each variable that has a name, those that were looked up for its value.
    sources: HashMap<SymbolId, Vec<SymbolId>>,
    /// For each variable that a library's own code writes, what the lowered value
    /// and the conditions around the write read.
    library_flow: HashMap<SymbolId, Vec<SymbolId>>,
    /// The least qualifier with which a variable chooses an overload: series for
    /// one that a `:=` anywhere in its scope assigns to, the written one for a
    /// parameter, and for others the strongest among those of their sources.
    overload_qualifiers: HashMap<SymbolId, Qualifier>,
    /// The typed parameters without a written qualifier, and the variables that
    /// get their value from one. They choose an overload as series first, and
    /// as simple only where no overload takes series.
    unwritten: HashSet<SymbolId>,
    /// The names of the parameters, whose variables are hidden.
    parameters: HashMap<SymbolId, String>,
    /// A library input can be read directly by a write or by a condition
    /// deciding whether that write takes place.
    inputs: HashMap<SymbolId, Span>,
}

impl NamesFound {
    pub(crate) fn note(&self, variable: SymbolId) {
        self.found.borrow_mut().push(variable);
    }

    /// `variable` is the parameter `name` of a function.
    pub(crate) fn note_parameter(&mut self, variable: SymbolId, name: &str) {
        self.parameters.insert(variable, name.to_owned());
    }

    /// The least qualifier with which `variable` chooses an overload, where a
    /// typed parameter without a written qualifier counts as `unwritten`.
    pub(crate) fn overload_qualifier(&self, variable: SymbolId, unwritten: Qualifier) -> Qualifier {
        let known = self.overload_qualifiers.get(&variable);
        let known = known.copied().unwrap_or(Qualifier::Const);
        if self.unwritten.contains(&variable) {
            known.max(unwritten)
        } else {
            known
        }
    }

    /// The qualifier of the typed parameter `variable` is the `written` one,
    /// whatever its value comes from. Without one it is open.
    pub(crate) fn settle_qualifier(&mut self, variable: SymbolId, written: Option<Qualifier>) {
        if let Some(written) = written {
            self.overload_qualifiers.insert(variable, written);
            self.unwritten.remove(&variable);
        } else {
            self.unwritten.insert(variable);
        }
    }

    /// The name of `variable`, if it is a parameter.
    pub(crate) fn parameter(&self, variable: SymbolId) -> Option<&str> {
        self.parameters.get(&variable).map(String::as_str)
    }

    /// Forget the names of a statement that is over. What its variables got their
    /// values from is kept.
    pub(crate) fn end_statement(&mut self) {
        self.found.get_mut().clear();
    }
}

/// A loop whose body or condition is being analyzed.
pub(crate) struct LoopAround {
    span: Span,
    /// How many variables there were before it.
    variables: usize,
    /// The names that its source assigns to with `:=`.
    pub(crate) assigned: HashSet<String>,
    /// The variables from before the loop among them.
    pub(crate) changed: HashSet<SymbolId>,
    /// Its counter, which is declared after the bounds are analyzed.
    counter: Option<SymbolId>,
}

impl LoopAround {
    /// The loop, once its counter is declared.
    pub(crate) fn with_counter(self, counter: SymbolId) -> Self {
        Self {
            counter: Some(counter),
            ..self
        }
    }

    /// Whether the source of the loop declares something at `span`.
    fn declares(&self, span: Span) -> bool {
        span.source == self.span.source
            && self.span.start <= span.start
            && span.end <= self.span.end
    }
}

impl Analyzer<'_> {
    /// A read before a later assignment in the loop can see the value
    /// from the previous pass. Follow aliases and inlined parameters made
    /// inside the loop. An alias made before it keeps its original value.
    pub(crate) fn loop_changes_value(&self, value: &HirExpr) -> bool {
        if self.loops_around.is_empty() {
            return false;
        }
        let mut reads = Vec::new();
        visit_expr(value, &mut |expr| {
            if let HirExprKind::ReadVar { symbol, offset: 0 } = expr.kind {
                reads.push(symbol);
            }
        });
        self.loops_around.iter().any(|around| {
            if around.changed.is_empty() {
                return false;
            }
            let mut pending = reads.clone();
            let mut seen = HashSet::new();
            while let Some(symbol) = pending.pop() {
                if (symbol.0 as usize) < around.variables {
                    if around.changed.contains(&symbol) {
                        return true;
                    }
                } else if seen.insert(symbol) {
                    pending.extend(self.names.sources.get(&symbol).into_iter().flatten());
                }
            }
            false
        })
    }

    /// Whether a loop around this code assigns to a variable from before it.
    pub(crate) fn in_a_loop_with_changes(&self) -> bool {
        self.loops_around
            .iter()
            .any(|around| !around.changed.is_empty())
    }

    /// Whether the end of a `for` around `value`, which is worked out before every
    /// pass, can find another value in it on a later pass.
    pub(crate) fn for_end_changes_value(&self, value: &HirExpr) -> bool {
        let mut pending = Vec::new();
        visit_expr(value, &mut |expr| {
            if let HirExprKind::ReadVar { symbol, .. } = expr.kind {
                pending.push(symbol);
            }
        });
        let mut seen = HashSet::new();
        while let Some(symbol) = pending.pop() {
            if self.changes_during_for_end(symbol) {
                return true;
            }
            // Only a parameter of a function in the end gets its value again.
            if seen.insert(symbol) && self.names.parameter(symbol).is_some() {
                pending.extend(self.names.sources.get(&symbol).into_iter().flatten());
            }
        }
        false
    }

    /// Whether `value` can be another one on a later pass of a loop around it.
    pub(crate) fn a_pass_changes_value(&self, value: &HirExpr) -> bool {
        self.loop_changes_value(value) || self.for_end_changes_value(value)
    }

    /// Whether what is known of `value` here can be wrong on a later pass of a loop or on
    /// a later bar.
    pub(crate) fn known_value_changes(&self, value: &HirExpr) -> bool {
        self.a_pass_changes_value(value)
            || if value.qualifier == Qualifier::Series {
                self.reads_a_kept_value(value)
            } else {
                self.temporal_dependencies(value)
            }
    }

    /// Whether `value` can come from a `var` or a `varip` that some statement writes. It
    /// can hold what a later statement gave it on an earlier bar.
    fn reads_a_kept_value(&self, value: &HirExpr) -> bool {
        let mut pending = Vec::new();
        visit_expr(value, &mut |expr| {
            if let HirExprKind::ReadVar { symbol, .. }
            | HirExprKind::ReadVarDynamic { symbol, .. } = expr.kind
            {
                pending.push(symbol);
            }
        });
        let mut seen = HashSet::new();
        while let Some(symbol) = pending.pop() {
            let declared = &self.symbols[symbol.0 as usize];
            // One that nothing writes keeps its first value.
            if (declared.persistent || declared.varip)
                && self.persistent_write_plan.can_write(declared.decl_span)
            {
                return true;
            }
            if seen.insert(symbol) {
                pending.extend(self.names.sources.get(&symbol).into_iter().flatten());
            }
        }
        false
    }

    /// Where the names of the next value or expression start.
    pub(crate) fn names_found(&self) -> NameMark {
        NameMark {
            names: self.names.found.borrow().len(),
            inputs: self.inputs.len(),
        }
    }

    /// Initialization of a nested import can introduce unrelated inputs
    /// from another source. Only a declaration in this library counts.
    fn library_input_since(&self, since: NameMark, origin: Span) -> Option<Span> {
        self.inputs
            .get(since.inputs..)?
            .iter()
            .find(|input| input.span.source == origin.source)
            .map(|input| input.span)
    }

    /// `variable` gets its value from the names found since `since`. Every place
    /// that gives a named variable a value says so.
    pub(crate) fn note_sources(&mut self, variable: SymbolId, since: NameMark) {
        if (self.library.is_some() || !self.lib_ctx.is_empty()) && self.inputs.len() > since.inputs
        {
            let declaration = self.symbols[variable.0 as usize].decl_span;
            if let Some(input) = self.library_input_since(since, declaration) {
                self.names.inputs.entry(variable).or_insert(input);
            }
        }
        let found = self.names.found.get_mut();
        let mut names = found.split_off(since.names.min(found.len()));
        let mut seen = HashSet::with_capacity(names.len());
        names.retain(|name| seen.insert(*name));
        let declared = self.symbols[variable.0 as usize].decl_span;
        if !self.declared_qualifiers.contains_key(&variable) {
            let known = &self.names.overload_qualifiers;
            let least = if self.persistent_write_plan.reassigned.contains(&declared) {
                Some(Qualifier::Series)
            } else {
                names
                    .iter()
                    .filter_map(|name| known.get(name))
                    .max()
                    .copied()
            };
            if let Some(least) = least {
                let known = self.names.overload_qualifiers.entry(variable);
                let known = known.or_insert(least);
                *known = least.max(*known);
            }
            let unwritten = &mut self.names.unwritten;
            if names.iter().any(|name| unwritten.contains(name)) {
                unwritten.insert(variable);
            }
        }
        let sources = self.names.sources.entry(variable).or_default();
        sources.extend_from_slice(&names);
        found.append(&mut names);
    }

    /// The hidden variable `slot` gets its value from what `value` reads.
    pub(crate) fn note_slot_sources(&mut self, slot: SymbolId, value: &HirExpr) {
        let sources = self.names.sources.entry(slot).or_default();
        visit_expr(value, &mut |child| {
            if let HirExprKind::ReadVar { symbol, .. }
            | HirExprKind::ReadVarDynamic { symbol, .. } = child.kind
            {
                sources.push(symbol);
            }
        });
    }

    /// Start with library globals resolved by the body (including calls
    /// to private helpers) or an omitted default. A caller's arguments and
    /// same-named locals are outside this scope.
    pub(crate) fn export_dependency_since(
        &self,
        since: NameMark,
        definition: Span,
    ) -> Option<ExportDependency> {
        if let Some(input) = self.library_input_since(since, definition) {
            // Direct calls are diagnosed once at the declaration, even
            // when the export is unused. A helper is outside that span.
            if input.start < definition.start || input.end > definition.end {
                return Some(ExportDependency::Input(input));
            }
        }
        let globals = self.scopes.first()?;
        let found = self.names.found.borrow();
        self.export_dependency_in(
            found[since.names.min(found.len())..]
                .iter()
                .copied()
                .filter(|id| globals.get(&self.symbols[id.0 as usize].name) == Some(id)),
        )
    }

    fn export_dependency_in(
        &self,
        names: impl Iterator<Item = SymbolId>,
    ) -> Option<ExportDependency> {
        let globals = self.scopes.first()?;
        let mut seen = HashSet::new();
        let mut pending: VecDeque<_> = names.filter(|id| seen.insert(*id)).collect();
        while let Some(id) = pending.pop_front() {
            let symbol = &self.symbols[id.0 as usize];
            if let Some(&input) = self.names.inputs.get(&id) {
                return Some(ExportDependency::Input(input));
            }
            // A top-level for-in binds the iterable and map snapshots in
            // the global scope. Follow these temporaries to their sources
            // so only a library author's named object can cause an error.
            if (symbol.ty.is_collection() || matches!(symbol.ty, Type::Object(_)))
                && !symbol.synthetic
                && !symbol.name.starts_with('%')
                && globals.get(&symbol.name) == Some(&id)
            {
                return Some(ExportDependency::Object(id));
            }
            let flow = self.names.library_flow.get(&id).into_iter().flatten();
            for &source in self
                .names
                .sources
                .get(&id)
                .into_iter()
                .flatten()
                .chain(flow)
            {
                if seen.insert(source) {
                    pending.push_back(source);
                }
            }
        }
        None
    }

    /// Add what the lowered code of a library's own variables says about where
    /// their values come from. A value can depend on the condition that its
    /// assignment runs under, or on what decides how often a loop runs, and
    /// lowering can hold such a condition in a hidden variable.
    pub(crate) fn note_library_flow(&mut self, statements: &[HirStmt]) {
        let mut flow = Vec::new();
        library_flow(statements, &mut Vec::new(), &mut flow);
        for (variable, sources) in flow {
            for source in sources {
                match source {
                    LibraryRead::Variable(symbol) => {
                        self.names
                            .library_flow
                            .entry(variable)
                            .or_default()
                            .push(symbol);
                    }
                    LibraryRead::Input(span) => {
                        self.names.inputs.entry(variable).or_insert(span);
                    }
                }
            }
        }
    }

    /// The loop at `span`. It evaluates `header` before every pass and then runs
    /// `body`.
    pub(crate) fn loop_around(
        &self,
        span: Span,
        header: &ast::Expr,
        body: &[ast::Stmt],
    ) -> LoopAround {
        let mut assigned = HashSet::new();
        let mut note = |name: &ast::Ident| {
            // A field is written through the variable that holds the object.
            let variable = name.name.split('.').next().unwrap_or(&name.name);
            assigned.insert(variable.to_owned());
        };
        assignments_in(header, &mut note);
        assignments_of(body, &mut note);
        let before = assigned.iter().filter_map(|name| self.find_variable(name));
        LoopAround {
            span,
            variables: self.symbols.len(),
            changed: before.collect(),
            assigned,
            counter: None,
        }
    }

    /// The analysis of the innermost loop is over. `body` is what the loop runs.
    pub(crate) fn end_loop_around(&mut self, body: &[HirStmt]) {
        let around = self.loops_around.pop();
        debug_assert!(
            around.is_some_and(|around| {
                let mut written = loop_written_symbols(body).into_iter();
                written.all(|variable| {
                    variable.0 as usize >= around.variables || around.changed.contains(&variable)
                })
            }),
            "a loop writes a variable from before it that its source does not assign to"
        );
    }

    /// Why an expression cannot be requested in the loops around it: one of them
    /// changes something that the expression depends on. Its names were found since
    /// `since`, and there were `variables` variables before it.
    pub(crate) fn changed_by_a_loop(&self, since: NameMark, variables: usize) -> Option<Refusal> {
        if self.loops_around.is_empty() {
            return None;
        }
        let mut seen = HashSet::new();
        let found = self.names.found.borrow();
        // What the expression declares itself, it declares for each requested bar.
        let mut pending: VecDeque<SymbolId> = found[since.names.min(found.len())..]
            .iter()
            .copied()
            .filter(|variable| (variable.0 as usize) < variables && seen.insert(*variable))
            .collect();
        let mut through = HashMap::new();
        while let Some(variable) = pending.pop_front() {
            let sources = self.names.sources.get(&variable);
            debug_assert!(
                sources.is_some(),
                "nothing says what `{}` gets its value from",
                self.symbols[variable.0 as usize].name
            );
            let mut loops = self.loops_around.iter();
            if sources.is_none() || loops.any(|around| self.loop_changes(around, variable)) {
                return Some(self.changing(variable, &through, IN_A_LOOP));
            }
            for &source in sources.into_iter().flatten() {
                if seen.insert(source) {
                    through.insert(source, variable);
                    pending.push_back(source);
                }
            }
        }
        None
    }

    /// Whether the code of a library's own variables declares `variable`, or whether it
    /// holds a field default. That code runs ahead of the script, wherever the script is
    /// the first to use the library.
    pub(crate) fn is_library_variable(&self, variable: SymbolId) -> bool {
        let mut libraries = self.library_variables.iter();
        libraries.any(|variables| variables.contains(&variable.0))
    }

    /// Whether a loop changes `variable`. One that it does not change can still
    /// differ between two passes, with what it gets its value from.
    fn loop_changes(&self, around: &LoopAround, variable: SymbolId) -> bool {
        let declared = &self.symbols[variable.0 as usize];
        if self.is_library_variable(variable) {
            false
        } else if around.counter == Some(variable) {
            true
        } else if (variable.0 as usize) < around.variables {
            around.changed.contains(&variable)
        } else if around.declares(declared.decl_span) {
            around.assigned.contains(&declared.name)
        } else {
            // A function that the loop calls declares its variables on every pass. A
            // `var` keeps its value, and what the function assigns to it is not in
            // the source of the loop.
            declared.persistent || declared.varip
        }
    }
}

/// Call `visit` on the name to the left of each `:=` in `statement`, at any depth.
pub(crate) fn assignments(statement: &ast::Stmt, visit: &mut dyn FnMut(&ast::Ident)) {
    match statement {
        ast::Stmt::Reassign { name, value, .. } => {
            visit(name);
            assignments_in(value, visit);
        }
        ast::Stmt::Assign { value, .. }
        | ast::Stmt::Destructure { value, .. }
        | ast::Stmt::Expr { expr: value, .. } => assignments_in(value, visit),
        ast::Stmt::If(branch) => {
            assignments_in(&branch.cond, visit);
            assignments_of(&branch.then_branch, visit);
            assignments_of(branch.else_branch.iter().flatten(), visit);
        }
        ast::Stmt::Once(once) => {
            once.cond
                .iter()
                .for_each(|cond| assignments_in(cond, visit));
            assignments_of(&once.body, visit);
        }
        ast::Stmt::For(counted) => {
            assignments_in(&counted.start, visit);
            assignments_in(&counted.end, visit);
            (counted.step.iter()).for_each(|step| assignments_in(step, visit));
            assignments_of(&counted.body, visit);
        }
        ast::Stmt::ForIn(walked) => {
            assignments_in(&walked.iterable, visit);
            assignments_of(&walked.body, visit);
        }
        ast::Stmt::While(tested) => {
            assignments_in(&tested.cond, visit);
            assignments_of(&tested.body, visit);
        }
        ast::Stmt::Switch(switch) => assignments_of_switch(switch, visit),
        ast::Stmt::Break { .. } | ast::Stmt::Continue { .. } => {}
    }
}

pub(crate) fn assignments_of<'s>(
    statements: impl IntoIterator<Item = &'s ast::Stmt>,
    visit: &mut dyn FnMut(&ast::Ident),
) {
    for statement in statements {
        assignments(statement, visit);
    }
}

fn assignments_of_switch(switch: &ast::SwitchStmt, visit: &mut dyn FnMut(&ast::Ident)) {
    (switch.subject.iter()).for_each(|subject| assignments_in(subject, visit));
    for arm in &switch.arms {
        (arm.label.iter()).for_each(|label| assignments_in(label, visit));
        assignments_of(&arm.body, visit);
    }
}

/// [`assignments`], for the blocks that an expression holds: an `if`, a `switch` or a
/// loop that gives a value.
pub(crate) fn assignments_in(expression: &ast::Expr, visit: &mut dyn FnMut(&ast::Ident)) {
    match expression {
        ast::Expr::Int { .. }
        | ast::Expr::Float { .. }
        | ast::Expr::Bool { .. }
        | ast::Expr::Na { .. }
        | ast::Expr::Str { .. }
        | ast::Expr::Color { .. }
        | ast::Expr::Ident(_) => {}
        ast::Expr::Unary { operand, .. }
        | ast::Expr::FieldAccess {
            receiver: operand, ..
        }
        | ast::Expr::Group { inner: operand, .. } => assignments_in(operand, visit),
        ast::Expr::Binary { lhs, rhs, .. }
        | ast::Expr::History {
            target: lhs,
            offset: rhs,
            ..
        } => {
            assignments_in(lhs, visit);
            assignments_in(rhs, visit);
        }
        ast::Expr::Ternary {
            cond,
            then_e,
            else_e,
            ..
        } => {
            for operand in [cond, then_e, else_e] {
                assignments_in(operand, visit);
            }
        }
        ast::Expr::Call { args, .. } => {
            for arg in args {
                assignments_in(&arg.value, visit);
            }
        }
        ast::Expr::MethodCall { receiver, args, .. } => {
            assignments_in(receiver, visit);
            for arg in args {
                assignments_in(&arg.value, visit);
            }
        }
        ast::Expr::If(branch) => {
            assignments_in(&branch.cond, visit);
            assignments_of(&branch.then_branch, visit);
            assignments_of(branch.else_branch.iter().flatten(), visit);
        }
        ast::Expr::Switch(switch) => assignments_of_switch(switch, visit),
        ast::Expr::Loop(statement) => assignments(statement, visit),
        ast::Expr::Tuple { elements, .. } => {
            for element in elements {
                assignments_in(element, visit);
            }
        }
    }
}

#[derive(Clone, Copy)]
enum LibraryRead {
    Variable(SymbolId),
    Input(Span),
}

fn note_reads(expr: &HirExpr, reads: &mut Vec<LibraryRead>) {
    visit_expr(expr, &mut |child| match child.kind {
        HirExprKind::ReadVar { symbol, .. } | HirExprKind::ReadVarDynamic { symbol, .. } => {
            reads.push(LibraryRead::Variable(symbol));
        }
        HirExprKind::ReadInput { .. } => reads.push(LibraryRead::Input(child.span)),
        _ => {}
    });
}

/// For each variable that `statements` write, what the value and `guards`, the
/// conditions around it, read. Returns what decides whether they leave the loop
/// that they are in.
fn library_flow(
    statements: &[HirStmt],
    guards: &mut Vec<LibraryRead>,
    flow: &mut Vec<(SymbolId, Vec<LibraryRead>)>,
) -> Vec<LibraryRead> {
    let outside = guards.len();
    let mut exits = Vec::new();
    for statement in statements {
        match statement {
            HirStmt::Assign { symbol, value, .. } => {
                let mut sources = guards.clone();
                note_reads(value, &mut sources);
                flow.push((*symbol, sources));
            }
            HirStmt::Destructure { targets, value, .. } => {
                let mut sources = guards.clone();
                note_reads(value, &mut sources);
                flow.extend(targets.iter().map(|target| (*target, sources.clone())));
            }
            HirStmt::If {
                cond,
                then_branch,
                else_branch,
                ..
            } => {
                note_reads(cond, guards);
                exits.extend(library_flow(then_branch, guards, flow));
                exits.extend(library_flow(else_branch, guards, flow));
                guards.truncate(outside);
            }
            HirStmt::While { cond, body, .. } => {
                note_reads(cond, guards);
                loop_flow(body, guards, flow);
                guards.truncate(outside);
            }
            HirStmt::For {
                start,
                end,
                step,
                body,
                ..
            } => {
                for bound in [start, end, step] {
                    note_reads(bound, guards);
                }
                loop_flow(body, guards, flow);
                guards.truncate(outside);
            }
            HirStmt::Break { .. } | HirStmt::Continue { .. } => exits.extend_from_slice(guards),
            _ => {}
        }
    }
    exits
}

/// A `break` or a `continue` decides about every write of its loop.
fn loop_flow(
    body: &[HirStmt],
    guards: &mut Vec<LibraryRead>,
    flow: &mut Vec<(SymbolId, Vec<LibraryRead>)>,
) {
    let exits = library_flow(body, guards, flow);
    if !exits.is_empty() {
        let written = loop_written_symbols(body).into_iter();
        flow.extend(written.map(|variable| (variable, exits.clone())));
    }
}
