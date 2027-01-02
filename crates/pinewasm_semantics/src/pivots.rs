//! `ta.pivothigh` and `ta.pivotlow`: their analysis, and which of their widths
//! are fixed for the run.
//!
//! A pivot has two forms. The fixed form holds both widths for the whole run,
//! and every engine has it. The run-time form reads both widths on every
//! execution, which is always right, but only the interpreter has it, and it
//! keeps as many values as the run has bars. A width that is not proved fixed
//! is read at run time.
//!
//! A width is folded from what is known where the call stands, but a later
//! `:=` can change a variable that it comes from. Only the finished script
//! shows that. So the first analysis of a script takes every width that it can
//! fold as fixed, and [`Analyzer::settled_widths`] then tells which of them
//! are. Where one is not, the script is analyzed once more, and that width is
//! read at run time.
//!
//! The proof does not follow the flow of the script. It starts with nothing
//! known and repeats two steps until they add nothing:
//!
//! - a block never runs when its condition is a known constant that keeps it
//!   from running, or when the block around it never runs;
//! - a variable is a known constant when every store that can run gives it that
//!   constant.
//!
//! Such a fact holds on every bar and at every point of the script. The order
//! of the statements, a loop, `break`, `once` or a `var` that is initialized
//! once can leave a fact unproved, but cannot make one wrong.
use crate::request_program::Newer;
use crate::ta::{IntArgument, IntArgumentMode, TaParamInput};
use crate::temporal_fixedness::visit_expr;
use crate::*;

/// A width that an analysis folded, for [`Analyzer::settled_widths`].
pub(crate) struct FoldedWidth {
    site: Site,
    hir: HirExpr,
}

/// One width of a pivot call.
struct PivotWidth {
    name: &'static str,
    span: Span,
    /// The width as an int, for a call that reads it on every execution.
    hir: HirExpr,
    /// What the fixed form takes, as in [`IntArgument::Fixed`]. `None` for a
    /// width that has no value before the run.
    fixed: Option<(i64, Option<TaParamInput>)>,
    /// Why published versions do not take this width, to complete "a width of
    /// it ...". `None` for one that they take, and for one that is no legal
    /// width.
    newer: Option<&'static str>,
}

impl Analyzer<'_> {
    /// `ta.pivothigh(source = high, leftbars, rightbars)`, or `ta.pivotlow`.
    ///
    /// This is on the stack while the source and the widths are analyzed. What
    /// follows an analysis is kept out of it, here and in
    /// [`Self::pivot_width`].
    #[inline(never)]
    pub(crate) fn analyze_pivot_call(
        &mut self,
        func: &BuiltinFunction,
        ta: TaFunc,
        args: &[&ast::Expr],
        span: Span,
    ) -> HirExpr {
        if !self.check_engine_call(func, args, span) {
            return self.error_expr(span);
        }
        let signature = func.ta_engine.as_ref().expect("a pivot has a signature");
        let (source, widths) = args.split_at(args.len() - 2);
        let source = match (source.first(), signature[0].kind) {
            (None, TaParamKind::SourceDefaulted(series)) => Some(Box::new(HirExpr {
                kind: HirExprKind::ReadBuiltin { series, offset: 0 },
                ty: Type::Float,
                qualifier: Qualifier::Series,
                span,
            })),
            (source, _) => source
                .and_then(|source| self.ta_source_argument(func.name, "source", source))
                .map(|(source, _)| Box::new(source)),
        };
        let mut analyzed = Vec::with_capacity(2);
        for (param, width) in signature[1..].iter().zip(widths) {
            self.pivot_width(func.name, param, width, &mut analyzed);
        }
        self.finish_pivot_call(func, ta, source, analyzed, span)
    }

    /// Analyze the width `arg` into `widths`. After an error that leaves the
    /// call without it, nothing is added.
    fn pivot_width(
        &mut self,
        func_name: &str,
        param: &TaParam,
        arg: &ast::Expr,
        widths: &mut Vec<PivotWidth>,
    ) {
        let (_, unsigned) = Self::unwrap_const_literal(arg);
        let hir = self.analyze_expr(unsigned);
        self.fold_pivot_width(func_name, param, arg, hir, widths);
    }

    /// The rest of [`Self::pivot_width`]. `hir` is the width without its sign.
    #[inline(never)]
    fn fold_pivot_width(
        &mut self,
        func_name: &str,
        param: &TaParam,
        arg: &ast::Expr,
        mut hir: HirExpr,
        widths: &mut Vec<PivotWidth>,
    ) {
        let (name, span) = (param.name, arg.span());
        let TaParamKind::ConstInt { min, max, .. } = param.kind else {
            unreachable!("a pivot width is an int parameter");
        };
        let (negated, unsigned) = Self::unwrap_const_literal(arg);
        let mut newer = None;
        match hir.ty {
            Type::Error => return,
            Type::Int => {}
            // A float width drops its fraction, like `int(...)` of it. Published
            // versions take only a float that is known to hold an int, such as `n + 1`
            // after `float n = 2`.
            Type::Float => {
                let int =
                    self.ast_known_int(unsigned).is_some() || self.ast_ta_input(unsigned).is_some();
                newer = (!int).then_some("is a float");
                hir = HirExpr {
                    ty: Type::Int,
                    qualifier: hir.qualifier,
                    span: hir.span,
                    kind: HirExprKind::CallPure {
                        func: PureFunc::CastInt,
                        args: vec![hir],
                    },
                };
            }
            other => {
                self.error(
                    codes::E0219,
                    format!(
                        "invalid `{func_name}` argument `{name}`: must be an int, found {}",
                        other.describe()
                    ),
                    span,
                    "expected an int",
                );
                return;
            }
        }
        let width = Self::signed_length(hir.clone(), negated, span);
        let site = self.site(span);
        let settled = self
            .kept_widths
            .as_ref()
            .is_none_or(|kept| kept.contains(&site));
        let folded = if settled {
            let mode = IntArgumentMode {
                pivot_width: true,
                ..IntArgumentMode::default()
            };
            self.resolve_int_argument(func_name, name, arg, Some(hir), min..=max, true, mode)
        } else {
            IntArgument::Runtime(hir, None)
        };
        if !matches!(folded, IntArgument::Runtime(..)) {
            self.folded_widths.push(FoldedWidth {
                site,
                hir: width.clone(),
            });
        }
        let (fixed, newer) = match folded {
            IntArgument::Fixed(value, input) => (Some((value, input)), newer),
            IntArgument::Runtime(..) | IntArgument::OnCall(..) => {
                (None, Some("is read each time that it runs"))
            }
            // The value is reported as no legal width. A `:=` may still change
            // it, and then the second analysis reports nothing. So the call
            // goes on here as it does there, with a width read at run time.
            IntArgument::Rejected => (None, None),
        };
        widths.push(PivotWidth {
            name,
            span,
            hir: width,
            fixed,
            newer,
        });
    }

    /// Emit an analyzed pivot call in the form that its widths allow.
    #[inline(never)]
    fn finish_pivot_call(
        &mut self,
        func: &BuiltinFunction,
        ta: TaFunc,
        source: Option<Box<HirExpr>>,
        widths: Vec<PivotWidth>,
        span: Span,
    ) -> HirExpr {
        let (Some(source), Ok([left, right])) = (source, <[PivotWidth; 2]>::try_from(widths))
        else {
            return self.error_expr(span);
        };
        if let Some(why) = left.newer.or(right.newer) {
            self.newer_calls.push(Newer::Widths {
                call: func.name,
                why,
                span,
            });
        }
        let kind = if let (Some(left_value), Some(right_value)) = (left.fixed, right.fixed) {
            let state = self.ta_states.len() as u32;
            let mut params = Vec::with_capacity(2);
            for (name, span, (value, input)) in [
                (left.name, left.span, left_value),
                (right.name, right.span, right_value),
            ] {
                if let Some(input) = input {
                    let param = params.len() as u32;
                    let target = pinewasm_hir::TaInputTarget::State { state, param };
                    self.push_ta_param_input(input, target, span, func.name, name);
                }
                params.push(value);
            }
            self.ta_states.push(TaStateDecl {
                func: ta,
                params,
                runtime_params: 0,
            });
            HirExprKind::CallTaState {
                func: ta,
                state,
                args: vec![*source],
            }
        } else {
            // One width that is read at run time takes the other with it. The
            // other then reads the selected inputs itself, so it binds none
            // and keeps no default.
            HirExprKind::TaPivotDynamic {
                high: ta == TaFunc::PivotHigh,
                slot: self.allocate_synthetic_slot(Type::Float, span),
                source,
                left: Box::new(left.hir),
                right: Box::new(right.hir),
            }
        };
        self.warn_if_not_executed_every_bar(
            &format!("`{}` call", func.name),
            "this call's series state",
            span,
        );
        HirExpr {
            kind,
            ty: Type::Float,
            qualifier: Qualifier::Series,
            span,
        }
    }

    /// The folded widths that `body`, the finished script, leaves fixed for the
    /// run. `None` when these are all of them. Where two widths have one site,
    /// both have to be fixed.
    pub(crate) fn settled_widths(&self, body: &[HirStmt]) -> Option<HashSet<Site>> {
        let widths = self.folded_widths.iter();
        // Few scripts have a width that reads a variable, and fewer one that a
        // `:=` can change. Only those need the proof.
        let none = vec![false; self.symbols.len()];
        if widths.clone().all(|width| reads_only(&width.hir, &none)) {
            return None;
        }
        let script = Script::new(&self.symbols, body);
        let unsettled = |never: &[bool]| -> HashSet<&Site> {
            let settled = script.settled(never);
            let changing = widths
                .clone()
                .filter(|width| !reads_only(&width.hir, &settled));
            changing.map(|width| &width.site).collect()
        };
        if unsettled(&vec![false; script.blocks.len()]).is_empty() {
            return None;
        }
        let unsettled = unsettled(&script.never_run());
        if unsettled.is_empty() {
            return None;
        }
        let sites = widths.map(|width| &width.site);
        let kept = sites.filter(|site| !unsettled.contains(site));
        Some(kept.cloned().collect())
    }
}

/// The rounds of the proof. A fact that rests on one from further down the
/// script takes a round of its own, so this bounds the time that a long chain
/// of them can take. A proof that stops early proves less, never something
/// wrong.
const MAX_ROUNDS: usize = 64;

/// A finished script as the proof reads it.
struct Script<'a> {
    symbols: &'a [Symbol],
    /// The script itself, and then every block after the one around it.
    blocks: Vec<Block<'a>>,
    /// The stores into each variable and hidden slot, by its id. A hidden slot
    /// holds a parameter, the subject or the value of a `switch`, whether a
    /// `once` has run, and the like. One that only an expression fills and
    /// reads has no store here, so nothing is known about it.
    stores: Vec<Vec<Store<'a>>>,
}

#[derive(Clone, Copy)]
struct Block<'a> {
    /// The block around this one; the script's own for the script.
    parent: usize,
    /// The block runs when this condition has this value.
    condition: Option<(&'a HirExpr, bool)>,
}

struct Store<'a> {
    block: usize,
    /// `None` where no expression gives the value, as for a loop counter.
    value: Option<&'a HirExpr>,
    /// A `:=` of the script.
    reassigns: bool,
}

impl<'a> Script<'a> {
    fn new(symbols: &'a [Symbol], body: &'a [HirStmt]) -> Self {
        let mut script = Self {
            symbols,
            blocks: Vec::new(),
            stores: symbols.iter().map(|_| Vec::new()).collect(),
        };
        let itself = Block {
            parent: 0,
            condition: None,
        };
        script.add(body, itself);
        script
    }

    fn add(&mut self, statements: &'a [HirStmt], block: Block<'a>) {
        let parent = self.blocks.len();
        self.blocks.push(block);
        let inner = |condition| Block { parent, condition };
        let store = |value, reassigns| Store {
            block: parent,
            value,
            reassigns,
        };
        // Every kind of statement is listed, so that a new one has to say what
        // it stores.
        for statement in statements {
            match statement {
                HirStmt::Assign {
                    symbol,
                    value,
                    init,
                    ..
                } => {
                    let id = symbol.0 as usize;
                    let reassigns = !init && !self.symbols[id].synthetic;
                    self.stores[id].push(store(Some(value), reassigns));
                }
                HirStmt::Destructure { targets, value, .. } => {
                    let elements = match &value.kind {
                        HirExprKind::Tuple { elements } => elements.as_slice(),
                        _ => &[],
                    };
                    for (index, target) in targets.iter().enumerate() {
                        self.stores[target.0 as usize].push(store(elements.get(index), false));
                    }
                }
                HirStmt::If {
                    cond,
                    then_branch,
                    else_branch,
                    ..
                } => {
                    self.add(then_branch, inner(Some((cond, true))));
                    self.add(else_branch, inner(Some((cond, false))));
                }
                HirStmt::While { cond, body, .. } => {
                    self.add(body, inner(Some((cond, true))));
                }
                HirStmt::For {
                    counter,
                    end_slot,
                    step_slot,
                    body,
                    ..
                } => {
                    for id in [counter.0, end_slot.0, step_slot.0] {
                        self.stores[id as usize].push(store(None, false));
                    }
                    self.add(body, inner(None));
                }
                HirStmt::SetField { .. }
                | HirStmt::Plot { .. }
                | HirStmt::Visual { .. }
                | HirStmt::Fill { .. }
                | HirStmt::RuntimeError { .. }
                | HirStmt::Log { .. }
                | HirStmt::Alert { .. }
                | HirStmt::AlertCondition { .. }
                | HirStmt::Order { .. }
                | HirStmt::Eval { .. }
                | HirStmt::Break { .. }
                | HirStmt::Continue { .. } => {}
            }
        }
    }

    /// The blocks that never run.
    fn never_run(&self) -> Vec<bool> {
        // Texts are compared by their number, not again and again.
        let mut texts: HashMap<&'a str, u32> = HashMap::new();
        let mut never = vec![false; self.blocks.len()];
        let mut known: Vec<Option<Constant>> = vec![None; self.stores.len()];
        for _ in 0..MAX_ROUNDS {
            let mut proved = false;
            for (index, block) in self.blocks.iter().enumerate() {
                let skipped = |(condition, runs): (&'a HirExpr, bool)| {
                    constant(condition, &known, &mut texts) == Some(Constant::Bool(!runs))
                };
                if !never[index] && (never[block.parent] || block.condition.is_some_and(skipped)) {
                    never[index] = true;
                    proved = true;
                }
            }
            for (id, stores) in self.stores.iter().enumerate() {
                if known[id].is_some() {
                    continue;
                }
                let mut values = stores
                    .iter()
                    .filter(|store| !never[store.block])
                    .map(|store| constant(store.value?, &known, &mut texts));
                let first = values.next().flatten();
                if first.is_some() && values.all(|value| value == first) {
                    known[id] = first;
                    proved = true;
                }
            }
            if !proved {
                break;
            }
        }
        never
    }

    /// Which variables have one value for the whole run where a folded width
    /// reads them, when the blocks in `never` do not run.
    ///
    /// Such a variable is given its value in one place, from variables of the
    /// same kind, and no `:=` changes it before a call reads it. The compiler
    /// folds none that a `:=` above the call has changed, and a `while`
    /// condition is analyzed after the body of its loop. So only a `:=` below
    /// the call matters. A `var` takes it to the next bar. Any other variable
    /// is declared again before the call runs again. A read in a `for` end
    /// bound that its loop can change is excluded from the fold beforehand
    /// ([`Analyzer::changes_during_for_end`]).
    fn settled(&self, never: &[bool]) -> Vec<bool> {
        let mut settled = vec![false; self.stores.len()];
        // A declaration reads what was declared before it, so one pass is
        // enough.
        for (id, stores) in self.stores.iter().enumerate() {
            let symbol = &self.symbols[id];
            let lasts = symbol.persistent || symbol.varip;
            let live = || stores.iter().filter(|store| !never[store.block]);
            let changes = lasts && live().any(|store| store.reassigns);
            let mut given = live().filter(|store| !store.reassigns);
            let one_value = match (given.next(), given.next()) {
                (Some(store), None) => store.value.is_some_and(|value| reads_only(value, &settled)),
                // Nothing that runs reads a variable whose declaration never
                // runs.
                (None, _) => !stores.is_empty(),
                _ => false,
            };
            settled[id] = one_value && !changes;
        }
        settled
    }
}

/// Whether `expr` reads no other variables than the `settled` ones, and no
/// value from an earlier bar.
fn reads_only(expr: &HirExpr, settled: &[bool]) -> bool {
    let mut only = true;
    visit_expr(expr, &mut |expr| match expr.kind {
        HirExprKind::ReadVar { symbol, offset: 0 } => only &= settled[symbol.0 as usize],
        HirExprKind::ReadVar { .. } | HirExprKind::ReadVarDynamic { .. } => only = false,
        _ => {}
    });
    only
}

/// A constant of the script. It borrows a text, because every round of the
/// proof reads the constants of a guard again.
#[derive(Clone, Copy, PartialEq)]
enum Constant {
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(u32),
}

impl Constant {
    /// What `op`, a comparison, `and` or `or`, gives for two constants.
    fn fold(op: BinOp, lhs: Self, rhs: Self) -> Option<Self> {
        let value = |constant| match constant {
            Constant::Bool(value) => Some(ConstValue::Bool(value)),
            Constant::Int(value) => Some(ConstValue::Int(value)),
            Constant::Float(value) => Some(ConstValue::Float(value)),
            Constant::Text(_) => None,
        };
        let result = match (op, lhs, rhs) {
            (BinOp::Eq, Constant::Text(lhs), Constant::Text(rhs)) => lhs == rhs,
            (BinOp::Ne, Constant::Text(lhs), Constant::Text(rhs)) => lhs != rhs,
            _ => match Analyzer::fold_const_binary(op, value(lhs)?, value(rhs)?)? {
                ConstValue::Bool(result) => result,
                _ => return None,
            },
        };
        Some(Constant::Bool(result))
    }
}

/// The constant that `expr` gives wherever it runs, from the `known` values of
/// the variables that it reads. Arithmetic and calls are left out: a guard of
/// constants hardly has any, and the engines have rules of their own for them.
fn constant<'a>(
    expr: &'a HirExpr,
    known: &[Option<Constant>],
    texts: &mut HashMap<&'a str, u32>,
) -> Option<Constant> {
    if let HirExprKind::ConstString(value) = &expr.kind {
        let next = texts.len() as u32;
        return Some(Constant::Text(*texts.entry(value.as_str()).or_insert(next)));
    }
    let mut of = |expr: &'a HirExpr| constant(expr, known, texts);
    match &expr.kind {
        HirExprKind::ConstBool(value) => Some(Constant::Bool(*value)),
        HirExprKind::ConstInt(value) => Some(Constant::Int(*value)),
        HirExprKind::ConstFloat(value) => value.is_finite().then_some(Constant::Float(*value)),
        HirExprKind::ReadVar { symbol, offset: 0 } => known[symbol.0 as usize],
        HirExprKind::IntToFloat(operand) => match of(operand)? {
            Constant::Int(value) => Some(Constant::Float(value as f64)),
            _ => None,
        },
        HirExprKind::Unary { op, operand } => match (op, of(operand)?) {
            (UnOp::Not, Constant::Bool(value)) => Some(Constant::Bool(!value)),
            (UnOp::Neg, Constant::Int(value)) => value.checked_neg().map(Constant::Int),
            (UnOp::Neg, Constant::Float(value)) => Some(Constant::Float(-value)),
            _ => None,
        },
        HirExprKind::Binary {
            op: op @ (BinOp::And | BinOp::Or),
            lhs,
            rhs,
        } => {
            // One side can decide the result whatever the other one is.
            let decisive = Some(Constant::Bool(*op == BinOp::Or));
            let (lhs, rhs) = (of(lhs), of(rhs));
            if lhs == decisive || rhs == decisive {
                return decisive;
            }
            Constant::fold(*op, lhs?, rhs?)
        }
        HirExprKind::Binary {
            op: op @ (BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge),
            lhs,
            rhs,
        } => Constant::fold(*op, of(lhs)?, of(rhs)?),
        HirExprKind::Ternary {
            cond,
            then_e,
            else_e,
        } => match of(cond)? {
            Constant::Bool(true) => of(then_e),
            Constant::Bool(false) => of(else_e),
            _ => None,
        },
        _ => None,
    }
}
