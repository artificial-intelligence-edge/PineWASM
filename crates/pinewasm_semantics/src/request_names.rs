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

use pinewasm_hir::{HirExpr, HirExprKind, HirStmt, InputValue, SymbolId};
use pinewasm_span::Span;
use pinewasm_syntax as ast;

use crate::{
    request_program::Refusal,
    temporal_fixedness::{loop_written_symbols, visit_expr},
    Analyzer,
};

/// How a refusal tells of something that a loop changes.
pub(crate) const IN_A_LOOP: &str = "changes in the loop around the call";

/// The variables that were looked up by name.
#[derive(Default)]
pub(crate) struct NamesFound {
    /// Those of the statement that is being analyzed, in order.
    found: RefCell<Vec<SymbolId>>,
    /// For each variable that has a name, those that were looked up for its value.
    sources: HashMap<SymbolId, Vec<SymbolId>>,
    /// The names of the parameters, whose variables are hidden.
    parameters: HashMap<SymbolId, String>,
}

impl NamesFound {
    pub(crate) fn note(&self, variable: SymbolId) {
        self.found.borrow_mut().push(variable);
    }

    /// `variable` is the parameter `name` of a function.
    pub(crate) fn note_parameter(&mut self, variable: SymbolId, name: &str) {
        self.parameters.insert(variable, name.to_owned());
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
    assigned: HashSet<String>,
    /// The variables from before the loop among them.
    changed: HashSet<SymbolId>,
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
    /// A variable already declared outside a counted loop and reassigned
    /// in it cannot supply a constant to the loop's end, even though the
    /// initial value is still known when the analyzer reaches that end.
    pub(crate) fn changes_during_for_end(&self, symbol: SymbolId) -> bool {
        self.for_ends
            .iter()
            .any(|changed| changed.contains(&symbol))
    }

    /// A counted loop can keep using a constant when its only writes either
    /// restore that same literal or sit in an unreachable branch. Keep the
    /// full set of syntactic assignments for request checks.
    pub(crate) fn for_end_changes(
        &self,
        counted: &ast::ForStmt,
        around: &LoopAround,
    ) -> HashSet<SymbolId> {
        let writes = |name: &ast::Ident| {
            let variable = name.name.split('.').next().unwrap_or(&name.name);
            self.find_variable(variable)
        };
        let mut header = HashSet::new();
        let mut note_header = |name: &ast::Ident| header.extend(writes(name));
        assignments_in(&counted.end, &mut note_header);
        if let Some(step) = &counted.step {
            assignments_in(step, &mut note_header);
        }
        if around.changed.is_empty() {
            return header;
        }
        // Resolve only names from before the loop that neither it nor an
        // enclosing loop can change. Never infer a guard from an input's default.
        let constant = |name: &ast::Ident| {
            let id = self.find_variable(&name.name)?;
            if header.contains(&id)
                || self.symbol_is_temporal(id)
                || self.changes_during_for_end(id)
                || self
                    .loops_around
                    .iter()
                    .any(|outer| outer.changed.contains(&id))
            {
                return None;
            }
            self.const_input_values.get(&id)
        };
        let mut changed = HashSet::new();
        let mut note = |name: &ast::Ident| changed.extend(writes(name));
        let mut local = HashSet::from([&counted.counter.name]);
        for statement in &counted.body {
            match statement {
                ast::Stmt::Assign { name, .. } => {
                    local.insert(&name.name);
                }
                ast::Stmt::Destructure { targets, .. } => {
                    local.extend(targets.iter().map(|name| &name.name));
                }
                ast::Stmt::Reassign {
                    name,
                    value: ast::Expr::Int { value, .. },
                    ..
                } if constant(name) == Some(&InputValue::Int(*value)) => continue,
                ast::Stmt::If(branch) => {
                    let guard = match &branch.cond {
                        ast::Expr::Bool { value, .. } => Some(*value),
                        ast::Expr::Ident(name)
                            if !local.contains(&name.name)
                                && !around.assigned.contains(&name.name) =>
                        {
                            match constant(name) {
                                Some(InputValue::Bool(value)) => Some(*value),
                                _ => None,
                            }
                        }
                        _ => None,
                    };
                    if let Some(taken) = guard {
                        if taken {
                            assignments_of(&branch.then_branch, &mut note);
                        } else {
                            assignments_of(branch.else_branch.iter().flatten(), &mut note);
                        }
                        continue;
                    }
                }
                _ => {}
            }
            assignments(statement, &mut note);
        }
        changed.extend(header);
        changed
    }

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

    /// Where the names of the next value or expression start.
    pub(crate) fn names_found(&self) -> usize {
        self.names.found.borrow().len()
    }

    /// `variable` gets its value from the names found since `since`. Every place
    /// that gives a named variable a value says so.
    pub(crate) fn note_sources(&mut self, variable: SymbolId, since: usize) {
        let found = self.names.found.get_mut();
        let mut names = found.split_off(since.min(found.len()));
        let mut seen = HashSet::with_capacity(names.len());
        names.retain(|name| seen.insert(*name));
        let sources = self.names.sources.entry(variable).or_default();
        sources.extend_from_slice(&names);
        found.append(&mut names);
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
    pub(crate) fn changed_by_a_loop(&self, since: usize, variables: usize) -> Option<Refusal> {
        if self.loops_around.is_empty() {
            return None;
        }
        let mut seen = HashSet::new();
        let found = self.names.found.borrow();
        // What the expression declares itself, it declares for each requested bar.
        let mut pending: VecDeque<SymbolId> = found[since.min(found.len())..]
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

    /// Whether the code of a library's own variables declares `variable`. That code runs
    /// ahead of the script, wherever the script is the first to use the library.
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
fn assignments(statement: &ast::Stmt, visit: &mut dyn FnMut(&ast::Ident)) {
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

fn assignments_of<'s>(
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
fn assignments_in(expression: &ast::Expr, visit: &mut dyn FnMut(&ast::Ident)) {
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
