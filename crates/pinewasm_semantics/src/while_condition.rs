//! Where the statements that a `while` condition needs run.
//!
//! A condition that calls a user function hoists statements: the stores of the
//! arguments and the function's inlined body. They are part of the test, so
//! they run inside the loop, before every test.
//!
//! A stateful construct (a `ta.*` call, history of an expression,
//! `timeframe.change`) is the exception: its per-call-site state may advance
//! only once per bar. When nothing it reads can change while the loop runs,
//! every test would get the same value, so its statement runs once, ahead of
//! the loop. Otherwise it is `E0222`, as it is in a loop body.
//!
//! A condition left with no statement inside the loop keeps the plain form. A
//! `ta.*` call that is part of such a condition, because the condition hoists
//! nothing or a test may skip the call, still runs at every test.
use crate::temporal_fixedness::{
    expr_children, expr_children_mut, loop_written_symbols, statement_exprs_mut, visit_expr,
};
use crate::*;

/// The statements a `while` condition hoisted, by where they run.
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
        mut hoisted: Vec<HirStmt>,
        cond: &mut HirExpr,
        body: &[HirStmt],
    ) -> ConditionStatements {
        if self.stateful_spans(&mut hoisted, cond).is_empty() {
            return ConditionStatements {
                ahead: Vec::new(),
                every_test: hoisted,
            };
        }
        // In `gap = ta.ema(close, 3) - x` only `x` may change, so a stateful
        // construct is placed apart from the expression that uses it.
        let saved = std::mem::take(&mut self.pending_stmts);
        for statement in hoisted {
            self.capture_stateful_in(statement);
        }
        self.capture_stateful(cond);
        let mut hoisted = std::mem::replace(&mut self.pending_stmts, saved);
        let settled = self.settled_statements(&mut hoisted, body);
        let mut ahead = Vec::new();
        let mut every_test = Vec::new();
        for (statement, settled) in hoisted.into_iter().zip(settled) {
            if settled {
                ahead.push(statement);
            } else {
                every_test.push(statement);
            }
        }
        if !every_test.is_empty() {
            for span in self.stateful_spans(&mut every_test, cond) {
                self.reject_stateful_test(span);
            }
        }
        ConditionStatements { ahead, every_test }
    }

    /// Report a stateful construct that every test would run again. A
    /// condition inside the function that this one calls may have reported it
    /// already.
    fn reject_stateful_test(&mut self, span: Span) {
        let what = match self.stateful_sites.insert(span, None) {
            Some(None) => return,
            Some(Some(what)) => what,
            None => "a stateful call".to_string(),
        };
        self.diagnostics.push(
            Diagnostic::error(
                codes::E0222,
                format!("{what} cannot run again for every check of a `while` condition"),
            )
            .with_label(span, "per-call-site state assumes once-per-bar execution")
            .with_note("store its value in a variable before the loop and test that variable"),
        );
    }

    /// Append `statement` to the pending statements, after a statement of its
    /// own for each stateful construct that running it always reaches.
    fn capture_stateful_in(&mut self, mut statement: HirStmt) {
        match &mut statement {
            // This runs only once, and so must what it evaluates.
            HirStmt::Assign {
                symbol, init: true, ..
            } if self.symbols[symbol.0 as usize].persistent => {}
            HirStmt::Assign { value: expr, .. } | HirStmt::If { cond: expr, .. } => {
                self.capture_stateful(expr);
            }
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
            _ => {}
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
            // The bindings of a sequence are visible only inside it.
            HirExprKind::EvalSequence { .. } => {
                if !self.stateful_spans(&mut [], expr).is_empty() {
                    *expr = self.capture_into_slot(expr.clone());
                }
            }
            kind if keeps_state(kind) => *expr = self.capture_into_slot(expr.clone()),
            _ => expr_children_mut(expr, &mut |child| self.capture_stateful(child)),
        }
    }

    /// Which of a condition's statements do the same at every test, so that
    /// running them once ahead of the loop, and of the statements that stay in
    /// it, changes nothing.
    fn settled_statements(&self, statements: &mut [HirStmt], body: &[HirStmt]) -> Vec<bool> {
        let mut writes = Vec::with_capacity(statements.len());
        let mut reads = Vec::with_capacity(statements.len());
        let mut written = HashSet::new();
        let mut rewritten = HashSet::new();
        for statement in statements.iter_mut() {
            let targets = loop_written_symbols(std::slice::from_ref(statement));
            rewritten.extend(targets.intersection(&written));
            written.extend(&targets);
            writes.push(targets);
            reads.push(read_symbols(statement));
        }
        let mut changing = loop_written_symbols(body);
        let mut settled = vec![true; statements.len()];
        loop {
            let next: Vec<_> = (0..statements.len())
                .map(|index| {
                    settled[index]
                        && writes[index].is_disjoint(&changing)
                        && self.statement_is_fixed(&statements[index], &changing)
                })
                .collect();
            if next == settled {
                return settled;
            }
            for (index, settled) in next.iter().enumerate() {
                if !settled {
                    changing.extend(&writes[index]);
                    // It may need the first of two values stored in a
                    // variable, so neither store can move ahead of it.
                    changing.extend(reads[index].intersection(&rewritten));
                }
            }
            settled = next;
        }
    }

    /// Whether `statement` stores the same values, and does nothing else, each
    /// time it runs on one bar while only the variables in `changing` change.
    /// A kind of statement that is not listed may do something else.
    fn statement_is_fixed(&self, statement: &HirStmt, changing: &HashSet<SymbolId>) -> bool {
        let fixed = |expr: &HirExpr| expr_is_fixed(expr, changing);
        let block = |statements: &[HirStmt]| {
            statements
                .iter()
                .all(|statement| self.statement_is_fixed(statement, changing))
        };
        match statement {
            // A persistent variable keeps what the previous run stored, but
            // its initializer runs only once.
            HirStmt::Assign {
                symbol,
                value,
                init,
                ..
            } => {
                let persistent = self.symbols[symbol.0 as usize].persistent;
                (*init || !persistent || self.holds_last_bucket(*symbol)) && fixed(value)
            }
            HirStmt::Destructure { value, .. } => fixed(value),
            HirStmt::Eval { expr, .. } => fixed(expr),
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

    /// Whether `symbol` is the hidden variable in which `timeframe.change`
    /// keeps its last bucket (`%tfcN_prev`, see `analyze_timeframe_change`). It
    /// is that call's per-call-site state, not a variable of the script.
    fn holds_last_bucket(&self, symbol: SymbolId) -> bool {
        let symbol = &self.symbols[symbol.0 as usize];
        symbol.persistent && symbol.name.starts_with("%tfc")
    }

    /// Where the stateful constructs in `statements`, and then in `cond`, are.
    fn stateful_spans(&self, statements: &mut [HirStmt], cond: &mut HirExpr) -> Vec<Span> {
        let mut spans = Vec::new();
        let mut collect = |expr: &mut HirExpr| {
            visit_expr(expr, &mut |expr| {
                let last_bucket = matches!(expr.kind, HirExprKind::ReadVar { symbol, .. }
                    if self.holds_last_bucket(symbol));
                if last_bucket || keeps_state(&expr.kind) {
                    spans.push(expr.span);
                }
            });
        };
        nested_exprs_mut(statements, &mut collect);
        collect(cond);
        spans
    }
}

/// Whether this expression keeps per-call-site state: the kinds that
/// `reject_stateful_in_loop` guards, and `ta.pivot_point_levels`, which
/// collects its period as it runs.
fn keeps_state(kind: &HirExprKind) -> bool {
    matches!(
        kind,
        HirExprKind::TaCall { .. }
            | HirExprKind::TaCallDynamic { .. }
            | HirExprKind::CallTaState { .. }
            | HirExprKind::CallPivotPointLevels { .. }
            | HirExprKind::MaterializeHistory { .. }
            | HirExprKind::MaterializeHistoryDynamic { .. }
    )
}

/// The variables that `statement` reads, also in the statements nested in it.
fn read_symbols(statement: &mut HirStmt) -> HashSet<SymbolId> {
    let mut reads = HashSet::new();
    nested_exprs_mut(std::slice::from_mut(statement), &mut |expr| {
        visit_expr(expr, &mut |expr| {
            if let HirExprKind::ReadVar { symbol, .. }
            | HirExprKind::ReadVarDynamic { symbol, .. } = &expr.kind
            {
                reads.insert(*symbol);
            }
        });
    });
    reads
}

/// Call `visitor` on every expression of `statements` and of the statements
/// nested in them.
fn nested_exprs_mut(statements: &mut [HirStmt], visitor: &mut dyn FnMut(&mut HirExpr)) {
    for statement in statements {
        match statement {
            HirStmt::If {
                cond,
                then_branch,
                else_branch,
                ..
            } => {
                visitor(cond);
                nested_exprs_mut(then_branch, visitor);
                nested_exprs_mut(else_branch, visitor);
            }
            HirStmt::For {
                start,
                end,
                step,
                body,
                ..
            } => {
                visitor(start);
                visitor(end);
                visitor(step);
                nested_exprs_mut(body, visitor);
            }
            HirStmt::While { cond, body, .. } => {
                visitor(cond);
                nested_exprs_mut(body, visitor);
            }
            HirStmt::Plot { value, colors, .. } => {
                visitor(value);
                for (_, color) in colors {
                    visitor(color);
                }
            }
            other => statement_exprs_mut(other, visitor),
        }
    }
}

/// Whether `expr` gives the same value each time it runs on one bar while only
/// the variables in `changing` change. A stateful call is judged by its
/// operands. A kind that is not listed may differ, and so may a read of a
/// collection or an object, whose contents can change without an assignment.
fn expr_is_fixed(expr: &HirExpr, changing: &HashSet<SymbolId>) -> bool {
    let mut fixed = match &expr.kind {
        HirExprKind::ReadVar { symbol, .. } | HirExprKind::ReadVarDynamic { symbol, .. } => {
            !changing.contains(symbol)
                && !matches!(
                    expr.ty,
                    Type::Array(_) | Type::Matrix(_) | Type::Map(..) | Type::Object(_)
                )
        }
        HirExprKind::CallPure { func, .. } => *func != PureFunc::MathRandom,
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
        | HirExprKind::CallTaState { .. }
        | HirExprKind::CallPivotPointLevels { .. }
        | HirExprKind::Tuple { .. } => true,
        _ => false,
    };
    expr_children(expr, &mut |child| {
        fixed = fixed && expr_is_fixed(child, changing);
    });
    fixed
}
