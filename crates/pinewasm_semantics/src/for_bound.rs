//! A counted loop whose end needs statements, such as an inlined function.
//! Use the ordinary HIR loop and branches so that each check runs one copy
//! of the end, including on entry and after a `continue`.

use crate::temporal_fixedness::visit_expr;
use crate::*;

/// The ordinary MIR `for` reads its end once to choose the direction and
/// again for the first comparison. Keep that compact form only where neither
/// the extra read nor evaluating the step between them can have an effect.
fn needs_single_test(end: &HirExpr) -> bool {
    let mut needed = false;
    visit_expr(end, &mut |expr| {
        needed |= match &expr.kind {
            HirExprKind::CallPure { func, .. } => *func == PureFunc::MathRandom,
            HirExprKind::CallCollection { func, .. } => {
                !request_program::only_reads(*func)
                    || matches!(expr.ty, Type::Array(_) | Type::Map(..) | Type::Matrix(_))
            }
            HirExprKind::RegisterDrawing { .. }
            | HirExprKind::SetFieldExpr { .. }
            | HirExprKind::SetFields { .. } => true,
            _ => false,
        };
    });
    needed
}

impl Analyzer<'_> {
    /// `before_end` runs before every comparison. `before_step` runs only
    /// once, between the first end and the step. A zero in the signed step
    /// slot marks the first check: a valid magnitude is strictly positive.
    pub(crate) fn counted_loop(
        &mut self,
        counted: HirStmt,
        mut before_end: Vec<HirStmt>,
        mut before_step: Vec<HirStmt>,
    ) -> HirStmt {
        // A request's marker describes work on the requested bars. The
        // chart does not execute it, and a step request is outside the loop.
        if !self.has_chart_code(&before_step) {
            self.pending_stmts.append(&mut before_step);
        }
        if let HirStmt::For { end, step, .. } = &counted {
            if before_end.is_empty()
                && before_step.is_empty()
                && !needs_single_test(end)
                && !needs_single_test(step)
            {
                return counted;
            }
        }
        let HirStmt::For {
            counter,
            start,
            end,
            step,
            end_slot,
            step_slot,
            is_int,
            body,
            span,
            ..
        } = counted
        else {
            unreachable!("a counted loop")
        };
        let ty = if is_int { Type::Int } else { Type::Float };
        let limit = SymbolId(end_slot.0);
        let stride = SymbolId(step_slot.0);
        let read = |symbol| HirExpr {
            kind: HirExprKind::ReadVar { symbol, offset: 0 },
            ty: if symbol == limit {
                end.ty.clone()
            } else {
                ty.clone()
            },
            qualifier: Qualifier::Series,
            span,
        };
        let store = |symbol, value| HirStmt::Assign {
            symbol,
            value,
            init: false,
            span,
        };
        let zero = || HirExpr {
            kind: if is_int {
                HirExprKind::ConstInt(0)
            } else {
                HirExprKind::ConstFloat(0.0)
            },
            ty: ty.clone(),
            qualifier: Qualifier::Const,
            span,
        };
        let compare = |op, lhs, rhs| binary(op, lhs, rhs, Type::Bool, span);
        let ascending = || compare(BinOp::Le, read(counter), read(limit));
        self.pending_stmts.push(store(counter, start));
        self.pending_stmts.push(store(stride, zero()));

        // Keep positive literal steps free of runtime.error, as in MIR.
        let positive = pinewasm_hir::positive_literal_step(&step);
        before_step.push(store(stride, step));
        if !positive {
            before_step.push(HirStmt::If {
                cond: compare(BinOp::Gt, read(stride), zero()),
                then_branch: vec![],
                else_branch: vec![HirStmt::RuntimeError {
                    message: HirExpr {
                        kind: HirExprKind::ConstString(pinewasm_hir::LOOP_STEP_ERROR.into()),
                        ty: Type::String,
                        qualifier: Qualifier::Const,
                        span,
                    },
                    span,
                }],
                span,
            });
        }
        before_step.push(HirStmt::If {
            cond: ascending(),
            then_branch: vec![],
            else_branch: vec![store(
                stride,
                HirExpr {
                    kind: HirExprKind::Unary {
                        op: UnOp::Neg,
                        operand: Box::new(read(stride)),
                    },
                    ty: ty.clone(),
                    qualifier: Qualifier::Series,
                    span,
                },
            )],
            span,
        });

        // The counter is scoped to the body. On checks after the first,
        // advance it with the signed step selected on entry.
        let advance = binary(BinOp::Add, read(counter), read(stride), ty.clone(), span);
        let in_range = HirExpr {
            kind: HirExprKind::Ternary {
                cond: Box::new(compare(BinOp::Ge, read(stride), zero())),
                then_e: Box::new(ascending()),
                else_e: Box::new(compare(BinOp::Ge, read(counter), read(limit))),
            },
            ty: Type::Bool,
            qualifier: Qualifier::Series,
            span,
        };
        let first = compare(BinOp::Eq, read(stride), zero());
        before_end.push(store(limit, end));
        before_end.push(HirStmt::If {
            cond: first,
            then_branch: before_step,
            else_branch: vec![store(counter, advance)],
            span,
        });
        before_end.push(HirStmt::If {
            cond: in_range,
            then_branch: body,
            else_branch: vec![HirStmt::Break { span }],
            span,
        });
        HirStmt::While {
            cond: HirExpr {
                kind: HirExprKind::ConstBool(true),
                ty: Type::Bool,
                qualifier: Qualifier::Const,
                span,
            },
            body: before_end,
            span,
        }
    }
}

fn binary(op: BinOp, lhs: HirExpr, rhs: HirExpr, ty: Type, span: Span) -> HirExpr {
    HirExpr {
        kind: HirExprKind::Binary {
            op,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
        },
        ty,
        qualifier: Qualifier::Series,
        span,
    }
}
