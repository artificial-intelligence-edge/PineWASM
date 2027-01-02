//! A loop used as a value: `x = for i = 0 to 2`, or a loop that ends a function
//! or a branch. Hidden slots hold what the last statement of the body gave in
//! the latest iteration that ran it. They start as `na` (false for a bool), so
//! that is the result when no iteration reaches that statement. See
//! <https://www.tradingview.com/pine-script-docs/language/loops/#keywords-and-return-expressions>.

use crate::*;

/// What the user of a loop's value asks of the loop, and the value.
pub(crate) struct LoopValue {
    expected: Option<Type>,
    /// The loop initializes a `var` or `varip`: it ends after one iteration.
    first_iteration_only: bool,
    /// The read of the hidden slots, and the statements that reset them
    /// before the loop. `None` once an error is reported.
    result: Option<(HirExpr, Vec<HirStmt>)>,
}

impl Analyzer<'_> {
    pub(crate) fn analyze_loop_expr(
        &mut self,
        stmt: &ast::Stmt,
        expected: Option<&Type>,
    ) -> HirExpr {
        let span = stmt.span();
        let mut wanted = LoopValue {
            expected: expected.cloned(),
            first_iteration_only: std::mem::take(&mut self.first_iteration_only),
            result: None,
        };
        let looped = match stmt {
            ast::Stmt::For(stmt) => self.analyze_for_inner(stmt, Some(&mut wanted)),
            ast::Stmt::ForIn(stmt) => self.analyze_for_in(stmt, Some(&mut wanted)),
            ast::Stmt::While(stmt) => self.analyze_while(stmt, Some(&mut wanted)),
            _ => unreachable!("a loop expression holds a loop"),
        };
        let (Some(looped), Some((value, reset))) = (looped, wanted.result) else {
            return self.error_expr(span);
        };
        self.pending_stmts.extend(reset);
        self.pending_stmts.push(looped);
        value
    }

    /// The body of a loop, in the scope that the loop pushed.
    pub(crate) fn analyze_loop_body(
        &mut self,
        stmts: &[ast::Stmt],
        span: Span,
        wanted: Option<&mut LoopValue>,
    ) -> Vec<HirStmt> {
        let Some(wanted) = wanted else {
            return self.analyze_block_no_scope(stmts);
        };
        self.allow_tuple_expr = true;
        // The hidden slots need a type, which a later branch cannot supply.
        let deferred = std::mem::take(&mut self.defer_tuple_na);
        let block = self.analyze_value_block_no_scope(stmts, span, wanted.expected.as_ref());
        self.defer_tuple_na = deferred;
        let Some((mut body, value)) = block else {
            return Vec::new();
        };
        wanted.result = self.store_loop_value(&mut body, value, span);
        if wanted.first_iteration_only {
            leave_instead_of_continuing(&mut body);
            body.push(HirStmt::Break { span });
        }
        body
    }

    fn store_loop_value(
        &mut self,
        body: &mut Vec<HirStmt>,
        value: HirExpr,
        span: Span,
    ) -> Option<(HirExpr, Vec<HirStmt>)> {
        let elements = match &value.kind {
            HirExprKind::Tuple { elements } => elements.as_slice(),
            _ => std::slice::from_ref(&value),
        };
        for element in elements {
            if element.ty.is_error() {
                return None;
            }
            if element.ty == Type::Void {
                self.error(
                    codes::E0227,
                    "the last statement of a loop used as a value must produce a value",
                    element.span,
                    "this statement does not produce a value",
                );
                return None;
            }
            if element.ty.is_text_format()
                || element.ty.is_ticker_option()
                || element.ty.is_output_option()
                || element.ty.is_merge_mode()
                || matches!(element.ty, Type::Plot | Type::Hline)
            {
                self.error(
                    codes::E0220,
                    format!("a loop cannot return a {}", element.ty.describe()),
                    element.span,
                    "a loop may run no iteration, and this type has no missing value",
                );
                return None;
            }
        }
        if matches!(value.kind, HirExprKind::Tuple { .. }) {
            let missing = Self::tuple_default(&value, span, Self::missing_value);
            let mut stores = [(std::mem::take(body), value), (Vec::new(), missing)];
            let none = std::iter::empty();
            let read =
                self.prepare_tuple_value_blocks(&mut stores, Qualifier::Series, span, none)?;
            let [(filled, _), (reset, _)] = stores;
            *body = filled;
            return Some((read, reset));
        }
        let slot = self.allocate_synthetic_slot(value.ty.clone(), value.span);
        let symbol = SymbolId(slot.0);
        let store = |value: HirExpr| HirStmt::Assign {
            symbol,
            span: value.span,
            value,
            init: false,
        };
        let read = HirExpr {
            kind: HirExprKind::ReadVar { symbol, offset: 0 },
            ty: value.ty.clone(),
            qualifier: Qualifier::Series,
            span: value.span,
        };
        let reset = store(Self::missing_value(&value.ty, span));
        body.push(store(value));
        Some((read, vec![reset]))
    }
}

/// Turn each `continue` of the loop itself into a `break`. A loop in the body
/// keeps its own.
fn leave_instead_of_continuing(body: &mut [HirStmt]) {
    for stmt in body {
        match stmt {
            HirStmt::Continue { span } => *stmt = HirStmt::Break { span: *span },
            HirStmt::If {
                then_branch,
                else_branch,
                ..
            } => {
                leave_instead_of_continuing(then_branch);
                leave_instead_of_continuing(else_branch);
            }
            _ => {}
        }
    }
}
