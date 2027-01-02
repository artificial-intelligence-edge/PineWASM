//! Requested expressions that become programs of their own.
//!
//! `request.security(symbol, timeframe, expression)` evaluates `expression` on
//! the bars of `timeframe`. The compact [`pinewasm_hir::HtfExpr`] tree holds
//! calculations only. An expression with statements in it (a branch, a loop, a
//! reassigned or `var` variable), or with a function the tree has no node for,
//! becomes a [`RequestProgram`] instead.
//!
//! [`Analyzer::hold_request_program`] leaves the analyzed expression where it
//! was written, in a block of the script's own body, so that every later pass
//! sees its statements. When the analysis is done,
//! [`Analyzer::take_request_programs`] cuts each block out and builds its
//! program.
//!
//! A program runs the code before the call that its expression depends on: the
//! statements before it in its own block and in the blocks around it. The
//! conditions of those blocks do not decide whether it runs. One that changes a
//! collection or an object that the expression depends on is evaluated for that
//! change, as it is on a chart. Their other branch does not count, and neither
//! does anything after the call, not even through a variable's history. A change
//! that the call's own statement makes to its left is not in a statement before
//! the call, so an expression that depends on it is refused. So is one that depends
//! on something that a loop around the call changes. `request_names.rs` finds the
//! variables among them, and [`Slice::check_loops`] and [`Slice::keep_changes`]
//! whatever the code of the program itself shows, such as a change to an array. The
//! end of a `for` is checked on each pass. A request in it uses its inputs
//! from before the loop ([`Analyzer::refuse_in_end_bound`]).
//!
//! The held block is no code of the chart. It must not change how the code around
//! the call is built ([`Analyzer::has_chart_code`]).
//!
//! The chart does not run the expression. One that can change a collection, an
//! object or a drawing that the script holds outside of it is therefore refused
//! ([`Statements::shared_change`]). It can read them, and change what it makes
//! itself.
//!
//! The requested clock supplies bare `time_close`. Confirmation flags, trading
//! days and projected closing times are refused ([`expression_effect`]).
//!
//! `request.security_lower_tf(symbol, timeframe, expression)` evaluates its expression
//! this way unless it is a plain price. Its bars are those that the host supplies
//! ([`IntrabarFeed`]), and they have no time ([`bar_time`]).

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use pinewasm_hir::{
    CollectionFunc, HirExpr, HirExprKind, HirProgram, HirStmt, HtfExpr, InputActive, InputDecl,
    IntrabarFeed, Lane, PlotInfo, PlotSlot, PureFunc, Qualifier, RequestProgram, SeriesSlot,
    Symbol, SymbolId, TaFormulaOp, TaInputTarget, Type,
};
use pinewasm_span::{codes, Diagnostic, Span};

use crate::{
    inputs::declaration_size,
    request_names::IN_A_LOOP,
    temporal_fixedness::{expr_children_mut, visit_expr},
    while_condition::{DOES_NOT_FOLLOW, STORE_AHEAD},
    Analyzer, MAX_REQUEST_STEPS_PER_SCRIPT,
};

/// The most expression nodes that the request programs of one script may hold
/// together. Each program has its own copy of the code it depends on, so many
/// requests over one long script would otherwise grow with its square.
const MAX_NODES: usize = 1 << 18;

/// The most changes to the left of requested expressions that are followed for one
/// script. Each expression has a copy of those to its left, so a statement with many
/// of both would otherwise grow with its square.
const MAX_EARLIER: usize = 1 << 16;

/// The function whose expression becomes a program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Asked {
    /// `request.security`
    Security,
    /// `request.security_lower_tf`
    LowerTf,
}

impl Asked {
    fn of(intrabars: Option<&IntrabarFeed>) -> Self {
        match intrabars {
            Some(_) => Self::LowerTf,
            None => Self::Security,
        }
    }

    pub(crate) fn function(self) -> &'static str {
        match self {
            Self::Security => "request.security",
            Self::LowerTf => "request.security_lower_tf",
        }
    }

    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Security => codes::E0244,
            Self::LowerTf => codes::E0246,
        }
    }

    fn bars(self) -> &'static str {
        match self {
            Self::Security => "requested",
            Self::LowerTf => "lower-timeframe",
        }
    }
}

/// A requested expression that waits in the body of the script.
#[derive(Debug, Clone)]
pub(crate) struct HeldRequest {
    /// Assigned by the first statement of the block, and by nothing else.
    marker: SymbolId,
    /// Where the block stores each value of the expression.
    outputs: Vec<SymbolId>,
    expression: Span,
    /// Whether it came after the steps of the script were spent
    /// ([`MAX_REQUEST_STEPS_PER_SCRIPT`]), so that it could only be a program.
    after_steps: bool,
    /// What the script changes ahead of the call, in the statements that are being
    /// analyzed ([`Analyzer::note_changes`]).
    earlier: Vec<HirExpr>,
    /// Those that the chart changes only after the block, because they stay operands
    /// of their statement ([`Analyzer::keep_left_behind`]). `None` where there are
    /// more changes than are followed ([`MAX_EARLIER`]).
    left_behind: Option<Vec<HirExpr>>,
    /// The bars of a `request.security_lower_tf` expression.
    intrabars: Option<IntrabarFeed>,
}

/// What a call has that published versions do not take everywhere.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Newer {
    /// A requested expression. For `after_steps` see [`HeldRequest`].
    Expression {
        asked: Asked,
        span: Span,
        after_steps: bool,
    },
    /// A requested expression with a `calc_bars_count`.
    Limited { asked: Asked, span: Span },
    /// A requested price with a merge mode.
    Merged(Span),
    /// The symbol or timeframe of a request, which the run works out: the name of the
    /// argument.
    WorkedOut(&'static str, Span),
    /// The widths of a pivot. `why` completes "a width of it ...".
    Widths {
        call: &'static str,
        why: &'static str,
        span: Span,
    },
}

/// Why an expression cannot be requested.
pub(crate) struct Refusal {
    /// What it does, to complete "it ...".
    does: String,
    /// Where it does it.
    span: Span,
    label: &'static str,
}

/// Why a loop refuses a price with a merge mode where it takes the price without one.
pub(crate) const MERGED: &str = "the reason is `gaps` or `lookahead`, which published versions \
    do not take for a price of a symbol that the run works out";

/// Why a loop refuses a request that it can take without a count.
pub(crate) const LIMITED: &str = "`calc_bars_count` makes the request run as a program of its \
    own, which is refused in more places than a request without it";

/// The note where a requested text is refused.
pub(crate) const ONE_TEXT: &str =
    "the one text that it can request is `syminfo.cftc_code`, written in \
    the call as the whole expression";

/// The note where an expression is refused that could only be a program because the
/// script had no steps left for it.
pub(crate) fn program_after_steps() -> String {
    format!(
        "the script's `request.security` expressions take more than \
         {MAX_REQUEST_STEPS_PER_SCRIPT} steps to replace their variables by their values, \
         so this one would have to run as a program of its own"
    )
}

/// How a refusal tells of something that a chart changes only once.
const ONCE: &str = "changes once, in a `once` block or the initializer of a `var` around the call";

/// `what` with its type.
fn typed(what: &str, ty: &Type) -> String {
    format!("{what} of type `{}`", ty.describe())
}

impl Refusal {
    /// The expression uses `uses`.
    fn new(uses: impl std::fmt::Display, span: Span) -> Self {
        Self {
            does: format!("uses {uses}"),
            span,
            label: "used here",
        }
    }
}

impl Analyzer<'_> {
    /// Keep a requested expression for a program of its own: its `values`, and
    /// the statements from `pending_start` on that work them out. Returns the
    /// number its reads name, or `None` after reporting a value that a program
    /// cannot hand back. `intrabars` has the bars of a `request.security_lower_tf` call.
    pub(crate) fn hold_request_program(
        &mut self,
        pending_start: usize,
        values: Vec<HirExpr>,
        expression: Span,
        intrabars: Option<IntrabarFeed>,
    ) -> Option<u32> {
        let asked = Asked::of(intrabars.as_ref());
        let after_steps = asked == Asked::Security && self.request_expansion.script_is_spent();
        if let Some(value) = values.iter().find(|value| output_lane(&value.ty).is_none()) {
            let refusal = Refusal::new(typed("a result", &value.ty), value.span);
            let before = self.diagnostics.mark();
            self.refuse_request_program(asked, expression, &refusal, after_steps);
            if asked == Asked::Security && value.ty == Type::String {
                for error in self.diagnostics.kept_since_mut(before) {
                    error.notes.push(ONE_TEXT.into());
                }
            }
            return None;
        }
        let assign = |symbol, value: HirExpr| HirStmt::Assign {
            symbol,
            init: true,
            span: value.span,
            value,
        };
        let yes = HirExpr {
            kind: HirExprKind::ConstBool(true),
            ty: Type::Bool,
            qualifier: Qualifier::Const,
            span: expression,
        };
        let marker = SymbolId(self.allocate_synthetic_slot(Type::Bool, expression).0);
        let mut block = vec![assign(marker, yes.clone())];
        block.extend(self.pending_stmts.split_off(pending_start));
        let mut outputs = Vec::with_capacity(values.len());
        for value in values {
            let slot = self.allocate_synthetic_slot(value.ty.clone(), value.span);
            outputs.push(SymbolId(slot.0));
            block.push(assign(SymbolId(slot.0), value));
        }
        self.pending_stmts.push(HirStmt::If {
            cond: yes,
            then_branch: block,
            else_branch: Vec::new(),
            span: expression,
        });
        let program = u32::try_from(self.held_requests.len()).ok()?;
        let followed = self.follow_changes(self.earlier_changes.len());
        self.held_requests.push(HeldRequest {
            marker,
            outputs,
            expression,
            after_steps,
            earlier: if followed {
                self.earlier_changes.clone()
            } else {
                Vec::new()
            },
            left_behind: followed.then(Vec::new),
            intrabars,
        });
        Some(program)
    }

    /// Refuse `end`, the end of a `for`, where it holds a request or a pivot which published
    /// versions do not take everywhere, one of those noted since `noted`.
    ///
    /// A request keeps the values of its inputs from before the loop, even
    /// when the loop changes them. It can stand ahead of the loop while the
    /// surrounding expression runs again before every pass.
    /// Returns whether it refused `end`.
    pub(crate) fn refuse_in_end_bound(&mut self, noted: usize, end: Span) -> bool {
        let Some(&newer) = self.newer_calls.get(noted) else {
            return false;
        };
        // One error is enough where this end is part of another one.
        self.newer_calls.truncate(noted);
        let request = |error: Diagnostic| {
            error.with_label(
                end,
                "work the request out in a variable ahead of this loop, and use the variable here",
            )
        };
        let expression = |asked: Asked, span| {
            let error = Diagnostic::error(
                asked.code(),
                format!(
                    "`{}` cannot evaluate this expression in the end of a `for`",
                    asked.function()
                ),
            );
            request(error.with_label(span, "requested here"))
        };
        let error = match newer {
            Newer::Expression {
                asked,
                span,
                after_steps: false,
            } => expression(asked, span),
            Newer::Expression { asked, span, .. } => {
                expression(asked, span).with_note(program_after_steps())
            }
            Newer::Limited { asked, span } => expression(asked, span).with_note(LIMITED),
            Newer::Merged(span) => expression(Asked::Security, span).with_note(MERGED),
            Newer::WorkedOut(name, span) => {
                let error = Diagnostic::error(
                    codes::E0242,
                    format!("`request.security` cannot work out its {name} in the end of a `for`"),
                );
                request(error.with_label(span, "worked out here"))
            }
            Newer::Widths { call, why, span } => Diagnostic::error(
                codes::E0222,
                format!("`{call}` cannot read its widths in the end of a `for`"),
            )
            .with_label(span, format!("a width of it {why}"))
            .with_label(end, STORE_AHEAD)
            .with_note(DOES_NOT_FOLLOW),
        };
        self.diagnostics.push(error);
        true
    }

    /// Note the collections and objects that `value` changes, for the requested
    /// expressions to the right of it.
    pub(crate) fn note_changes(&mut self, value: &HirExpr) {
        changed_in(value, &mut |changed, drawn| {
            if !drawn && self.earlier_changes.len() <= MAX_EARLIER {
                self.earlier_changes.push(changed.clone());
            }
        });
    }

    /// Follow `count` more changes for a requested expression. Returns whether that is
    /// within the limit.
    fn follow_changes(&mut self, count: usize) -> bool {
        self.followed_changes += count;
        count == 0 || self.followed_changes <= MAX_EARLIER
    }

    /// `statements`, and then `value`, are the code of one statement or function of the
    /// script, which has held the requested expressions since `held`. Of the changes
    /// noted in it, since `noted`, keep for each of them those that come after its block.
    pub(crate) fn keep_left_behind(
        &mut self,
        held: usize,
        noted: usize,
        statements: &[HirStmt],
        value: Option<&HirExpr>,
    ) {
        self.earlier_changes.truncate(noted);
        let own = |request: &HeldRequest| request.earlier.len() > noted;
        if !self.held_requests[held..].iter().any(own) {
            return;
        }
        let made = self.changes_made(statements, value);
        // A function is at the same place of the source in each of its calls.
        let mut places: HashMap<Span, Vec<usize>> = HashMap::new();
        for (place, change) in made.changes.iter().enumerate() {
            places.entry(change.span).or_default().push(place);
        }
        for request in &mut self.held_requests[held..] {
            let own = request.earlier.split_off(noted.min(request.earlier.len()));
            let block = made.blocks.get(&request.marker);
            if let (Some(&block), Some(left_behind)) = (block, &mut request.left_behind) {
                left_behind.extend(own.into_iter().filter(|noted| {
                    let mut places = places.get(&noted.span).into_iter().flatten().rev();
                    places.any(|&place| place >= block && made.changes[place].kind == noted.kind)
                }));
            }
        }
    }

    /// The pending statements since `start` and `value` were analyzed after the requested
    /// expressions `held`, but the chart runs them before it reads these. What they change
    /// comes after each block and still to the left of each call. The requests of a library
    /// that is first used here ran ahead of the script.
    pub(crate) fn run_before(&mut self, held: Range<usize>, start: usize, value: &HirExpr) {
        if held.is_empty() {
            return;
        }
        let made = self.changes_made(&self.pending_stmts[start..], Some(value));
        for request in held {
            if self.is_library_variable(self.held_requests[request].marker) {
                continue;
            }
            let followed = self.follow_changes(made.changes.len());
            let request = &mut self.held_requests[request];
            match &mut request.left_behind {
                Some(left_behind) if followed => left_behind.extend_from_slice(&made.changes),
                left_behind => *left_behind = None,
            }
        }
    }

    /// What the chart changes in `statements` and then in `value`.
    fn changes_made(&self, statements: &[HirStmt], value: Option<&HirExpr>) -> Made {
        let mut made = Made::default();
        self.add_changes(statements, &mut made);
        if let Some(value) = value {
            changed_in(value, &mut |changed, drawn| made.change(changed, drawn));
        }
        made
    }

    fn add_changes(&self, statements: &[HirStmt], made: &mut Made) {
        for statement in statements {
            if self.holds_request(statement) {
                let marker = marker_of(statement);
                made.blocks
                    .extend(marker.map(|marker| (marker, made.changes.len())));
                continue;
            }
            changed(statement, &mut |changed, drawn| made.change(changed, drawn));
            for inner in blocks(statement) {
                self.add_changes(inner, made);
            }
        }
    }

    /// Whether the chart runs any of `statements`. It does not run the blocks that
    /// hold requested expressions, so an operand with nothing else to run is built
    /// as with a plain request.
    pub(crate) fn has_chart_code(&self, statements: &[HirStmt]) -> bool {
        let mut statements = statements.iter();
        statements.any(|statement| !self.holds_request(statement))
    }

    /// `variable` changes as `how` says. The refusal names the parameter that a hidden
    /// variable stands for, or the script's own variable that led to it: `through` has the
    /// one that led to each. Without either it gives the type.
    pub(crate) fn changing(
        &self,
        variable: SymbolId,
        through: &HashMap<SymbolId, SymbolId>,
        how: &str,
    ) -> Refusal {
        let declared = |variable: SymbolId| &self.symbols[variable.0 as usize];
        let name = |variable: SymbolId| {
            let declaration = declared(variable);
            let hidden = declaration.synthetic || declaration.name.starts_with('%');
            let own = (!hidden).then_some(declaration.name.as_str());
            own.or_else(|| self.names.parameter(variable))
        };
        let mut led = std::iter::successors(Some(variable), |of| through.get(of).copied());
        let named = led.find_map(|variable| Some((variable, name(variable)?)));
        let uses = match named {
            Some((_, name)) => format!("`{name}`, which {how}"),
            None => format!("{} that {how}", typed("a value", &declared(variable).ty)),
        };
        let (variable, _) = named.unwrap_or((variable, ""));
        Refusal::new(uses, declared(variable).decl_span)
    }

    /// Refuse the requested `expression`, `after_steps` if it could only be a program
    /// because the script had no steps left for it.
    pub(crate) fn refuse_request_program(
        &mut self,
        asked: Asked,
        expression: Span,
        refusal: &Refusal,
        after_steps: bool,
    ) {
        let mut diagnostic = Diagnostic::error(
            asked.code(),
            format!(
                "`{}` cannot evaluate this expression on the {} bars: it {}",
                asked.function(),
                asked.bars(),
                refusal.does
            ),
        )
        .with_label(expression, "the requested expression");
        if refusal.span != expression {
            diagnostic = diagnostic.with_label(refusal.span, refusal.label);
        }
        if after_steps {
            diagnostic = diagnostic.with_note(program_after_steps());
        }
        self.diagnostics.push(diagnostic);
    }

    /// Cut every held expression out of `body` and build its program. The reads
    /// in `body` name the programs by their place in the returned list. A script
    /// with an error (`clean` is false) gets no programs.
    pub(crate) fn take_request_programs(
        &mut self,
        body: &mut Vec<HirStmt>,
        clean: bool,
    ) -> Vec<RequestProgram<HirProgram>> {
        let held = std::mem::take(&mut self.held_requests);
        if held.is_empty() {
            return Vec::new();
        }
        let statements = Statements::new(body, &held, self.references());
        let mut programs = Vec::with_capacity(held.len());
        let mut numbers = HashMap::new();
        let mut refusals = Vec::new();
        let mut room = MAX_NODES;
        for &(block, request) in statements.held.iter().filter(|_| clean) {
            let program = match statements.shared_change(block, self) {
                Some(refusal) => Err(refusal),
                None => self.request_program(&statements, block, &held[request], &mut room),
            };
            match program {
                Ok(program) => {
                    numbers.insert(request as u32, programs.len() as u32);
                    programs.push(program);
                }
                Err(refusal) => refusals.push((&held[request], refusal)),
            }
        }
        let own = self.symbols_of_blocks(&statements);
        // Every read has its program unless the script failed.
        let complete = clean && refusals.is_empty();
        for (held, refusal) in refusals {
            let asked = Asked::of(held.intrabars.as_ref());
            self.refuse_request_program(asked, held.expression, &refusal, held.after_steps);
        }
        let markers = held.iter().map(|held| held.marker).collect();
        cut_blocks(body, &markers, &numbers, complete);
        self.forget_inputs_of(&own);
        programs
    }

    /// What tells which values hold collections and objects.
    fn references(&self) -> References<'_> {
        let plain = self
            .types
            .iter()
            .filter(|(_, info)| !(info.fields.iter()).any(|field| holds_reference(&field.ty)));
        References {
            symbols: &self.symbols,
            plain_objects: plain.map(|(name, _)| name.as_str()).collect(),
        }
    }

    /// Whether a value of type `outer` is one of type `inner`, or may hold one.
    fn type_reaches(&self, outer: &Type, inner: &Type) -> bool {
        let mut seen = HashSet::new();
        let mut pending = vec![outer];
        while let Some(ty) = pending.pop() {
            if ty == inner {
                return true;
            }
            match ty {
                Type::Array(item) | Type::Matrix(item) | Type::Map(_, item) => pending.push(item),
                Type::Object(name) if seen.insert(name) => {
                    let Some(info) = self.types.get(name) else {
                        return true;
                    };
                    pending.extend(info.fields.iter().map(|field| &field.ty));
                }
                _ => {}
            }
        }
        false
    }

    /// Whether `statement` holds a requested expression, which the chart does not
    /// run.
    pub(crate) fn holds_request(&self, statement: &HirStmt) -> bool {
        // Each marker has a higher number than the one before it.
        let held = &self.held_requests;
        marker_of(statement).is_some_and(|marker| {
            held.binary_search_by_key(&marker, |held| held.marker)
                .is_ok()
        })
    }

    /// Whether a chart runs the block of `statement` only once: the block waits for
    /// a hidden flag that keeps its value, as `once` and the initializer of a `var`
    /// do.
    fn runs_once(&self, statement: &HirStmt) -> bool {
        let HirStmt::If { cond, .. } = statement else {
            return false;
        };
        let HirExprKind::Unary { operand, .. } = &cond.kind else {
            return false;
        };
        let HirExprKind::ReadVar { symbol, .. } = operand.kind else {
            return false;
        };
        let flag = &self.symbols[symbol.0 as usize];
        flag.synthetic && flag.persistent
    }

    /// The program of the expression that `block` holds.
    fn request_program(
        &self,
        statements: &Statements<'_>,
        block: usize,
        held: &HeldRequest,
        room: &mut usize,
    ) -> Result<RequestProgram<HirProgram>, Refusal> {
        if *room == 0 {
            return Err(statements.repeats_too_much(block));
        }
        let mut slice = Slice::new(self, statements, block);
        slice.follow()?;
        let mut body = slice.code(room)?;
        for statement in &body {
            self.check_request_statement(statement, Asked::of(held.intrabars.as_ref()))?;
        }
        let mut plots = Vec::with_capacity(held.outputs.len());
        let mut outputs = Vec::with_capacity(held.outputs.len());
        for (index, &symbol) in held.outputs.iter().enumerate() {
            let declaration = &self.symbols[symbol.0 as usize];
            let span = declaration.decl_span;
            let lane = output_lane(&declaration.ty)
                .ok_or_else(|| Refusal::new("a result of another type", span))?;
            let slot = PlotSlot(index as u32);
            body.push(HirStmt::Plot {
                slot,
                value: plotted(symbol, &declaration.ty, span),
                colors: Vec::new(),
                span,
            });
            plots.push(PlotInfo {
                slot,
                title: None,
                style: pinewasm_hir::DisplayStyle {
                    source_order: Some(index as u32),
                    ..pinewasm_hir::DisplayStyle::default()
                },
                color_roles: Vec::new(),
                span,
            });
            outputs.push(lane);
        }
        let mut own = Renumbered::default();
        own.statements(&mut body);
        let symbols = own
            .symbols
            .order
            .iter()
            .zip(0..)
            .map(|(&symbol, id)| Symbol {
                id: SymbolId(id),
                slot: SeriesSlot(id),
                ..self.symbols[symbol as usize].clone()
            });
        let symbols: Vec<Symbol> = symbols.collect();
        let states = own.states.order.iter();
        let ta_states = states.map(|&state| self.ta_states[state as usize].clone());
        let ta_states = ta_states.collect();
        let (ta_input_bindings, ta_input_formulas) = self.request_inputs(&mut own);
        let inputs = own.inputs.order.iter();
        let declared = inputs.map(|&input| declaration_size(&self.inputs[input as usize]));
        if !self.make_const_text(declared.sum()) {
            return Err(statements.copies_too_much(block));
        }
        let inputs = own
            .inputs
            .order
            .iter()
            .zip(0..)
            .map(|(&input, id)| InputDecl {
                id,
                active: InputActive::default(),
                ..self.inputs[input as usize].clone()
            });
        Ok(RequestProgram {
            program: HirProgram {
                indicator: None,
                strategy: None,
                body,
                max_bars_back: self.effective_max_bars_back(),
                object_types: if own.objects
                    || symbols.iter().any(|symbol| holds_object(&symbol.ty))
                {
                    self.object_types.clone()
                } else {
                    Vec::new()
                },
                symbols,
                plots,
                visuals: Vec::new(),
                fills: Vec::new(),
                ta_states,
                ta_input_bindings,
                ta_input_formulas,
                inputs: inputs.collect(),
                request_programs: Vec::new(),
            },
            inputs: own.inputs.order,
            outputs,
            intrabars: held.intrabars.clone(),
        })
    }

    /// The rows that make the indicator lengths of a program follow its inputs.
    fn request_inputs(
        &self,
        own: &mut Renumbered,
    ) -> (
        Vec<pinewasm_hir::TaInputBinding>,
        Vec<pinewasm_hir::TaInputFormula>,
    ) {
        let mut bindings = Vec::new();
        for binding in self.ta_input_bindings.iter() {
            if let Some(target) = own.target(binding.target) {
                bindings.push(pinewasm_hir::TaInputBinding {
                    input: own.inputs.number(binding.input),
                    target,
                    ..*binding
                });
            }
        }
        let mut formulas = Vec::new();
        for formula in self.ta_input_formulas.iter() {
            if let Some(target) = own.target(formula.target) {
                let ops = formula.ops.iter().map(|op| match *op {
                    TaFormulaOp::Input(input) => TaFormulaOp::Input(own.inputs.number(input)),
                    other => other,
                });
                let ops = ops.collect();
                formulas.push(pinewasm_hir::TaInputFormula { target, ops });
            }
        }
        (bindings, formulas)
    }

    /// The variables and indicator states of the held blocks.
    fn symbols_of_blocks(&self, statements: &Statements<'_>) -> Renumbered {
        let mut own = Renumbered::default();
        for &(block, _) in &statements.held {
            for node in &statements.nodes[block..statements.nodes[block].end] {
                own_expressions(node.statement, &mut |expr| {
                    visit_expr(expr, &mut |expr| own.note(expr));
                });
            }
        }
        own
    }

    /// Drop the input rows of states that the script itself no longer has.
    fn forget_inputs_of(&mut self, own: &Renumbered) {
        let kept = |target| own.target(target).is_none();
        self.ta_input_bindings.retain_from(0, kept);
        self.ta_input_formulas.retain_from(0, kept);
    }

    /// Drop the input rows of the `ta.sma` and `ta.change` calls that a request leaves
    /// out: `statements` and `values` are what it was analyzed from, `trees` what it
    /// became, and `rows` the numbers of bindings and formulas before it.
    ///
    /// Such a call has no state that could hold its length. Its row stands for the call
    /// itself, so without one that reads it the program is invalid. The calls that
    /// `trees` still read keep their rows, and so does a call outside the request, such
    /// as in the globals of a library that the request is the first to use.
    pub(crate) fn forget_inputs_of_dropped_calls<'t>(
        &mut self,
        rows: (usize, usize),
        statements: Range<usize>,
        values: &[HirExpr],
        trees: impl Iterator<Item = &'t HtfExpr>,
    ) {
        let mut own = Renumbered::default();
        let mut pending: Vec<&HirStmt> = self.pending_stmts[statements].iter().collect();
        while let Some(statement) = pending.pop() {
            own_expressions(statement, &mut |expr| {
                visit_expr(expr, &mut |expr| own.note(expr));
            });
            pending.extend(blocks(statement).into_iter().flatten());
        }
        for value in values {
            visit_expr(value, &mut |expr| own.note(expr));
        }
        let read: HashSet<TaInputTarget> = trees.flat_map(HtfExpr::ta_input_targets).collect();
        let kept = |target: TaInputTarget| {
            matches!(target, TaInputTarget::State { .. })
                || read.contains(&target)
                || own.target(target).is_none()
        };
        self.ta_input_bindings.retain_from(rows.0, kept);
        self.ta_input_formulas.retain_from(rows.1, kept);
    }

    fn check_request_statement(&self, statement: &HirStmt, asked: Asked) -> Result<(), Refusal> {
        let mut found = None;
        let mut pending = vec![statement];
        while let Some(statement) = pending.pop() {
            if let Some(uses) = statement_effect(statement) {
                return Err(Refusal::new(uses, statement.span()));
            }
            written(statement, &mut |symbol| {
                let declaration = &self.symbols[symbol.0 as usize];
                if declaration.varip && found.is_none() {
                    let uses = format!("the `varip` variable `{}`", declaration.name);
                    found = Some(Refusal::new(uses, declaration.decl_span));
                }
            });
            own_expressions(statement, &mut |expr| {
                visit_expr(expr, &mut |expr| {
                    if found.is_none() {
                        let time = (asked == Asked::LowerTf).then(|| bar_time(expr));
                        let uses = time.flatten().or_else(|| expression_effect(expr));
                        let uses = uses.or_else(|| self.varip_field(expr));
                        found = uses.map(|uses| Refusal::new(uses, expr.span));
                    }
                });
            });
            if let Some(refusal) = found.take() {
                return Err(refusal);
            }
            let [first, second] = blocks(statement);
            pending.extend(second.iter().rev().chain(first.iter().rev()));
        }
        Ok(())
    }
}

impl Analyzer<'_> {
    /// The first `varip` field of an object that `expr` makes. It would keep what the
    /// ticks of a bar did, like a `varip` variable.
    fn varip_field(&self, expr: &HirExpr) -> Option<String> {
        let HirExprKind::NewObject { type_id, .. } = &expr.kind else {
            return None;
        };
        let declared = self.object_types.get(*type_id as usize)?;
        let field = declared.varip_fields.iter().position(|varip| *varip)?;
        let field = self.types.get(&declared.name)?.fields.get(field)?;
        Some(format!("an object with the `varip` field `{}`", field.name))
    }
}

/// How a value of type `ty` is handed back, or `None` if a program cannot.
fn output_lane(ty: &Type) -> Option<Lane> {
    match ty {
        Type::Float => Some(Lane::F64),
        Type::Int => Some(Lane::I64),
        Type::Bool => Some(Lane::Bool),
        _ => None,
    }
}

/// The plotted form of an output: a float, with a bool as 1 or 0.
fn plotted(symbol: SymbolId, ty: &Type, span: Span) -> HirExpr {
    let float = |kind| HirExpr {
        kind,
        ty: Type::Float,
        qualifier: Qualifier::Series,
        span,
    };
    let read = HirExpr {
        kind: HirExprKind::ReadVar { symbol, offset: 0 },
        ty: ty.clone(),
        qualifier: Qualifier::Series,
        span,
    };
    match ty {
        Type::Int => float(HirExprKind::IntToFloat(Box::new(read))),
        Type::Bool => float(HirExprKind::Ternary {
            cond: Box::new(read),
            then_e: Box::new(float(HirExprKind::ConstFloat(1.0))),
            else_e: Box::new(float(HirExprKind::ConstFloat(0.0))),
        }),
        _ => read,
    }
}

// ---------------------------------------------------------------------------
// The statements of the script
// ---------------------------------------------------------------------------

/// One statement of the script, in source order.
struct Node<'a> {
    statement: &'a HirStmt,
    /// The statement whose block holds it, and which of its two blocks.
    parent: Option<(usize, usize)>,
    /// The number after its last nested statement.
    end: usize,
}

/// Every statement of the script, numbered in source order.
struct Statements<'a> {
    nodes: Vec<Node<'a>>,
    /// The statements that write each variable or hidden slot.
    writes: HashMap<SymbolId, Vec<usize>>,
    /// The statements that change a collection or object, for each class of
    /// variables that may hold it, by the class's representative
    /// ([`Self::class_of`]).
    rooted: HashMap<SymbolId, Vec<usize>>,
    /// Every change to a collection, an object or a drawing.
    changes: Vec<Change>,
    /// Classes of variables that may hold the same collection or object.
    classes: HashMap<SymbolId, SymbolId>,
    /// The variables of each class that some statement writes.
    members: HashMap<SymbolId, Vec<SymbolId>>,
    /// The `break` and `continue` statements of each loop.
    jumps: HashMap<usize, Vec<usize>>,
    /// The blocks that hold a requested expression, with its number.
    held: Vec<(usize, usize)>,
    /// For each of these blocks what the chart changes after it, though it stands to
    /// the left of the call. `None` where there are more changes than are followed.
    left_behind: HashMap<usize, Option<Vec<LeftBehind>>>,
}

impl<'a> Statements<'a> {
    fn new(body: &'a [HirStmt], held: &[HeldRequest], references: References<'_>) -> Self {
        let markers = held.iter().enumerate();
        let markers = markers.map(|(index, request)| (request.marker, index));
        let mut statements = Self {
            nodes: Vec::new(),
            writes: HashMap::new(),
            rooted: HashMap::new(),
            changes: Vec::new(),
            classes: HashMap::new(),
            members: HashMap::new(),
            jumps: HashMap::new(),
            held: Vec::new(),
            left_behind: HashMap::new(),
        };
        let mut index = Index {
            markers: markers.collect(),
            references,
        };
        statements.add(body, None, None, &mut index);
        for &(block, request) in &statements.held {
            let change = |changed: &HirExpr| {
                let mut holders = Vec::new();
                held_reads(changed, &index.references, &mut holders);
                let span = changed.span;
                LeftBehind { holders, span }
            };
            let left_behind = held[request].left_behind.as_ref();
            let left_behind = left_behind.map(|changes| changes.iter().map(change).collect());
            statements.left_behind.insert(block, left_behind);
        }
        for change in statements.changes.iter().filter(|change| !change.drawn) {
            for &root in &change.holders {
                let class = statements.class_of(root);
                let changes = statements.rooted.entry(class).or_default();
                if changes.last() != Some(&change.node) {
                    changes.push(change.node);
                }
            }
        }
        let mut written: Vec<SymbolId> = statements.writes.keys().copied().collect();
        written.sort_unstable();
        for symbol in written {
            let class = statements.class_of(symbol);
            statements.members.entry(class).or_default().push(symbol);
        }
        statements
    }

    /// The representative of the class of variables that may hold the same
    /// collection or object as `symbol`.
    fn class_of(&self, mut symbol: SymbolId) -> SymbolId {
        while let Some(&next) = self.classes.get(&symbol) {
            symbol = next;
        }
        symbol
    }

    fn join(&mut self, a: SymbolId, b: SymbolId) {
        let (a, b) = (self.class_of(a), self.class_of(b));
        if a != b {
            self.classes.insert(a.max(b), a.min(b));
        }
    }

    fn add(
        &mut self,
        body: &'a [HirStmt],
        parent: Option<(usize, usize)>,
        enclosing_loop: Option<usize>,
        index: &mut Index<'_>,
    ) {
        for statement in body {
            let number = self.nodes.len();
            self.nodes.push(Node {
                statement,
                parent,
                end: 0,
            });
            written(statement, &mut |symbol| {
                let writes = self.writes.entry(symbol).or_default();
                if writes.last() != Some(&number) {
                    writes.push(number);
                }
            });
            let changes = &mut self.changes;
            changed(statement, &mut |changed, drawn| {
                let mut holders = Vec::new();
                held_reads(changed, &index.references, &mut holders);
                changes.push(Change {
                    node: number,
                    holders,
                    ty: changed.ty.clone(),
                    span: changed.span,
                    drawn,
                });
            });
            aliases(statement, &index.references, &mut |a, b| self.join(a, b));
            let request = marker_of(statement).and_then(|marker| index.markers.get(&marker));
            if let Some(&request) = request {
                self.held.push((number, request));
            }
            let mut inner_loop = enclosing_loop;
            match statement {
                HirStmt::Break { .. } | HirStmt::Continue { .. } => {
                    if let Some(inner) = enclosing_loop {
                        self.jumps.entry(inner).or_default().push(number);
                    }
                }
                HirStmt::For { .. } | HirStmt::While { .. } => inner_loop = Some(number),
                _ => {}
            }
            for (branch, block) in blocks(statement).into_iter().enumerate() {
                self.add(block, Some((number, branch)), inner_loop, index);
            }
            self.nodes[number].end = self.nodes.len();
        }
    }

    /// Why the code of `block` cannot run on the requested bars alone: a change in
    /// it to something that the script may also reach from outside. The variables
    /// that may hold what it changes, or hold it inside, are known by class. One
    /// of them is written outside of the block, and its type can hold what changes.
    fn shared_change(&self, block: usize, analyzer: &Analyzer<'_>) -> Option<Refusal> {
        let inside = block..self.nodes[block].end;
        let symbol = |symbol: SymbolId| &analyzer.symbols[symbol.0 as usize];
        let outside = |held: &SymbolId, ty: &Type| {
            let writes = self.writes.get(held).map_or(&[][..], Vec::as_slice);
            writes.iter().any(|write| !inside.contains(write))
                && analyzer.type_reaches(&symbol(*held).ty, ty)
        };
        let shared = |class: SymbolId, ty: &Type| {
            let mut members = self.members.get(&class).into_iter().flatten();
            class == self.class_of(UNKNOWN) || members.any(|held| outside(held, ty))
        };
        // The answer is the same for every change of one type in one class.
        let mut own = HashSet::new();
        // The changes are in the order of their statements.
        let first = (self.changes).partition_point(|change| change.node < inside.start);
        let mut changes = (self.changes[first..].iter())
            .take_while(|change| change.node < inside.end)
            .flat_map(|change| {
                let holders = change.holders.iter();
                holders.map(move |&holder| (change, self.class_of(holder)))
            });
        let (change, class) = changes.find(|(change, class)| {
            own.insert((*class, &change.ty)) && shared(*class, &change.ty)
        })?;
        // The variable of the script through which the block reaches it, or else
        // the only one that may hold it. A parameter has no name here.
        let named = |held: &SymbolId| {
            let declaration = symbol(*held);
            let hidden = declaration.synthetic || declaration.name.starts_with('%');
            (!hidden && outside(held, &change.ty)).then_some(declaration.name.as_str())
        };
        let mut variable = None;
        for node in &self.nodes[inside.clone()] {
            own_expressions(node.statement, &mut |expr| {
                visit_expr(expr, &mut |expr| {
                    if let HirExprKind::ReadVar { symbol, .. }
                    | HirExprKind::ReadVarDynamic { symbol, .. } = &expr.kind
                    {
                        if variable.is_none() && self.class_of(*symbol) == class {
                            variable = named(symbol);
                        }
                    }
                });
            });
        }
        let mut members = (self.members.get(&class).into_iter().flatten()).filter_map(named);
        let only = members.next().filter(|_| members.next().is_none());
        let ty = change.ty.describe();
        let what = match variable.or(only) {
            Some(name) => format!("the `{ty}` that the script holds in `{name}`"),
            None => format!("a value of the script of type `{ty}`"),
        };
        // A new collection that holds objects of the script is in the class of the
        // script's own, so a change to it may be no change of the script.
        let held_outside = |held: &SymbolId| *held == UNKNOWN || outside(held, &change.ty);
        let collects = holds_objects(&change.ty) && !change.holders.iter().any(held_outside);
        let does = if collects {
            format!(
                "changes a collection of the script's objects, and the compiler cannot tell a new one from {what}. A request can count or add up without one"
            )
        } else {
            format!("may change {what}, and a request can only change objects that it makes itself")
        };
        Some(Refusal {
            does,
            span: change.span,
            label: "changed here",
        })
    }

    /// The program of `block` is one too many ([`MAX_NODES`]).
    fn repeats_too_much(&self, block: usize) -> Refusal {
        let uses = "more code than one script may repeat for its requests";
        Refusal::new(uses, self.nodes[block].statement.span())
    }

    /// The text of the program of `block` does not fit any more.
    fn copies_too_much(&self, block: usize) -> Refusal {
        let uses = format!(
            "more text than the {} bytes that the compiler can make and copy for one script",
            crate::MAX_CONST_TEXT_PER_SCRIPT
        );
        Refusal::new(uses, self.nodes[block].statement.span())
    }

    fn is_loop(&self, node: usize) -> bool {
        matches!(
            self.nodes[node].statement,
            HirStmt::For { .. } | HirStmt::While { .. }
        )
    }

    fn contains(&self, outer: usize, node: usize) -> bool {
        (outer..self.nodes[outer].end).contains(&node)
    }
}

/// A change that the call's own statement makes after the block of the call.
struct LeftBehind {
    /// The variables that may hold what it changes.
    holders: Vec<SymbolId>,
    span: Span,
}

/// What [`Statements::add`] reads.
struct Index<'s> {
    markers: HashMap<SymbolId, usize>,
    references: References<'s>,
}

/// A change to a collection, an object or a drawing.
struct Change {
    /// The statement that makes it.
    node: usize,
    /// The variables that may hold what it changes. None for something new that
    /// no variable holds.
    holders: Vec<SymbolId>,
    /// The type of what it changes.
    ty: Type,
    span: Span,
    /// Whether only the drawing on the chart changes, and no value that code can
    /// read from its object.
    drawn: bool,
}

/// Stands for a variable that holds every object of the script whose origin the
/// compiler does not follow, such as the drawings in `line.all`.
const UNKNOWN: SymbolId = SymbolId(u32::MAX);

/// The variables of the script, and the object types that hold no collection
/// and no object.
struct References<'s> {
    symbols: &'s [Symbol],
    plain_objects: HashSet<&'s str>,
}

impl References<'_> {
    /// Whether variable `symbol` holds a collection or an object.
    fn holds(&self, symbol: SymbolId) -> bool {
        let declaration = self.symbols.get(symbol.0 as usize);
        declaration.is_some_and(|declaration| holds_reference(&declaration.ty))
    }

    /// Whether the elements or fields of a value of type `ty` may be
    /// collections or objects.
    fn holds_inside(&self, ty: &Type) -> bool {
        match ty {
            Type::Array(inner) | Type::Matrix(inner) => holds_reference(inner),
            Type::Map(_, value) => holds_reference(value),
            Type::Object(name) => !self.plain_objects.contains(name.as_str()),
            _ => false,
        }
    }
}

/// The marker that `statement` assigns first, if it is a block that may hold a
/// requested expression.
fn marker_of(statement: &HirStmt) -> Option<SymbolId> {
    let HirStmt::If { then_branch, .. } = statement else {
        return None;
    };
    let Some(HirStmt::Assign { symbol, .. }) = then_branch.first() else {
        return None;
    };
    Some(*symbol)
}

/// The collections and objects that the chart changes in some code of the script, in the
/// order of the code.
#[derive(Default)]
struct Made {
    changes: Vec<HirExpr>,
    /// How many of the changes come before each block of a requested expression, by the
    /// block's marker.
    blocks: HashMap<SymbolId, usize>,
}

impl Made {
    fn change(&mut self, changed: &HirExpr, drawn: bool) {
        if !drawn {
            self.changes.push(changed.clone());
        }
    }
}

/// The nested blocks of a statement.
pub(crate) fn blocks(statement: &HirStmt) -> [&[HirStmt]; 2] {
    match statement {
        HirStmt::If {
            then_branch,
            else_branch,
            ..
        } => [then_branch, else_branch],
        HirStmt::For { body, .. } | HirStmt::While { body, .. } => [body, &[]],
        _ => [&[], &[]],
    }
}

/// The expressions of a statement, without those of its nested blocks.
pub(crate) fn own_expressions(statement: &HirStmt, visit: &mut dyn FnMut(&HirExpr)) {
    match statement {
        HirStmt::Assign { value, .. }
        | HirStmt::Destructure { value, .. }
        | HirStmt::RuntimeError { message: value, .. }
        | HirStmt::Eval { expr: value, .. }
        | HirStmt::If { cond: value, .. }
        | HirStmt::While { cond: value, .. } => visit(value),
        HirStmt::SetField { obj, value, .. } => {
            visit(obj);
            visit(value);
        }
        HirStmt::Plot { value, colors, .. } => {
            visit(value);
            for (_, color) in colors {
                visit(color);
            }
        }
        HirStmt::Visual { colors, .. } | HirStmt::Fill { colors, .. } => {
            for (_, color) in colors {
                visit(color);
            }
        }
        HirStmt::Log { format, args, .. } => {
            visit(format);
            args.iter().for_each(visit);
        }
        HirStmt::Alert { message, freq, .. } => {
            visit(message);
            visit(freq);
        }
        HirStmt::AlertCondition {
            condition,
            title,
            message,
            ..
        } => {
            visit(condition);
            visit(title);
            visit(message);
        }
        HirStmt::Order { operands, .. } => operands.iter().for_each(visit),
        HirStmt::For {
            start, end, step, ..
        } => {
            visit(start);
            visit(end);
            visit(step);
        }
        HirStmt::Break { .. } | HirStmt::Continue { .. } => {}
    }
}

/// The variables and hidden slots that a statement writes, without its nested
/// blocks.
fn written(statement: &HirStmt, visit: &mut dyn FnMut(SymbolId)) {
    match statement {
        HirStmt::Assign { symbol, .. } => visit(*symbol),
        HirStmt::Destructure { targets, .. } => targets.iter().copied().for_each(&mut *visit),
        HirStmt::For {
            counter,
            end_slot,
            step_slot,
            ..
        } => {
            visit(*counter);
            visit(SymbolId(end_slot.0));
            visit(SymbolId(step_slot.0));
        }
        _ => {}
    }
    own_expressions(statement, &mut |expr| {
        visit_expr(expr, &mut |expr| match &expr.kind {
            HirExprKind::EvalSequence { bindings, .. } => {
                for (slot, _) in bindings {
                    visit(SymbolId(slot.0));
                }
            }
            HirExprKind::MaterializeHistory { slot, .. }
            | HirExprKind::MaterializeHistoryDynamic { slot, .. }
            | HirExprKind::TaCall { slot, .. }
            | HirExprKind::TaCallDynamic { slot, .. }
            | HirExprKind::TaPivotDynamic { slot, .. }
            | HirExprKind::SetFields {
                recv_slot: slot, ..
            }
            | HirExprKind::LineGetPrice {
                recv_slot: slot, ..
            }
            | HirExprKind::SetCell {
                recv_slot: slot, ..
            }
            | HirExprKind::ClearCells {
                recv_slot: slot, ..
            }
            | HirExprKind::MergeCells {
                recv_slot: slot, ..
            } => visit(SymbolId(slot.0)),
            _ => {}
        });
    });
}

/// A direct field read can be stable even when another name refers to
/// the object, provided that no statement writes a field through any alias.
pub(crate) fn writes_fields(sections: &[&[HirStmt]], values: &[&HirExpr]) -> bool {
    fn writes(statements: &[HirStmt]) -> bool {
        statements.iter().any(|statement| {
            let mut fields = false;
            changed(statement, &mut |obj, _| {
                fields |= matches!(obj.ty, Type::Object(_));
            });
            fields || blocks(statement).into_iter().any(writes)
        })
    }
    let mut fields = false;
    for value in values {
        changed_in(value, &mut |obj, _| {
            fields |= matches!(obj.ty, Type::Object(_));
        });
    }
    fields || sections.iter().copied().any(writes)
}

/// The collections, objects and drawings that a statement may change, without its
/// nested blocks, each with whether the change shows only in the drawing
/// ([`Change::drawn`]).
fn changed(statement: &HirStmt, visit: &mut dyn FnMut(&HirExpr, bool)) {
    if let HirStmt::SetField { obj, .. } = statement {
        visit(obj, false);
    }
    own_expressions(statement, &mut |expr| changed_in(expr, visit));
}

/// [`changed`], for an expression.
fn changed_in(expr: &HirExpr, visit: &mut dyn FnMut(&HirExpr, bool)) {
    visit_expr(expr, &mut |expr| changed_by(expr, visit));
}

/// [`changed_in`], without the operands of `expr`.
fn changed_by(expr: &HirExpr, visit: &mut dyn FnMut(&HirExpr, bool)) {
    match &expr.kind {
        HirExprKind::CallCollection { func, args } => {
            for arg in changed_arguments(*func, args) {
                visit(arg, false);
            }
        }
        HirExprKind::SetFieldExpr { obj, .. } | HirExprKind::SetFields { obj, .. } => {
            visit(obj, false);
        }
        HirExprKind::DeleteDrawing { id: obj, .. }
        | HirExprKind::SetCell { obj, .. }
        | HirExprKind::ClearCells { obj, .. }
        | HirExprKind::MergeCells { obj, .. } => visit(obj, true),
        _ => {}
    }
}

/// The arguments that a call may change: the receiver of a function that
/// changes one, any argument of the compiler's own scan, and none of a
/// function that only reads.
fn changed_arguments(func: CollectionFunc, args: &[HirExpr]) -> &[HirExpr] {
    if only_reads(func) {
        &[]
    } else if func == CollectionFunc::InternalDistanceScan {
        args
    } else {
        args.get(..1).unwrap_or(&[])
    }
}

/// Add to `found` the variables whose collection or object `expr` may give, or
/// hold inside what it gives. A plain value gives none, and so does a new
/// collection or object of plain values, such as a copy of one. A copy of a
/// collection of objects counts as the original, because it has the same
/// objects in it. What comes from anywhere else is [`UNKNOWN`].
fn held_reads(expr: &HirExpr, references: &References<'_>, found: &mut Vec<SymbolId>) {
    if !holds_reference(&expr.ty) {
        return;
    }
    match &expr.kind {
        HirExprKind::ReadVar { symbol, .. } | HirExprKind::ReadVarDynamic { symbol, .. } => {
            if references.holds(*symbol) {
                found.push(*symbol);
            }
        }
        HirExprKind::GetField { obj, .. } => held_reads(obj, references, found),
        HirExprKind::Ternary { then_e, else_e, .. } => {
            held_reads(then_e, references, found);
            held_reads(else_e, references, found);
        }
        HirExprKind::EvalSequence { result, .. } => held_reads(result, references, found),
        HirExprKind::LimitRequest { read, .. } => held_reads(read, references, found),
        // A new collection holds what its arguments give only when its elements
        // are collections or objects.
        HirExprKind::CallCollection { func, args } if makes_new(*func) => {
            if references.holds_inside(&expr.ty) {
                for arg in args {
                    held_reads(arg, references, found);
                }
            }
        }
        HirExprKind::NewObject { fields, .. } => {
            for field in fields {
                held_reads(field, references, found);
            }
        }
        HirExprKind::CopyObject { obj, .. } => {
            if references.holds_inside(&expr.ty) {
                held_reads(obj, references, found);
            }
        }
        HirExprKind::RegisterDrawing { inner, .. } => held_reads(inner, references, found),
        HirExprKind::ConstNa
        | HirExprKind::ReadSecurityLowerTf { .. }
        | HirExprKind::ReadLowerTfProgram { .. }
        | HirExprKind::ReadPivotLevels { .. }
        | HirExprKind::CallPivotPointLevels { .. }
        | HirExprKind::BuildFootprint { .. }
        | HirExprKind::BuildFootprintRequest { .. } => {}
        _ => {
            let before = found.len();
            reference_reads(expr, references, found);
            if found.len() == before {
                found.push(UNKNOWN);
            }
        }
    }
}

/// Join the variables that may hold the same collection or object after
/// `statement`: one that it sets to such a value with those whose collection or
/// object the value may give, and the receiver of a store with what it stores
/// there, an object or the elements of a collection of them.
fn aliases(
    statement: &HirStmt,
    references: &References<'_>,
    join: &mut dyn FnMut(SymbolId, SymbolId),
) {
    let mut together = |found: &[SymbolId]| {
        for pair in found.windows(2) {
            join(pair[0], pair[1]);
        }
    };
    let mut found = Vec::new();
    match statement {
        HirStmt::Assign { symbol, value, .. } if references.holds(*symbol) => {
            found.push(*symbol);
            held_reads(value, references, &mut found);
        }
        HirStmt::Destructure { targets, value, .. } => {
            let targets = targets.iter().copied();
            found.extend(targets.filter(|&target| references.holds(target)));
            if !found.is_empty() {
                held_reads(value, references, &mut found);
            }
        }
        HirStmt::SetField { obj, value, .. } if holds_reference(&value.ty) => {
            held_reads(value, references, &mut found);
            held_reads(obj, references, &mut found);
        }
        _ => {}
    }
    together(&found);
    own_expressions(statement, &mut |expr| {
        visit_expr(expr, &mut |expr| {
            let mut found = Vec::new();
            match &expr.kind {
                HirExprKind::EvalSequence { bindings, .. } => {
                    for (slot, value) in bindings {
                        let target = SymbolId(slot.0);
                        if references.holds(target) {
                            let mut bound = vec![target];
                            held_reads(value, references, &mut bound);
                            together(&bound);
                        }
                    }
                }
                HirExprKind::CallCollection { func, args } if !only_reads(*func) => {
                    if let Some((receiver, stored)) = args.split_first() {
                        for value in stored
                            .iter()
                            .filter(|value| stores_reference(&value.ty, references))
                        {
                            held_reads(value, references, &mut found);
                        }
                        if !found.is_empty() {
                            held_reads(receiver, references, &mut found);
                        }
                    }
                }
                HirExprKind::SetFieldExpr { obj, value, .. } if holds_reference(&value.ty) => {
                    held_reads(value, references, &mut found);
                    held_reads(obj, references, &mut found);
                }
                HirExprKind::SetFields { obj, writes, .. } => {
                    for (_, value) in writes
                        .iter()
                        .filter(|(_, value)| holds_reference(&value.ty))
                    {
                        held_reads(value, references, &mut found);
                    }
                    if !found.is_empty() {
                        held_reads(obj, references, &mut found);
                    }
                }
                _ => {}
            }
            together(&found);
        });
    });
}

/// Whether a collection function that is given a value of type `ty` to store
/// keeps a collection or an object: an object itself, or the elements of a
/// collection whose elements are objects. A collection never holds another.
fn stores_reference(ty: &Type, references: &References<'_>) -> bool {
    match ty {
        Type::Object(_) => true,
        Type::Array(_) | Type::Matrix(_) | Type::Map(..) => references.holds_inside(ty),
        _ => false,
    }
}

/// Add to `found` the variables that hold a collection or an object and that
/// `expr` reads.
fn reference_reads(expr: &HirExpr, references: &References<'_>, found: &mut Vec<SymbolId>) {
    visit_expr(expr, &mut |expr| {
        if let HirExprKind::ReadVar { symbol, .. } | HirExprKind::ReadVarDynamic { symbol, .. } =
            expr.kind
        {
            if references.holds(symbol) {
                found.push(symbol);
            }
        }
    });
}

/// Whether a value of type `ty` is, or holds, a collection or an object.
fn holds_reference(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Array(_) | Type::Matrix(_) | Type::Map(..) | Type::Object(_)
    )
}

/// Whether a value of type `ty` is a collection of objects.
fn holds_objects(ty: &Type) -> bool {
    matches!(ty, Type::Array(item) | Type::Matrix(item) | Type::Map(_, item) if holds_reference(item))
}

/// Whether a collection function returns a new collection, which holds only
/// what its elements hold.
fn makes_new(func: CollectionFunc) -> bool {
    use CollectionFunc as F;
    matches!(
        func,
        F::ArrayNewFloat
            | F::ArrayNewInt
            | F::ArrayNewBool
            | F::ArrayNewString
            | F::ArrayNewColor
            | F::ArrayNewObject
            | F::ArrayFrom
            | F::ArrayFromTyped(_)
            | F::StrSplit
            | F::ArrayCopy
            | F::ArrayAbs
            | F::ArrayAbsInt
            | F::ArrayStandardize
            | F::ArraySortIndices
            | F::MapNew
            | F::MapKeys
            | F::MapValues
            | F::MapCopy
            | F::MatrixNew
            | F::MatrixCopy
            | F::MatrixTranspose
            | F::MatrixSubmatrix
            | F::MatrixSum
            | F::MatrixDiff
            | F::MatrixMult
            | F::MatrixMultVectorInt
            | F::MatrixMultVectorFloat
            | F::MatrixInv
            | F::MatrixPow
            | F::MatrixKron
            | F::MatrixRow
            | F::MatrixCol
            | F::MatrixEigenvalues
            | F::MatrixEigenvectors
            | F::MatrixPinv
    )
}

/// Whether a collection function leaves its arguments as they are. Any other
/// changes its receiver, except the compiler's own scan, which may change any
/// argument ([`changed_arguments`]).
pub(super) fn only_reads(func: CollectionFunc) -> bool {
    use CollectionFunc as F;
    makes_new(func)
        || matches!(
            func,
            F::ArrayGet
                | F::ArraySize
                | F::ArrayIndexOf
                | F::ArrayLastIndexOf
                | F::ArrayIncludes
                | F::ArrayFirst
                | F::ArrayLast
                | F::ArrayJoin
                | F::ArraySum
                | F::ArrayAvg
                | F::ArrayMin
                | F::ArrayMax
                | F::ArrayMedian
                | F::ArrayRange
                | F::ArrayMode
                | F::IntAggregate(_)
                | F::ArrayVariance
                | F::ArrayStdev
                | F::ArrayCovariance
                | F::ArrayEvery
                | F::ArraySome
                | F::ArrayPercentRank
                | F::ArrayPercentileNearestRank
                | F::ArrayPercentileLinearInterpolation
                | F::ArrayBinarySearch
                | F::ArrayBinarySearchLeftmost
                | F::ArrayBinarySearchRightmost
                | F::MapGet
                | F::MapContains
                | F::MapSize
                | F::MatrixGet
                | F::MatrixRows
                | F::MatrixColumns
                | F::MatrixElementsCount
                | F::MatrixAvg
                | F::MatrixMin
                | F::MatrixMax
                | F::ArraySlice
                | F::ArrayView
                | F::MatrixDet
                | F::MatrixTrace
                | F::MatrixMedian
                | F::MatrixMode
                | F::MatrixIsSquare
                | F::MatrixIsIdentity
                | F::MatrixIsDiagonal
                | F::MatrixIsSymmetric
                | F::MatrixIsAntisymmetric
                | F::MatrixIsTriangular
                | F::MatrixIsStochastic
                | F::MatrixIsBinary
                | F::MatrixIsZero
                | F::MatrixIsAntidiagonal
                | F::MatrixRank
                | F::InternalDistanceScanEligible
        )
}

// ---------------------------------------------------------------------------
// The code a program needs
// ---------------------------------------------------------------------------

/// The statements before a held expression that it depends on.
struct Slice<'s, 'a> {
    analyzer: &'s Analyzer<'s>,
    statements: &'s Statements<'a>,
    /// The block that holds the expression.
    block: usize,
    /// The statements around it, innermost first, each with the block and the
    /// nested statement that lead to it.
    around: HashMap<Option<usize>, (usize, usize)>,
    /// The outermost of them that a chart runs only once, if there is one.
    once: Option<usize>,
    /// The loops around the call.
    loops: Vec<usize>,
    kept: HashSet<usize>,
    /// The `if` statements around the call whose conditions are evaluated.
    conditions: HashSet<usize>,
    needed: HashSet<SymbolId>,
    /// For each needed variable, the one that led to it.
    through: HashMap<SymbolId, SymbolId>,
    /// The variable that is being followed.
    following: Option<SymbolId>,
    /// The classes of variables whose changes are kept.
    classes: HashSet<SymbolId>,
    /// The needed variables whose writes are still to be followed.
    queue: Vec<SymbolId>,
}

impl<'s, 'a> Slice<'s, 'a> {
    fn new(analyzer: &'s Analyzer<'s>, statements: &'s Statements<'a>, block: usize) -> Self {
        let mut around = HashMap::new();
        let mut once = None;
        let mut inner = block;
        loop {
            let Some((outer, branch)) = statements.nodes[inner].parent else {
                around.insert(None, (0, inner));
                break;
            };
            around.insert(Some(outer), (branch, inner));
            if analyzer.runs_once(statements.nodes[outer].statement) {
                once = Some(outer);
            }
            inner = outer;
        }
        let outer = around.keys().flatten().copied();
        let outer = outer.filter(|&outer| statements.is_loop(outer));
        let loops = outer.collect();
        Self {
            analyzer,
            statements,
            block,
            around,
            once,
            loops,
            kept: HashSet::new(),
            conditions: HashSet::new(),
            needed: HashSet::new(),
            through: HashMap::new(),
            following: None,
            classes: HashSet::new(),
            queue: Vec::new(),
        }
    }

    /// Whether `node` is in a block that the program runs from the start: the
    /// block of the call or one around it, before the call.
    fn runs_before(&self, node: usize) -> bool {
        let parent = self.statements.nodes[node].parent;
        let around = self.around.get(&parent.map(|(outer, _)| outer));
        around.is_some_and(|&(branch, inner)| {
            node < inner && parent.is_none_or(|(_, own)| own == branch)
        })
    }

    /// Keep `node`, with the statements around it up to a block that the
    /// program runs from the start. Of an `if` around the call that is its
    /// condition. Returns whether it is before the call.
    fn keep(&mut self, node: usize) -> bool {
        if self.around.contains_key(&Some(node)) && !self.statements.is_loop(node) {
            if self.conditions.insert(node) {
                self.read(self.statements.nodes[node].statement);
            }
            return true;
        }
        let mut path = vec![node];
        while !self.runs_before(path[path.len() - 1]) {
            let Some((outer, _)) = self.statements.nodes[path[path.len() - 1]].parent else {
                return false;
            };
            path.push(outer);
        }
        for node in path {
            if !self.kept.insert(node) {
                continue;
            }
            self.read(self.statements.nodes[node].statement);
            // What ends a loop, or a pass of it, decides what the rest of it does.
            let statements = self.statements;
            for &jump in statements.jumps.get(&node).into_iter().flatten() {
                self.keep(jump);
            }
        }
        true
    }

    /// Note what `statement` reads, without its nested blocks.
    fn read(&mut self, statement: &HirStmt) {
        own_expressions(statement, &mut |expr| {
            visit_expr(expr, &mut |expr| {
                if let HirExprKind::ReadVar { symbol, .. }
                | HirExprKind::ReadVarDynamic { symbol, .. } = expr.kind
                {
                    if self.needed.insert(symbol) {
                        self.queue.push(symbol);
                        if let Some(following) = self.following {
                            self.through.insert(symbol, following);
                        }
                    }
                }
            });
        });
    }

    /// Keep everything before the call that the expression depends on.
    fn follow(&mut self) -> Result<(), Refusal> {
        let statements = self.statements;
        let inside = self.block + 1..statements.nodes[self.block].end;
        for node in inside.clone() {
            self.read(statements.nodes[node].statement);
        }
        while let Some(symbol) = self.queue.pop() {
            self.following = Some(symbol);
            let declaration = &self.analyzer.symbols[symbol.0 as usize];
            let writes = statements
                .writes
                .get(&symbol)
                .map_or(&[][..], Vec::as_slice);
            self.check_loops(symbol, writes)?;
            self.check_once(symbol, writes)?;
            let mut before = false;
            for &write in writes {
                before |= !inside.contains(&write) && self.keep(write);
            }
            if before {
                self.share(symbol, &declaration.ty)?;
            } else if !writes.iter().any(|write| inside.contains(write)) {
                let uses = "a value that the statement around the call works out";
                return Err(Refusal::new(uses, declaration.decl_span));
            }
        }
        Ok(())
    }

    /// Refuse a variable that differs between the passes of a loop around the
    /// call: the program runs outside of the loop, once for each requested bar.
    fn check_loops(&self, symbol: SymbolId, writes: &[usize]) -> Result<(), Refusal> {
        let declaration = &self.analyzer.symbols[symbol.0 as usize];
        for &outer in &self.loops {
            let own = writes.contains(&outer);
            let within = |&&write: &&usize| {
                self.statements.contains(outer, write)
                    && !self.statements.contains(self.block, write)
            };
            let count = writes.iter().filter(within).count();
            let carried = count < writes.len() || declaration.persistent;
            if own || (count > 0 && carried) || (count > 1 && !declaration.synthetic) {
                return Err(self.changing(symbol, IN_A_LOOP));
            }
        }
        Ok(())
    }

    /// [`Analyzer::changing`], for a variable that was followed.
    fn changing(&self, symbol: SymbolId, how: &str) -> Refusal {
        self.analyzer.changing(symbol, &self.through, how)
    }

    /// Refuse a variable that code around the call changes once and that keeps its
    /// value: the program would change it on every requested bar.
    fn check_once(&self, symbol: SymbolId, writes: &[usize]) -> Result<(), Refusal> {
        let declaration = &self.analyzer.symbols[symbol.0 as usize];
        let nodes = &self.statements.nodes;
        let changes = |&&write: &&usize| {
            let init = matches!(nodes[write].statement, HirStmt::Assign { init: true, .. });
            !init && self.runs_only_once(write)
        };
        if declaration.persistent && writes.iter().any(|write| changes(&write)) {
            return Err(self.changing(symbol, ONCE));
        }
        Ok(())
    }

    /// Whether `node` is code before the call that a chart runs once and the program
    /// would run on every requested bar.
    fn runs_only_once(&self, node: usize) -> bool {
        let contains = |outer: usize| self.statements.contains(outer, node);
        node < self.block && self.once.is_some_and(contains)
    }

    /// Keep every change before the call to the collection or object that
    /// `symbol`, of type `ty`, may hold, through any variable that may hold it.
    fn share(&mut self, symbol: SymbolId, ty: &Type) -> Result<(), Refusal> {
        let statements = self.statements;
        let class = statements.class_of(symbol);
        if self.classes.insert(class) {
            self.check_left_behind(class, ty)?;
            let changes = statements.rooted.get(&class).map_or(&[][..], Vec::as_slice);
            self.keep_changes(changes, ty)?;
        }
        Ok(())
    }

    fn keep_changes(&mut self, changes: &[usize], ty: &Type) -> Result<(), Refusal> {
        let statements = self.statements;
        for &change in changes {
            if statements.contains(self.block, change) {
                continue;
            }
            let mut loops = self.loops.iter();
            let why = if loops.any(|&outer| statements.contains(outer, change)) {
                "may change in the loop around the call"
            } else if self.runs_only_once(change) {
                ONCE
            } else {
                self.keep(change);
                continue;
            };
            let span = statements.nodes[change].statement.span();
            let uses = format!("{} that {why}", typed("a value", ty));
            return Err(Refusal::new(uses, span));
        }
        Ok(())
    }

    /// Refuse a collection or an object of `class` that the call's own statement
    /// changes to the left of the call. The chart makes that change after the
    /// block of the call, so no statement before the call has it.
    fn check_left_behind(&self, class: SymbolId, ty: &Type) -> Result<(), Refusal> {
        let statements = self.statements;
        let value = typed("a value", ty);
        let Some(left_behind) = &statements.left_behind[&self.block] else {
            if !holds_reference(ty) {
                return Ok(());
            }
            let uses = format!("{value}, and the compiler does not follow so many changes to the left of a call. Make them in a statement before this one");
            let span = statements.nodes[self.block].statement.span();
            return Err(Refusal::new(uses, span));
        };
        let of_class = |holder: &SymbolId| statements.class_of(*holder) == class;
        let mut left_behind = left_behind.iter();
        let change = left_behind.find(|change| change.holders.iter().any(of_class));
        change.map_or(Ok(()), |change| {
            Err(Refusal {
                does: format!("uses {value} that its own statement changes before the call. Make that change in a statement before this one"),
                span: change.span,
                label: "changed here",
            })
        })
    }

    /// The kept statements, then those of the expression.
    fn code(&self, room: &mut usize) -> Result<Vec<HirStmt>, Refusal> {
        let statements = self.statements;
        let mut first: Vec<usize> = self.kept.iter().copied().collect();
        first.retain(|&node| self.runs_before(node));
        first.extend(&self.conditions);
        first.sort_unstable();
        let inside = self.block + 1..statements.nodes[self.block].end;
        let all = self.kept.iter().chain(&self.conditions).copied();
        let all = all.chain(inside);
        let mut text_fits = true;
        for node in all {
            own_expressions(statements.nodes[node].statement, &mut |expr| {
                visit_expr(expr, &mut |expr| {
                    *room = room.saturating_sub(1);
                    if let HirExprKind::ConstString(text) = &expr.kind {
                        text_fits &= self.analyzer.make_const_text(text.as_str().len());
                    }
                });
            });
        }
        if *room == 0 {
            return Err(statements.repeats_too_much(self.block));
        }
        if !text_fits {
            return Err(statements.copies_too_much(self.block));
        }
        let mut body = Vec::with_capacity(first.len());
        for node in first {
            body.push(self.copy(node)?);
        }
        let [block, _] = blocks(statements.nodes[self.block].statement);
        body.extend(block.iter().skip(1).cloned());
        Ok(body)
    }

    /// A copy of a kept statement with the kept statements of its blocks.
    fn copy(&self, node: usize) -> Result<HirStmt, Refusal> {
        let nodes = &self.statements.nodes;
        if let (true, HirStmt::If { cond, .. }) =
            (self.conditions.contains(&node), nodes[node].statement)
        {
            return Ok(HirStmt::Eval {
                expr: cond.clone(),
                span: cond.span,
            });
        }
        let nested = |branch: usize| {
            let mut block = Vec::new();
            let mut inner = node + 1;
            while inner < nodes[node].end {
                if self.kept.contains(&inner) && nodes[inner].parent == Some((node, branch)) {
                    block.push(self.copy(inner)?);
                }
                inner = nodes[inner].end;
            }
            Ok(block)
        };
        Ok(match nodes[node].statement {
            HirStmt::If { cond, span, .. } => HirStmt::If {
                cond: cond.clone(),
                then_branch: nested(0)?,
                else_branch: nested(1)?,
                span: *span,
            },
            HirStmt::While { cond, span, .. } => HirStmt::While {
                cond: cond.clone(),
                body: nested(0)?,
                span: *span,
            },
            HirStmt::For {
                counter,
                start,
                end,
                step,
                end_slot,
                step_slot,
                is_int,
                implicit_step,
                span,
                body: _,
            } => HirStmt::For {
                counter: *counter,
                start: start.clone(),
                end: end.clone(),
                step: step.clone(),
                end_slot: *end_slot,
                step_slot: *step_slot,
                is_int: *is_int,
                implicit_step: *implicit_step,
                body: nested(0)?,
                span: *span,
            },
            simple => simple.clone(),
        })
    }
}

fn holds_object(ty: &Type) -> bool {
    match ty {
        Type::Object(_) => true,
        Type::Array(inner) | Type::Matrix(inner) | Type::Map(_, inner) => holds_object(inner),
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// What a program may not use
// ---------------------------------------------------------------------------

fn statement_effect(statement: &HirStmt) -> Option<String> {
    let name = match statement {
        HirStmt::Plot { .. } => "a plot",
        HirStmt::Visual { .. } => "a background or bar color",
        HirStmt::Fill { .. } => "`fill`",
        HirStmt::Log { level, .. } => return Some(format!("`log.{}`", level.member())),
        HirStmt::Alert { .. } => "`alert`",
        HirStmt::AlertCondition { .. } => "`alertcondition`",
        HirStmt::Order { kind, .. } => return Some(format!("`strategy.{}`", kind.member())),
        _ => return None,
    };
    Some(name.to_owned())
}

fn expression_effect(expr: &HirExpr) -> Option<String> {
    let name = match &expr.kind {
        HirExprKind::ReadDynamicSecurity { .. }
        | HirExprKind::ReadDynamicRequest { .. }
        | HirExprKind::ReadSecurity { .. }
        | HirExprKind::ReadSecurityExpr { .. }
        | HirExprKind::ReadRequestProgram { .. }
        | HirExprKind::ReadRequest { .. }
        | HirExprKind::ReadSecurityLowerTf { .. }
        | HirExprKind::ReadLowerTfProgram { .. }
        | HirExprKind::LimitRequest { .. }
        | HirExprKind::BuildFootprint { .. }
        | HirExprKind::BuildFootprintRequest { .. } => "another request",
        HirExprKind::FootprintRowByPrice { .. } => "a footprint",
        HirExprKind::ReadPivotLevels { .. } => "`ta.pivot_point_levels`",
        HirExprKind::RegisterDrawing { kind, .. }
        | HirExprKind::DeleteDrawing { kind, .. }
        | HirExprKind::ReadDrawingsAll { kind } => {
            return Some(format!("a `{}` drawing", kind.namespace()));
        }
        HirExprKind::SetCell { .. }
        | HirExprKind::ClearCells { .. }
        | HirExprKind::MergeCells { .. } => "a `table` drawing",
        HirExprKind::LineGetPrice { .. } => "a `line` drawing",
        HirExprKind::CallPure {
            func: PureFunc::MathRandom,
            ..
        } => "`math.random`",
        HirExprKind::CallPure {
            func: PureFunc::TimeClose,
            ..
        } => return Some(bar_end("time_close")),
        HirExprKind::ReadBuiltin { series, .. }
        | HirExprKind::ReadBuiltinDynamic { series, .. }
            if series.needs_bar_end() && *series != pinewasm_hir::BuiltinSeries::TimeClose =>
        {
            return Some(bar_end(series.name()));
        }
        HirExprKind::ReadBuiltin { series, .. }
        | HirExprKind::ReadBuiltinDynamic { series, .. }
            if series.marks_session_bar() =>
        {
            return Some(format!(
                "`{}`, and PineWASM does not follow the sessions of the requested bars. `timeframe.change(\"1D\")` marks each new day after the first",
                series.name()
            ));
        }
        HirExprKind::CallPure { func, .. } if func.is_strategy() => {
            return Some(format!("`{}`", func.name()));
        }
        HirExprKind::ReadBuiltin { series, .. }
        | HirExprKind::ReadBuiltinDynamic { series, .. }
            if series.is_strategy() || series.chart_bars_only() =>
        {
            return Some(format!("`{}`", series.name()));
        }
        _ => return None,
    };
    Some(name.to_owned())
}

/// What `expr` takes from the time of its bar, which the host does not supply for the
/// bars of `request.security_lower_tf`.
fn bar_time(expr: &HirExpr) -> Option<String> {
    let name = match &expr.kind {
        HirExprKind::ReadBuiltin { series, .. }
        | HirExprKind::ReadBuiltinDynamic { series, .. }
            if series.needs_bar_time() =>
        {
            format!("`{}`", series.name())
        }
        // `timeframe.change(timeframe)` compares two of these, and `ta.vwap` without an
        // anchor starts again where the day changes.
        HirExprKind::CallPure {
            func: PureFunc::TimeOpen,
            ..
        } => "`time(...)`, `timeframe.change(...)` or a `ta.vwap` without an anchor".into(),
        HirExprKind::CallPure { func, .. } if func.needs_bar_time() => {
            format!("`{}(...)`", func.name())
        }
        HirExprKind::ReadTimeTf { .. } => "`time(...)`".into(),
        _ => return None,
    };
    Some(format!(
        "{name}, and the lower-timeframe bars that the app supplies have no time"
    ))
}

/// What to say of `name`, which depends on when a requested bar ends.
fn bar_end(name: &str) -> String {
    let instead = match name {
        "time_close" => {
            "For an intraday timeframe, `time_close(timeframe)` on the chart tells it"
        }
        "time_tradingday" => {
            "On the chart, `time_tradingday` is the trading day of the chart's bar"
        }
        _ => {
            "The bar before the one in progress is over: request `close[1]` with `lookahead = barmerge.lookahead_on`"
        }
    };
    format!("`{name}`, and PineWASM does not settle when a requested bar closes. {instead}")
}

// ---------------------------------------------------------------------------
// Own numbers
// ---------------------------------------------------------------------------

/// New numbers, handed out in the order of first use.
#[derive(Default)]
struct Numbers {
    order: Vec<u32>,
    new: HashMap<u32, u32>,
}

impl Numbers {
    fn number(&mut self, old: u32) -> u32 {
        *self.new.entry(old).or_insert_with(|| {
            self.order.push(old);
            self.order.len() as u32 - 1
        })
    }
}

/// The variables, indicator states and inputs of a program, numbered anew.
#[derive(Default)]
struct Renumbered {
    symbols: Numbers,
    states: Numbers,
    inputs: Numbers,
    /// Whether an expression builds or reads an object.
    objects: bool,
}

impl Renumbered {
    fn symbol(&mut self, symbol: &mut SymbolId) {
        symbol.0 = self.symbols.number(symbol.0);
    }

    fn slot(&mut self, slot: &mut SeriesSlot) {
        slot.0 = self.symbols.number(slot.0);
    }

    /// Where an input-driven length is in the program, if the program has it.
    fn target(&self, target: TaInputTarget) -> Option<TaInputTarget> {
        Some(match target {
            TaInputTarget::Sma { slot } => TaInputTarget::Sma {
                slot: *self.symbols.new.get(&slot)?,
            },
            TaInputTarget::Change { slot } => TaInputTarget::Change {
                slot: *self.symbols.new.get(&slot)?,
            },
            TaInputTarget::State { state, param } => TaInputTarget::State {
                state: *self.states.new.get(&state)?,
                param,
            },
        })
    }

    /// Note the states and hidden slots of an indicator call. A `ta.roc` that
    /// some bars can skip keeps its source in the slot of a history read.
    fn note(&mut self, expr: &HirExpr) {
        match &expr.kind {
            HirExprKind::CallTaState { state, .. } => {
                self.states.number(*state);
            }
            HirExprKind::TaCall { slot, .. }
            | HirExprKind::TaCallDynamic { slot, .. }
            | HirExprKind::TaPivotDynamic { slot, .. }
            | HirExprKind::MaterializeHistory { slot, .. } => {
                self.symbols.number(slot.0);
            }
            _ => {}
        }
    }

    fn statements(&mut self, body: &mut [HirStmt]) {
        for statement in body {
            match statement {
                HirStmt::Assign { symbol, value, .. } => {
                    self.symbol(symbol);
                    self.expression(value);
                }
                HirStmt::Destructure { targets, value, .. } => {
                    for target in targets.iter_mut() {
                        self.symbol(target);
                    }
                    self.expression(value);
                }
                HirStmt::SetField { obj, value, .. } => {
                    self.expression(obj);
                    self.expression(value);
                }
                HirStmt::RuntimeError { message: value, .. }
                | HirStmt::Eval { expr: value, .. }
                | HirStmt::Plot { value, .. } => self.expression(value),
                HirStmt::If {
                    cond,
                    then_branch,
                    else_branch,
                    ..
                } => {
                    self.expression(cond);
                    self.statements(then_branch);
                    self.statements(else_branch);
                }
                HirStmt::For {
                    counter,
                    start,
                    end,
                    step,
                    end_slot,
                    step_slot,
                    body,
                    ..
                } => {
                    self.symbol(counter);
                    self.slot(end_slot);
                    self.slot(step_slot);
                    self.expression(start);
                    self.expression(end);
                    self.expression(step);
                    self.statements(body);
                }
                HirStmt::While { cond, body, .. } => {
                    self.expression(cond);
                    self.statements(body);
                }
                // `check_request_statement` refused the others.
                HirStmt::Break { .. }
                | HirStmt::Continue { .. }
                | HirStmt::Visual { .. }
                | HirStmt::Fill { .. }
                | HirStmt::Log { .. }
                | HirStmt::Alert { .. }
                | HirStmt::AlertCondition { .. }
                | HirStmt::Order { .. } => {}
            }
        }
    }

    fn expression(&mut self, expr: &mut HirExpr) {
        match &mut expr.kind {
            HirExprKind::ReadVar { symbol, .. } | HirExprKind::ReadVarDynamic { symbol, .. } => {
                self.symbol(symbol);
            }
            HirExprKind::ReadInput { input } => *input = self.inputs.number(*input),
            HirExprKind::CallTaState { state, .. } => *state = self.states.number(*state),
            HirExprKind::EvalSequence { bindings, .. } => {
                for (slot, _) in bindings.iter_mut() {
                    self.slot(slot);
                }
            }
            HirExprKind::MaterializeHistory { slot, .. }
            | HirExprKind::MaterializeHistoryDynamic { slot, .. }
            | HirExprKind::TaCall { slot, .. }
            | HirExprKind::TaCallDynamic { slot, .. }
            | HirExprKind::TaPivotDynamic { slot, .. }
            | HirExprKind::SetFields {
                recv_slot: slot, ..
            } => self.slot(slot),
            HirExprKind::NewObject { .. }
            | HirExprKind::CopyObject { .. }
            | HirExprKind::GetField { .. }
            | HirExprKind::SetFieldExpr { .. } => self.objects = true,
            HirExprKind::ConstInt(_)
            | HirExprKind::ConstFloat(_)
            | HirExprKind::ConstBool(_)
            | HirExprKind::ConstString(_)
            | HirExprKind::ConstColor { .. }
            | HirExprKind::ConstNa
            | HirExprKind::ReadBuiltin { .. }
            | HirExprKind::ReadBuiltinDynamic { .. }
            | HirExprKind::ReadTimeTf { .. }
            | HirExprKind::Unary { .. }
            | HirExprKind::Binary { .. }
            | HirExprKind::Ternary { .. }
            | HirExprKind::IntToFloat(_)
            | HirExprKind::CallPure { .. }
            | HirExprKind::CallCollection { .. }
            | HirExprKind::CallPivotPointLevels { .. }
            | HirExprKind::Tuple { .. }
            // `check_request_statement` refused the others.
            | HirExprKind::ReadDynamicSecurity { .. } | HirExprKind::ReadSecurity { .. }
            | HirExprKind::ReadDynamicRequest { .. }
            | HirExprKind::ReadSecurityExpr { .. }
            | HirExprKind::ReadRequestProgram { .. }
            | HirExprKind::ReadRequest { .. }
            | HirExprKind::BuildFootprint { .. }
            | HirExprKind::BuildFootprintRequest { .. }
            | HirExprKind::ReadSecurityLowerTf { .. }
            | HirExprKind::ReadLowerTfProgram { .. }
            | HirExprKind::LimitRequest { .. }
            | HirExprKind::ReadPivotLevels { .. }
            | HirExprKind::FootprintRowByPrice { .. }
            | HirExprKind::RegisterDrawing { .. }
            | HirExprKind::DeleteDrawing { .. }
            | HirExprKind::LineGetPrice { .. }
            | HirExprKind::ReadDrawingsAll { .. }
            | HirExprKind::SetCell { .. }
            | HirExprKind::ClearCells { .. }
            | HirExprKind::MergeCells { .. } => {}
        }
        expr_children_mut(expr, &mut |child| self.expression(child));
    }
}

// ---------------------------------------------------------------------------
// The script without the held expressions
// ---------------------------------------------------------------------------

/// Remove the blocks that start with a marker, and give each read the number
/// of its program.
fn cut_blocks(
    body: &mut Vec<HirStmt>,
    markers: &HashSet<SymbolId>,
    numbers: &HashMap<u32, u32>,
    complete: bool,
) {
    body.retain(|statement| !marker_of(statement).is_some_and(|marker| markers.contains(&marker)));
    for statement in body {
        own_expressions_mut(statement, &mut |expr| {
            renumber_reads(expr, numbers, complete);
        });
        match statement {
            HirStmt::If {
                then_branch,
                else_branch,
                ..
            } => {
                cut_blocks(then_branch, markers, numbers, complete);
                cut_blocks(else_branch, markers, numbers, complete);
            }
            HirStmt::For { body, .. } | HirStmt::While { body, .. } => {
                cut_blocks(body, markers, numbers, complete);
            }
            _ => {}
        }
    }
}

fn renumber_reads(expr: &mut HirExpr, numbers: &HashMap<u32, u32>, complete: bool) {
    if let HirExprKind::ReadRequestProgram { program, .. }
    | HirExprKind::ReadLowerTfProgram { program, .. } = &mut expr.kind
    {
        // A read without a program must not name another one: no program has
        // this number, so the validator refuses it. Only a failed script has one.
        let () = debug_assert!(
            !complete || numbers.contains_key(program),
            "a read of request {program} without its program"
        );
        *program = numbers.get(program).copied().unwrap_or(u32::MAX);
    }
    expr_children_mut(expr, &mut |child| renumber_reads(child, numbers, complete));
}

/// [`own_expressions`], to change them.
fn own_expressions_mut(statement: &mut HirStmt, visit: &mut dyn FnMut(&mut HirExpr)) {
    match statement {
        HirStmt::Assign { value, .. }
        | HirStmt::Destructure { value, .. }
        | HirStmt::RuntimeError { message: value, .. }
        | HirStmt::Eval { expr: value, .. }
        | HirStmt::If { cond: value, .. }
        | HirStmt::While { cond: value, .. } => visit(value),
        HirStmt::SetField { obj, value, .. } => {
            visit(obj);
            visit(value);
        }
        HirStmt::Plot { value, colors, .. } => {
            visit(value);
            for (_, color) in colors {
                visit(color);
            }
        }
        HirStmt::Visual { colors, .. } | HirStmt::Fill { colors, .. } => {
            for (_, color) in colors {
                visit(color);
            }
        }
        HirStmt::Log { format, args, .. } => {
            visit(format);
            args.iter_mut().for_each(visit);
        }
        HirStmt::Alert { message, freq, .. } => {
            visit(message);
            visit(freq);
        }
        HirStmt::AlertCondition {
            condition,
            title,
            message,
            ..
        } => {
            visit(condition);
            visit(title);
            visit(message);
        }
        HirStmt::Order { operands, .. } => operands.iter_mut().for_each(visit),
        HirStmt::For {
            start, end, step, ..
        } => {
            visit(start);
            visit(end);
            visit(step);
        }
        HirStmt::Break { .. } | HirStmt::Continue { .. } => {}
    }
}
