//! A previous-bar collection ID grants read access only. This is a property
//! of the expression used to get the ID, not of the object it points to.
//! Inspect bound HIR so namespace, method, named and inlined calls agree.
use crate::temporal_fixedness::{expr_children, loop_written_symbols, statement_exprs_mut};
use crate::*;

impl Analyzer<'_> {
    pub(super) fn check_historical_collections(&mut self, body: &mut [HirStmt]) {
        if !self.symbols.iter().any(|symbol| symbol.ty.is_collection()) {
            return;
        }
        let mut reassigned = HashSet::new();
        arrow_static_colors::writes(body, &mut reassigned);
        Check {
            analyzer: self,
            reassigned,
            scopes: vec![HashMap::new()],
            reported: HashSet::new(),
        }
        .block(body);
    }
}

// Each scope records changes to the incoming facts. False masks an outer
// historical alias after a reset, a mixed join or an unknown assignment.
type Changes = HashMap<SymbolId, bool>;

struct Check<'a, 'r> {
    analyzer: &'a mut Analyzer<'r>,
    reassigned: HashSet<SymbolId>,
    scopes: Vec<Changes>,
    reported: HashSet<(Span, CollectionFunc)>,
}

impl Check<'_, '_> {
    fn historical(&self, id: SymbolId) -> bool {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(&id).copied())
            .unwrap_or(false)
    }

    fn bind(&mut self, id: SymbolId, historical: bool) {
        if self.analyzer.symbols[id.0 as usize].ty.is_collection() {
            self.scopes
                .last_mut()
                .expect("root scope")
                .insert(id, historical);
        }
    }

    fn branch(&mut self, body: &mut [HirStmt]) -> Changes {
        self.scopes.push(Changes::new());
        self.block(body);
        self.scopes.pop().expect("branch scope")
    }

    fn block(&mut self, body: &mut [HirStmt]) {
        for stmt in body {
            match stmt {
                HirStmt::Assign {
                    symbol,
                    value,
                    init,
                    ..
                } => {
                    let historical = self.expr(value);
                    // A once-only initializer need not describe the carried value.
                    let carried = *init
                        && self.analyzer.symbols[symbol.0 as usize].persistent
                        && self.reassigned.contains(symbol);
                    self.bind(*symbol, historical && !carried);
                }
                HirStmt::Destructure { targets, value, .. } => {
                    if let HirExprKind::Tuple { elements } = &value.kind {
                        for (&id, element) in targets.iter().zip(elements) {
                            let historical = self.expr(element);
                            self.bind(id, historical);
                        }
                    } else {
                        self.expr(value);
                        for &id in targets.iter() {
                            self.bind(id, false);
                        }
                    }
                }
                HirStmt::If {
                    cond,
                    then_branch,
                    else_branch,
                    ..
                } => {
                    self.expr(cond);
                    let left = self.branch(then_branch);
                    let right = self.branch(else_branch);
                    let condition = self.known_condition(cond);
                    for &id in left.keys().chain(right.keys()) {
                        let before = self.historical(id);
                        let a = left.get(&id).copied().unwrap_or(before);
                        let b = right.get(&id).copied().unwrap_or(before);
                        self.bind(id, join(condition, a, b));
                    }
                }
                HirStmt::For {
                    start,
                    step,
                    end,
                    body,
                    ..
                } => {
                    self.expr(start);
                    self.expr(step);
                    self.loop_body(end, body);
                }
                HirStmt::While { cond, body, .. } => self.loop_body(cond, body),
                HirStmt::Plot { value, colors, .. } => {
                    self.expr(value);
                    for (_, color) in colors {
                        self.expr(color);
                    }
                }
                _ => statement_exprs_mut(stmt, &mut |expr| {
                    self.expr(expr);
                }),
            }
        }
    }

    fn loop_body(&mut self, bound: &HirExpr, body: &mut [HirStmt]) {
        // The bound can execute again after any iteration. A loop can also
        // skip its body entirely or exit without completing the last pass.
        for id in loop_written_symbols(body) {
            self.bind(id, false);
        }
        self.expr(bound);
        self.branch(body);
    }

    // Returns true only when the expression yields a known historical ID.
    // Always walk nested expressions, even in non-collection results such
    // as array.pop() in a plot or the offset of another history read.
    fn expr(&mut self, value: &HirExpr) -> bool {
        use HirExprKind as E;
        match &value.kind {
            E::ReadVar { symbol, offset } => {
                value.ty.is_collection() && (*offset > 0 || self.historical(*symbol))
            }
            E::MaterializeHistory { expr, offset, .. } => {
                let inner = self.expr(expr);
                value.ty.is_collection() && (*offset > 0 || inner)
            }
            E::ReadVarDynamic { symbol, offset } => {
                self.expr(offset);
                value.ty.is_collection() && self.dynamic(offset, self.historical(*symbol))
            }
            E::MaterializeHistoryDynamic { expr, offset, .. } => {
                let inner = self.expr(expr);
                self.expr(offset);
                value.ty.is_collection() && self.dynamic(offset, inner)
            }
            E::EvalSequence { bindings, result } => {
                self.scopes.push(Changes::new());
                for (slot, expr) in bindings {
                    let historical = self.expr(expr);
                    self.bind(SymbolId(slot.0), historical);
                }
                let historical = self.expr(result);
                self.scopes.pop();
                historical
            }
            E::Ternary {
                cond,
                then_e,
                else_e,
            } => {
                self.expr(cond);
                let left = self.expr(then_e);
                let right = self.expr(else_e);
                if left == right {
                    left
                } else {
                    join(self.known_condition(cond), left, right)
                }
            }
            E::CallCollection { func, args } => {
                let Some((first, rest)) = args.split_first() else {
                    return false;
                };
                let historical = self.expr(first);
                for arg in rest {
                    self.expr(arg);
                }
                if historical && func.writes_receiver() && self.reported.insert((first.span, *func))
                {
                    self.analyzer.error(
                        codes::E0235,
                        format!(
                            "{} cannot modify a collection through a previous-bar ID",
                            func.name()
                        ),
                        first.span,
                        "use the current collection ID or modify a copy",
                    );
                }
                // Pine also restricts slices of historical arrays. A copy
                // or a transformation producing a new collection is writable.
                historical && matches!(func, CollectionFunc::ArraySlice | CollectionFunc::ArrayView)
            }
            _ => {
                expr_children(value, &mut |child| {
                    self.expr(child);
                });
                false
            }
        }
    }

    fn known_condition(&self, cond: &HirExpr) -> Option<bool> {
        match self.analyzer.const_input_value_from_hir(cond) {
            Some(InputValue::Bool(value)) => Some(value),
            _ => None,
        }
    }

    fn dynamic(&self, offset: &HirExpr, current: bool) -> bool {
        // An alias that was already historical remains so at offset zero.
        // Any other valid offset retrieves an earlier ID in its own right.
        if current {
            return true;
        }
        if let HirExprKind::Ternary {
            cond,
            then_e,
            else_e,
        } = &offset.kind
        {
            return join(
                self.known_condition(cond),
                self.dynamic(then_e, false),
                self.dynamic(else_e, false),
            );
        }
        // The typed const folder excludes input defaults and series reads.
        match self.analyzer.const_input_value_from_hir(offset) {
            Some(InputValue::Int(n)) => n > 0,
            _ => false,
        }
    }
}

// Preserve a fact only for the proven branch or when both agree.
fn join(condition: Option<bool>, left: bool, right: bool) -> bool {
    match condition {
        Some(true) => left,
        Some(false) => right,
        None => left && right,
    }
}
