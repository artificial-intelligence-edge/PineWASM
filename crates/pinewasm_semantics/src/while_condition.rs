//! Where the statements that a `while` condition or `for` end bound needs run.
//!
//! A condition that calls a user function hoists statements: the stores of the
//! arguments and the function's inlined body. They are part of the test, so
//! they run inside the loop, before every test. The exception is a statement
//! that nothing in the loop can affect: every test would get the same result
//! from it, so it runs once, ahead of the loop.
//!
//! A stateful construct (a `ta.*` call, history of an expression,
//! `timeframe.change`) must be such an exception, because its per-call-site
//! state may advance only once per bar. Otherwise it is `E0222`.
//!
//! A `while` condition left with no statement inside the loop keeps the plain form. A
//! `ta.*` call that is part of such a condition, because the condition hoists
//! nothing or a test may skip the call, still runs at every test.
//! A counted loop never duplicates a stateful call to choose its direction.
use crate::temporal_fixedness::{
    expr_children, expr_children_mut, loop_written_symbols, statement_exprs_mut, visit_expr,
};
use crate::*;

/// Why an engine call cannot run again within a bar.
const STATE_ADVANCES: &str = "per-call-site state assumes once-per-bar execution";
/// What to do about such a call, said at the end of the `for`.
pub(crate) const STORE_AHEAD: &str =
    "store the value in a variable ahead of this loop, and use the variable here";
/// What that value does not do.
pub(crate) const DOES_NOT_FOLLOW: &str = "the stored value does not follow what the loop changes";

#[derive(Clone, Copy)]
pub(crate) enum LoopTest<'a> {
    While,
    ForEnd {
        span: Span,
        before_step: &'a [HirStmt],
        step: &'a HirExpr,
    },
}

/// The statements a loop test hoisted, by where they run.
#[derive(Default)]
pub(crate) struct ConditionStatements {
    /// Once, ahead of the loop.
    pub(crate) ahead: Vec<HirStmt>,
    /// Inside the loop, before every test.
    pub(crate) every_test: Vec<HirStmt>,
}

impl Analyzer<'_> {
    /// Place the statements that the condition `cond` hoisted, for the loop
    /// around `body`. `cond` is tested after them.
    pub(crate) fn place_condition_statements(
        &mut self,
        test: LoopTest<'_>,
        hoisted: Vec<HirStmt>,
        cond: &mut HirExpr,
        body: &[HirStmt],
    ) -> ConditionStatements {
        // In `gap = ta.ema(close, 3) - x` only `x` may change, so a stateful
        // construct is placed apart from the expression that uses it.
        let saved = std::mem::take(&mut self.pending_stmts);
        for statement in hoisted {
            self.capture_stateful_in(statement);
        }
        self.capture_stateful(cond);
        let mut hoisted = std::mem::replace(&mut self.pending_stmts, saved);
        let settled = if hoisted.is_empty() {
            Vec::new()
        } else {
            let mut changing = loop_written_symbols(body);
            let fields_fixed = match test {
                LoopTest::While => false,
                LoopTest::ForEnd {
                    before_step, step, ..
                } => {
                    // The step runs after the first end check and before all
                    // later ones. Include its writes in the same proof.
                    changing.extend(loop_written_symbols(before_step));
                    !request_program::writes_fields(&[&hoisted, before_step, body], &[cond, step])
                }
            };
            self.settled_statements(&mut hoisted, changing, fields_fixed)
        };
        let mut ahead = Vec::new();
        let mut every_test = Vec::new();
        for (statement, settled) in hoisted.into_iter().zip(settled) {
            if settled {
                ahead.push(statement);
            } else {
                every_test.push(statement);
            }
        }
        // Even when it needs no statements, MIR uses an ordinary counted
        // loop's end twice, for the direction and for the stopping test.
        if matches!(test, LoopTest::ForEnd { .. }) || !every_test.is_empty() {
            for span in self.stateful_spans(&mut every_test, cond) {
                self.reject_stateful_test(test, span);
            }
        }
        ConditionStatements { ahead, every_test }
    }

    /// Report a stateful construct that every test would run again. A
    /// condition inside the function that this one calls may have reported it
    /// already.
    fn reject_stateful_test(&mut self, test: LoopTest<'_>, span: Span) {
        let what = match self.stateful_sites.insert(span, None) {
            Some(None) => return,
            Some(Some(what)) => what,
            None => "a stateful call".to_string(),
        };
        let when = match test {
            LoopTest::While => "for every check of a `while` condition",
            LoopTest::ForEnd { .. } => "before every pass of a `for`",
        };
        let error = Diagnostic::error(codes::E0222, format!("{what} cannot run again {when}"))
            .with_label(span, STATE_ADVANCES);
        self.diagnostics.push(match test {
            LoopTest::While => error
                .with_note("store its value in a variable before the loop and test that variable"),
            LoopTest::ForEnd { span, .. } => error
                .with_label(span, STORE_AHEAD)
                .with_note(DOES_NOT_FOLLOW),
        });
    }

    /// Append `statement` to the pending statements, after a statement of its
    /// own for each stateful construct that running it always reaches.
    fn capture_stateful_in(&mut self, mut statement: HirStmt) {
        match &mut statement {
            // This runs only once, and so must what it evaluates.
            statement if self.initializes_persistent(statement) => {}
            // `[m, s, h] = ta.macd(...)` yields several values at once.
            HirStmt::Destructure {
                targets,
                value,
                span,
            } if keeps_state(&value.kind) => {
                let span = *span;
                let stores: Vec<_> = targets
                    .iter_mut()
                    .map(|target| {
                        let Symbol { ty, qualifier, .. } = self.symbols[target.0 as usize].clone();
                        let slot = SymbolId(self.allocate_synthetic_slot(ty.clone(), span).0);
                        self.symbols[slot.0 as usize].qualifier = qualifier;
                        let value = HirExpr {
                            kind: HirExprKind::ReadVar {
                                symbol: slot,
                                offset: 0,
                            },
                            ty,
                            qualifier,
                            span,
                        };
                        HirStmt::Assign {
                            symbol: std::mem::replace(target, slot),
                            value,
                            init: true,
                            span,
                        }
                    })
                    .collect();
                self.pending_stmts.push(statement);
                self.pending_stmts.extend(stores);
                return;
            }
            HirStmt::If { cond, .. } => self.capture_stateful(cond),
            // Only the end of a counted loop is evaluated again as it runs.
            HirStmt::For { start, step, .. } => {
                self.capture_stateful(start);
                self.capture_stateful(step);
            }
            other => statement_exprs_mut(other, &mut |expr| self.capture_stateful(expr)),
        }
        self.pending_stmts.push(statement);
    }

    /// Give each stateful construct that evaluating `expr` always reaches a
    /// statement of its own, ahead of it. An operand that may be skipped stays
    /// where it is.
    fn capture_stateful(&mut self, expr: &mut HirExpr) {
        match &mut expr.kind {
            HirExprKind::Binary {
                op: BinOp::And | BinOp::Or,
                lhs: first,
                ..
            }
            | HirExprKind::Ternary { cond: first, .. } => self.capture_stateful(first),
            // Make each binding a statement so that its stateful calls
            // can be scheduled independently of the result.
            HirExprKind::EvalSequence { .. } => {
                if self.stateful_spans(&mut [], expr).is_empty() {
                    return;
                }
                let HirExprKind::EvalSequence { bindings, result } = expr.kind.clone() else {
                    unreachable!("matched above")
                };
                for (slot, mut value) in bindings {
                    self.capture_stateful(&mut value);
                    let span = value.span;
                    self.pending_stmts.push(HirStmt::Assign {
                        symbol: SymbolId(slot.0),
                        value,
                        init: false,
                        span,
                    });
                }
                *expr = *result;
            }
            kind if keeps_state(kind) => {
                let new_array = matches!(kind, HirExprKind::CallPivotPointLevels { .. });
                *expr = self.capture_into_slot(expr.clone());
                if new_array {
                    // Every call returns an array of its own, so every test
                    // may change the one that it gets.
                    expr.kind = HirExprKind::CallCollection {
                        func: CollectionFunc::ArrayCopy,
                        args: vec![expr.clone()],
                    };
                }
            }
            _ => expr_children_mut(expr, &mut |child| self.capture_stateful(child)),
        }
    }

    /// Which of a condition's statements do the same at every test, so that
    /// running them once ahead of the loop, and of the statements that stay in
    /// it, changes nothing.
    fn settled_statements(
        &self,
        statements: &mut [HirStmt],
        mut changing: HashSet<SymbolId>,
        fields_fixed: bool,
    ) -> Vec<bool> {
        let mut writes = vec![HashSet::new(); statements.len()];
        // The variables that a statement reads and a later one stores.
        let mut early_reads = writes.clone();
        let mut later = HashSet::new();
        let mut read_before_stored = HashSet::new();
        for (index, statement) in statements.iter_mut().enumerate().rev() {
            writes[index] = loop_written_symbols(std::slice::from_ref(statement));
            early_reads[index] = read_symbols(statement);
            early_reads[index].retain(|symbol| later.contains(symbol));
            collect_early_reads(
                std::slice::from_mut(statement),
                &mut later,
                &mut read_before_stored,
            );
        }
        // Such a read of a persistent variable gets what the test before this
        // one stored, for example in `count += 1`.
        changing.extend(read_before_stored.into_iter().filter(|symbol| {
            self.symbols[symbol.0 as usize].persistent && !self.holds_timeframe_state(*symbol)
        }));
        // A statement mostly depends on the ones before it, so few passes are
        // needed even for a long function.
        let mut settled = vec![true; statements.len()];
        loop {
            let mut stable = true;
            for (index, statement) in statements.iter().enumerate() {
                if !settled[index]
                    || (writes[index].is_disjoint(&changing)
                        && statement_is_fixed(statement, &changing, fields_fixed))
                {
                    continue;
                }
                settled[index] = false;
                stable = false;
                changing.extend(&writes[index]);
                // It needs a value from before the last store, so the stores
                // cannot all move ahead of it.
                changing.extend(&early_reads[index]);
            }
            if stable {
                return settled;
            }
        }
    }

    /// Whether `symbol` holds the last bucket or the first-call flag of
    /// a `timeframe.change` site (see `analyze_timeframe_change`).
    fn holds_timeframe_state(&self, symbol: SymbolId) -> bool {
        let symbol = &self.symbols[symbol.0 as usize];
        symbol.persistent && symbol.name.starts_with("%tfc")
    }

    /// Whether `statement` initializes a persistent variable, which it does
    /// only the first time that it runs.
    fn initializes_persistent(&self, statement: &HirStmt) -> bool {
        matches!(statement, HirStmt::Assign { symbol, init: true, .. }
            if self.symbols[symbol.0 as usize].persistent)
    }

    /// Where the stateful constructs that run each time `statements`, and then
    /// `cond`, run are.
    fn stateful_spans(&self, statements: &mut [HirStmt], cond: &mut HirExpr) -> Vec<Span> {
        let mut spans = Vec::new();
        let mut collect = |expr: &mut HirExpr| {
            visit_expr(expr, &mut |expr| {
                let timeframe_state = matches!(expr.kind, HirExprKind::ReadVar { symbol, .. }
                    if self.holds_timeframe_state(symbol));
                if timeframe_state || keeps_state(&expr.kind) {
                    spans.push(expr.span);
                }
            });
        };
        // The state of a requested expression belongs to the requested bars.
        let skipped = |statement: &HirStmt| {
            self.initializes_persistent(statement) || self.holds_request(statement)
        };
        nested_exprs_mut(statements, &skipped, &mut collect);
        collect(cond);
        spans
    }
}

/// Whether this expression keeps per-call-site state guarded by
/// `reject_stateful_in_loop`.
fn keeps_state(kind: &HirExprKind) -> bool {
    matches!(
        kind,
        HirExprKind::TaCall { .. }
            | HirExprKind::TaCallDynamic { .. }
            | HirExprKind::TaPivotDynamic { .. }
            | HirExprKind::CallTaState { .. }
            | HirExprKind::CallPivotPointLevels { .. }
            | HirExprKind::MaterializeHistory { .. }
            | HirExprKind::MaterializeHistoryDynamic { .. }
    )
}

/// The variable whose value on the current bar `kind` reads, or may read. No
/// assignment changes a value that a variable had on an earlier bar.
fn read_symbol(kind: &HirExprKind) -> Option<SymbolId> {
    match kind {
        HirExprKind::ReadVar { symbol, offset: 0 } | HirExprKind::ReadVarDynamic { symbol, .. } => {
            Some(*symbol)
        }
        _ => None,
    }
}

/// The variables that `statement` reads, also in the statements nested in it.
fn read_symbols(statement: &mut HirStmt) -> HashSet<SymbolId> {
    let mut reads = HashSet::new();
    nested_exprs_mut(std::slice::from_mut(statement), &|_| false, &mut |expr| {
        visit_expr(expr, &mut |expr| reads.extend(read_symbol(&expr.kind)));
    });
    reads
}

/// Add to `early` the variables that `statements` read before a later store.
/// `later` holds the variables stored after `statements`; the ones that
/// `statements` store are added to it.
fn collect_early_reads(
    statements: &mut [HirStmt],
    later: &mut HashSet<SymbolId>,
    early: &mut HashSet<SymbolId>,
) {
    for statement in statements.iter_mut().rev() {
        match statement {
            HirStmt::Assign { symbol, .. } => {
                later.insert(*symbol);
            }
            HirStmt::If {
                then_branch,
                else_branch,
                ..
            } => {
                let mut later_in_else = later.clone();
                collect_early_reads(then_branch, later, early);
                collect_early_reads(else_branch, &mut later_in_else, early);
                later.extend(later_in_else);
            }
            HirStmt::For { body, .. } | HirStmt::While { body, .. } => {
                // The next iteration comes after every statement of the body.
                later.extend(loop_written_symbols(body));
                collect_early_reads(body, later, early);
            }
            _ => {}
        }
        own_exprs_mut(statement, &mut |expr| {
            visit_expr(expr, &mut |expr| {
                early.extend(read_symbol(&expr.kind).filter(|symbol| later.contains(symbol)));
            });
        });
    }
}

/// Call `visitor` on every expression of `statements` and of the statements
/// nested in them, except the statements that `skip` selects.
fn nested_exprs_mut(
    statements: &mut [HirStmt],
    skip: &dyn Fn(&HirStmt) -> bool,
    visitor: &mut dyn FnMut(&mut HirExpr),
) {
    for statement in statements {
        if skip(statement) {
            continue;
        }
        own_exprs_mut(statement, visitor);
        match statement {
            HirStmt::If {
                then_branch,
                else_branch,
                ..
            } => {
                nested_exprs_mut(then_branch, skip, visitor);
                nested_exprs_mut(else_branch, skip, visitor);
            }
            HirStmt::For { body, .. } | HirStmt::While { body, .. } => {
                nested_exprs_mut(body, skip, visitor);
            }
            _ => {}
        }
    }
}

/// Call `visitor` on every expression of `statement` itself, not on the ones
/// of the statements nested in it.
fn own_exprs_mut(statement: &mut HirStmt, visitor: &mut dyn FnMut(&mut HirExpr)) {
    match statement {
        HirStmt::If { cond, .. } | HirStmt::While { cond, .. } => visitor(cond),
        HirStmt::For {
            start, end, step, ..
        } => {
            visitor(start);
            visitor(end);
            visitor(step);
        }
        other => statement_exprs_mut(other, visitor),
    }
}

/// Whether `statement` stores the same values, and does nothing else, each time
/// it runs on one bar while only the variables in `changing` change. A kind of
/// statement that is not listed may do something else.
fn statement_is_fixed(
    statement: &HirStmt,
    changing: &HashSet<SymbolId>,
    fields_fixed: bool,
) -> bool {
    let fixed = |expr: &HirExpr| expr_is_fixed(expr, changing, fields_fixed);
    let block = |statements: &[HirStmt]| {
        statements
            .iter()
            .all(|statement| statement_is_fixed(statement, changing, fields_fixed))
    };
    match statement {
        HirStmt::Assign { value, .. } | HirStmt::Destructure { value, .. } => fixed(value),
        HirStmt::If {
            cond,
            then_branch,
            else_branch,
            ..
        } => fixed(cond) && block(then_branch) && block(else_branch),
        HirStmt::For {
            start,
            end,
            step,
            body,
            ..
        } => fixed(start) && fixed(end) && fixed(step) && block(body),
        HirStmt::While { cond, body, .. } => fixed(cond) && block(body),
        HirStmt::Break { .. } | HirStmt::Continue { .. } => true,
        _ => false,
    }
}

/// Whether `ty` is an object of a type that the script declares. A drawing is
/// an object too, but automatic collection can remove it at any time.
fn is_script_object(ty: &Type) -> bool {
    matches!(ty, Type::Object(name)
        if !DrawKind::all().iter().any(|kind| kind.type_name() == name))
}

/// Whether `expr` gives the same value each time it runs on one bar while only
/// the variables in `changing` change. A stateful call is judged by its
/// operands. A kind that is not listed may differ, and so may a read of a
/// collection, whose contents can change without an assignment, and a call
/// that asks the broker, which can close a trade within the bar. The same goes
/// for an object, unless nothing in the loop writes a field (`fields_fixed`).
fn expr_is_fixed(expr: &HirExpr, changing: &HashSet<SymbolId>, fields_fixed: bool) -> bool {
    let mut fixed = match &expr.kind {
        // Only a scalar field of an object that a variable holds. A function
        // in the test reads its parameter, which is such a variable.
        HirExprKind::GetField { obj, .. } if fields_fixed => {
            return is_script_object(&obj.ty)
                && !matches!(expr.ty, Type::Object(_))
                && !expr.ty.is_collection()
                && matches!(obj.kind, HirExprKind::ReadVar { symbol, offset: 0 }
                    if !changing.contains(&symbol));
        }
        kind @ (HirExprKind::ReadVar { .. } | HirExprKind::ReadVarDynamic { .. }) => {
            read_symbol(kind).is_none_or(|symbol| !changing.contains(&symbol))
                && match &expr.ty {
                    Type::Object(_) => fields_fixed && is_script_object(&expr.ty),
                    ty => !ty.is_collection(),
                }
        }
        HirExprKind::CallPure { func, .. } => !matches!(
            func,
            PureFunc::MathRandom
                | PureFunc::StrategyOpenTrade(_)
                | PureFunc::StrategyClosedTrade(_)
                | PureFunc::StrategyDefaultEntryQty
        ),
        HirExprKind::ConstInt(_)
        | HirExprKind::ConstFloat(_)
        | HirExprKind::ConstBool(_)
        | HirExprKind::ConstString(_)
        | HirExprKind::ConstColor { .. }
        | HirExprKind::ConstNa
        | HirExprKind::ReadBuiltin { .. }
        | HirExprKind::ReadBuiltinDynamic { .. }
        | HirExprKind::ReadInput { .. }
        | HirExprKind::ReadSecurity { .. }
        | HirExprKind::ReadSecurityExpr { .. }
        | HirExprKind::ReadRequestProgram { .. }
        | HirExprKind::LimitRequest { .. }
        | HirExprKind::ReadRequest { .. }
        | HirExprKind::ReadTimeTf { .. }
        | HirExprKind::Unary { .. }
        | HirExprKind::Binary { .. }
        | HirExprKind::Ternary { .. }
        | HirExprKind::IntToFloat(_)
        | HirExprKind::EvalSequence { .. }
        | HirExprKind::MaterializeHistory { .. }
        | HirExprKind::MaterializeHistoryDynamic { .. }
        | HirExprKind::TaCall { .. }
        | HirExprKind::TaCallDynamic { .. }
        | HirExprKind::TaPivotDynamic { .. }
        | HirExprKind::CallTaState { .. }
        | HirExprKind::CallPivotPointLevels { .. }
        | HirExprKind::Tuple { .. } => true,
        _ => false,
    };
    expr_children(expr, &mut |child| {
        fixed = fixed && expr_is_fixed(child, changing, fields_fixed);
    });
    fixed
}
