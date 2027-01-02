//! `ta.*` call analysis: source/length argument checking, const-argument
//! validation, the `ta.vwap` overload family, and lowering to engine-backed
//! TA state slots.

use crate::registry::TA_LENGTH_RANGE;
use crate::*;

enum TaLengthArg {
    Fixed(u32, Option<TaParamInput>),
    /// A length that the call reads, and the legal value the input defaults
    /// give it, if only they give one.
    Dynamic(HirExpr, Option<i64>),
}

/// Where a `timeframe.change` lowering comes from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TimeframeChange {
    /// A call in the script.
    Written,
    /// The anchor that a `ta.vwap(...)` call leaves out.
    ImplicitAnchor,
    /// The daily start of the variable `ta.vwap`. Its first run is a start.
    RunningDay,
}

/// How a run-constant integer TA parameter follows the selected inputs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TaParamInput {
    /// One input, optionally negated.
    Direct(u32, bool),
    /// A direct input whose engine window is checked when its chart call runs.
    DirectOnCall(u32, bool),
    /// An integer formula over inputs.
    Formula(Vec<pinewasm_hir::TaFormulaOp>),
    /// A formula whose value is checked when its chart call runs.
    FormulaOnCall(Vec<pinewasm_hir::TaFormulaOp>),
    /// Not at all: it keeps this value, which the input defaults give
    /// (`W0010`).
    Default(i64),
}

impl TaParamInput {
    fn direct(input: u32, negated: bool, on_call: bool) -> Self {
        if on_call {
            Self::DirectOnCall(input, negated)
        } else {
            Self::Direct(input, negated)
        }
    }

    fn formula(ops: Vec<pinewasm_hir::TaFormulaOp>, on_call: bool) -> Self {
        if on_call {
            Self::FormulaOnCall(ops)
        } else {
            Self::Formula(ops)
        }
    }
}

#[derive(Default)]
pub(crate) struct IntArgumentMode {
    pub(crate) allow_runtime: bool,
    pub(crate) validate_direct_input_on_call: bool,
    /// A pivot width. A float literal gives its whole part. A width with no
    /// compile-time value may be read at run time, as with `allow_runtime`. One
    /// that has a value takes it, and no fixed use is recorded: `pivots.rs`
    /// decides on the finished script whether it is fixed.
    pub(crate) pivot_width: bool,
    /// A `simple` int that the call can read when it runs. An argument with no
    /// compile-time value, or with one that only the input defaults give, takes
    /// that route ([`IntArgument::OnCall`]). It is still a fixed use: a
    /// `simple` value does not change between bars.
    pub(crate) simple_runtime: bool,
    /// The run-time window of `allow_runtime` gives the values of the fixed
    /// form and compiled modules hold it (`ta.wma`, `ta.mom`, `ta.roc`). It
    /// then takes what `simple_runtime` would leave to the call.
    pub(crate) window_equals_fixed: bool,
}

/// The outcome of [`Analyzer::ta_float_argument`].
#[derive(Debug)]
pub(crate) enum FloatArgument {
    /// A compile-time value, and the direct input it follows, if any, with
    /// whether the value is the input's negation.
    Fixed(f64, Option<(u32, bool)>),
    /// A number that the call reads each time it runs.
    Runtime(HirExpr),
}

/// The numbers a float parameter of a `ta.*` call takes.
#[derive(Clone, Copy)]
pub(crate) struct FloatParameter {
    pub(crate) positive: bool,
    /// The strongest qualifier Pine gives the parameter.
    pub(crate) limit: Qualifier,
}

/// The outcome of [`Analyzer::resolve_int_argument`].
pub(crate) enum IntArgument {
    /// A compile-time value, with the selected inputs it follows, if any.
    Fixed(i64, Option<TaParamInput>),
    /// Rejected; the diagnostic, if any, has been reported.
    Rejected,
    /// An int argument that a run-time window reads on every call, with the
    /// legal value the input defaults give it, if only they give one.
    Runtime(HirExpr, Option<i64>),
    /// An int that the call reads when it runs and that does not change
    /// between bars, with the value the input defaults give, if they give a
    /// legal one.
    OnCall(HirExpr, Option<i64>),
}

/// The outcome of [`Analyzer::build_ta_engine_call`].
pub(crate) enum EngineCall {
    /// A fixed-parameter engine call over its allocated TA state.
    State(TaFunc, u32, Vec<HirExpr>),
    /// A call whose length a run-time window reads.
    RuntimeLength {
        source: Box<HirExpr>,
        length: Box<HirExpr>,
        /// The legal length the input defaults give, if only they give one.
        default: Option<i64>,
    },
}

/// A number folded at compile time for a fixed `ta.*` argument.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct KnownNumber {
    /// `InputValue::Int` or `InputValue::Float`, exactly as the run-time
    /// value would be: `7 / 2` is `Float(3.5)`, `8 / 2` is `Int(4)` and
    /// `math.round(7 / 2)` is `Int(4)`.
    pub(crate) value: InputValue,
    /// The value reads an input's default, so a selected input does not
    /// change it (`W0010`).
    pub(crate) uses_input_default: bool,
    /// The value may be baked into a fixed float argument. False for an int
    /// that only a parameter or symbol stamp carries (it may come from a
    /// `series` parameter) and for a negated int calculation that reads a
    /// variable (its int negation can overflow at run time).
    pub(crate) float_ok: bool,
}

impl KnownNumber {
    fn literal(value: InputValue) -> Self {
        Self {
            value,
            uses_input_default: false,
            float_ok: true,
        }
    }

    /// The value as a float, for a fixed float argument.
    pub(crate) fn as_f64(&self) -> Option<f64> {
        known_f64(&self.value)
    }

    /// The whole part of the value, truncated toward zero, for a fixed int
    /// argument; `None` outside the int range.
    pub(crate) fn whole_part(&self) -> Option<i64> {
        match self.value {
            InputValue::Int(value) => Some(value),
            InputValue::Float(value) => match int_of(value.trunc())? {
                InputValue::Int(value) => Some(value),
                _ => None,
            },
            _ => None,
        }
    }
}

fn known_f64(value: &InputValue) -> Option<f64> {
    match value {
        InputValue::Int(value) => Some(*value as f64),
        InputValue::Float(value) => Some(*value),
        _ => None,
    }
}

fn known_float(value: f64) -> Option<InputValue> {
    value.is_finite().then_some(InputValue::Float(value))
}

/// The int a whole float converts to, mirroring the VM's `f64_to_int`: `na`
/// (here `None`) outside `[i64::MIN, i64::MAX)`, since `i64::MAX as f64` is
/// 2^63.
fn int_of(value: f64) -> Option<InputValue> {
    (value >= i64::MIN as f64 && value < i64::MAX as f64).then_some(InputValue::Int(value as i64))
}

/// Pine `int / int` as the VM computes it: the exact quotient as an int when
/// nothing remains, the float quotient otherwise, `None` (`na`) on a zero
/// divisor or overflow.
fn pine_int_div(lhs: i64, rhs: i64) -> Option<InputValue> {
    let quotient = lhs.checked_div(rhs)?;
    if lhs.checked_rem(rhs)? == 0 {
        Some(InputValue::Int(quotient))
    } else {
        known_float(lhs as f64 / rhs as f64)
    }
}

/// Whether [`Analyzer::fold_known_pure_call`] folds `func` with `arity`
/// arguments.
fn is_known_pure_call(func: PureFunc, arity: usize) -> bool {
    match func {
        PureFunc::CastInt
        | PureFunc::CastFloat
        | PureFunc::MathFloor
        | PureFunc::MathCeil
        | PureFunc::MathRound
        | PureFunc::MathAbs
        | PureFunc::MathSqrt => arity == 1,
        PureFunc::MathMin | PureFunc::MathMax => arity >= 2,
        _ => false,
    }
}

impl<'r> Analyzer<'r> {
    /// Track only the integer forms that TA length positions support.
    pub(crate) fn ast_ta_input(&self, expr: &ast::Expr) -> Option<(u32, bool)> {
        match expr {
            ast::Expr::Group { inner, .. } => self.ast_ta_input(inner),
            ast::Expr::Unary {
                op: ast::UnaryOp::Neg,
                operand,
                ..
            } => self
                .ast_ta_input(operand)
                .map(|(input, negated)| (input, !negated)),
            ast::Expr::Ident(name) => {
                let symbol = self.lookup_variable(&name.name)?;
                if self.changes_during_for_end(symbol) {
                    return None;
                }
                self.ta_int_inputs.get(&symbol).copied()
            }
            _ => None,
        }
    }

    /// Whether a length expression reads a name declared `series`. Such a
    /// length can still be known at compile time (a helper parameter bound to
    /// a constant argument), but it is not a `simple int`.
    fn ast_reads_series_name(&self, expr: &ast::Expr) -> bool {
        self.ast_reads_name(expr, &|symbol| {
            self.symbols[symbol.0 as usize].qualifier > Qualifier::Simple
        })
    }

    /// Whether a length expression reads a name that `wanted` accepts.
    fn ast_reads_name(&self, expr: &ast::Expr, wanted: &dyn Fn(SymbolId) -> bool) -> bool {
        match expr {
            ast::Expr::Group { inner, .. } => self.ast_reads_name(inner, wanted),
            ast::Expr::Unary { operand, .. } => self.ast_reads_name(operand, wanted),
            ast::Expr::Binary { lhs, rhs, .. } => {
                self.ast_reads_name(lhs, wanted) || self.ast_reads_name(rhs, wanted)
            }
            ast::Expr::Ident(name) => self.lookup_variable(&name.name).is_some_and(wanted),
            ast::Expr::Call { args, .. } => args
                .iter()
                .any(|arg| self.ast_reads_name(&arg.value, wanted)),
            _ => false,
        }
    }

    /// Whether a length known only through a `math.max`, `math.min` or `nz`
    /// call keeps the run-time route its function has. That route checks the
    /// length when the call runs; the fixed form checks it before the first
    /// bar and counts on one execution a bar. So the fixed form takes over
    /// only where a loop does not repeat the call, the input defaults give a
    /// length inside `min..=max`, no later `:=` changes a persistent name the
    /// length reads, a formula follows every other selection, and no selection
    /// turns off a call behind a condition by a length below `min`
    /// (`n > 0 ? ta.sma(close, nz(n)) : close`). The secondary context of a
    /// request, and the host, have no run-time window to keep.
    fn keeps_runtime_length(&self, length: &ast::Expr, (min, max): (i64, i64)) -> bool {
        let Some((value, uses_input_default)) = self.ast_known_int(length) else {
            return false;
        };
        if self.in_request_expression || !self.ast_folds_through_call(length) {
            return false;
        }
        if self.repeated_operand_depth > 0
            || !(min..=max).contains(&value)
            || self.ast_reads_name(length, &|symbol| self.symbol_is_temporal(symbol))
        {
            return true;
        }
        if !uses_input_default {
            return false;
        }
        if self.ast_reads_series_name(length) {
            return true;
        }
        self.default_derived_formula(length, value)
            .is_none_or(|ops| {
                self.call_may_be_skipped()
                    && self
                        .formula_lower_bound(&ops)
                        .is_none_or(|lowest| lowest < min)
            })
    }

    /// A persistent length can change after the call, even if its initial
    /// value is a direct input. Other lengths keep their existing route.
    fn takes_runtime_length(&self, length: &ast::Expr) -> bool {
        self.ast_reads_name(length, &|symbol| self.symbol_is_temporal(symbol))
            || (self.ast_ta_input(length).is_none()
                && (self.ast_const_int(length).is_none()
                    || self.keeps_runtime_length(length, TA_LENGTH_RANGE)))
    }

    /// Whether a length takes the run-time window of `ta.highest`, `ta.lowest`,
    /// `ta.median`, `ta.mode` or `ta.range`. The fixed and the run-time window
    /// of a statistic differ over `na` cells, and only the run-time window of
    /// an extremum can run again within a bar, as in the condition of a
    /// `while`. So a length known only through a `math.max`, `math.min` or
    /// `nz` call, which had no compile-time value before those were read,
    /// keeps the run-time window and its values. The secondary context of a request does not
    /// evaluate these functions.
    fn takes_runtime_window(&self, length: &ast::Expr) -> bool {
        self.ast_reads_name(length, &|symbol| self.symbol_is_temporal(symbol))
            || (self.ast_ta_input(length).is_none()
                && (self.ast_const_int(length).is_none() || self.ast_folds_through_call(length)))
    }

    /// Whether the call being analyzed sits in an `if` or `switch` branch, a
    /// ternary arm, the right side of `and`/`or` or the condition of a later
    /// `switch` arm.
    fn call_may_be_skipped(&self) -> bool {
        !self.assignment_controls.is_empty() || self.conditional_operand_depth > 0
    }

    /// Whether a condition that can change from bar to bar decides if the call
    /// being analyzed runs: the calls that report `W0004` or `W0008`. A branch
    /// that an input or a constant controls runs on every bar or on none, so
    /// unlike [`Self::call_may_be_skipped`] this does not count it.
    fn call_can_skip_bars(&self) -> bool {
        self.in_conditional_branch() || self.conditional_stateful_context.is_some()
    }

    /// A lower bound of a length formula over the values its inputs can be
    /// set to, from their declared `minval` or `options`. `None` is no known
    /// bound, which orders below every integer, or a remainder whose divisor
    /// a selection can set to 0. Overflow is left out: it takes a value far
    /// above the largest legal length.
    fn formula_lower_bound(&self, ops: &[pinewasm_hir::TaFormulaOp]) -> Option<i64> {
        use pinewasm_hir::TaFormulaOp;
        let int = |value: &InputValue| match value {
            InputValue::Int(value) => Some(*value),
            _ => None,
        };
        let mut stack: Vec<Option<i64>> = Vec::new();
        for op in ops {
            let lowest = match op {
                TaFormulaOp::Input(input) => {
                    let constraints = &self.inputs.get(*input as usize)?.constraints;
                    let option = constraints.options.iter().filter_map(int).min();
                    option.or_else(|| constraints.min.as_ref().and_then(int))
                }
                TaFormulaOp::Const(value) => Some(*value),
                TaFormulaOp::Neg => {
                    stack.pop()?;
                    None
                }
                TaFormulaOp::Add
                | TaFormulaOp::Sub
                | TaFormulaOp::Mul
                | TaFormulaOp::Rem
                | TaFormulaOp::Max
                | TaFormulaOp::Min => {
                    let rhs = stack.pop()?;
                    let lhs = stack.pop()?;
                    match op {
                        TaFormulaOp::Max => lhs.max(rhs),
                        TaFormulaOp::Min => lhs.min(rhs),
                        TaFormulaOp::Add => lhs.zip(rhs).and_then(|(l, r)| l.checked_add(r)),
                        TaFormulaOp::Rem if rhs < Some(1) => return None,
                        TaFormulaOp::Rem => lhs.filter(|lowest| *lowest >= 0).map(|_| 0),
                        _ => None,
                    }
                }
            };
            stack.push(lowest);
        }
        stack.pop()?
    }

    /// Whether an int parameter that follows inputs through `ops` is checked
    /// when its call runs, and not before the first bar. `value` is what the
    /// input defaults give. An illegal one says nothing about a call that a
    /// guard skips, and a selection may turn off a call that can be skipped by
    /// a value below `min`. The guard itself is not examined: it may read
    /// another input, or stand outside the function that holds the call. A
    /// selection above `max` is still rejected before the run where the
    /// inputs exclude every value below `min`. A length that a request's
    /// secondary context or the host evaluates has no chart call to check it.
    fn call_checked(
        &self,
        ops: &[pinewasm_hir::TaFormulaOp],
        value: Option<i64>,
        (min, max): (i64, i64),
    ) -> bool {
        !self.in_request_expression
            && (value.is_none_or(|value| !(min..=max).contains(&value))
                || (self.call_may_be_skipped()
                    && self
                        .formula_lower_bound(ops)
                        .is_none_or(|lowest| lowest < min)))
    }

    /// [`Self::call_checked`] for one input, optionally negated.
    fn direct_call_checked(
        &self,
        input: u32,
        negated: bool,
        value: Option<i64>,
        bounds: (i64, i64),
    ) -> bool {
        use pinewasm_hir::TaFormulaOp;
        let ops = [TaFormulaOp::Input(input), TaFormulaOp::Neg];
        self.call_checked(&ops[..=usize::from(negated)], value, bounds)
    }

    /// The formula of a length that the input defaults put outside its range,
    /// when its chart call can check it. The call's state then starts with a
    /// legal value, which no executed call uses.
    fn out_of_range_formula(
        &self,
        length: &ast::Expr,
        value: i64,
    ) -> Option<Vec<pinewasm_hir::TaFormulaOp>> {
        if self.in_request_expression {
            return None;
        }
        self.default_derived_formula(length, value)
    }

    /// `W0010`: a compile-time argument is calculated from an input, so the
    /// call keeps the value the input defaults give. One warning for each
    /// argument and value: every call of an inlined helper analyzes its body
    /// again.
    fn warn_fixed_at_input_default(
        &mut self,
        func_name: &str,
        param_name: &str,
        value: impl std::fmt::Display,
        span: Span,
    ) {
        let value = value.to_string();
        if !self.input_default_warnings.insert((span, value.clone())) {
            return;
        }
        self.warning(
            codes::W0010,
            format!(
                "`{func_name}` argument `{param_name}` is calculated from an input, so this call keeps the value the input defaults give ({value})"
            ),
            span,
            "a selected input value does not change this argument; pass the input itself to follow it",
        );
    }

    /// Report each TA argument that a `request.*()` expression keeps at the
    /// value the input defaults give (`W0010`).
    pub(crate) fn report_request_default_lengths(&mut self) {
        let mut sites = std::mem::take(&mut *self.request_default_lengths.borrow_mut());
        sites.sort_by_key(|site| (site.span.source, site.span.start, site.span.end, site.value));
        sites.dedup();
        for site in sites {
            let place = if site.follows_on_chart {
                "for another symbol than the chart's"
            } else {
                "inside this `request.*()` call"
            };
            self.warning(
                codes::W0010,
                format!(
                    "`{}` argument `{}` is calculated from an input, so {place} it keeps the value the input defaults give ({})",
                    site.func, site.param, site.value
                ),
                site.span,
                if site.external {
                    "a request for another symbol reads a host series chosen before the run, so a selected input value does not change this argument there"
                } else {
                    "this request cannot recalculate the argument from the selected inputs, so a selected input value does not change it there"
                },
            );
        }
    }

    /// Record how a TA parameter follows the selected inputs: a binding row,
    /// plus a formula row for a calculated value. One that keeps the value of
    /// the input defaults has neither, and reports that.
    pub(crate) fn push_ta_param_input(
        &mut self,
        param_input: TaParamInput,
        target: pinewasm_hir::TaInputTarget,
        span: Span,
        func: &'static str,
        param: &'static str,
    ) {
        let (input, negated) = match &param_input {
            TaParamInput::Direct(input, negated) | TaParamInput::DirectOnCall(input, negated) => {
                (*input, *negated)
            }
            TaParamInput::Formula(ops) | TaParamInput::FormulaOnCall(ops) => (
                pinewasm_hir::ta_formula_first_input(ops)
                    .expect("a TA formula reads at least one input"),
                false,
            ),
            TaParamInput::Default(value) => {
                self.request_keeps_default.set(true);
                self.warn_fixed_at_input_default(func, param, value, span);
                return;
            }
        };
        self.ta_input_bindings.push(pinewasm_hir::TaInputBinding {
            input,
            negated,
            validate_on_call: matches!(
                param_input,
                TaParamInput::DirectOnCall(..) | TaParamInput::FormulaOnCall(..)
            ),
            target,
        });
        if let TaParamInput::Formula(ops) | TaParamInput::FormulaOnCall(ops) = param_input {
            self.ta_input_formulas
                .push(pinewasm_hir::TaInputFormula { target, ops });
        }
        self.ta_input_sites
            .insert(target, crate::TaInputSite { span, func, param });
    }

    /// The formula row for a TA target, if its parameter is calculated.
    pub(crate) fn ta_input_formula(
        &self,
        target: pinewasm_hir::TaInputTarget,
    ) -> Option<&[pinewasm_hir::TaFormulaOp]> {
        self.ta_input_formulas
            .find(target)
            .map(|formula| formula.ops.as_slice())
    }

    pub(crate) fn selected_ta_int_input(&self, expr: &HirExpr) -> Option<u32> {
        if expr.ty != Type::Int || expr.qualifier > Qualifier::Simple {
            return None;
        }
        let input = self.selected_input_for_expr(expr)?;
        (self.inputs.get(input as usize)?.kind == InputKind::Int).then_some(input)
    }

    /// A stateful `ta.*` call: check the source and length arguments, then
    /// materialize the call site as [`HirExprKind::TaCall`] over its own
    /// hidden series slot.
    pub(crate) fn analyze_ta_call(
        &mut self,
        func: &BuiltinFunction,
        ta: TaFunc,
        args: &[ast::CallArg],
        span: Span,
    ) -> HirExpr {
        let param_names: Vec<&str> = func.params.iter().map(|p| p.name).collect();
        let bound = match self.bind_positional(func.name, &param_names, args, span) {
            Some(a) => a,
            None => return self.error_expr(span),
        };
        let args = bound.as_slice();
        // The slot of `ta.change` and the observations of `ta.sma` hold one
        // value per bar, which a later run on the bar replaces, so a loop may
        // repeat these calls.
        self.note_stateful(&format!("stateful `{}`", func.name), span);

        // Argument count (E0204), same rule as the other builtins.
        let required = func.params.iter().filter(|p| p.required).count();
        if args.len() < required || args.len() > func.params.len() {
            let expected = if required == func.params.len() {
                format!("{required}")
            } else {
                format!("{required} to {}", func.params.len())
            };
            self.error(
                codes::E0204,
                format!(
                    "`{}` expects {expected} argument(s), found {}",
                    func.name,
                    args.len()
                ),
                span,
                format!("expected {expected} argument(s)"),
            );
            for arg in args {
                let _ = self.analyze_expr(arg);
            }
            return self.error_expr(span);
        }

        // A `series` length declaration is the run-time window route
        // (`ta.sma`'s `WINDOW_MEAN_DYNAMIC`).
        let runtime_length = func.params[1].max_qualifier == Qualifier::Series;

        // A bare `na` keeps its float context. Change preserves a typed
        // source so int endpoints never round through float before subtraction.
        let source_param = &func.params[0];
        let source = self.analyze_expr_expecting(args[0], Some(&Type::Float));
        if source.ty.is_error() {
            // Still validate a present length so both problems surface.
            if let Some(arg) = args.get(1) {
                let _ = self.ta_length_argument(func, &func.params[1], arg, runtime_length);
            }
            return self.error_expr(span);
        }
        let change = ta == TaFunc::Change;
        if !(is_numeric(&source.ty) || (change && source.ty == Type::Bool)) {
            let expected = if change {
                source_param.type_rule.describe()
            } else {
                &source_param.ty.describe()
            };
            self.error(
                codes::E0205,
                format!(
                    "`{}` argument `{}` must be {}, found {}",
                    func.name,
                    source_param.name,
                    expected,
                    source.ty.describe()
                ),
                args[0].span(),
                format!("expected {expected}"),
            );
            return self.error_expr(span);
        }
        if source.qualifier > source_param.max_qualifier {
            self.error(
                codes::E0206,
                format!(
                    "`{}` argument `{}` must be {} or weaker, found {}",
                    func.name,
                    source_param.name,
                    source_param.max_qualifier.describe(),
                    source.qualifier.describe()
                ),
                args[0].span(),
                format!("expected a {} value", source_param.max_qualifier.describe()),
            );
            return self.error_expr(span);
        }
        let source = if change {
            source
        } else {
            Self::coerce_int_to_float(source)
        };
        let result_ty = source.ty.clone();

        // Length: an int literal within the parameter's declared range, or
        // the declared default when omitted.
        let length_param = &func.params[1];
        let length = match args.get(1) {
            None => TaLengthArg::Fixed(
                length_param
                    .default_int
                    .expect("optional ta length declares a default") as u32,
                None,
            ),
            Some(arg) => match self.ta_length_argument(func, length_param, arg, runtime_length) {
                Some(v) => v,
                None => return self.error_expr(span),
            },
        };

        self.warn_if_not_executed_every_bar(
            &format!("`{}` call", func.name),
            "this call's series state",
            span,
        );

        let slot = self.allocate_synthetic_slot(result_ty.clone(), span);
        let target = match ta {
            TaFunc::Sma => pinewasm_hir::TaInputTarget::Sma { slot: slot.0 },
            TaFunc::Change => pinewasm_hir::TaInputTarget::Change { slot: slot.0 },
            _ => unreachable!("slot-based TA function"),
        };
        if let TaLengthArg::Dynamic(_, Some(default)) = &length {
            let site = crate::TaInputSite {
                span: args[1].span(),
                func: func.name,
                param: length_param.name,
            };
            self.keep_input_default(target, *default, site);
        }
        if let TaLengthArg::Fixed(_, param_input) = &length {
            if let Some(param_input) = param_input.clone() {
                let arg_span = args.get(1).map_or(span, |arg| arg.span());
                self.push_ta_param_input(
                    param_input,
                    target,
                    arg_span,
                    func.name,
                    length_param.name,
                );
            }
        }
        HirExpr {
            kind: match length {
                TaLengthArg::Fixed(length, _) => HirExprKind::TaCall {
                    func: ta,
                    slot,
                    source: Box::new(source),
                    length,
                },
                TaLengthArg::Dynamic(length, _) => HirExprKind::TaCallDynamic {
                    func: ta,
                    slot,
                    source: Box::new(source),
                    length: Box::new(length),
                },
            },
            ty: result_ty,
            qualifier: Qualifier::Series,
            span,
        }
    }

    /// Check a `ta.*` length argument: it must be an int literal or a direct
    /// scalar int input (groups and a leading unary minus are unwrapped)
    /// within the parameter's declared inclusive range. Violations are
    /// `E0219` with the exact reason; returns `None` after reporting. A direct
    /// input also returns its declaration ID so host overrides keep the same
    /// TA-state binding as an input forwarded through a variable.
    fn ta_length_argument(
        &mut self,
        func: &BuiltinFunction,
        param: &ParamSpec,
        arg: &ast::Expr,
        allow_dynamic: bool,
    ) -> Option<TaLengthArg> {
        let (min, max) = param
            .int_literal_range
            .expect("ta length parameters declare a literal range");
        let e0219 = |analyzer: &mut Self, reason: String, label: &str| {
            analyzer.error(
                codes::E0219,
                format!("invalid `{}` length: {reason}", func.name),
                arg.span(),
                label,
            );
            None
        };

        let mut expr = arg;
        while let ast::Expr::Group { inner, .. } = expr {
            expr = inner;
        }
        // A negative literal parses as unary minus around a number.
        let (negated, literal) = match expr {
            ast::Expr::Unary {
                op: ast::UnaryOp::Neg,
                operand,
                ..
            } => {
                let mut inner = operand.as_ref();
                while let ast::Expr::Group { inner: i, .. } = inner {
                    inner = i;
                }
                (true, inner)
            }
            other => (false, other),
        };
        match literal {
            ast::Expr::Int { value, .. } => {
                let value = if negated {
                    value.checked_neg()
                } else {
                    Some(*value)
                };
                match value {
                    Some(value) if value < min => e0219(
                        self,
                        format!("must be at least {min}, found {value}"),
                        "length is too small",
                    ),
                    Some(value) if value > max => e0219(
                        self,
                        format!("must be at most {max}, found {value}"),
                        "length is too large",
                    ),
                    Some(value) => Some(TaLengthArg::Fixed(value as u32, None)),
                    None => e0219(
                        self,
                        format!("must be at least {min}"),
                        "length is too small",
                    ),
                }
            }
            ast::Expr::Float { .. } => e0219(
                self,
                "must be an int, found a float literal".to_string(),
                "write an int-form literal like `14`",
            ),
            other => {
                // Analyze once before a cached integer erases its temporal source.
                let hir = self.analyze_expr(other);
                if hir.ty.is_error() {
                    return None;
                }
                // The value known here is that of the first iteration only.
                let looped = self.loop_depth > 0 && self.loop_changes_value(&hir);
                if looped && !allow_dynamic {
                    return e0219(
                        self,
                        "must stay the same, but the loop changes it".to_string(),
                        "the window size is fixed at compile time",
                    );
                }
                if param.max_qualifier == Qualifier::Simple
                    && self.limited_qualifier(&hir, Qualifier::Simple) == Qualifier::Series
                {
                    return e0219(
                        self,
                        format!("must be a simple int, found series {}", hir.ty.describe()),
                        "expected a simple, input, or const int",
                    );
                }
                if !allow_dynamic {
                    self.defer_baked_value_at(&hir, func.name, param.name, arg.span());
                }
                // A parameter of an inlined function bound to a literal
                // argument carries that value (`Symbol::const_int`), so a
                // helper function can forward its `simple int` length here.
                let known = if negated {
                    self.ast_const_int(other).and_then(i64::checked_neg)
                } else {
                    self.ast_const_int(other)
                };
                let runtime = allow_dynamic
                    && (looped
                        || self.temporal_dependencies(&hir)
                        || self.keeps_runtime_length(arg, (min, max)));
                if let Some(value) = known.filter(|_| !runtime) {
                    let direct = self.ast_ta_input(arg);
                    // A value calculated from inputs follows them through a
                    // formula; without one it keeps the value the defaults
                    // give.
                    let calculated =
                        direct.is_none() && matches!(self.ast_known_int(other), Some((_, true)));
                    let simple = hir.qualifier <= Qualifier::Simple;
                    let formula = (calculated && simple)
                        .then(|| self.default_derived_formula(arg, value))
                        .flatten();
                    if allow_dynamic
                        && calculated
                        && formula.is_none()
                        && !self.in_request_expression
                    {
                        // The call reads the length. A request for another
                        // symbol that names this call keeps the default.
                        return Some(TaLengthArg::Dynamic(
                            Self::signed_length(hir, negated, arg.span()),
                            Some(value).filter(|value| (min..=max).contains(value)),
                        ));
                    }
                    if !(min..=max).contains(&value) {
                        let input = match direct {
                            Some((input, negated))
                                if self.direct_call_checked(
                                    input,
                                    negated,
                                    Some(value),
                                    (min, max),
                                ) =>
                            {
                                Some(TaParamInput::DirectOnCall(input, negated))
                            }
                            None if calculated && simple => self
                                .out_of_range_formula(arg, value)
                                .map(TaParamInput::FormulaOnCall),
                            _ => None,
                        };
                        if input.is_some() {
                            return Some(TaLengthArg::Fixed(min as u32, input));
                        }
                    }
                    return if value < min {
                        e0219(
                            self,
                            format!("must be at least {min}, found {value}"),
                            "length is too small",
                        )
                    } else if value > max {
                        e0219(
                            self,
                            format!("must be at most {max}, found {value}"),
                            "length is too large",
                        )
                    } else {
                        if let Some((input, negated)) = direct {
                            let on_call =
                                self.direct_call_checked(input, negated, Some(value), (min, max));
                            return Some(TaLengthArg::Fixed(
                                value as u32,
                                Some(TaParamInput::direct(input, negated, on_call)),
                            ));
                        }
                        if calculated {
                            if let Some(ops) = formula {
                                let on_call = self.call_checked(&ops, Some(value), (min, max));
                                return Some(TaLengthArg::Fixed(
                                    value as u32,
                                    Some(TaParamInput::formula(ops, on_call)),
                                ));
                            }
                            if allow_dynamic {
                                // The chart reads this length when the call
                                // runs, and so does a requested program.
                                self.request_keeps_default.set(true);
                            }
                            self.warn_fixed_at_input_default(
                                func.name,
                                param.name,
                                value,
                                arg.span(),
                            );
                        }
                        Some(TaLengthArg::Fixed(value as u32, None))
                    };
                }
                // The normal analysis above already surfaced argument errors.
                if let Some(input) = self.selected_ta_int_input(&hir).filter(|_| !looped) {
                    if let InputValue::Int(default) = self.inputs[input as usize].defval {
                        let value = if negated {
                            default.checked_neg()
                        } else {
                            Some(default)
                        };
                        if self.direct_call_checked(input, negated, value, (min, max)) {
                            let length = value
                                .filter(|value| (min..=max).contains(value))
                                .unwrap_or(min);
                            return Some(TaLengthArg::Fixed(
                                length as u32,
                                Some(TaParamInput::DirectOnCall(input, negated)),
                            ));
                        }
                        let Some(value) = value else {
                            return e0219(
                                self,
                                format!("must be at least {min}"),
                                "length is too small",
                            );
                        };
                        return if value < min {
                            e0219(
                                self,
                                format!("must be at least {min}, found {value}"),
                                "length is too small",
                            )
                        } else if value > max {
                            e0219(
                                self,
                                format!("must be at most {max}, found {value}"),
                                "length is too large",
                            )
                        } else {
                            Some(TaLengthArg::Fixed(
                                value as u32,
                                Some(TaParamInput::Direct(input, negated)),
                            ))
                        };
                    }
                }
                if allow_dynamic && hir.ty == Type::Int {
                    let length = Self::signed_length(hir, negated, arg.span());
                    return Some(TaLengthArg::Dynamic(length, None));
                }
                let diag = Diagnostic::error(
                    codes::E0219,
                    format!("invalid `{}` length: must be an int literal", func.name),
                )
                .with_label(arg.span(), "the window size is fixed at compile time");
                self.diagnostics.push(Self::with_names_note(diag, arg));
                None
            }
        }
    }

    /// An **engine-backed** stateful call (`ta.ema`, `ta.rsi`, `fixnan`,
    /// `math.sum`, ...): check each argument against the engine signature,
    /// bake the const parameters into a [`TaStateDecl`], allocate the next
    /// `TaStateId` (syntactic order), and emit
    /// [`HirExprKind::CallTaState`] over the runtime operands.
    pub(crate) fn analyze_ta_engine_call(
        &mut self,
        func: &BuiltinFunction,
        ta: TaFunc,
        args: &[ast::CallArg],
        span: Span,
    ) -> HirExpr {
        let defaults = Self::ta_engine_defaults(func, span);
        let bound = match self.bind_ta_engine_args(func, &defaults, args, span) {
            Some(a) => a,
            None => return self.error_expr(span),
        };
        let args = bound.as_slice();
        if matches!(ta, TaFunc::PivotHigh | TaFunc::PivotLow) {
            return self.analyze_pivot_call(func, ta, args, span);
        }
        // Every timeframe, literal or not, is lowered onto `time(timeframe)`
        // (`analyze_timeframe_change`), which validates a literal one.
        if ta == TaFunc::TimeframeChange && args.len() <= 1 {
            return self.analyze_timeframe_change_call(args.first().copied(), span);
        }
        // The length's declared qualifier decides whether a length that has no
        // value before the first bar takes a run-time route, so the published
        // signature (`TaParam::max_qualifier`) is the one checked here.
        let length_qualifier = func.ta_length_qualifier();
        let series_length = length_qualifier == Some(Qualifier::Series);
        if series_length
            && matches!(ta, TaFunc::Highest | TaFunc::Lowest)
            && matches!(args.len(), 1 | 2)
        {
            let length = args.last().expect("checked arity");
            if self.loop_depth > 0 || self.takes_runtime_window(length) {
                return self.analyze_dynamic_extremum(func, ta, args, span);
            }
        }
        if length_qualifier == Some(Qualifier::Simple) && ta == TaFunc::Ema && args.len() == 2 {
            let length = &args[1];
            // A series parameter can carry a literal or an input binding
            // after inlining. Check its actual qualifier before either fixed
            // route can turn that value into an engine length.
            if self.ast_reads_series_name(length) {
                return self.analyze_simple_length_ema(func, args, span);
            }
            // Direct inputs bind to the engine. Calculated lengths depending
            // on input defaults use the simple-int EMA path when eligible.
            // Keep the fixed diagnostic for out-of-range calculated defaults
            // in a request's secondary context or on the host.
            let fixed = match self.ast_known_int(length) {
                Some((value, uses_input_default)) => {
                    !self.keeps_runtime_length(length, TA_LENGTH_RANGE)
                        && (!uses_input_default
                            || (self.in_request_expression
                                && !(TA_LENGTH_RANGE.0..=TA_LENGTH_RANGE.1).contains(&value)))
                }
                None => false,
            };
            if self.ast_ta_input(length).is_none() && !fixed {
                return self.analyze_simple_length_ema(func, args, span);
            }
        }
        if series_length
            && ta == TaFunc::Vwma
            && args.len() == 2
            && self.takes_runtime_length(args[1])
        {
            return self.analyze_dynamic_vwma(func, args, span);
        }
        if series_length
            && matches!(ta, TaFunc::Median | TaFunc::Mode | TaFunc::Range)
            && args.len() == 2
            && self.takes_runtime_window(args[1])
        {
            return self.analyze_dynamic_statistic(func, ta, args, span);
        }
        if ta == TaFunc::Wma && args.len() == 2 && self.loop_depth > 0 {
            return self.analyze_looped_wma(func, args, span);
        }
        if matches!(ta, TaFunc::Mom | TaFunc::Roc) && self.call_can_skip_bars() {
            return self.analyze_skipped_lag(func, ta, args, span);
        }
        // A tuple-returning function is only valid as a destructuring RHS.
        if ta.is_tuple() {
            self.diagnostics.push(
                Diagnostic::error(
                    codes::E0225,
                    format!(
                        "`{}` returns a tuple; destructure it with `[a, b, c] = {}(...)`",
                        func.name, func.name
                    ),
                )
                .with_label(
                    span,
                    "a tuple-returning call cannot be used as a scalar value",
                ),
            );
            for arg in args {
                let _ = self.analyze_expr(arg);
            }
            return self.error_expr(span);
        }
        // Other `series` lengths (WMA, momentum and ROC) use the generic run-time
        // window; the routes above already took theirs.
        let runtime_length = series_length && args.len() == 2;
        match self.build_ta_engine_call(func, ta, args, span, runtime_length) {
            Some(EngineCall::RuntimeLength {
                source,
                length,
                default,
            }) => self.finish_runtime_length(
                func,
                ta,
                (*source, *length),
                default,
                (args[1].span(), span),
            ),
            Some(EngineCall::State(resolved_ta, state, runtime_args)) => HirExpr {
                kind: HirExprKind::CallTaState {
                    func: resolved_ta,
                    state,
                    args: runtime_args,
                },
                ty: match resolved_ta {
                    TaFunc::ValueWhenInt
                    | TaFunc::FixnanInt
                    | TaFunc::MedianInt
                    | TaFunc::ModeInt
                    | TaFunc::RangeInt => Type::Int,
                    TaFunc::ValueWhenBool => Type::Bool,
                    TaFunc::ValueWhenColor => Type::Color,
                    _ => func.ret.clone(),
                },
                qualifier: Qualifier::Series,
                span,
            },
            None => self.error_expr(span),
        }
    }

    /// `timeframe.change` with or without its argument. Without it the
    /// timeframe is the chart's, as `""` is.
    fn analyze_timeframe_change_call(&mut self, arg: Option<&ast::Expr>, span: Span) -> HirExpr {
        if let Some(arg) = arg {
            return self.analyze_timeframe_change(arg, span, TimeframeChange::Written);
        }
        let chart = ast::Expr::Str {
            value: String::new(),
            span,
        };
        self.analyze_timeframe_change(&chart, span, TimeframeChange::Written)
    }

    /// `timeframe.change(timeframe)`: whether the bar opens a new bucket of
    /// `timeframe`. The call takes a `series string` timeframe and returns a
    /// `series bool`. The argument may be a series, simple, input or const
    /// string, so a computed or input timeframe is accepted.
    ///
    /// A bucket is what `time(timeframe)` opens: the interpreter's one model
    /// of timeframe buckets, which `request.security` resamples with too
    /// (`pinewasm_vm/src/resample.rs`, `TimeframeBuckets`). This crate anchors
    /// calendar-month and Monday-based-week buckets to the bar's trading day,
    /// and fixed widths to the exchange clock. So the call lowers, in ordinary
    /// statements evaluated on every execution of the call site, to
    ///
    /// ```text
    /// %tfcN_tf = <timeframe>                     // only when not a literal
    /// var int %tfcN_prev = na                    // per call site
    /// var bool %tfcN_seen = false
    /// %tfcN_bucket = time(<timeframe>)
    /// %tfcN = %tfcN_seen and (na(%tfcN_prev) or %tfcN_bucket != %tfcN_prev)
    /// %tfcN_prev := %tfcN_bucket
    /// %tfcN_seen := true
    /// ```
    ///
    /// A call needs a previous execution to report a change. A timeframe
    /// shorter than the chart's gives `na` on every bar, so the previous
    /// opening time alone cannot distinguish those bars from the first call.
    /// For [`TimeframeChange::RunningDay`] the first execution counts as a
    /// change, so there is no `%tfcN_seen`: `%tfcN_prev` is `na` then.
    ///
    /// A literal timeframe, or one that folds to a `const` string, goes to
    /// `time` as a literal so a standalone WebAssembly module can serve a
    /// fixed width. Other timeframes use a temporary read on every execution.
    ///
    /// The previous bucket is the opening time the call saw when it last
    /// executed, so a timeframe whose value changes between bars reports a
    /// change exactly when the bar's bucket under the new timeframe opens at
    /// a different time. This compiler's rule for that case is the one stated above.
    fn analyze_timeframe_change(
        &mut self,
        arg: &ast::Expr,
        span: Span,
        form: TimeframeChange,
    ) -> HirExpr {
        // The call that a compiler-supplied anchor belongs to was checked and
        // noted under its own name, at this same span.
        if form == TimeframeChange::Written
            && self.reject_stateful_in_loop("stateful `timeframe.change`", span)
        {
            let _ = self.analyze_expr(arg);
            return self.error_expr(span);
        }
        // Taken before the timeframe is analysed, so a `timeframe.change`
        // nested in it mints names of its own.
        let base = format!("%tfc{}", self.timeframe_change_counter);
        self.timeframe_change_counter += 1;
        let ident = |name: String| ast::Ident { name, span };
        let read = |name: &str| {
            ast::Expr::Ident(ast::Ident {
                name: name.to_string(),
                span,
            })
        };
        let call = |callee: &str, args: Vec<ast::Expr>| ast::Expr::Call {
            callee: ast::Ident {
                name: callee.to_string(),
                span,
            },
            args: args
                .into_iter()
                .map(|value| ast::CallArg {
                    name: None,
                    value,
                    span,
                })
                .collect(),
            type_args: Vec::new(),
            generic: false,
            span,
        };
        let binary = |op: ast::BinaryOp, lhs: ast::Expr, rhs: ast::Expr| ast::Expr::Binary {
            op,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
            span,
        };
        let declare = |name: &str, value: ast::Expr| ast::Stmt::Assign {
            name: ident(name.to_string()),
            value,
            is_var: false,
            is_varip: false,
            annotation: None,
            span,
        };

        let timeframe = if let ast::Expr::Str { .. } = arg {
            // `E0219` when the literal does not name a timeframe.
            if self
                .ta_const_timeframe("timeframe.change", "timeframe", arg)
                .is_none()
            {
                return self.error_expr(span);
            }
            arg.clone()
        } else {
            // Evaluate the timeframe once and check its type before lowering,
            // so a wrong type names `timeframe.change`, not the call it
            // lowers to.
            let tf = format!("{base}_tf");
            let tf_stmt = self.analyze_stmt(&declare(&tf, arg.clone()));
            // A `const` timeframe (an alias such as `const string TF = "D"`,
            // or a const-folding concatenation) is known at compile time:
            // validate it as the literal would be, and pass it as one.
            let folded = match &tf_stmt {
                Some(HirStmt::Assign { value, .. })
                    if value.ty == Type::String && !self.temporal_dependencies(value) =>
                {
                    match self.const_input_value_from_hir(value) {
                        Some(InputValue::String(literal)) => Some(literal),
                        _ => None,
                    }
                }
                _ => None,
            };
            if let Some(literal) = folded {
                let arg_span = arg.span();
                let literal = ast::Expr::Str {
                    value: literal,
                    span: arg_span,
                };
                if self
                    .ta_const_timeframe("timeframe.change", "timeframe", &literal)
                    .is_none()
                {
                    return self.error_expr(span);
                }
                literal
            } else {
                if let Some(stmt) = tf_stmt {
                    self.pending_stmts.push(stmt);
                }
                let Some(tf_id) = self.lookup_variable(&tf) else {
                    return self.error_expr(span);
                };
                let tf_ty = self.symbols[tf_id.0 as usize].ty.clone();
                if tf_ty.is_error() {
                    return self.error_expr(span);
                }
                if tf_ty != Type::String {
                    self.error(
                        codes::E0205,
                        format!(
                            "`timeframe.change` argument `timeframe` must be string, found {}",
                            tf_ty.describe()
                        ),
                        arg.span(),
                        "expected string",
                    );
                    return self.error_expr(span);
                }
                read(&tf)
            }
        };
        // A compiler-supplied anchor has no separate source call to warn on.
        if form == TimeframeChange::Written {
            self.warn_if_not_executed_every_bar(
                "`timeframe.change` call",
                "this call's series state",
                span,
            );
        }

        let prev = format!("{base}_prev");
        let seen = format!("{base}_seen");
        let bucket = format!("{base}_bucket");
        let changed = base;
        let mut opens = binary(
            ast::BinaryOp::Or,
            call("na", vec![read(&prev)]),
            binary(ast::BinaryOp::Ne, read(&bucket), read(&prev)),
        );
        let needs_seen = form != TimeframeChange::RunningDay;
        if needs_seen {
            opens = binary(ast::BinaryOp::And, read(&seen), opens);
        }
        let mut lowered = vec![
            ast::Stmt::Assign {
                name: ident(prev.clone()),
                value: ast::Expr::Na { span },
                is_var: true,
                is_varip: false,
                annotation: Some(ast::TypeAnnotation {
                    kind: ast::AnnotationKind::Scalar(ast::AnnotatedType::Int),
                    qualifier: None,
                    span,
                }),
                span,
            },
            // The bucket's opening time: opening times taken under
            // different timeframes stay comparable when the timeframe
            // changes between bars.
            declare(&bucket, call("time", vec![timeframe])),
            declare(&changed, opens),
            ast::Stmt::Reassign {
                name: ident(prev),
                value: read(&bucket),
                span,
            },
        ];
        if needs_seen {
            lowered.insert(
                1,
                ast::Stmt::Assign {
                    name: ident(seen.clone()),
                    value: ast::Expr::Bool { value: false, span },
                    is_var: true,
                    is_varip: false,
                    annotation: None,
                    span,
                },
            );
            lowered.push(ast::Stmt::Reassign {
                name: ident(seen),
                value: ast::Expr::Bool { value: true, span },
                span,
            });
        }
        for stmt in &lowered {
            if let Some(stmt) = self.analyze_stmt(stmt) {
                self.pending_stmts.push(stmt);
            }
        }
        self.analyze_expr(&read(&changed))
    }

    /// `ta.wma` in a loop. Only its run-time window holds one observation per
    /// bar, which a later run on the bar replaces; the state of the fixed form
    /// advances on every run. Both give the same mean.
    fn analyze_looped_wma(
        &mut self,
        func: &BuiltinFunction,
        args: &[&ast::Expr],
        span: Span,
    ) -> HirExpr {
        self.note_stateful(&format!("stateful `{}`", func.name), span);
        let Some((source, _)) = self.ta_source_argument(func.name, "source", args[0]) else {
            return self.error_expr(span);
        };
        let length = self.analyze_expr(args[1]);
        if length.ty.is_error() || !self.looped_length_is_legal(func, args[1], &length) {
            return self.error_expr(span);
        }
        if length.ty != Type::Int {
            self.e0219(
                func.name,
                "length",
                format!("must be an int, found {}", length.ty.describe()),
                args[1].span(),
            );
            return self.error_expr(span);
        }
        self.finish_dynamic_statistic(func, TaFunc::Wma, source, length, span)
    }

    /// A run-time window checks its length when it runs. In a loop it also
    /// stands for a call with a constant length, whose range is checked here
    /// as it is outside a loop. Returns whether the length is not out of range.
    fn looped_length_is_legal(
        &mut self,
        func: &BuiltinFunction,
        length: &ast::Expr,
        value: &HirExpr,
    ) -> bool {
        if self.loop_changes_value(value) {
            return true;
        }
        let (min, max) = TA_LENGTH_RANGE;
        let Some((value, false)) = self.ast_known_int(length).filter(|_| self.loop_depth > 0)
        else {
            return true;
        };
        if (min..=max).contains(&value)
            || self.ast_reads_name(length, &|symbol| self.symbol_is_temporal(symbol))
        {
            return true;
        }
        let bound = if value < min {
            format!("must be at least {min}, found {value}")
        } else {
            format!("must be at most {max}, found {value}")
        };
        self.e0219(func.name, "length", bound, length.span());
        false
    }

    fn analyze_dynamic_extremum(
        &mut self,
        func: &BuiltinFunction,
        ta: TaFunc,
        args: &[&ast::Expr],
        span: Span,
    ) -> HirExpr {
        // The run-time window holds one observation per bar, which a later run
        // on the bar replaces.
        self.note_stateful(&format!("stateful `{}`", func.name), span);
        let source = if args.len() == 2 {
            match self.ta_source_argument(func.name, "source", args[0]) {
                Some((source, _)) => source,
                None => return self.error_expr(span),
            }
        } else {
            let series = if ta == TaFunc::Highest {
                BuiltinSeries::High
            } else {
                BuiltinSeries::Low
            };
            HirExpr {
                kind: HirExprKind::ReadBuiltin { series, offset: 0 },
                ty: Type::Float,
                qualifier: Qualifier::Series,
                span,
            }
        };
        let length_arg = args.last().expect("checked arity");
        let length = self.analyze_expr(length_arg);
        if length.ty.is_error() || !self.looped_length_is_legal(func, length_arg, &length) {
            return self.error_expr(span);
        }
        if length.ty != Type::Int {
            self.e0219(
                func.name,
                "length",
                format!("must be an int, found {}", length.ty.describe()),
                length_arg.span(),
            );
            return self.error_expr(span);
        }
        self.warn_if_not_executed_every_bar(
            &format!("`{}` call", func.name),
            "this call's series state",
            span,
        );
        let slot = self.allocate_synthetic_slot(Type::Float, span);
        HirExpr {
            kind: HirExprKind::TaCallDynamic {
                func: ta,
                slot,
                source: Box::new(source),
                length: Box::new(length),
            },
            ty: Type::Float,
            qualifier: Qualifier::Series,
            span,
        }
    }

    fn analyze_dynamic_statistic(
        &mut self,
        func: &BuiltinFunction,
        ta: TaFunc,
        args: &[&ast::Expr],
        span: Span,
    ) -> HirExpr {
        if self.reject_stateful_in_loop(&format!("stateful `{}`", func.name), span) {
            for arg in args {
                let _ = self.analyze_expr(arg);
            }
            return self.error_expr(span);
        }
        let Some((source, source_ty)) = self.ta_source_argument(func.name, "source", args[0])
        else {
            return self.error_expr(span);
        };
        let length = self.analyze_expr(args[1]);
        if length.ty.is_error() {
            return self.error_expr(span);
        }
        if length.ty != Type::Int {
            self.e0219(
                func.name,
                "length",
                format!("must be an int, found {}", length.ty.describe()),
                args[1].span(),
            );
            return self.error_expr(span);
        }
        let resolved = match (ta, source_ty) {
            (TaFunc::Median, Type::Int) => TaFunc::MedianInt,
            (TaFunc::Mode, Type::Int) => TaFunc::ModeInt,
            (TaFunc::Range, Type::Int) => TaFunc::RangeInt,
            _ => ta,
        };
        self.finish_dynamic_statistic(func, resolved, source, length, span)
    }

    /// The run-time window of an engine function, for a call whose length has the
    /// value `default` with the input defaults. `spans` are those of the length
    /// and of the call. Kept out of the frame that nested calls repeat.
    #[inline(never)]
    fn finish_runtime_length(
        &mut self,
        func: &BuiltinFunction,
        ta: TaFunc,
        (source, length): (HirExpr, HirExpr),
        default: Option<i64>,
        spans: (Span, Span),
    ) -> HirExpr {
        let call = self.finish_dynamic_statistic(func, ta, source, length, spans.1);
        if let (Some(default), HirExprKind::TaCallDynamic { slot, .. }) = (default, &call.kind) {
            // A request for another symbol that names this call keeps the
            // default. The slot of a window names its call.
            let target = pinewasm_hir::TaInputTarget::Sma { slot: slot.0 };
            let site = crate::TaInputSite {
                span: spans.0,
                func: func.name,
                param: "length",
            };
            self.keep_input_default(target, default, site);
        }
        call
    }

    /// Emit a run-time-length window call over an analyzed source and int
    /// length: the not-every-bar warning, the hidden source slot, and the
    /// [`HirExprKind::TaCallDynamic`] node.
    fn finish_dynamic_statistic(
        &mut self,
        func: &BuiltinFunction,
        resolved: TaFunc,
        source: HirExpr,
        length: HirExpr,
        span: Span,
    ) -> HirExpr {
        debug_assert_eq!(length.ty, Type::Int);
        self.warn_if_not_executed_every_bar(
            &format!("`{}` call", func.name),
            "this call's series state",
            span,
        );
        let slot = self.allocate_synthetic_slot(Type::Float, span);
        HirExpr {
            kind: HirExprKind::TaCallDynamic {
                func: resolved,
                slot,
                source: Box::new(source),
                length: Box::new(length),
            },
            ty: if matches!(
                resolved,
                TaFunc::MedianInt | TaFunc::ModeInt | TaFunc::RangeInt
            ) {
                Type::Int
            } else {
                Type::Float
            },
            qualifier: Qualifier::Series,
            span,
        }
    }

    /// `ta.mom` or `ta.roc` behind a condition that can skip bars. Like
    /// `source[length]`, the past value is the last one the call stored as of
    /// `length` bars ago, so the call reads the history of a slot. The engine
    /// state of the other form counts the bars that ran the call.
    ///
    /// Momentum is the difference that `ta.change` calculates. The rate of
    /// change needs the past value twice, and a length that follows an input
    /// may size only one read, so a second slot holds that value for the bar.
    #[inline(never)]
    fn analyze_skipped_lag(
        &mut self,
        func: &BuiltinFunction,
        ta: TaFunc,
        args: &[&ast::Expr],
        span: Span,
    ) -> HirExpr {
        if !self.check_engine_call(func, args, span) {
            return self.error_expr(span);
        }
        let param = &func.ta_engine.as_ref().expect("checked signature")[1];
        let TaParamKind::ConstInt { min, max, .. } = param.kind else {
            unreachable!("the second parameter of a lag is its length");
        };
        let source = self.ta_source_argument(func.name, "source", args[0]);
        let mode = IntArgumentMode {
            allow_runtime: true,
            validate_direct_input_on_call: false,
            pivot_width: false,
            simple_runtime: true,
            window_equals_fixed: true,
        };
        let length = self.ta_int_argument(func.name, param.name, args[1], min..=max, true, mode);
        let Some((source, _)) = source else {
            return self.error_expr(span);
        };
        let float = |kind| HirExpr {
            kind,
            ty: Type::Float,
            qualifier: Qualifier::Series,
            span,
        };
        let read = |slot: SeriesSlot| {
            float(HirExprKind::ReadVar {
                symbol: SymbolId(slot.0),
                offset: 0,
            })
        };
        let slot = self.allocate_synthetic_slot(Type::Float, span);
        let length = match length {
            IntArgument::Rejected => return self.error_expr(span),
            IntArgument::Fixed(length, input) => {
                if let Some(input) = input {
                    self.push_ta_param_input(
                        input,
                        pinewasm_hir::TaInputTarget::Change { slot: slot.0 },
                        args[1].span(),
                        func.name,
                        param.name,
                    );
                }
                Ok(length as u32)
            }
            // No request for another symbol evaluates a call that can be
            // skipped, so none needs the default.
            IntArgument::Runtime(length, _) => Err(Box::new(length)),
            IntArgument::OnCall(..) => unreachable!("the history read takes every length"),
        };
        self.warn_if_not_executed_every_bar(
            &format!("`{}` call", func.name),
            "this call's series state",
            span,
        );
        if ta == TaFunc::Mom {
            let func = TaFunc::Change;
            let source = Box::new(source);
            return float(match length {
                Ok(length) => HirExprKind::TaCall {
                    func,
                    slot,
                    source,
                    length,
                },
                Err(length) => HirExprKind::TaCallDynamic {
                    func,
                    slot,
                    source,
                    length,
                },
            });
        }
        debug_assert_eq!(ta, TaFunc::Roc);
        let binary = |op, lhs, rhs| {
            float(HirExprKind::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            })
        };
        let past = self.allocate_synthetic_slot(Type::Float, span);
        // Each form stores the source, then gives the value `length` bars
        // back. Loop tests and requests know both as calls that keep state.
        let source = Box::new(source);
        let earlier = float(match length {
            Ok(offset) => HirExprKind::MaterializeHistory {
                slot,
                expr: source,
                offset,
            },
            Err(length) => HirExprKind::TaCallDynamic {
                func: TaFunc::ValueWhen,
                slot,
                source,
                length,
            },
        });
        let change = binary(BinOp::Sub, read(slot), read(past));
        let hundred = float(HirExprKind::ConstFloat(100.0));
        let scaled = binary(BinOp::Mul, hundred, change);
        float(HirExprKind::EvalSequence {
            bindings: vec![(past, earlier)],
            result: Box::new(binary(BinOp::Div, scaled, read(past))),
        })
    }

    fn analyze_simple_length_ema(
        &mut self,
        func: &BuiltinFunction,
        args: &[&ast::Expr],
        span: Span,
    ) -> HirExpr {
        if self.reject_stateful_in_loop("stateful `ta.ema`", span) {
            for arg in args {
                let _ = self.analyze_expr(arg);
            }
            return self.error_expr(span);
        }
        let Some((source, _)) = self.ta_source_argument(func.name, "source", args[0]) else {
            return self.error_expr(span);
        };
        let length = self.analyze_expr(args[1]);
        let found = self.limited_qualifier(&length, Qualifier::Simple);
        self.defer_temporal_fixedness_at(&length, func.name, "length", args[1].span());
        if length.ty.is_error() {
            return self.error_expr(span);
        }
        if length.ty != Type::Int || found > Qualifier::Simple {
            self.error(
                codes::E0219,
                format!(
                    "invalid `{}` argument `length`: must be a simple int, found {} {}",
                    func.name,
                    found.describe(),
                    length.ty.describe()
                ),
                args[1].span(),
                "expected a simple, input, or const int",
            );
            return self.error_expr(span);
        }
        self.warn_if_not_executed_every_bar("`ta.ema` call", "this call's series state", span);
        let slot = self.allocate_synthetic_slot(Type::Float, span);
        if let Some((default_length, true)) = self.ast_known_int(args[1]) {
            self.input_default_ema_lengths.insert(slot, default_length);
            if let Some(ops) = self.default_derived_formula(args[1], default_length) {
                self.input_formula_ema_lengths.insert(slot, ops);
            }
        }
        HirExpr {
            kind: HirExprKind::TaCallDynamic {
                func: TaFunc::Ema,
                slot,
                source: Box::new(source),
                length: Box::new(length),
            },
            ty: Type::Float,
            qualifier: Qualifier::Series,
            span,
        }
    }

    /// A series-length VWMA divides independently sampled weighted-source
    /// and volume means. Materialize the source and length once: either may
    /// have effects. Missing source skips a product observation while the
    /// denominator still observes that bar's volume.
    fn analyze_dynamic_vwma(
        &mut self,
        func: &BuiltinFunction,
        args: &[&ast::Expr],
        span: Span,
    ) -> HirExpr {
        if self.reject_stateful_in_loop("stateful `ta.vwma`", span) {
            for arg in args {
                let _ = self.analyze_expr(arg);
            }
            return self.error_expr(span);
        }
        let Some((source, _)) = self.ta_source_argument(func.name, "source", args[0]) else {
            return self.error_expr(span);
        };
        let length = self.analyze_expr(args[1]);
        if length.ty.is_error() {
            return self.error_expr(span);
        }
        if length.ty != Type::Int {
            self.e0219(
                func.name,
                "length",
                format!("must be an int, found {}", length.ty.describe()),
                args[1].span(),
            );
            return self.error_expr(span);
        }
        self.warn_if_not_executed_every_bar("`ta.vwma` call", "this call's series state", span);
        let source_slot = self.allocate_synthetic_slot(Type::Float, span);
        let length_slot = self.allocate_synthetic_slot(Type::Int, span);
        let product_slot = self.allocate_synthetic_slot(Type::Float, span);
        let volume_slot = self.allocate_synthetic_slot(Type::Float, span);
        let source_once = HirExpr {
            kind: HirExprKind::MaterializeHistory {
                slot: source_slot,
                expr: Box::new(source),
                offset: 0,
            },
            ty: Type::Float,
            qualifier: Qualifier::Series,
            span,
        };
        let length_once = HirExpr {
            kind: HirExprKind::MaterializeHistory {
                slot: length_slot,
                expr: Box::new(length),
                offset: 0,
            },
            ty: Type::Int,
            qualifier: Qualifier::Series,
            span,
        };
        let read_length = HirExpr {
            kind: HirExprKind::ReadVar {
                symbol: SymbolId(length_slot.0),
                offset: 0,
            },
            ty: Type::Int,
            qualifier: Qualifier::Series,
            span,
        };
        let volume = HirExpr {
            kind: HirExprKind::ReadBuiltin {
                series: BuiltinSeries::Volume,
                offset: 0,
            },
            ty: Type::Float,
            qualifier: Qualifier::Series,
            span,
        };
        let product = HirExpr {
            kind: HirExprKind::Binary {
                op: BinOp::Mul,
                lhs: Box::new(source_once),
                rhs: Box::new(volume.clone()),
            },
            ty: Type::Float,
            qualifier: Qualifier::Series,
            span,
        };
        let numerator = HirExpr {
            kind: HirExprKind::TaCallDynamic {
                func: TaFunc::Sma,
                slot: product_slot,
                source: Box::new(product),
                length: Box::new(length_once),
            },
            ty: Type::Float,
            qualifier: Qualifier::Series,
            span,
        };
        let denominator = HirExpr {
            kind: HirExprKind::TaCallDynamic {
                func: TaFunc::Sma,
                slot: volume_slot,
                source: Box::new(volume),
                length: Box::new(read_length),
            },
            ty: Type::Float,
            qualifier: Qualifier::Series,
            span,
        };
        HirExpr {
            kind: HirExprKind::Binary {
                op: BinOp::Div,
                lhs: Box::new(numerator),
                rhs: Box::new(denominator),
            },
            ty: Type::Float,
            qualifier: Qualifier::Series,
            span,
        }
    }

    /// Analyze a **tuple-returning** engine call (`ta.macd`/`ta.bb`/`ta.kc`/
    /// `ta.dmi`) in a destructuring RHS. Builds the same
    /// [`HirExprKind::CallTaState`] node as the scalar path — the multi-push
    /// happens at MIR/CSIL level, driven by
    /// [`TaFunc::engine_result_arity`] — and reports the element type and
    /// arity for the caller's arity check. Every tuple element is
    /// `series float`.
    pub(crate) fn analyze_ta_tuple_call(
        &mut self,
        func: &BuiltinFunction,
        ta: TaFunc,
        args: &[ast::CallArg],
        span: Span,
    ) -> TupleRhs {
        let defaults = Self::ta_engine_defaults(func, span);
        let bound = match self.bind_ta_engine_args(func, &defaults, args, span) {
            Some(a) => a,
            None => return TupleRhs::Error,
        };
        let args = bound.as_slice();
        match self.build_ta_engine_call(func, ta, args, span, false) {
            Some(EngineCall::RuntimeLength { .. }) => {
                unreachable!("tuple calls do not allow a run-time length")
            }
            Some(EngineCall::State(resolved_ta, state, runtime_args)) => TupleRhs::TaCall {
                call: HirExpr {
                    kind: HirExprKind::CallTaState {
                        func: resolved_ta,
                        state,
                        args: runtime_args,
                    },
                    // The node's scalar `ty` is unused (the Destructure store
                    // types come from the per-element type); keep it Void to
                    // mark the tuple shape.
                    ty: Type::Void,
                    qualifier: Qualifier::Series,
                    span,
                },
                elem_ty: Type::Float,
                arity: ta.engine_result_arity(),
            },
            None => TupleRhs::Error,
        }
    }

    /// A tuple `ta.*` call where its tuple is passed on: the last expression
    /// of a function or value branch, or a statement of its own. The call runs
    /// once and stores each result in a hidden slot; the tuple reads them.
    pub(crate) fn forward_ta_tuple(&mut self, call: TupleRhs, span: Span) -> HirExpr {
        let elements = match call {
            TupleRhs::TaCall {
                call,
                elem_ty,
                arity,
            } => {
                let targets: Vec<SymbolId> = (0..arity)
                    .map(|_| SymbolId(self.allocate_synthetic_slot(elem_ty.clone(), span).0))
                    .collect();
                let reads = targets
                    .iter()
                    .map(|&symbol| HirExpr {
                        kind: HirExprKind::ReadVar { symbol, offset: 0 },
                        ty: elem_ty.clone(),
                        qualifier: Qualifier::Series,
                        span,
                    })
                    .collect();
                self.pending_stmts.push(HirStmt::Destructure {
                    targets,
                    value: call,
                    span,
                });
                reads
            }
            TupleRhs::Elements(elements) => elements,
            TupleRhs::Error => return self.error_expr(span),
        };
        HirExpr {
            kind: HirExprKind::Tuple { elements },
            ty: Type::Void,
            qualifier: Qualifier::Series,
            span,
        }
    }

    /// Check written positions and names before binding. A named anchor
    /// without a source is still an anchor, and the missing source must be
    /// diagnosed independently.
    fn vwap_supplied(args: &[ast::CallArg], index: usize) -> bool {
        args.get(index).is_some_and(|arg| arg.name.is_none())
            || args.iter().any(|arg| {
                arg.name
                    .as_ref()
                    .is_some_and(|n| n.name == VWAP_PARAM_NAMES[index])
            })
    }

    /// Supplying the multiplier selects the tuple even when the optional
    /// anchor was skipped by name. Share this decision across all call sites.
    pub(crate) fn ta_vwap_bands(args: &[ast::CallArg]) -> bool {
        Self::vwap_supplied(args, 2)
    }

    /// Bind only the written arguments. An omitted anchor is a stateful
    /// expression in the call's context.
    fn ta_vwap_overload(ta: TaFunc, args: &[ast::CallArg]) -> BuiltinFunction {
        let mut params = vec![TaParam::new(VWAP_PARAM_NAMES[0], TaParamKind::Source)];
        if Self::vwap_supplied(args, 1) {
            params.push(TaParam::new(VWAP_PARAM_NAMES[1], TaParamKind::Condition));
        }
        if ta == TaFunc::VwapBands {
            params.push(TaParam::new(VWAP_PARAM_NAMES[2], TaParamKind::Source));
        }
        BuiltinFunction {
            name: "ta.vwap",
            params: Vec::new(),
            ret: Type::Float,
            kind: BuiltinFunctionKind::Ta(ta),
            pure_result: None,
            variadic_max: None,
            ta_engine: Some(params),
        }
    }

    fn implicit_vwap_anchor(ta: TaFunc, argc: usize) -> bool {
        matches!(
            (ta, argc),
            (TaFunc::VwapAnchored, 1) | (TaFunc::VwapBands, 2)
        )
    }

    pub(crate) fn analyze_ta_vwap_function_call(
        &mut self,
        args: &[ast::CallArg],
        span: Span,
    ) -> HirExpr {
        if !(1..=3).contains(&args.len()) {
            self.error(
                codes::E0204,
                format!("`ta.vwap` expects 1 to 3 argument(s), found {}", args.len()),
                span,
                "expected 1 to 3 argument(s)",
            );
            for arg in args {
                let _ = self.analyze_expr(&arg.value);
            }
            return self.error_expr(span);
        }
        let ta = if Self::ta_vwap_bands(args) {
            TaFunc::VwapBands
        } else {
            TaFunc::VwapAnchored
        };
        let func = Self::ta_vwap_overload(ta, args);
        self.analyze_ta_engine_call(&func, ta, args, span)
    }

    pub(crate) fn analyze_ta_vwap_tuple_call(
        &mut self,
        args: &[ast::CallArg],
        span: Span,
    ) -> TupleRhs {
        let func = Self::ta_vwap_overload(TaFunc::VwapBands, args);
        self.analyze_ta_tuple_call(&func, TaFunc::VwapBands, args, span)
    }

    /// Shared core of the engine-backed call path: reject in-loop use,
    /// check arity, align arguments to the signature, check each runtime
    /// operand and bake each const parameter, warn on not-every-bar
    /// execution, allocate the next `TaStateId`, and return
    /// `(state, runtime_args)`. Returns `None` after reporting on any error.
    /// Shared by the scalar and tuple engine-call wrappers.
    /// Bind an engine-backed builtin's call arguments (positional + named) to
    /// its engine signature's parameter names, flattening to the dense
    /// positional list [`build_ta_engine_call`] consumes.
    pub(crate) fn bind_ta_engine_args<'a>(
        &mut self,
        func: &BuiltinFunction,
        defaults: &'a [Option<ast::Expr>],
        args: &'a [ast::CallArg],
        span: Span,
    ) -> Option<Vec<&'a ast::Expr>> {
        let sig = Self::ta_engine_signature(func);
        let param_names: Vec<&str> = sig.iter().map(|p| p.name).collect();
        let defaults: Vec<Option<&ast::Expr>> = defaults.iter().map(Option::as_ref).collect();
        self.bind_positional_with_defaults(func.name, &param_names, &defaults, args, span)
    }

    fn ta_engine_signature(func: &BuiltinFunction) -> &[TaParam] {
        func.ta_engine
            .as_ref()
            .expect("engine ta functions declare a signature")
    }

    /// The defaults that [`Self::bind_ta_engine_args`] fills gaps with.
    fn ta_engine_defaults(func: &BuiltinFunction, span: Span) -> Vec<Option<ast::Expr>> {
        // Engine signatures list their required parameters last only *after*
        // an optional leading `SourceDefaulted` source (`ta.pivothigh(source =
        // high, leftbars, rightbars)`). When a named argument binds a later
        // required parameter but omits that leading source, the interior gap
        // must not be `E0204`: instead it is filled with an explicit read of
        // the parameter's default builtin series (`high`/`low`), which lowers
        // identically to the omitted-source path in `build_ta_engine_call`.
        // Every other engine optional is trailing, so it has no fillable
        // default here.
        Self::ta_engine_signature(func)
            .iter()
            .map(|p| match p.kind {
                TaParamKind::SourceDefaulted(series) => Some(ast::Expr::Ident(ast::Ident {
                    name: series.name().to_string(),
                    span,
                })),
                _ => None,
            })
            .collect()
    }

    /// Whether the code being analyzed runs exactly once on every bar, or on none
    /// because of an input or a chart property. Everything else can miss bars or
    /// repeat within one.
    fn runs_on_every_bar(&self) -> bool {
        self.loop_depth == 0
            && self.repeated_operand_depth == 0
            && !self.in_conditional_branch()
            && self.ternary_branch_depth == 0
            && self.conditional_stateful_context.is_none()
            && self.changing_controls == 0
    }

    /// Read a built-in variable that `ta.*` calculates, such as `ta.obv`, as it was
    /// `offset` bars ago.
    ///
    /// The variable has one value on every bar, wherever the script reads it. A
    /// mention that runs on every bar calculates it in place. The others read a
    /// hidden variable that is assigned once per bar, ahead of the script.
    pub(crate) fn analyze_bar_variable(
        &mut self,
        func: &BuiltinFunction,
        ta: TaFunc,
        offset: u32,
        span: Span,
    ) -> HirExpr {
        if self.runs_on_every_bar() {
            // A `var` initializer needs the value of its one bar only.
            let initializer = std::mem::replace(&mut self.in_var_initializer, false);
            let call = self.build_bar_variable(func, ta, span);
            self.in_var_initializer = initializer;
            if offset == 0 || call.ty.is_error() {
                return call;
            }
            let ty = call.ty.clone();
            let slot = self.allocate_synthetic_slot(ty.clone(), span);
            return HirExpr {
                kind: HirExprKind::MaterializeHistory {
                    slot,
                    expr: Box::new(call),
                    offset,
                },
                ty,
                qualifier: Qualifier::Series,
                span,
            };
        }
        let known = self.bar_variables.iter().find(|known| known.ta == ta);
        let symbol = match known.map(|known| known.symbol) {
            Some(symbol) => symbol,
            None => match self.declare_bar_variable(func, ta, span) {
                Some(symbol) => symbol,
                None => return self.error_expr(span),
            },
        };
        HirExpr {
            kind: HirExprKind::ReadVar { symbol, offset },
            ty: func.ret.clone(),
            qualifier: Qualifier::Series,
            span,
        }
    }

    /// Calculate the variable ahead of the script, and return the hidden variable
    /// that holds it. `None` after reporting an error.
    #[inline(never)]
    fn declare_bar_variable(
        &mut self,
        func: &BuiltinFunction,
        ta: TaFunc,
        span: Span,
    ) -> Option<SymbolId> {
        let mut statements = Vec::new();
        let (symbol, _) = self.ahead_of_script(|this| {
            let mut declared = None;
            this.analyze_into(&mut statements, |this| {
                let value = this.build_bar_variable(func, ta, span);
                if value.ty.is_error() {
                    return None;
                }
                let symbol = SymbolId(this.allocate_synthetic_slot(value.ty.clone(), span).0);
                declared = Some(symbol);
                Some(HirStmt::Assign {
                    symbol,
                    value,
                    init: true,
                    span,
                })
            });
            declared
        });
        let symbol = symbol?;
        self.bar_variables.push(BarVariable {
            ta,
            symbol,
            statements,
        });
        Some(symbol)
    }

    /// The call that calculates a variable. Bare `ta.tr` means `ta.tr(false)`. Bare
    /// `ta.vwap` is the VWAP of `hlc3` since the start of the day. The others have
    /// no operands.
    fn build_bar_variable(&mut self, func: &BuiltinFunction, ta: TaFunc, span: Span) -> HirExpr {
        if ta == TaFunc::Vwap {
            return self.build_bare_vwap_call(func, span);
        }
        let args = if ta == TaFunc::Tr {
            vec![ast::CallArg {
                name: None,
                value: ast::Expr::Bool { value: false, span },
                span,
            }]
        } else {
            Vec::new()
        };
        self.analyze_ta_engine_call(func, ta, &args, span)
    }

    /// Build the bare **variable** `ta.vwap`: the anchored engine call over
    /// `hlc3`, which starts again each day and has a value from its first run
    /// on.
    fn build_bare_vwap_call(&mut self, func: &BuiltinFunction, span: Span) -> HirExpr {
        let source = HirExpr {
            kind: HirExprKind::ReadBuiltin {
                series: BuiltinSeries::Hlc3,
                offset: 0,
            },
            ty: Type::Float,
            qualifier: Qualifier::Series,
            span,
        };
        let day = ast::Expr::Str {
            value: "1D".into(),
            span,
        };
        let anchor = self.analyze_timeframe_change(&day, span, TimeframeChange::RunningDay);
        if anchor.ty.is_error() {
            return self.error_expr(span);
        }
        let state = self.ta_states.len() as u32;
        self.ta_states.push(TaStateDecl {
            func: TaFunc::VwapAnchored,
            params: Vec::new(),
            runtime_params: 0,
        });
        HirExpr {
            kind: HirExprKind::CallTaState {
                func: TaFunc::VwapAnchored,
                state,
                args: vec![source, anchor],
            },
            ty: func.ret.clone(),
            qualifier: Qualifier::Series,
            span,
        }
    }

    /// Check that an engine-backed call is not in a loop and has the right
    /// number of arguments. False after reporting that it is not; its arguments
    /// are then analyzed here, so that their own errors surface.
    #[inline(never)]
    pub(crate) fn check_engine_call(
        &mut self,
        func: &BuiltinFunction,
        args: &[&ast::Expr],
        span: Span,
    ) -> bool {
        let sig = func
            .ta_engine
            .as_ref()
            .expect("engine ta functions declare a signature");

        // A stateful ta call inside a loop body is a strict compile error
        // (E0222): its per-call-site engine state would advance multiple
        // times per bar. Analyze the arguments so their own errors surface.
        if self.reject_stateful_in_loop(&format!("stateful `{}`", func.name), span) {
            for arg in args {
                let _ = self.analyze_expr(arg);
            }
            return false;
        }

        // Argument count (E0204), same rule as the other builtins.
        let required = sig.iter().filter(|p| p.required()).count();
        if args.len() < required || args.len() > sig.len() {
            let expected = if required == sig.len() {
                format!("{required}")
            } else {
                format!("{required} to {}", sig.len())
            };
            self.error(
                codes::E0204,
                format!(
                    "`{}` expects {expected} argument(s), found {}",
                    func.name,
                    args.len()
                ),
                span,
                format!("expected {expected} argument(s)"),
            );
            for arg in args {
                let _ = self.analyze_expr(arg);
            }
            return false;
        }
        true
    }

    pub(crate) fn build_ta_engine_call(
        &mut self,
        func: &BuiltinFunction,
        ta: TaFunc,
        args: &[&ast::Expr],
        span: Span,
        allow_runtime_length: bool,
    ) -> Option<EngineCall> {
        let sig = func
            .ta_engine
            .as_ref()
            .expect("engine ta functions declare a signature");

        if !self.check_engine_call(func, args, span) {
            return None;
        }

        // Align arguments to parameters: trailing optional const parameters
        // pad with `None`, and an omitted leading defaulted source
        // (`ta.pivothigh(2, 2)`) shifts every argument one position right.
        let mut aligned: Vec<Option<&ast::Expr>> = vec![None; sig.len()];
        let default_source_omitted = args.len() < sig.len()
            && matches!(
                sig.first().map(|p| p.kind),
                Some(TaParamKind::SourceDefaulted(_))
            );
        let shift = usize::from(default_source_omitted);
        for (i, arg) in args.iter().enumerate() {
            aligned[i + shift] = Some(arg);
        }

        let mut runtime_args: Vec<HirExpr> = Vec::new();
        let mut resolved_ta = ta;
        let mut params: Vec<i64> = Vec::new();
        let mut runtime_length: Option<Box<(HirExpr, Option<i64>)>> = None;
        // The parameters the call reads each time it runs, by row.
        let mut run_parameters: Vec<(u32, HirExpr)> = Vec::new();
        // A call written in a request, for the tree of the chart's own symbol
        // or for the host, has no run-time length.
        let length_on_call = !self.in_request_expression;
        let mut ok = true;
        for (param, arg) in sig.iter().zip(aligned) {
            match param.kind {
                TaParamKind::Source => {
                    let arg = arg.expect("runtime operands are required (arity checked)");
                    let source = if func.name == "ta.valuewhen" {
                        self.ta_valuewhen_source_argument(arg)
                    } else {
                        self.ta_source_argument(func.name, param.name, arg)
                    };
                    match source {
                        Some((hir, source_ty)) => {
                            if ta == TaFunc::Fixnan && source_ty == Type::Color {
                                resolved_ta = TaFunc::ValueWhenColor;
                                params.push(0);
                                runtime_args.extend(self.fixnan_color_args(hir));
                                continue;
                            }
                            if func.name == "ta.valuewhen" {
                                resolved_ta = match source_ty {
                                    Type::Int => TaFunc::ValueWhenInt,
                                    Type::Bool => TaFunc::ValueWhenBool,
                                    Type::Color => TaFunc::ValueWhenColor,
                                    _ => resolved_ta,
                                };
                            } else if source_ty == Type::Int {
                                resolved_ta = match ta {
                                    TaFunc::ValueWhen => TaFunc::ValueWhenInt,
                                    TaFunc::Fixnan => TaFunc::FixnanInt,
                                    TaFunc::Median => TaFunc::MedianInt,
                                    TaFunc::Mode => TaFunc::ModeInt,
                                    TaFunc::Range => TaFunc::RangeInt,
                                    _ => resolved_ta,
                                };
                            }
                            runtime_args.push(hir);
                            if Self::implicit_vwap_anchor(ta, sig.len()) && runtime_args.len() == 1
                            {
                                // The same bucket state and requested context as a
                                // written timeframe.change("1D"), between source and
                                // multiplier. Old VwapSource artifacts keep their sum.
                                let day = ast::Expr::Str {
                                    value: "1D".into(),
                                    span,
                                };
                                runtime_args.push(self.analyze_timeframe_change(
                                    &day,
                                    span,
                                    TimeframeChange::ImplicitAnchor,
                                ));
                            }
                        }
                        None => ok = false,
                    }
                }
                TaParamKind::SourceDefaulted(series) => match arg {
                    // Omitted: materialize the default builtin-series read
                    // (`high` for `ta.pivothigh`, `low` for `ta.pivotlow`).
                    None => runtime_args.push(HirExpr {
                        kind: HirExprKind::ReadBuiltin { series, offset: 0 },
                        ty: Type::Float,
                        qualifier: Qualifier::Series,
                        span,
                    }),
                    Some(arg) => match self.ta_source_argument(func.name, param.name, arg) {
                        Some((hir, _)) => runtime_args.push(hir),
                        None => ok = false,
                    },
                },
                TaParamKind::Condition => {
                    let arg = arg.expect("runtime operands are required (arity checked)");
                    let hir = self.analyze_expr_expecting(arg, Some(&Type::Bool));
                    if hir.ty.is_error() {
                        ok = false;
                        continue;
                    }
                    if hir.ty != Type::Bool {
                        self.error(
                            codes::E0205,
                            format!(
                                "`{}` argument `{}` must be bool, found {}",
                                func.name,
                                param.name,
                                hir.ty.describe()
                            ),
                            arg.span(),
                            "expected bool",
                        );
                        ok = false;
                        continue;
                    }
                    runtime_args.push(hir);
                }
                TaParamKind::ConstInt { min, max, default } => match arg {
                    None => params.push(default.expect("optional const params declare a default")),
                    Some(arg) => {
                        match self.ta_int_argument(
                            func.name,
                            param.name,
                            arg,
                            min..=max,
                            true,
                            IntArgumentMode {
                                allow_runtime: allow_runtime_length && param.name == "length",
                                validate_direct_input_on_call: param.name == "length"
                                    && ta.validates_chart_input_length_on_call()
                                    && !self.in_request_expression,
                                pivot_width: false,
                                simple_runtime: length_on_call || param.name == "offset",
                                window_equals_fixed: matches!(
                                    ta,
                                    TaFunc::Wma | TaFunc::Mom | TaFunc::Roc
                                ),
                            },
                        ) {
                            IntArgument::Rejected => ok = false,
                            argument => {
                                let length = self.place_int_argument(
                                    func,
                                    param,
                                    argument,
                                    arg.span(),
                                    &mut params,
                                    &mut run_parameters,
                                );
                                if length.is_some() {
                                    runtime_length = length;
                                }
                            }
                        }
                    }
                },
                TaParamKind::ConstFloat { positive, optional } => match arg {
                    // An omitted optional constant float bakes no parameter.
                    None => debug_assert!(optional, "non-optional const float was omitted"),
                    Some(arg) => {
                        let kind = FloatParameter {
                            positive,
                            limit: param.max_qualifier,
                        };
                        match self.ta_float_argument(func.name, param.name, arg, kind) {
                            Some(value) => {
                                let row = params.len() as u32;
                                params.push(self.place_float_argument(
                                    value,
                                    row,
                                    1.0,
                                    &mut run_parameters,
                                ));
                            }
                            None => ok = false,
                        }
                    }
                },
                TaParamKind::ConstPercent => {
                    let arg = arg.expect("const percent params are required (arity checked)");
                    let kind = FloatParameter {
                        positive: false,
                        limit: param.max_qualifier,
                    };
                    match self.ta_float_argument(func.name, param.name, arg, kind) {
                        Some(FloatArgument::Fixed(v, _)) if !(0.0..=100.0).contains(&v) => {
                            self.e0219(
                                func.name,
                                param.name,
                                format!("must be between 0 and 100, found {v}"),
                                arg.span(),
                            );
                            ok = false;
                        }
                        Some(value) => {
                            let row = params.len() as u32;
                            params.push(self.place_float_argument(
                                value,
                                row,
                                50.0,
                                &mut run_parameters,
                            ));
                        }
                        None => ok = false,
                    }
                }
                TaParamKind::ConstBool { default } => match arg {
                    None => params.push(i64::from(
                        default.expect("optional const params declare a default"),
                    )),
                    Some(arg) => {
                        let row = params.len() as u32;
                        match self.ta_bool_argument(func.name, param, arg, row, &mut run_parameters)
                        {
                            Some(v) => params.push(i64::from(v)),
                            None => ok = false,
                        }
                    }
                },
                // `analyze_timeframe_change` takes every call with this kind.
                TaParamKind::ConstTimeframe => {
                    match arg.and_then(|arg| self.ta_const_timeframe(func.name, param.name, arg)) {
                        // Bake the timeframe's length in seconds (>= 1).
                        Some(secs) => params.push(secs),
                        None => ok = false,
                    }
                }
            }
        }
        if !ok {
            return None;
        }
        // A run-time length allocates no engine state: the caller lowers it
        // onto the run-time window form, which reports its own warnings.
        if let Some(length) = runtime_length {
            let (length, default) = *length;
            let source = runtime_args
                .pop()
                .expect("a run-time length call has one source operand");
            debug_assert!(runtime_args.is_empty() && params.is_empty());
            return Some(EngineCall::RuntimeLength {
                source: Box::new(source),
                length: Box::new(length),
                default,
            });
        }

        self.warn_if_not_executed_every_bar(
            &format!("`{}` call", func.name),
            "this call's series state",
            span,
        );

        let state = self.ta_states.len() as u32;
        let mut runtime_params = 0;
        for (row, value) in run_parameters {
            runtime_params |= 1 << row;
            runtime_args.push(value);
        }
        self.ta_states.push(TaStateDecl {
            func: resolved_ta,
            params,
            runtime_params,
        });
        Some(EngineCall::State(resolved_ta, state, runtime_args))
    }

    /// Color fixnan is valuewhen(not na(source), source, 0). The first
    /// operand saves the source so a stateful expression runs only once.
    /// The color capture preserves fractional transparency and starts empty.
    fn fixnan_color_args(&mut self, source: HirExpr) -> [HirExpr; 2] {
        let span = source.span;
        let slot = self.allocate_synthetic_slot(Type::Color, span);
        let saved = HirExpr {
            kind: HirExprKind::MaterializeHistory {
                slot,
                expr: Box::new(source),
                offset: 0,
            },
            ty: Type::Color,
            qualifier: Qualifier::Series,
            span,
        };
        let missing = HirExpr {
            kind: HirExprKind::CallPure {
                func: PureFunc::Na,
                args: vec![saved],
            },
            ty: Type::Bool,
            qualifier: Qualifier::Series,
            span,
        };
        let present = HirExpr {
            kind: HirExprKind::Unary {
                op: UnOp::Not,
                operand: Box::new(missing),
            },
            ty: Type::Bool,
            qualifier: Qualifier::Series,
            span,
        };
        let current = HirExpr {
            kind: HirExprKind::ReadVar {
                symbol: SymbolId(slot.0),
                offset: 0,
            },
            ty: Type::Color,
            qualifier: Qualifier::Series,
            span,
        };
        [present, current]
    }

    /// Check one runtime source of an engine-backed stateful builtin.
    /// Numeric engines take floats. Color fixnan uses the color capture.
    pub(crate) fn ta_source_argument(
        &mut self,
        func_name: &str,
        param_name: &str,
        arg: &ast::Expr,
    ) -> Option<(HirExpr, Type)> {
        let hir = self.analyze_expr_expecting(arg, Some(&Type::Float));
        if hir.ty.is_error() {
            return None;
        }
        if func_name == "fixnan" && hir.ty == Type::Color {
            return Some((hir, Type::Color));
        }
        if !is_numeric(&hir.ty) {
            let expected = if func_name == "fixnan" {
                "int, float, or color"
            } else {
                "float"
            };
            self.error(
                codes::E0205,
                format!(
                    "`{func_name}` argument `{param_name}` must be {expected}, found {}",
                    hir.ty.describe()
                ),
                arg.span(),
                format!("expected {expected}"),
            );
            return None;
        }
        let source_ty = hir.ty.clone();
        Some((Self::coerce_int_to_float(hir), source_ty))
    }

    /// Check `ta.valuewhen`'s source union: numeric, bool,
    /// and color series, preserving the source type in its result.
    fn ta_valuewhen_source_argument(&mut self, arg: &ast::Expr) -> Option<(HirExpr, Type)> {
        let hir = self.analyze_expr(arg);
        if hir.ty.is_error() {
            return None;
        }
        let source_ty = hir.ty.clone();
        if is_numeric(&source_ty) {
            return Some((Self::coerce_int_to_float(hir), source_ty));
        }
        if matches!(source_ty, Type::Bool | Type::Color) {
            return Some((hir, source_ty));
        }
        self.error(
            codes::E0205,
            format!(
                "`ta.valuewhen` argument `source` must be numeric, bool, or color, found {}",
                source_ty.describe()
            ),
            arg.span(),
            "expected a numeric, bool, or color source",
        );
        None
    }

    /// Report an `E0219` for a bad const argument of a stateful builtin.
    pub(crate) fn e0219(&mut self, func_name: &str, param_name: &str, reason: String, span: Span) {
        self.error(
            codes::E0219,
            format!("invalid `{func_name}` argument `{param_name}`: {reason}"),
            span,
            "this argument is fixed for the run",
        );
    }

    /// [`Self::e0219`] for an argument that needs a value at compile time and has
    /// none.
    fn e0219_not_known(
        &mut self,
        func_name: &str,
        param_name: &str,
        reason: &str,
        arg: &ast::Expr,
    ) {
        let diag = Diagnostic::error(
            codes::E0219,
            format!("invalid `{func_name}` argument `{param_name}`: {reason}"),
        )
        .with_label(arg.span(), "this argument is fixed at compile time");
        self.diagnostics.push(Self::with_names_note(diag, arg));
    }

    /// Add a note to the error for `arg`, which has no value at compile time, when
    /// it calls a built-in with argument names. They are easy to miss as the reason.
    fn with_names_note(diag: Diagnostic, arg: &ast::Expr) -> Diagnostic {
        match Self::folding_call_with_names(arg) {
            Some(callee) => diag.with_note(format!(
                "`{callee}` is calculated at compile time only when its arguments have no names"
            )),
            None => diag,
        }
    }

    /// The first call in a calculation that [`Self::ast_known_int`] or
    /// [`Self::ast_foldable_number`] does not read because of an argument name.
    fn folding_call_with_names(expr: &ast::Expr) -> Option<&str> {
        match expr {
            ast::Expr::Group { inner, .. } => Self::folding_call_with_names(inner),
            ast::Expr::Unary { operand, .. } => Self::folding_call_with_names(operand),
            ast::Expr::Binary { lhs, rhs, .. } => {
                Self::folding_call_with_names(lhs).or_else(|| Self::folding_call_with_names(rhs))
            }
            ast::Expr::Call { callee, args, .. } => match callee.name.as_str() {
                name @ ("int" | "float" | "nz" | "math.abs" | "math.ceil" | "math.floor"
                | "math.max" | "math.min" | "math.round" | "math.sqrt") => {
                    if args.iter().any(|arg| arg.name.is_some()) {
                        return Some(name);
                    }
                    args.iter()
                        .find_map(|arg| Self::folding_call_with_names(&arg.value))
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// Unwrap grouping parentheses and one leading unary minus around a
    /// const-literal argument; returns `(negated, literal_expr)`.
    pub(crate) fn unwrap_const_literal(arg: &ast::Expr) -> (bool, &ast::Expr) {
        let mut expr = arg;
        while let ast::Expr::Group { inner, .. } = expr {
            expr = inner;
        }
        match expr {
            ast::Expr::Unary {
                op: ast::UnaryOp::Neg,
                operand,
                ..
            } => {
                let mut inner = operand.as_ref();
                while let ast::Expr::Group { inner: i, .. } = inner {
                    inner = i;
                }
                (true, inner)
            }
            other => (false, other),
        }
    }

    /// The number a fixed `ta.*` argument computes, folded at compile time.
    /// Callers apply it only when [`Self::ast_foldable_number`] or
    /// [`Self::ast_known_int`] accepts the source, so no call with side
    /// effects reaches this fold. A variable contributes a value only through
    /// what the analyzer already proved about it: a folded stamp
    /// (`known_numbers`), an unchanged numeric input, or an int stamp
    /// (`Symbol::const_int`). Each allowed function mirrors its VM arm, with
    /// `na` folded to `None`.
    pub(crate) fn ta_known_number(&self, expr: &HirExpr) -> Option<KnownNumber> {
        match &expr.kind {
            HirExprKind::ConstInt(value)
                if expr.ty == Type::Int && expr.qualifier == Qualifier::Const =>
            {
                Some(KnownNumber::literal(InputValue::Int(*value)))
            }
            HirExprKind::ConstFloat(value) if expr.qualifier == Qualifier::Const => {
                known_float(*value).map(KnownNumber::literal)
            }
            HirExprKind::ReadVar { symbol, offset: 0 } => self.known_variable_number(*symbol),
            HirExprKind::IntToFloat(inner) => {
                let known = self.ta_known_number(inner)?;
                Some(KnownNumber {
                    value: known_float(known.as_f64()?)?,
                    ..known
                })
            }
            HirExprKind::Unary {
                op: UnOp::Neg,
                operand,
            } => {
                let known = self.ta_known_number(operand)?;
                let value = match known.value {
                    InputValue::Int(value) => InputValue::Int(value.checked_neg()?),
                    InputValue::Float(value) => known_float(-value)?,
                    _ => return None,
                };
                // A negated int that reads a variable is a checked run-time
                // negation, which a float argument must not bake.
                let float_ok = known.float_ok
                    && (operand.ty != Type::Int || Self::hir_is_literal_only(operand));
                Some(KnownNumber {
                    value,
                    float_ok,
                    ..known
                })
            }
            HirExprKind::Binary {
                op: op @ (BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem),
                lhs,
                rhs,
            } => {
                let lhs = self.ta_known_number(lhs)?;
                let rhs = self.ta_known_number(rhs)?;
                Self::combine_known_numbers(&[lhs, rhs], |values| match (op, values) {
                    (BinOp::Div, [InputValue::Int(lhs), InputValue::Int(rhs)]) => {
                        pine_int_div(*lhs, *rhs)
                    }
                    _ => {
                        let [lhs, rhs] = [&values[0], &values[1]].map(ConstValue::from_number);
                        Self::fold_const_binary(*op, lhs?, rhs?)?.into_number()
                    }
                })
            }
            // A known number is never `na`.
            HirExprKind::CallPure {
                func: PureFunc::Nz,
                args,
            } => self.ta_known_number(args.first()?),
            HirExprKind::CallPure { func, args } if is_known_pure_call(*func, args.len()) => {
                let known = args
                    .iter()
                    .map(|arg| self.ta_known_number(arg))
                    .collect::<Option<Vec<_>>>()?;
                Self::combine_known_numbers(&known, |values| {
                    Self::fold_known_pure_call(*func, values)
                })
            }
            _ => None,
        }
    }

    /// The value a variable read contributes to [`Self::ta_known_number`].
    fn known_variable_number(&self, symbol: SymbolId) -> Option<KnownNumber> {
        if self.changes_during_for_end(symbol) {
            return None;
        }
        if let Some(known) = self.known_numbers.get(&symbol) {
            return Some(known.clone());
        }
        // A parameter temp carries its value only through the stamp made at
        // binding, where the parameter's qualifier is checked.
        if !self.arrow_inline_parameters.contains(&symbol) {
            let input = self.input_origins.get(&symbol).and_then(|origin| {
                let decl = self.inputs.get(origin.input as usize)?;
                if origin.inverted
                    || !matches!(
                        decl.kind,
                        InputKind::Int | InputKind::Float | InputKind::Price
                    )
                {
                    return None;
                }
                let value = match decl.defval {
                    InputValue::Int(value) => InputValue::Int(value),
                    InputValue::Float(value) => known_float(value)?,
                    _ => return None,
                };
                Some(KnownNumber {
                    value,
                    uses_input_default: true,
                    float_ok: true,
                })
            });
            if input.is_some() {
                return input;
            }
        }
        // A name that holds `nz` adds no value here. One that holds `math.max`
        // or `math.min` of foldable numbers has its value in `known_numbers`.
        if self.ints_folded_through_calls.contains(&symbol) {
            return None;
        }
        let value = self.symbols.get(symbol.0 as usize)?.const_int?;
        Some(KnownNumber {
            value: InputValue::Int(value),
            uses_input_default: self.ints_from_input_defaults.contains(&symbol),
            float_ok: false,
        })
    }

    /// Fold operands into one known number: either operand's input default
    /// carries over, and every operand must be allowed in a float argument.
    #[inline(never)]
    fn combine_known_numbers(
        operands: &[KnownNumber],
        fold: impl FnOnce(&[InputValue]) -> Option<InputValue>,
    ) -> Option<KnownNumber> {
        let values: Vec<InputValue> = operands.iter().map(|k| k.value.clone()).collect();
        let value = fold(&values)?;
        known_f64(&value)?;
        Some(KnownNumber {
            value,
            uses_input_default: operands.iter().any(|k| k.uses_input_default),
            float_ok: operands.iter().all(|k| k.float_ok),
        })
    }

    /// A pure built-in over folded numbers, exactly as the VM computes it.
    /// The branch follows each argument's folded value, as the VM follows
    /// the run-time value: `math.round(7 / 2)` rounds `3.5` although
    /// `7 / 2` is typed int. Rounding and `int()` give an int, or `None`
    /// where the VM gives `na`.
    #[inline(never)]
    pub(crate) fn fold_known_pure_call(
        func: PureFunc,
        values: &[InputValue],
    ) -> Option<InputValue> {
        if !is_known_pure_call(func, values.len()) {
            return None;
        }
        let first = values.first()?;
        match func {
            PureFunc::CastInt | PureFunc::MathFloor | PureFunc::MathCeil | PureFunc::MathRound => {
                match first {
                    InputValue::Int(value) => Some(InputValue::Int(*value)),
                    InputValue::Float(value) => int_of(match func {
                        PureFunc::CastInt => value.trunc(),
                        PureFunc::MathFloor => value.floor(),
                        PureFunc::MathCeil => value.ceil(),
                        // Half away from zero, as the VM.
                        _ => value.round(),
                    }),
                    _ => None,
                }
            }
            PureFunc::CastFloat => known_float(known_f64(first)?),
            PureFunc::MathAbs => match first {
                InputValue::Int(value) => value.checked_abs().map(InputValue::Int),
                InputValue::Float(value) => known_float(value.abs()),
                _ => None,
            },
            PureFunc::MathSqrt => known_float(known_f64(first)?.sqrt()),
            PureFunc::MathMin | PureFunc::MathMax => {
                let min = func == PureFunc::MathMin;
                if values.iter().all(|v| matches!(v, InputValue::Int(_))) {
                    let ints = values.iter().filter_map(|v| match v {
                        InputValue::Int(value) => Some(*value),
                        _ => None,
                    });
                    let folded = if min { ints.min() } else { ints.max() };
                    return folded.map(InputValue::Int);
                }
                let numbers = values.iter().map(known_f64).collect::<Option<Vec<_>>>()?;
                let folded = numbers
                    .into_iter()
                    .reduce(|a, b| if min { a.min(b) } else { a.max(b) })?;
                known_float(folded)
            }
            _ => None,
        }
    }

    /// Whether `expr` is built only from number literals, operators and the
    /// pure built-ins [`Self::ta_known_number`] folds, with no variable.
    pub(crate) fn hir_is_literal_only(expr: &HirExpr) -> bool {
        match &expr.kind {
            HirExprKind::ConstInt(_) => expr.ty == Type::Int && expr.qualifier == Qualifier::Const,
            HirExprKind::ConstFloat(_) => expr.qualifier == Qualifier::Const,
            HirExprKind::IntToFloat(inner) => Self::hir_is_literal_only(inner),
            HirExprKind::Unary { operand, .. } => Self::hir_is_literal_only(operand),
            HirExprKind::Binary { lhs, rhs, .. } => {
                Self::hir_is_literal_only(lhs) && Self::hir_is_literal_only(rhs)
            }
            HirExprKind::CallPure { func, args } => {
                is_known_pure_call(*func, args.len()) && args.iter().all(Self::hir_is_literal_only)
            }
            _ => false,
        }
    }

    /// Whether every leaf of a calculation [`Self::ta_known_number`] walks is
    /// a number literal or a variable with a compile-time value, so the
    /// calculation has one fixed result (possibly `na`).
    fn hir_operands_known(&self, expr: &HirExpr) -> bool {
        match &expr.kind {
            HirExprKind::ConstInt(_) => expr.ty == Type::Int && expr.qualifier == Qualifier::Const,
            HirExprKind::ConstFloat(_) => expr.qualifier == Qualifier::Const,
            HirExprKind::ReadVar { symbol, offset: 0 } => {
                self.known_variable_number(*symbol).is_some()
            }
            HirExprKind::IntToFloat(inner)
            | HirExprKind::Unary {
                op: UnOp::Neg,
                operand: inner,
            } => self.hir_operands_known(inner),
            HirExprKind::Binary {
                op: BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem,
                lhs,
                rhs,
            } => self.hir_operands_known(lhs) && self.hir_operands_known(rhs),
            HirExprKind::CallPure { func, args } => {
                is_known_pure_call(*func, args.len())
                    && args.iter().all(|arg| self.hir_operands_known(arg))
            }
            _ => false,
        }
    }

    /// A const **int literal** argument within `min..=max` (`E0219`
    /// otherwise, with the exact reason).
    pub(crate) fn ta_const_int(
        &mut self,
        func_name: &str,
        param_name: &str,
        arg: &ast::Expr,
        bounds: std::ops::RangeInclusive<i64>,
        bind_input: bool,
    ) -> Option<(i64, Option<TaParamInput>)> {
        match self.ta_int_argument(
            func_name,
            param_name,
            arg,
            bounds,
            bind_input,
            IntArgumentMode::default(),
        ) {
            IntArgument::Fixed(value, binding) => Some((value, binding)),
            IntArgument::Rejected | IntArgument::Runtime(..) | IntArgument::OnCall(..) => None,
        }
    }

    /// Analyze an int argument of a stateful builtin once, and resolve it with
    /// [`Self::resolve_int_argument`].
    ///
    /// This is on the stack while the argument is analyzed, so the rest is
    /// kept out of it.
    fn ta_int_argument(
        &mut self,
        func_name: &str,
        param_name: &str,
        arg: &ast::Expr,
        bounds: std::ops::RangeInclusive<i64>,
        bind_input: bool,
        mode: IntArgumentMode,
    ) -> IntArgument {
        let hir = match Self::unwrap_const_literal(arg) {
            (_, ast::Expr::Int { .. } | ast::Expr::Float { .. }) => None,
            // Analyze once before a cached integer erases its temporal source.
            (_, other) => Some(self.analyze_expr(other)),
        };
        self.resolve_int_argument(func_name, param_name, arg, hir, bounds, bind_input, mode)
    }

    /// A fixed engine parameter can support a narrower set of expressions
    /// than its Pine type. Only the documented simple arguments constrain
    /// function inference. A series length stays series even if it folds.
    fn simple_ta_argument(function: &str, parameter: &str) -> bool {
        matches!(
            (function, parameter),
            (
                "ta.ema"
                    | "ta.rma"
                    | "ta.rsi"
                    | "ta.hma"
                    | "ta.atr"
                    | "ta.rci"
                    | "ta.kc"
                    | "ta.kcw",
                "length"
            ) | ("ta.linreg", "offset")
                | ("ta.valuewhen", "occurrence")
                | ("ta.supertrend", "atrPeriod")
                | ("ta.tsi", "short_length" | "long_length")
                | ("ta.macd", "fastlen" | "slowlen" | "siglen")
                | ("ta.dmi", "diLength" | "adxSmoothing")
                | ("ta.bb" | "ta.bbw" | "ta.kc" | "ta.kcw", "mult")
                | ("ta.alma", "offset" | "sigma")
                | ("ta.sar", "start" | "inc" | "max")
                | (
                    "ta.percentile_linear_interpolation" | "ta.percentile_nearest_rank",
                    "percentage"
                )
        )
    }

    /// Resolve an int argument of a stateful builtin. `hir` is the analyzed
    /// argument without its sign; a number literal needs none. A compile-time
    /// value (a literal, a known binding, a value folded from input defaults,
    /// or a selected input) always gives [`IntArgument::Fixed`]. A value
    /// calculated from int inputs that [`Self::default_derived_formula`] can
    /// express follows them through a formula. With `simple_runtime`, any other
    /// value that the inputs change gives [`IntArgument::OnCall`], or
    /// [`IntArgument::Runtime`] where the function's run-time window gives the
    /// same values (`window_equals_fixed`). An int-typed
    /// argument with no compile-time value gives [`IntArgument::Runtime`] when
    /// `allow_runtime` or `pivot_width` holds, and a `simple` one with
    /// `simple_runtime` alone gives [`IntArgument::OnCall`].
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn resolve_int_argument(
        &mut self,
        func_name: &str,
        param_name: &str,
        arg: &ast::Expr,
        hir: Option<HirExpr>,
        bounds: std::ops::RangeInclusive<i64>,
        bind_input: bool,
        mode: IntArgumentMode,
    ) -> IntArgument {
        let allow_runtime = mode.allow_runtime;
        let takes_window = allow_runtime && mode.window_equals_fixed;
        let (min, max) = bounds.into_inner();
        // What the state starts with where no legal value is known: the value
        // of `CsilProgram::ta_call_input_placeholder`.
        let placeholder = 0.clamp(min, max);
        let (negated, literal) = Self::unwrap_const_literal(arg);
        let apply_sign = |value: i64, negated| {
            if negated {
                value.checked_neg()
            } else {
                Some(value)
            }
        };
        let mut uses_input_default = false;
        let mut formula_source: Option<(&ast::Expr, bool)> = None;
        // The analyzed argument when it has no compile-time value at all,
        // kept for a run-time route.
        let mut unknown: Option<HirExpr> = None;
        let mut deferred: Option<HirExpr> = None;
        // The analyzed argument when only the input defaults give its value,
        // kept for a call that reads it.
        let mut simple_runtime: Option<HirExpr> = None;
        let mut wrong_type: Option<String> = None;
        let (value, binding) = match literal {
            ast::Expr::Int { value, .. } => (apply_sign(*value, negated), None),
            ast::Expr::Float { value, .. } if mode.pivot_width => {
                let whole = KnownNumber::literal(InputValue::Float(*value)).whole_part();
                (whole.and_then(|whole| apply_sign(whole, negated)), None)
            }
            ast::Expr::Float { .. } => {
                self.e0219(
                    func_name,
                    param_name,
                    "must be an int, found a float literal".to_string(),
                    arg.span(),
                );
                return IntArgument::Rejected;
            }
            other => {
                let hir = hir.expect("an argument that is no literal is analyzed");
                if hir.ty.is_error() {
                    return IntArgument::Rejected;
                }
                if Self::simple_ta_argument(func_name, param_name)
                    && hir.ty == Type::Int
                    && self.limited_qualifier(&hir, Qualifier::Simple) == Qualifier::Series
                    && (hir.qualifier < Qualifier::Series
                        || self.ast_known_int(other).is_some()
                        || self.ast_ta_input(other).is_some()
                        || self.selected_ta_int_input(&hir).is_some()
                        || (self.ast_foldable_number(other)
                            && self.ta_known_number(&hir).is_some()))
                {
                    self.e0219(
                        func_name,
                        param_name,
                        "must be a simple int, found series int".to_owned(),
                        arg.span(),
                    );
                    return IntArgument::Rejected;
                }
                // A run-time length is not a fixed use, so with a run-time
                // route the use is recorded only for a fixed or rejected
                // value, in the same order as without one.
                if !allow_runtime && !mode.pivot_width {
                    self.defer_baked_value_at(&hir, func_name, param_name, arg.span());
                } else if allow_runtime && hir.ty == Type::Int && self.temporal_dependencies(&hir) {
                    // Inlining can give even a series parameter an integer
                    // stamp. Its initial value cannot size a fixed window.
                    let length = Self::signed_length(hir, negated, arg.span());
                    return IntArgument::Runtime(length, None);
                }
                let binding = if bind_input {
                    self.ast_ta_input(arg).or_else(|| {
                        self.selected_ta_int_input(&hir)
                            .map(|input| (input, negated))
                    })
                } else {
                    None
                };
                // A helper can declare a series parameter while forwarding a
                // direct input. The binding already proves its origin.
                if let Some((input, negated)) = binding.filter(|_| hir.ty == Type::Int) {
                    let default = match self.inputs.get(input as usize).map(|decl| &decl.defval) {
                        Some(InputValue::Int(default)) => apply_sign(*default, negated),
                        _ => None,
                    };
                    if mode.validate_direct_input_on_call
                        || self.direct_call_checked(input, negated, default, (min, max))
                    {
                        if allow_runtime {
                            self.defer_temporal_fixedness_at(
                                &hir,
                                func_name,
                                param_name,
                                arg.span(),
                            );
                        }
                        return IntArgument::Fixed(
                            default
                                .filter(|value| (min..=max).contains(value))
                                .unwrap_or(placeholder),
                            Some(TaParamInput::DirectOnCall(input, negated)),
                        );
                    }
                }
                // A length that the number fold below gives a value has no
                // run-time route to keep: without `nz`, it was always fixed.
                let keeps_runtime = allow_runtime
                    && self.keeps_runtime_length(arg, (min, max))
                    && !(self.ast_foldable_number(other) && self.ta_known_number(&hir).is_some());
                // This folds in ints. A float pivot width is calculated in
                // floats, which do not hold every int.
                let known_int = self.ast_known_int(other).filter(|(value, _)| {
                    let rounded = mode.pivot_width
                        && self
                            .ta_known_number(&hir)
                            .is_some_and(|known| known.whole_part() != Some(*value));
                    !(keeps_runtime || rounded)
                });
                // A calculated int length folds when nothing simpler gives
                // its value. A kept fraction (`7 / 2`) reads the whole part.
                let foldable = binding.is_none()
                    && known_int.is_none()
                    && hir.ty == Type::Int
                    && self.ast_foldable_number(other);
                let folded = if foldable {
                    self.ta_known_number(&hir)
                } else {
                    None
                };
                // Every operand of a foldable calculation is known, so its
                // value is fixed even where the fold gives `na` or leaves the
                // int range; such a length is rejected, not deferred.
                let fixed_calculation = foldable && self.hir_operands_known(&hir);
                let na_by_default =
                    fixed_calculation && folded.is_none() && self.reads_input_default(&hir);
                let value = match binding {
                    Some((input, negated)) => match self.inputs.get(input as usize) {
                        Some(decl) => match decl.defval {
                            InputValue::Int(value) => apply_sign(value, negated),
                            _ => None,
                        },
                        None => return IntArgument::Rejected,
                    },
                    // A literal-bound inlined parameter carries its value
                    // through Symbol::const_int.
                    // The compile-time fold runs first; only an int length
                    // with no compile-time value at all may take a run-time
                    // route.
                    None if known_int.is_none() && folded.is_none() && !fixed_calculation => {
                        if (allow_runtime || mode.pivot_width || mode.simple_runtime)
                            && hir.ty == Type::Int
                        {
                            unknown = Some(hir.clone());
                        }
                        None
                    }
                    None => known_int
                        .map(|(value, _)| value)
                        .or_else(|| folded.as_ref().and_then(KnownNumber::whole_part))
                        .and_then(|v| apply_sign(v, negated)),
                };
                // No binding reaches this argument, so a value the input
                // defaults gave is the value of every run.
                uses_input_default = bind_input
                    && binding.is_none()
                    && match known_int {
                        Some((_, uses_input_default)) => uses_input_default,
                        None => folded.is_some_and(|known| known.uses_input_default),
                    };
                // Only the int arithmetic that `ast_known_int` folds has a
                // formula. The call reads any other calculation, or keeps the
                // default (`W0010`) where it cannot read one.
                if uses_input_default && matches!(known_int, Some((_, true))) {
                    formula_source = Some((arg, hir.qualifier <= Qualifier::Simple));
                }
                if mode.simple_runtime && (uses_input_default || na_by_default) {
                    // Without a formula, the call can still follow the input.
                    simple_runtime = Some(hir.clone());
                }
                if mode.simple_runtime && hir.ty != Type::Int {
                    wrong_type = Some(hir.ty.describe());
                }
                if allow_runtime {
                    deferred = Some(hir);
                }
                (value, binding)
            }
        };
        // The call checks a calculated length that the input defaults put out
        // of range. A literal or constant never has a formula.
        let out_of_range = value
            .filter(|value| !(min..=max).contains(value))
            .zip(formula_source.filter(|(_, simple)| *simple))
            .and_then(|(value, (source, _))| self.out_of_range_formula(source, value));
        if let Some(ops) = out_of_range {
            if let Some(hir) = &deferred {
                self.defer_temporal_fixedness_at(hir, func_name, param_name, arg.span());
            }
            return IntArgument::Fixed(placeholder, Some(TaParamInput::FormulaOnCall(ops)));
        }
        if value.is_none_or(|value| !(min..=max).contains(&value)) {
            // Only the input defaults are out of range: the call checks the
            // value the selected inputs give.
            if let Some(hir) = simple_runtime {
                let length = Self::signed_length(hir, negated, arg.span());
                if takes_window {
                    return IntArgument::Runtime(length, None);
                }
                if let Some(hir) = deferred.filter(|_| allow_runtime) {
                    self.defer_temporal_fixedness_at(&hir, func_name, param_name, arg.span());
                }
                return IntArgument::OnCall(length, None);
            }
        }
        let error = match value {
            Some(v) if v < min => format!("must be at least {min}, found {v}"),
            Some(v) if v > max => format!("must be at most {max}, found {v}"),
            Some(v) => {
                let formula = formula_source
                    .filter(|(_, simple)| uses_input_default && *simple)
                    .and_then(|(source, _)| self.default_derived_formula(source, v));
                if takes_window && formula.is_none() {
                    // A run-time window follows an input that no formula does.
                    if let Some(hir) = simple_runtime {
                        let length = Self::signed_length(hir, negated, arg.span());
                        return IntArgument::Runtime(length, Some(v));
                    }
                }
                if let Some(hir) = &deferred {
                    self.defer_temporal_fixedness_at(hir, func_name, param_name, arg.span());
                }
                if uses_input_default {
                    // A value calculated from inputs follows them through a
                    // formula; without one it keeps the value the defaults
                    // give.
                    if let Some(ops) = formula {
                        let on_call = self.call_checked(&ops, Some(v), (min, max));
                        return IntArgument::Fixed(v, Some(TaParamInput::formula(ops, on_call)));
                    }
                    if let Some(hir) = simple_runtime {
                        return IntArgument::OnCall(
                            Self::signed_length(hir, negated, arg.span()),
                            Some(v),
                        );
                    }
                    return IntArgument::Fixed(v, Some(TaParamInput::Default(v)));
                }
                return IntArgument::Fixed(
                    v,
                    binding.map(|(input, negated)| TaParamInput::Direct(input, negated)),
                );
            }
            None if matches!(literal, ast::Expr::Int { .. }) => format!("must be at least {min}"),
            None => {
                if let Some(hir) = unknown {
                    let series = hir.qualifier > Qualifier::Simple;
                    let hir = Self::signed_length(hir, negated, arg.span());
                    if allow_runtime || mode.pivot_width {
                        return IntArgument::Runtime(hir, None);
                    }
                    if !series {
                        return IntArgument::OnCall(hir, None);
                    }
                    "must be a simple int, found series int".to_owned()
                } else if let Some(found) = wrong_type {
                    format!("must be an int, found {found}")
                } else if mode.pivot_width || mode.simple_runtime {
                    "must be an int, found na".to_string()
                } else {
                    "must be an int literal".to_string()
                }
            }
        };
        if let Some(hir) = &deferred {
            self.defer_temporal_fixedness_at(hir, func_name, param_name, arg.span());
        }
        // A call reads every other int when it runs, also from a call with
        // argument names.
        let read_by_the_call = allow_runtime || mode.pivot_width || mode.simple_runtime;
        if value.is_none() && !read_by_the_call {
            self.e0219_not_known(func_name, param_name, &error, arg);
        } else {
            self.e0219(func_name, param_name, error, arg.span());
        }
        IntArgument::Rejected
    }

    /// Remember the length that the input defaults give the call `target`,
    /// for a request for another symbol that names the call.
    #[inline(never)]
    fn keep_input_default(
        &mut self,
        target: pinewasm_hir::TaInputTarget,
        default: i64,
        site: crate::TaInputSite,
    ) {
        self.input_default_lengths.insert(target, default);
        self.ta_input_sites.insert(target, site);
    }

    /// An analyzed int length with the minus that
    /// [`Self::unwrap_const_literal`] took off, when there was one.
    pub(crate) fn signed_length(hir: HirExpr, negated: bool, span: Span) -> HirExpr {
        if !negated {
            return hir;
        }
        HirExpr {
            ty: Type::Int,
            qualifier: hir.qualifier,
            kind: HirExprKind::Unary {
                op: UnOp::Neg,
                operand: Box::new(hir),
            },
            span,
        }
    }

    /// Carry literals and already-proved parameters through a call binding.
    /// Inspect the source as well as HIR because a call with side effects can
    /// lower to a constant return value.
    pub(crate) fn baked_ta_argument(&self, arg: &ast::Expr, value: &HirExpr) -> Option<f64> {
        let (negated, literal) = Self::unwrap_const_literal(arg);
        let number = match literal {
            ast::Expr::Float { value, .. } => *value,
            ast::Expr::Int { value, .. } => *value as f64,
            ast::Expr::Ident(_) => return self.forwarded_ta_number(value),
            _ => return None,
        };
        Some(if negated { -number } else { number })
    }

    fn forwarded_ta_number(&self, expr: &HirExpr) -> Option<f64> {
        match &expr.kind {
            HirExprKind::ReadVar { symbol, offset: 0 } => {
                self.ta_float_arguments.get(symbol).copied()
            }
            HirExprKind::IntToFloat(inner) => self.forwarded_ta_number(inner),
            HirExprKind::Unary {
                op: UnOp::Neg,
                operand,
            } if operand.ty == Type::Float => self.forwarded_ta_number(operand).map(|value| -value),
            _ => None,
        }
    }

    /// Store an accepted int argument of the call being built in the next row of
    /// `params`. A value that the call reads goes to `run_parameters`, and the
    /// row keeps the smallest legal one. A length for the run-time window takes
    /// no row: it is returned, with the value that the input defaults give it.
    ///
    /// Kept out of the frame that nested calls repeat.
    #[inline(never)]
    fn place_int_argument(
        &mut self,
        func: &BuiltinFunction,
        param: &TaParam,
        argument: IntArgument,
        span: Span,
        params: &mut Vec<i64>,
        run_parameters: &mut Vec<(u32, HirExpr)>,
    ) -> Option<Box<(HirExpr, Option<i64>)>> {
        let row = params.len() as u32;
        let target = pinewasm_hir::TaInputTarget::State {
            state: self.ta_states.len() as u32,
            param: row,
        };
        match argument {
            IntArgument::Fixed(value, input) => {
                if let Some(input) = input {
                    self.push_ta_param_input(input, target, span, func.name, param.name);
                }
                params.push(value);
            }
            IntArgument::OnCall(value, default) => {
                // The number of a state that a request took back is used
                // again, so an entry of that one must go.
                self.input_default_lengths.remove(&target);
                if let Some(default) = default {
                    let site = crate::TaInputSite {
                        span,
                        func: func.name,
                        param: param.name,
                    };
                    self.keep_input_default(target, default, site);
                }
                run_parameters.push((row, whole_part(value)));
                let TaParamKind::ConstInt { min, max, .. } = param.kind else {
                    unreachable!("an int argument has an int parameter");
                };
                params.push(0.clamp(min, max));
            }
            IntArgument::Runtime(length, default) => return Some(Box::new((length, default))),
            IntArgument::Rejected => unreachable!("the caller stops at a rejected argument"),
        }
        None
    }

    /// The stored form of a float argument in row `row` of the call being
    /// built. A value read on each call goes to `run_parameters`, and the row
    /// keeps `placeholder`, which its rule accepts.
    fn place_float_argument(
        &mut self,
        argument: FloatArgument,
        row: u32,
        placeholder: f64,
        run_parameters: &mut Vec<(u32, HirExpr)>,
    ) -> i64 {
        let value = match argument {
            FloatArgument::Fixed(value, input) => {
                if let Some((input, negated)) = input {
                    self.ta_input_bindings.push(pinewasm_hir::TaInputBinding {
                        input,
                        negated,
                        validate_on_call: false,
                        target: pinewasm_hir::TaInputTarget::State {
                            state: self.ta_states.len() as u32,
                            param: row,
                        },
                    });
                }
                value
            }
            FloatArgument::Runtime(value) => {
                run_parameters.push((row, value));
                placeholder
            }
        };
        value.to_bits() as i64
    }

    /// Resolve a float parameter of an engine call. A value that nothing can
    /// change is fixed: a number literal, a helper's baked argument, a
    /// calculation of constants, or an unchanged numeric input (including a
    /// `var` alias), which keeps its input so that a host override specializes
    /// the call for the run. Input integers are cast to float.
    ///
    /// Every other number within the qualifier limit of the parameter is read
    /// each time the call runs: a value calculated from an input follows the
    /// selected input, a value of the chart is the one of this run, and a
    /// `series` value, where the parameter takes one, is the one of this bar.
    pub(crate) fn ta_float_argument(
        &mut self,
        func_name: &str,
        param_name: &str,
        arg: &ast::Expr,
        parameter: FloatParameter,
    ) -> Option<FloatArgument> {
        let (negated, literal) = Self::unwrap_const_literal(arg);
        let (value, input) = match literal {
            ast::Expr::Float { value, .. } => (*value, None),
            ast::Expr::Int { value, .. } => (*value as f64, None),
            other => {
                let hir = self.analyze_expr(other);
                if hir.ty.is_error() {
                    return None;
                }
                let refuse = |this: &mut Self, reason: String| {
                    this.e0219(func_name, param_name, reason, arg.span());
                    None
                };
                if !is_numeric(&hir.ty) {
                    let found = hir.ty.describe();
                    return refuse(self, format!("must be a number, found {found}"));
                }
                if parameter.limit < Qualifier::Series
                    && self.limited_qualifier(&hir, parameter.limit) > parameter.limit
                {
                    return refuse(self, "must be a simple number, found series".to_string());
                }
                if parameter.limit == Qualifier::Series {
                    // The initial value of a variable that changes later says
                    // nothing about the other bars.
                    if self.temporal_dependencies(&hir) {
                        return Some(FloatArgument::Runtime(signed_float(hir, negated)));
                    }
                } else {
                    self.defer_temporal_fixedness_at(&hir, func_name, param_name, arg.span());
                }
                match self.fixed_float_value(other, &hir, negated) {
                    Ok(Some((value, input))) => (value, input.map(|input| (input, negated))),
                    Ok(None) if hir.qualifier <= parameter.limit => {
                        return Some(FloatArgument::Runtime(signed_float(hir, negated)));
                    }
                    Ok(None) => {
                        return refuse(self, "must be a simple number, found series".to_string())
                    }
                    Err(()) => {
                        return refuse(self, "must be a finite number, found na".to_string())
                    }
                }
            }
        };
        let value = if negated { -value } else { value };
        if !value.is_finite() {
            self.e0219(
                func_name,
                param_name,
                "must be a finite number".to_string(),
                arg.span(),
            );
            return None;
        }
        if parameter.positive && value <= 0.0 {
            self.e0219(
                func_name,
                param_name,
                format!("must be greater than zero, found {value}"),
                arg.span(),
            );
            return None;
        }
        Some(FloatArgument::Fixed(value, input))
    }

    /// The value of an analyzed float argument, without its sign, when nothing
    /// can change it, and the direct input it follows. `Ok(None)` when it has
    /// to be read at run time, and `Err` for a calculation of constants that
    /// gives `na`.
    #[allow(clippy::type_complexity)]
    fn fixed_float_value(
        &self,
        source: &ast::Expr,
        hir: &HirExpr,
        negated: bool,
    ) -> Result<Option<(f64, Option<u32>)>, ()> {
        let input = self.input_origin_for_expr(hir).and_then(|origin| {
            let decl = self.inputs.get(origin.input as usize)?;
            if origin.inverted
                || !matches!(
                    decl.kind,
                    InputKind::Int | InputKind::Float | InputKind::Price
                )
            {
                return None;
            }
            match decl.defval {
                InputValue::Float(value) => Some((value, origin.input)),
                InputValue::Int(value) => Some((value as f64, origin.input)),
                _ => None,
            }
        });
        if let Some((value, input)) = input {
            return Ok(Some((value, Some(input))));
        }
        if matches!(source, ast::Expr::Ident(_)) && (!negated || hir.ty == Type::Float) {
            if let Some(value) = self.forwarded_ta_number(hir) {
                return Ok(Some((value, None)));
            }
        }
        if !self.ast_foldable_number(source) {
            return Ok(None);
        }
        let Some(known) = self.ta_known_number(hir) else {
            let constant = self.hir_operands_known(hir) && !self.reads_input_default(hir);
            return if constant { Err(()) } else { Ok(None) };
        };
        if known.uses_input_default {
            return Ok(None);
        }
        // The sign was stripped, so a negated int calculation folds only when
        // it reads no variable, and gives `na` where the run-time negation
        // would overflow.
        if negated && hir.ty != Type::Float && !Self::hir_is_literal_only(hir) {
            return Ok(None);
        }
        if matches!(known.value, InputValue::Int(value) if negated && value.checked_neg().is_none())
        {
            return Err(());
        }
        Ok(known
            .float_ok
            .then(|| known.as_f64())
            .flatten()
            .map(|value| (value, None)))
    }

    /// Whether a compile-time value in `expr` is only what an input default
    /// gives.
    fn reads_input_default(&self, expr: &HirExpr) -> bool {
        let mut found = false;
        temporal_fixedness::visit_expr(expr, &mut |expr| {
            if let HirExprKind::ReadVar { symbol, .. } = expr.kind {
                found |= self
                    .known_variable_number(symbol)
                    .is_some_and(|known| known.uses_input_default);
            }
        });
        found
    }

    /// Resolve a bool parameter of an engine call. A constant is fixed. Every
    /// other bool within the qualifier limit of the parameter is read each time
    /// the call runs, so it follows the selected input, the chart of the run
    /// or, for a `series` parameter, the bar. Such a value goes to
    /// `run_parameters`, and row `row` keeps the returned placeholder. Anything
    /// else is `E0219`.
    ///
    /// This is on the stack while the argument is analyzed, so the rest is
    /// kept out of it.
    fn ta_bool_argument(
        &mut self,
        func_name: &str,
        param: &TaParam,
        arg: &ast::Expr,
        row: u32,
        run_parameters: &mut Vec<(u32, HirExpr)>,
    ) -> Option<bool> {
        let value = self.analyze_expr(arg);
        self.resolve_bool_argument(func_name, param, value, arg.span(), row, run_parameters)
    }

    #[inline(never)]
    fn resolve_bool_argument(
        &mut self,
        func_name: &str,
        param: &TaParam,
        value: HirExpr,
        span: Span,
        row: u32,
        run_parameters: &mut Vec<(u32, HirExpr)>,
    ) -> Option<bool> {
        if value.ty.is_error() {
            return None;
        }
        let refused = if value.ty != Type::Bool {
            let found = value.ty.describe();
            format!("must be a bool, found {found}")
        } else if value.qualifier > param.max_qualifier {
            "must be a simple bool, found series bool".to_string()
        } else {
            // The initial value of a variable that changes later says nothing
            // about the other bars.
            let changes = if param.max_qualifier < Qualifier::Series {
                self.defer_temporal_fixedness_at(&value, func_name, param.name, span);
                false
            } else {
                self.temporal_dependencies(&value)
            };
            if let (false, Some(InputValue::Bool(flag))) =
                (changes, self.const_input_value_from_hir(&value))
            {
                return Some(flag);
            }
            run_parameters.push((row, flag_number(value)));
            return Some(false);
        };
        self.e0219(func_name, param.name, refused, span);
        None
    }

    /// A const `timeframe` string literal for `timeframe.change`. Returns the
    /// timeframe's length in seconds (>= 1), or `None` with `E0219` when the
    /// string does not parse to a positive length.
    /// [`Self::analyze_timeframe_change`] calls it on a literal, or on the
    /// literal a `const` timeframe folds to, before lowering the call onto
    /// `time(timeframe)`; the `E0205` below is a defensive fallback.
    pub(crate) fn ta_const_timeframe(
        &mut self,
        func_name: &str,
        param_name: &str,
        arg: &ast::Expr,
    ) -> Option<i64> {
        let ast::Expr::Str { value, .. } = arg else {
            let hir = self.analyze_expr(arg);
            if !hir.ty.is_error() {
                self.error(
                    codes::E0205,
                    format!("`{func_name}` argument `{param_name}` must be a constant string"),
                    arg.span(),
                    "expected a timeframe string literal",
                );
            }
            return None;
        };
        if let Err(message) = pinewasm_hir::check_script_timeframe(value) {
            self.e0219(func_name, param_name, message, arg.span());
            return None;
        }
        Some(timeframe_seconds(value))
    }
}

/// A number read at run time, with the minus that
/// [`Analyzer::unwrap_const_literal`] took off, as a float.
fn signed_float(hir: HirExpr, negated: bool) -> HirExpr {
    let signed = if negated {
        HirExpr {
            ty: hir.ty.clone(),
            qualifier: hir.qualifier,
            span: hir.span,
            kind: HirExprKind::Unary {
                op: UnOp::Neg,
                operand: Box::new(hir),
            },
        }
    } else {
        hir
    };
    Analyzer::coerce_int_to_float(signed)
}

/// A bool read at run time as the number of its stored form.
fn flag_number(flag: HirExpr) -> HirExpr {
    let number = |value| {
        Box::new(HirExpr {
            kind: HirExprKind::ConstFloat(value),
            ty: Type::Float,
            qualifier: Qualifier::Const,
            span: flag.span,
        })
    };
    HirExpr {
        ty: Type::Float,
        qualifier: flag.qualifier,
        span: flag.span,
        kind: HirExprKind::Ternary {
            then_e: number(1.0),
            else_e: number(0.0),
            cond: Box::new(flag),
        },
    }
}

/// The whole part of an int read at run time, which can hold a kept fraction,
/// as a float.
fn whole_part(hir: HirExpr) -> HirExpr {
    Analyzer::coerce_int_to_float(HirExpr {
        ty: Type::Int,
        qualifier: hir.qualifier,
        span: hir.span,
        kind: HirExprKind::CallPure {
            func: PureFunc::CastInt,
            args: vec![hir],
        },
    })
}
