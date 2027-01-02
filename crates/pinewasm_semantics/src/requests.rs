//! `request.*`, security, and time-function analysis: `request.security` /
//! `request.security_lower_tf` (HTF selector lowering), other host-backed
//! `request.*` reads, pivot-point levels, and `time`/`time_close` calls.

use crate::registry::{request_param_signature, RequestParamKind};
use crate::request_prefix::ReplacedOrigins;
use crate::request_program::{
    program_after_steps, Asked, Newer, Refusal, LIMITED, MERGED, ONE_TEXT,
};
use crate::request_selector::{RequestSymbol, Unworkable};
use crate::temporal_fixedness::visit_expr;
use crate::*;
use pinewasm_hir::{
    is_request_currency_code, CurrencyOperand, CurrencySelector, DynamicSecurity, IntrabarFeed,
    SecuritySymbol, NO_CURRENCY,
};
use std::collections::HashSet;

/// A scalar computation has one expression tree, or none if a
/// requested program evaluates it. A tuple becomes separate reads.
fn price_feed(values: &[SecExpr], tuple: bool) -> Option<request_limit::Feed> {
    match values {
        [SecExpr::Plain(source)] if !tuple => Some(request_limit::Feed::Price(*source)),
        [SecExpr::Compound(_) | SecExpr::Either(_, _)] | [] if !tuple => {
            Some(request_limit::Feed::Computation)
        }
        [_, _, ..] if tuple => {
            let mut fields = Vec::new();
            for value in values {
                let SecExpr::Plain(source) = value else {
                    return None;
                };
                if fields.contains(source) {
                    return None;
                }
                fields.push(*source);
            }
            Some(request_limit::Feed::PriceTuple(fields))
        }
        _ => None,
    }
}

/// Who evaluates a requested expression.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Evaluator<'a> {
    /// The VM, on the chart's bars: the symbol is the chart's.
    Chart,
    /// The host: it is another symbol.
    Host,
    /// The run works the symbol out, so either of them can. The expression must be
    /// one that both evaluate.
    Either,
    /// The VM, on lower-timeframe bars that the host supplies. The expression is always a
    /// program.
    Intrabars(&'a IntrabarFeed),
}

/// The values of a `request.security_lower_tf` call.
struct IntrabarValues {
    values: Vec<HirExpr>,
    /// Whether they are those of a tuple, which can have one.
    tuple_result: bool,
}

/// One value of a requested expression, as the secondary context reads it.
enum SecExpr {
    Plain(BuiltinSeries),
    Compound(HtfExpr),
    /// For [`Evaluator::Either`]: as the host evaluates it, and as the VM does.
    Either(HtfExpr, HtfExpr),
}

/// How many characters of another symbol the check of `request.security_lower_tf` shows.
const SHOWN_OF_A_SYMBOL: i64 = 100;

/// Whether `symbol` is a `ticker.*` call for another chart type, which is never the chart.
fn is_other_chart_type(symbol: &HirExpr) -> bool {
    use pinewasm_hir::TickerFunc as Ticker;
    let HirExprKind::CallPure {
        func: PureFunc::Ticker(ticker) | PureFunc::StructuredTicker(ticker),
        ..
    } = &symbol.kind
    else {
        return false;
    };
    matches!(
        ticker,
        Ticker::Heikinashi | Ticker::Kagi | Ticker::Linebreak | Ticker::Pointfigure | Ticker::Renko
    )
}

/// An operation in the check of a `request.security_lower_tf` call.
fn guard_binary(op: BinOp, lhs: HirExpr, rhs: HirExpr, ty: Type, span: Span) -> HirExpr {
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

/// Stop the run with `message`.
fn guard_stop(message: HirExpr, span: Span) -> HirStmt {
    HirStmt::RuntimeError { message, span }
}

/// The price that a requested value is, if it is nothing else.
fn plain_price(value: &HirExpr) -> Option<BuiltinSeries> {
    match value.kind {
        HirExprKind::ReadBuiltin { series, offset: 0 } if series.is_price_source() => Some(series),
        _ => None,
    }
}

/// A function or branch can forward either shape. A one-element tuple
/// remains distinct from a scalar even though both have one output.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RequestShape {
    Scalar,
    Tuple,
    Tail,
}

/// What a requested expression became.
struct RequestedExpression {
    tuple_result: bool,
    /// False after an error.
    ok: bool,
    /// On the chart's bars it runs as a program: the secondary context cannot
    /// hold it.
    needs_program: bool,
    /// The type of each value.
    types: Vec<Type>,
    /// The tree of each value, unless a program works them out.
    trees: Vec<SecExpr>,
    /// The number of its program, if it has one.
    program: Option<u32>,
    /// What a loop around the call changes in it, where published versions accept the
    /// expression all the same.
    changed: Option<Refusal>,
}

/// Whether the tree of an int divides. An int divided by an int keeps its
/// fraction, also in the constant that a function was worked out into.
fn divides(tree: &HtfExpr) -> bool {
    match tree {
        HtfExpr::Const(value) => value.fract() != 0.0,
        HtfExpr::Binary { op, lhs, rhs, .. } => *op == BinOp::Div || divides(lhs) || divides(rhs),
        HtfExpr::Neg(inner)
        | HtfExpr::History { source: inner, .. }
        | HtfExpr::HistoryRealtime { source: inner, .. }
        | HtfExpr::Ta {
            func: TaFunc::Change,
            source: inner,
            ..
        }
        | HtfExpr::TaInput {
            func: TaFunc::Change,
            source: inner,
            ..
        }
        | HtfExpr::TaFormula {
            func: TaFunc::Change,
            source: inner,
            ..
        } => divides(inner),
        _ => false,
    }
}

/// From here on a float does not hold every int, and a tree works with floats.
const INEXACT_INTS: f64 = (1_u64 << 53) as f64;

/// The least and the greatest value that the tree of an int can have, besides `na`. `None`
/// where it may not give the int that a chart has: it divides, or a part of it has a
/// fraction or can be 2^53 or more in size. All ints of a tree are made of constants, because
/// its prices and other `ta.*` functions give floats. A constant with a fraction is what a
/// function that divides was worked out into.
fn whole_range(tree: &HtfExpr) -> Option<(f64, f64)> {
    let of_ends = |ends: [f64; 4]| {
        let least = ends.into_iter().fold(f64::INFINITY, f64::min);
        (least, ends.into_iter().fold(f64::NEG_INFINITY, f64::max))
    };
    let (least, greatest) = match tree {
        HtfExpr::Const(value) if value.fract() == 0.0 => (*value, *value),
        HtfExpr::Neg(inner) => {
            let (least, greatest) = whole_range(inner)?;
            (-greatest, -least)
        }
        HtfExpr::History { source, .. }
        | HtfExpr::HistoryInput { source, .. }
        | HtfExpr::HistoryRealtime { source, .. } => whole_range(source)?,
        // An input chooses one of the two.
        HtfExpr::EnumSelect {
            when_equal,
            otherwise,
            ..
        } => {
            let one = whole_range(when_equal)?;
            let other = otherwise.as_deref().map_or(Some(one), whole_range)?;
            of_ends([one.0, one.1, other.0, other.1])
        }
        // Integer change is exact on the float tree only if both endpoints
        // and every possible difference stay in the exact range.
        HtfExpr::Ta {
            func: TaFunc::Change,
            source,
            ..
        }
        | HtfExpr::TaInput {
            func: TaFunc::Change,
            source,
            ..
        }
        | HtfExpr::TaFormula {
            func: TaFunc::Change,
            source,
            ..
        } => {
            let (lo, hi) = whole_range(source)?;
            (lo - hi, hi - lo)
        }
        HtfExpr::Binary { op, lhs, rhs, .. } => {
            let (lhs, rhs) = (whole_range(lhs)?, whole_range(rhs)?);
            match op {
                BinOp::Add => (lhs.0 + rhs.0, lhs.1 + rhs.1),
                BinOp::Sub => (lhs.0 - rhs.1, lhs.1 - rhs.0),
                BinOp::Mul => of_ends([lhs.0 * rhs.0, lhs.0 * rhs.1, lhs.1 * rhs.0, lhs.1 * rhs.1]),
                // It has the sign of the left side and is smaller than the right one.
                BinOp::Rem => {
                    let most = rhs.0.abs().max(rhs.1.abs()) - 1.0;
                    (lhs.0.max(-most).min(0.0), lhs.1.min(most).max(0.0))
                }
                _ => return None,
            }
        }
        _ => return None,
    };
    (least > -INEXACT_INTS && greatest < INEXACT_INTS).then_some((least, greatest))
}

/// What published versions accept of a request, apart from its expression.
struct Published {
    /// They take its symbol, its timeframe and its merge modes.
    older: bool,
    /// The call is in the end of a `for`, where they take only a tree.
    in_for_end: bool,
}

/// The point to go back to before a requested expression is analyzed again.
///
/// The second analysis allocates symbols of its own, so what the first one
/// noted about its symbols is never read again. Only what is listed in order,
/// or reported once, has to be taken back.
struct RequestCheckpoint {
    diagnostics: pinewasm_span::DiagnosticsMark,
    pending_stmts: usize,
    ta_states: usize,
    ta_input_bindings: usize,
    ta_input_formulas: usize,
    inputs: usize,
    held_requests: usize,
    newer_calls: usize,
    looped_arguments: usize,
    default_lengths: usize,
    fixed_uses: usize,
    history_offsets: usize,
    input_default_warnings: usize,
    looped_argument_warnings: usize,
    unused_request_warnings: usize,
    hidden_member_errors: usize,
    folded_widths: usize,
    lib_global_stmts: usize,
    bar_variables: usize,
    lib_units: Vec<usize>,
    expansion_nodes: usize,
    expansion_aborted: bool,
    nesting_reported: bool,
    request_nodes: usize,
    request_limit_reported: bool,
    /// Whether each active function call has reported its skipped history.
    warned_history: Vec<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RealtimeCondition {
    Always(bool),
    Realtime,
    Historical,
}

impl RealtimeCondition {
    fn negate(self) -> Self {
        match self {
            Self::Always(value) => Self::Always(!value),
            Self::Realtime => Self::Historical,
            Self::Historical => Self::Realtime,
        }
    }

    fn and(self, rhs: Self) -> Self {
        use RealtimeCondition::{Always, Historical, Realtime};
        match (self, rhs) {
            (Always(false), _)
            | (_, Always(false))
            | (Realtime, Historical)
            | (Historical, Realtime) => Always(false),
            (Always(true), other) | (other, Always(true)) => other,
            (Realtime, Realtime) => Realtime,
            (Historical, Historical) => Historical,
        }
    }

    fn or(self, rhs: Self) -> Self {
        use RealtimeCondition::{Always, Historical, Realtime};
        match (self, rhs) {
            (Always(true), _)
            | (_, Always(true))
            | (Realtime, Historical)
            | (Historical, Realtime) => Always(true),
            (Always(false), other) | (other, Always(false)) => other,
            (Realtime, Realtime) => Realtime,
            (Historical, Historical) => Historical,
        }
    }
}

/// Pure HIR expressions can be omitted when a scalar request result lowers
/// independently. Stateful calls and host requests must stay in the rejected
/// prefix path.
fn scalar_prefix_expr_is_pure(expr: &HirExpr) -> bool {
    match &expr.kind {
        HirExprKind::ConstInt(_)
        | HirExprKind::ConstFloat(_)
        | HirExprKind::ConstBool(_)
        | HirExprKind::ConstString(_)
        | HirExprKind::ConstColor { .. }
        | HirExprKind::ConstNa
        | HirExprKind::ReadBuiltin { .. }
        | HirExprKind::ReadVar { .. }
        | HirExprKind::ReadInput { .. } => true,
        HirExprKind::ReadBuiltinDynamic { offset, .. }
        | HirExprKind::ReadVarDynamic { offset, .. }
        | HirExprKind::IntToFloat(offset)
        | HirExprKind::Unary {
            operand: offset, ..
        } => scalar_prefix_expr_is_pure(offset),
        HirExprKind::Binary { lhs, rhs, .. } => {
            scalar_prefix_expr_is_pure(lhs) && scalar_prefix_expr_is_pure(rhs)
        }
        HirExprKind::Ternary {
            cond,
            then_e,
            else_e,
        } => {
            scalar_prefix_expr_is_pure(cond)
                && scalar_prefix_expr_is_pure(then_e)
                && scalar_prefix_expr_is_pure(else_e)
        }
        HirExprKind::CallPure { args, .. } => args.iter().all(scalar_prefix_expr_is_pure),
        _ => false,
    }
}

/// What the running expansion of a `request.security` expression has spent,
/// and what all expansions of the script have.
///
/// The walkers that follow a variable to its value
/// ([`Analyzer::lower_htf_expr`], [`Analyzer::lower_htf_offset_expr`] and
/// [`Analyzer::htf_realtime_condition`]) call each other, so they share one
/// budget. The outermost walk starts a new one.
#[derive(Default)]
pub(crate) struct RequestExpansion {
    depth: std::cell::Cell<u32>,
    /// Zero once a limit is reached, so no other branch of the same
    /// expansion starts work that goes to waste.
    remaining: std::cell::Cell<u32>,
    /// A limit was reached since the request cleared this flag. Only the
    /// wording of the refusal depends on it, and a helper body that is tried
    /// in more than one way can set it on a way that was not the last.
    exceeded: std::cell::Cell<bool>,
    /// The steps of the whole script. Work that was for nothing took its time
    /// as well, so nothing gives steps back.
    script_steps: std::cell::Cell<usize>,
}

/// The refusal for another symbol, and for one that the run works out, when an
/// expansion reaches [`MAX_REQUEST_EXPANSION_DEPTH`] or
/// [`MAX_REQUEST_EXPANSION_NODES`]: the message, then the note. For the chart's
/// own symbol a program takes over.
const REQUEST_EXPANSION_REFUSAL: (&str, &str) = (
    "`request.security` expression is too large once its variables are replaced by their values",
    "a variable costs one level and one step each time it is read, up to 200 levels and \
     65536 steps: shorten the chain of variables, or read each variable fewer times",
);

/// The note of the refusal at [`MAX_REQUEST_STEPS_PER_SCRIPT`].
const REQUEST_STEPS_NOTE: &str =
    "a variable costs one step each time it is read, also in a line of a helper that its result \
     does not use: request fewer results, or read each variable fewer times";

impl RequestExpansion {
    /// Count `steps` toward the limit for the whole script.
    pub(crate) fn spend(&self, steps: usize) {
        let spent = self.script_steps.get().saturating_add(steps);
        self.script_steps.set(spent);
    }

    /// Whether the script has no steps left. No expansion starts after that.
    pub(crate) fn script_is_spent(&self) -> bool {
        self.script_steps.get() > MAX_REQUEST_STEPS_PER_SCRIPT
    }

    /// Run `walk` one level deeper, or refuse when a limit is reached.
    fn level<T>(&self, walk: impl FnOnce() -> Option<T>) -> Option<T> {
        let depth = self.depth.get();
        if depth == 0 {
            self.remaining.set(MAX_REQUEST_EXPANSION_NODES);
        }
        let remaining = self.remaining.get();
        self.spend(1);
        if depth >= MAX_REQUEST_EXPANSION_DEPTH || remaining == 0 || self.script_is_spent() {
            self.remaining.set(0);
            self.exceeded.set(true);
            return None;
        }
        self.remaining.set(remaining - 1);
        self.depth.set(depth + 1);
        let result = walk();
        self.depth.set(depth);
        result
    }
}

/// Why a request with such a symbol or timeframe is limited to prices.
const READ_WHEN_RUN: &str = "a symbol or timeframe that changes, or that cannot be worked out \
     before the run, is read at each call; one built from constants, inputs and the chart's \
     properties with `?:` and `+` lets the request take any expression";

impl<'r> Analyzer<'r> {
    /// Whether `expr` is a choice among literals and string or bool inputs, by
    /// equality and ternaries. This and
    /// [`Self::request_timeframe_string_expr_supported`] are the trees over
    /// inputs that keep their value from before a loop. What else a request
    /// accepts is in [`pinewasm_hir::request_tree::request_tree_is_supported`].
    pub(crate) fn request_symbol_input_expr_supported(&self, expr: &InputActiveExpr) -> bool {
        match expr {
            InputActiveExpr::Value { value } => {
                matches!(value, InputValue::String(_) | InputValue::Bool(_))
            }
            InputActiveExpr::Na => true,
            InputActiveExpr::Input { input } => self
                .inputs
                .get(*input as usize)
                .is_some_and(|decl| decl.kind == InputKind::String || decl.kind == InputKind::Bool),
            InputActiveExpr::Binary { op, lhs, rhs } => {
                matches!(op, InputActiveBinaryOp::Eq | InputActiveBinaryOp::Ne)
                    && self.request_symbol_input_expr_supported(lhs)
                    && self.request_symbol_input_expr_supported(rhs)
            }
            InputActiveExpr::Ternary {
                condition,
                when_true,
                when_false,
            } => {
                self.request_symbol_input_expr_supported(condition)
                    && self.request_symbol_input_expr_supported(when_true)
                    && self.request_symbol_input_expr_supported(when_false)
            }
            _ => false,
        }
    }

    /// The integer-only subset that can safely feed `str.tostring` in a
    /// run-stable request timeframe. Keeping this separate from the general
    /// host-active call allowlist avoids exposing integer formatting through
    /// unrelated host-reactive metadata.
    fn request_timeframe_int_expr_supported(&self, expr: &InputActiveExpr) -> bool {
        match expr {
            InputActiveExpr::Value {
                value: InputValue::Int(_),
            } => true,
            InputActiveExpr::Input { input } => self
                .inputs
                .get(*input as usize)
                .is_some_and(|decl| decl.kind == InputKind::Int),
            InputActiveExpr::Unary {
                op: InputActiveUnaryOp::Neg,
                operand,
            } => self.request_timeframe_int_expr_supported(operand),
            InputActiveExpr::Binary {
                op:
                    InputActiveBinaryOp::Add
                    | InputActiveBinaryOp::Sub
                    | InputActiveBinaryOp::Mul
                    | InputActiveBinaryOp::Rem,
                lhs,
                rhs,
            } => {
                self.request_timeframe_int_expr_supported(lhs)
                    && self.request_timeframe_int_expr_supported(rhs)
            }
            _ => false,
        }
    }

    /// String fragments accepted inside a timeframe expression. Numeric
    /// inputs become strings only through the default, unformatted
    /// `str.tostring(int)` overload; floats and formatting patterns stay out
    /// because their textual form is not stable enough to key a request selector.
    pub(crate) fn request_timeframe_string_expr_supported(&self, expr: &InputActiveExpr) -> bool {
        match expr {
            InputActiveExpr::Value {
                value: InputValue::String(_),
            } => true,
            InputActiveExpr::Input { input } => self
                .inputs
                .get(*input as usize)
                .is_some_and(|decl| decl.kind == InputKind::String),
            InputActiveExpr::Call { function, args }
                if function == "str.tostring" && args.len() == 1 =>
            {
                self.request_timeframe_int_expr_supported(&args[0])
            }
            InputActiveExpr::Binary {
                op: InputActiveBinaryOp::Add,
                lhs,
                rhs,
            } => {
                self.request_timeframe_string_expr_supported(lhs)
                    && self.request_timeframe_string_expr_supported(rhs)
            }
            InputActiveExpr::Ternary {
                condition,
                when_true,
                when_false,
            } => {
                self.request_symbol_input_expr_supported(condition)
                    && self.request_timeframe_string_expr_supported(when_true)
                    && self.request_timeframe_string_expr_supported(when_false)
            }
            _ => false,
        }
    }

    /// Describe `expr` for a request selector: the bounded `InputActiveExpr`
    /// wire representation, with the calls of
    /// [`pinewasm_hir::request_tree::RequestCall`]. These descriptions are kept
    /// separately from ordinary input-active expressions, so a request-only call
    /// is never advertised as a general host-active function.
    pub(crate) fn describe_request_expr(&self, expr: &HirExpr) -> HostDescription {
        let mut size = self.new_description();
        let expression = self.build_request_expr(expr, &mut size);
        self.finish_description(size, expression)
    }

    /// The description of a value for a request, or `None` when it has none or is
    /// not small. Unlike [`Self::describe_request_expr`], this takes nothing from
    /// what the script has left for large descriptions.
    pub(crate) fn describe_small_request_expr(&self, expr: &HirExpr) -> Option<HostDescription> {
        let mut size = DescriptionSize::small();
        let expression = self.build_request_expr(expr, &mut size);
        let described = size.describe(expression);
        matches!(described, HostDescription::Complete(_)).then_some(described)
    }

    /// The request form of a value to keep beside its general description, or
    /// `None` when it has none or the general description already says the same.
    pub(crate) fn request_input_expr_origin(
        &self,
        expr: &HirExpr,
        general: &ActiveOrigin,
    ) -> Option<HostDescription> {
        let request = self.describe_request_expr(expr);
        let kept = match &request {
            HostDescription::Complete(described) => !described.active_only,
            HostDescription::TooLarge => true,
            HostDescription::Unsupported => false,
        };
        (kept && request != general.description).then_some(request)
    }

    /// The general description of `expr`, with nothing counted in `size` when
    /// it has none, or one that a request does not accept.
    fn build_general_request_expr(
        &self,
        expr: &HirExpr,
        size: &mut DescriptionSize,
    ) -> Option<InputActiveExpr> {
        let before = *size;
        let described = self
            .build_active_expr(expr, size)
            .filter(|_| size.active_only == before.active_only);
        if described.is_none() {
            *size = before;
        }
        described
    }

    /// [`Self::describe_request_expr`] for a part of a value; see
    /// [`Self::build_active_expr`] for `size`.
    fn build_request_expr(
        &self,
        expr: &HirExpr,
        size: &mut DescriptionSize,
    ) -> Option<InputActiveExpr> {
        match &expr.kind {
            HirExprKind::ReadVar { symbol, offset: 0 } => {
                match self.request_input_expr_origins.get(symbol) {
                    Some(HostDescription::Complete(described)) if size.add_described(described) => {
                        Some(described.expression.clone())
                    }
                    // The rest is only visited, as in `build_active_expr`.
                    Some(HostDescription::Complete(_)) => Some(InputActiveExpr::Na),
                    Some(HostDescription::TooLarge | HostDescription::Unsupported) => {
                        size.add(usize::MAX);
                        Some(InputActiveExpr::Na)
                    }
                    None => self.build_active_expr(expr, size),
                }
            }
            // The chart's own properties are fixed for the run.
            HirExprKind::ReadBuiltin { series, offset: 0 }
                if pinewasm_hir::request_tree::is_request_property(*series) =>
            {
                size.add(1);
                Some(InputActiveExpr::Call {
                    function: series.name().to_owned(),
                    args: Vec::new(),
                })
            }
            HirExprKind::CallPure { func, args }
                if match func {
                    PureFunc::TimeframeInSeconds | PureFunc::TimeframeFromSeconds => true,
                    PureFunc::StrTostring => args.len() == 1 && args[0].ty == Type::Int,
                    PureFunc::MathMax | PureFunc::MathMin => expr.ty == Type::Int,
                    _ => false,
                } =>
            {
                size.add(1);
                Some(InputActiveExpr::Call {
                    function: func.name().to_owned(),
                    args: args
                        .iter()
                        .map(|arg| self.build_request_expr(arg, size))
                        .collect::<Option<Vec<_>>>()?,
                })
            }
            HirExprKind::Unary { op, operand } => {
                self.build_general_request_expr(expr, size).or_else(|| {
                    size.add(1);
                    Some(InputActiveExpr::Unary {
                        op: match op {
                            UnOp::Not => InputActiveUnaryOp::Not,
                            UnOp::Neg => InputActiveUnaryOp::Neg,
                        },
                        operand: Box::new(self.build_request_expr(operand, size)?),
                    })
                })
            }
            HirExprKind::Binary { op, lhs, rhs } => {
                self.build_general_request_expr(expr, size).or_else(|| {
                    size.add(1);
                    let op = match op {
                        BinOp::Add => InputActiveBinaryOp::Add,
                        BinOp::Sub => InputActiveBinaryOp::Sub,
                        BinOp::Mul => InputActiveBinaryOp::Mul,
                        BinOp::Div => InputActiveBinaryOp::Div,
                        BinOp::Rem => InputActiveBinaryOp::Rem,
                        BinOp::Lt => InputActiveBinaryOp::Lt,
                        BinOp::Le => InputActiveBinaryOp::Le,
                        BinOp::Gt => InputActiveBinaryOp::Gt,
                        BinOp::Ge => InputActiveBinaryOp::Ge,
                        BinOp::Eq => InputActiveBinaryOp::Eq,
                        BinOp::Ne => InputActiveBinaryOp::Ne,
                        BinOp::And => InputActiveBinaryOp::And,
                        BinOp::Or => InputActiveBinaryOp::Or,
                    };
                    Some(InputActiveExpr::Binary {
                        op,
                        lhs: Box::new(self.build_request_expr(lhs, size)?),
                        rhs: Box::new(self.build_request_expr(rhs, size)?),
                    })
                })
            }
            HirExprKind::Ternary {
                cond,
                then_e,
                else_e,
            } => self.build_general_request_expr(expr, size).or_else(|| {
                size.add(1);
                Some(InputActiveExpr::Ternary {
                    condition: Box::new(self.build_request_expr(cond, size)?),
                    when_true: Box::new(self.build_request_expr(then_e, size)?),
                    when_false: Box::new(self.build_request_expr(else_e, size)?),
                })
            }),
            _ => self.build_active_expr(expr, size),
        }
    }

    /// The constant text of `expr`, unless a text function has a part in it
    /// ([`Self::worked_out_string`]). The request that keeps it counts it
    /// ([`Self::copy_request_text`]).
    pub(crate) fn constant_request_text(&self, expr: &HirExpr) -> Option<Text> {
        if let HirExprKind::ConstString(text) = &expr.kind {
            return Some(text.clone());
        }
        if self.reads_text_call(expr) {
            return None;
        }
        match self.fold_const(expr) {
            Ok(ConstValue::String(text)) => Some(text),
            _ => None,
        }
    }

    /// The text that `expr` has at compile time: its constant value, or the default
    /// of the input that it reads.
    fn known_request_text(&self, expr: &HirExpr) -> Option<Text> {
        if let Some(text) = self.constant_request_text(expr) {
            return Some(text);
        }
        if let Ok(ConstValue::String(text)) = self.fold_const(expr) {
            return Some(text);
        }
        let origin = self.input_origin_for_expr(expr)?;
        match &self.inputs.get(origin.input as usize)?.defval {
            InputValue::String(text) => Some(text.as_str().into()),
            _ => None,
        }
    }

    /// Report a style, a display set, a ticker option or a merge setting where a
    /// request needs a string. All are constant text in the program, so their type
    /// is what tells them apart.
    fn refuse_option_as_string(
        &mut self,
        callee: &str,
        param: &str,
        value: &HirExpr,
        span: Span,
    ) -> bool {
        if !value.ty.is_output_option() && !value.ty.is_ticker_option() && !value.ty.is_merge_mode()
        {
            return false;
        }
        self.error(
            codes::E0205,
            format!(
                "`{callee}` argument `{param}` must be string, found {}",
                value.ty.describe()
            ),
            span,
            "expected string",
        );
        true
    }

    /// Check the `gaps` or `lookahead` argument of a request: a value of the
    /// `expected` type that is the same each time the call runs.
    fn check_merge_mode(
        &mut self,
        callee: &str,
        param: &str,
        expected: &Type,
        value: &HirExpr,
        span: Span,
    ) -> bool {
        if value.ty.is_error() {
            return false;
        }
        if value.ty != *expected {
            let expected = expected.describe();
            self.error(
                codes::E0205,
                format!(
                    "`{callee}` argument `{param}` must be {expected}, found {}",
                    value.ty.describe()
                ),
                span,
                format!("expected {expected}"),
            );
            return false;
        }
        if value.qualifier > Qualifier::Simple
            || self.loop_changes_value(value)
            || self.for_end_changes_value(value)
        {
            self.error(
                codes::E0206,
                format!("`{callee}` argument `{param}` must be simple or weaker, found series"),
                span,
                "expected a simple value",
            );
            return false;
        }
        self.defer_temporal_fixedness_at(value, callee, param, span);
        true
    }

    /// An empty or chart-symbol string resolves to the chart's own feed
    /// (`syminfo.tickerid`). A constant empty symbol, written directly or
    /// through a const binding, is read as `syminfo.tickerid`, so every later
    /// check treats it as the chart feed.
    fn chart_symbol_for_empty(&self, hir: &HirExpr) -> Option<HirExpr> {
        let text = self.constant_request_text(hir);
        if text.is_none_or(|text| !text.as_str().is_empty()) {
            return None;
        }
        let series = BuiltinSeries::SyminfoTickerid;
        Some(HirExpr {
            kind: HirExprKind::ReadBuiltin { series, offset: 0 },
            ty: series.value_type(),
            qualifier: series.current_read_qualifier(),
            span: hir.span,
        })
    }

    /// Recover whether an expression denotes the chart's current feed. The two
    /// `syminfo` accessors are runtime-backed simple strings, while this
    /// provenance remains analyzer-only so request lowering does not confuse a
    /// literal string that happens to contain `"syminfo.tickerid"` with the
    /// builtin itself.
    pub(crate) fn current_feed_symbol_for_expr(&self, expr: &HirExpr) -> Option<BuiltinSeries> {
        self.chart_symbol_origin_for_expr(expr)
            .filter(|series| Self::is_feed_symbol(*series))
    }

    /// Whether `series` names the chart's symbol. The currencies do not.
    pub(crate) fn is_feed_symbol(series: BuiltinSeries) -> bool {
        matches!(
            series,
            BuiltinSeries::SyminfoTicker | BuiltinSeries::SyminfoTickerid
        )
    }

    /// Whether `expr` is the chart's `syminfo.currency`, also through unchanged aliases.
    fn is_chart_currency(&self, expr: &HirExpr) -> bool {
        self.chart_symbol_origin_for_expr(expr) == Some(BuiltinSeries::SyminfoCurrency)
    }

    /// Preserve unchanged chart symbol and currency accessors through ordinary aliases.
    pub(crate) fn chart_symbol_origin_for_expr(&self, expr: &HirExpr) -> Option<BuiltinSeries> {
        match &expr.kind {
            HirExprKind::ReadBuiltin {
                series:
                    series @ (BuiltinSeries::SyminfoTicker
                    | BuiltinSeries::SyminfoTickerid
                    | BuiltinSeries::SyminfoBasecurrency
                    | BuiltinSeries::SyminfoCurrency),
                offset: 0,
            } => Some(*series),
            HirExprKind::ReadVar { symbol, offset: 0 } => {
                self.current_feed_symbols.get(symbol).copied()
            }
            _ => None,
        }
    }

    /// Encode a chart-base-currency suffix so the host selector can resolve
    /// it from the current chart metadata on each run. Hex encoding keeps any
    /// literal suffix out of the slash-delimited selector grammar.
    pub(crate) fn chart_basecurrency_suffix_for_expr(&self, expr: &HirExpr) -> Option<String> {
        let HirExprKind::Binary {
            op: BinOp::Add,
            lhs,
            rhs,
        } = &expr.kind
        else {
            return None;
        };
        (self.chart_symbol_origin_for_expr(lhs) == Some(BuiltinSeries::SyminfoBasecurrency)).then(
            || match &rhs.kind {
                HirExprKind::ConstString(suffix) => Some(suffix.as_str().as_bytes().iter().fold(
                    String::new(),
                    |mut encoded, byte| {
                        use std::fmt::Write;
                        write!(&mut encoded, "{byte:02x}").expect("writing to String cannot fail");
                        encoded
                    },
                )),
                _ => None,
            },
        )?
    }

    pub(crate) fn current_chart_timeframe_for_expr(&self, expr: &HirExpr) -> bool {
        match &expr.kind {
            HirExprKind::ReadBuiltin {
                series: BuiltinSeries::TimeframePeriod,
                offset: 0,
            } => true,
            HirExprKind::ReadVar { symbol, offset: 0 } => {
                self.current_chart_timeframes.contains(symbol)
            }
            _ => Self::is_v5_timeframe_period_compat_expr(expr),
        }
    }

    /// Recognize the `timeframe.period` expression form that always denotes the
    /// chart timeframe when the multiplier is one. Every branch denotes the
    /// chart's own timeframe, so a request selector may
    /// use the existing chart-context path without evaluating a string
    /// selector from a bar-dependent expression.
    fn is_v5_timeframe_period_compat_expr(expr: &HirExpr) -> bool {
        fn read(expr: &HirExpr, series: BuiltinSeries) -> bool {
            matches!(
                expr.kind,
                HirExprKind::ReadBuiltin {
                    series: found,
                    offset: 0
                } if found == series
            )
        }
        fn timeframe_period(expr: &HirExpr) -> bool {
            read(expr, BuiltinSeries::TimeframePeriod)
        }
        fn branch(
            expr: &HirExpr,
            series: BuiltinSeries,
            value: &str,
            tail: fn(&HirExpr) -> bool,
        ) -> bool {
            let HirExprKind::Ternary {
                cond,
                then_e,
                else_e,
            } = &expr.kind
            else {
                return false;
            };
            read(cond, series)
                && matches!(&then_e.kind, HirExprKind::ConstString(found) if found == value)
                && tail(else_e)
        }
        fn seconds(expr: &HirExpr) -> bool {
            branch(
                expr,
                BuiltinSeries::TimeframeIsseconds,
                "S",
                timeframe_period,
            )
        }
        fn monthly(expr: &HirExpr) -> bool {
            branch(expr, BuiltinSeries::TimeframeIsmonthly, "M", seconds)
        }
        fn weekly(expr: &HirExpr) -> bool {
            branch(expr, BuiltinSeries::TimeframeIsweekly, "W", monthly)
        }
        fn daily(expr: &HirExpr) -> bool {
            branch(expr, BuiltinSeries::TimeframeIsdaily, "D", weekly)
        }

        let HirExprKind::Ternary {
            cond,
            then_e,
            else_e,
        } = &expr.kind
        else {
            return false;
        };
        let is_multiplier_not_one = matches!(
            &cond.kind,
            HirExprKind::Binary {
                op: BinOp::Ne,
                lhs,
                rhs,
            } if (read(lhs, BuiltinSeries::TimeframeMultiplier)
                && matches!(rhs.kind, HirExprKind::ConstInt(1)))
                || (read(rhs, BuiltinSeries::TimeframeMultiplier)
                    && matches!(lhs.kind, HirExprKind::ConstInt(1)))
        );
        is_multiplier_not_one && timeframe_period(then_e) && daily(else_e)
    }

    /// Check a `request.security(symbol, timeframe, expression, gaps?,
    /// lookahead?, ignore_invalid_symbol?, currency?, calc_bars_count?)` call.
    /// Produces a `series float`.
    ///
    /// `request.security` is modeled as either an honest same-feed resample of
    /// the chart's own bars to a higher timeframe (see `pinewasm_vm::resample`
    /// and docs/runtime.md), or as a host-provided external-symbol series. The
    /// analyzer therefore enforces:
    ///  - `symbol` must be `syminfo.ticker`/`syminfo.tickerid`, a constant
    ///    string, or a string that the run works out from inputs and the chart's
    ///    properties (`request_selector.rs`). The `syminfo` builtins use the
    ///    chart's own feed; any other string folds into a host selector under
    ///    `MarketData::request_data`, and a worked-out one can turn out to be
    ///    the chart's own symbol;
    ///  - `timeframe` must be a known constant string, `timeframe.period`, a
    ///    direct string input (including unchanged ordinary aliases), or a
    ///    string that the run works out in the same way;
    ///    constants and selected inputs have a sane range
    ///    (rejecting an absurd/overflowing numeral). The actual chart
    ///    timeframe is a runtime property this analyzer cannot see, so the
    ///    requested timeframe must be higher than the chart timeframe. The VM
    ///    enforces this against the real feed
    ///    (`RuntimeErrorKind::SecurityTimeframeBelowChart`) rather than
    ///    comparing it here against a hard-coded chart timeframe;
    ///  - `expression` is either a plain OHLCV/derived builtin series read
    ///    (`close`, `hl2`, ...) or a compound sub-expression that can lower
    ///    into an `HtfExpr` tree. Same-feed compound expressions execute in a
    ///    secondary context; external-symbol compounds use a canonical host
    ///    selector that identifies the expression and merge modes;
    ///  - `gaps` / `lookahead` (optional) must be `barmerge.*` values of the
    ///    matching type that the compiler knows; they default to `gaps_off` /
    ///    `lookahead_off`. Requesting
    ///    either as `_on` for a plain external-symbol read is rejected
    ///    (`E0242`): that fast path has no HTF bucketing on our side for these
    ///    flags to affect. External compound selectors encode the modes for the
    ///    host to honor;
    ///  - `ignore_invalid_symbol` (optional) must be an input bool. The network-free
    ///    runtime already represents a missing external host series as `na`,
    ///    which is the observable result requested by `true`.
    fn scalar_request_prefix_can_be_omitted(
        &self,
        prefix: &[HirStmt],
        expression: &HirExpr,
    ) -> bool {
        // Admission checks run outside the request's own lowering.
        let () = debug_assert_eq!(self.request_lowering.get(), RequestLowering::Chart);
        if self.lower_htf_expr(expression, &mut 0, &mut 0).is_none() {
            return false;
        }
        prefix.iter().all(|statement| match statement {
            HirStmt::Assign { symbol, value, .. } => self
                .symbols
                .get(symbol.0 as usize)
                .is_some_and(|declaration| {
                    !declaration.persistent
                        && !declaration.varip
                        && scalar_prefix_expr_is_pure(value)
                }),
            _ => false,
        })
    }

    pub(crate) fn analyze_security_call(&mut self, args: &[ast::CallArg], span: Span) -> HirExpr {
        self.analyze_security_result(args, span, RequestShape::Scalar)
    }

    pub(crate) fn analyze_security_tail_call(
        &mut self,
        args: &[ast::CallArg],
        span: Span,
    ) -> HirExpr {
        self.analyze_security_result(args, span, RequestShape::Tail)
    }

    pub(crate) fn analyze_security_tuple_call(
        &mut self,
        args: &[ast::CallArg],
        span: Span,
    ) -> TupleRhs {
        let result = self.analyze_security_result(args, span, RequestShape::Tuple);
        match result.kind {
            HirExprKind::Tuple { elements } => TupleRhs::Elements(elements),
            _ => TupleRhs::Error,
        }
    }

    fn analyze_security_result(
        &mut self,
        args: &[ast::CallArg],
        span: Span,
        shape: RequestShape,
    ) -> HirExpr {
        // Older requests in an end use the values from before the loop.
        // A counted loop inside the request still rechecks its own end.
        let mut ends = std::mem::take(&mut self.for_ends);
        let result = self.analyze_security_operands(args, span, shape, &mut ends);
        self.for_ends = ends;
        result
    }

    fn analyze_security_operands(
        &mut self,
        args: &[ast::CallArg],
        span: Span,
        shape: RequestShape,
        ends: &mut Vec<HashSet<SymbolId>>,
    ) -> HirExpr {
        // Bind by position then name, keeping the sparse layout: the optional
        // `gaps`/`lookahead` can be supplied by name independently (a named
        // `lookahead=` must NOT force `gaps` to be present), unlike the dense
        // `bind_positional` helper (which E0204s an interior gap).
        let in_for_end = !ends.is_empty();
        let newer = self.newer_calls.len();
        let (bound, overflow) =
            match self.bind_call_args("request.security", &SECURITY_PARAM_NAMES, args) {
                Some(a) => a,
                None => return self.error_expr(span),
            };
        // Arity: the three required params must be present; no overflow.
        let missing_required = bound[0].is_none() || bound[1].is_none() || bound[2].is_none();
        if missing_required || !overflow.is_empty() {
            self.error(
                codes::E0204,
                format!(
                    "`request.security` expects 3 to 8 argument(s), found {}",
                    args.len()
                ),
                span,
                "expected 3 to 8 argument(s) (symbol, timeframe, expression, gaps?, lookahead?, ignore_invalid_symbol?, currency?, calc_bars_count?)",
            );
            for arg in bound.iter().flatten().chain(overflow.iter()) {
                let _ = self.analyze_expr(arg);
            }
            return self.error_expr(span);
        }
        // Required slots are present (checked above).
        let symbol_arg = bound[0].unwrap();
        let timeframe_arg = bound[1].unwrap();
        let expression_arg = bound[2].unwrap();

        // Keep the fixed form whenever both strings can be worked out before
        // the run. Any other string is read each time that the call runs.
        let allow_dynamic = self.dynamic_requests_enabled();
        let read_when_run = |value: &HirExpr| allow_dynamic && value.ty == Type::String;
        let mut dynamic = false;
        let looped = self.looped_arguments.len();
        // --- symbol: own feed or host-provided external selector -------------
        // Normalizing an empty selector erases the read of its source.
        let symbol_hir = self.analyze_expr(symbol_arg);
        self.defer_temporal_fixedness_at(
            &symbol_hir,
            "request.security",
            "symbol",
            symbol_arg.span(),
        );
        let chart_alias = self.chart_symbol_for_empty(&symbol_hir);
        let fixed_symbol = chart_alias.as_ref().unwrap_or(&symbol_hir);
        let mut ok = !symbol_hir.ty.is_error()
            && !self.refuse_option_as_string(
                "request.security",
                "symbol",
                &symbol_hir,
                symbol_arg.span(),
            );
        let mut external_symbol: Option<String> = None;
        let mut symbol_input = None;
        let mut evaluator = Evaluator::Chart;
        if ok {
            match self.request_symbol(fixed_symbol, symbol_arg.span()) {
                Ok(RequestSymbol::Chart) => {}
                Ok(RequestSymbol::Named(name)) => {
                    external_symbol = Some(name);
                    evaluator = Evaluator::Host;
                }
                Ok(RequestSymbol::WorkedOut { text, input }) => {
                    external_symbol = Some(text);
                    symbol_input = input;
                    evaluator = Evaluator::Either;
                }
                Err(Unworkable::NotFixed) if read_when_run(&symbol_hir) => {
                    evaluator = Evaluator::Either;
                    dynamic = true;
                }
                Err(why) => {
                    if !self.report_long_const_string(&symbol_hir, symbol_arg.span()) {
                        self.refuse_request_string(
                            "symbol",
                            &why,
                            symbol_arg.span(),
                            "use `syminfo.tickerid`, `input.symbol(...)`, a symbol such as \
                             \"NASDAQ:AAPL\", or `\"BINANCE:\" + syminfo.basecurrency + \"USDT\"`",
                        );
                    }
                    ok = false;
                }
            }
        }

        // --- timeframe: known constant or runtime chart period ----------------
        // The timeframe ordering check needs the ACTUAL chart feed timeframe,
        // which is a runtime property this analyzer cannot see — checking it
        // here against a hard-coded chart timeframe (e.g. assuming a daily
        // chart) would wrongly reject a valid intraday
        // request (chart "5", request "60") and wrongly accept an invalid one
        // (chart "1W", request "1D"). The VM enforces it against the real feed
        // instead (`RuntimeErrorKind::SecurityTimeframeBelowChart`).
        let tf_hir = self.analyze_expr(timeframe_arg);
        self.defer_temporal_fixedness_at(
            &tf_hir,
            "request.security",
            "timeframe",
            timeframe_arg.span(),
        );
        let mut chart_tf = self.current_chart_timeframe_for_expr(&tf_hir);
        // A timeframe from a text function is read each time the call runs. One that
        // can never be valid is an error all the same.
        let reads_text_call = self.reads_text_call(&tf_hir);
        let tf_input = if tf_hir.ty == Type::String
            && !reads_text_call
            && !matches!(&tf_hir.kind, HirExprKind::ReadVar { symbol, .. }
                if self.symbols[symbol.0 as usize].persistent
                    || self.symbols[symbol.0 as usize].varip)
        {
            self.input_origin_for_expr(&tf_hir)
                .filter(|origin| !origin.inverted)
                .map(|origin| origin.input)
                .or_else(|| self.selected_input_for_expr(&tf_hir))
        } else {
            None
        };
        let mut htf_seconds = 0i64;
        let mut calendar_months = None;
        let mut tf_token = None;
        let mut timeframe_expr = None;
        if self.refuse_option_as_string(
            "request.security",
            "timeframe",
            &tf_hir,
            timeframe_arg.span(),
        ) {
            ok = false;
        } else if !tf_hir.ty.is_error() {
            if chart_tf {
                // Zero is reserved for the chart's actual timeframe. The VM
                // resolves it before validation and resampling; external
                // selectors substitute the chart's timeframe at lookup.
                tf_token = Some("@chart".to_owned());
            } else if let Some(input) = tf_input {
                // Negative lengths encode a run-constant input id. This keeps
                // the existing request opcode's wire shape while the VM
                // resolves the selected timeframe on every run.
                htf_seconds = -i64::from(input) - 1;
                tf_token = Some("@input".to_owned());
            } else {
                let constant = self.const_input_value_from_hir(&tf_hir);
                match constant {
                    Some(InputValue::String(tf))
                        if !reads_text_call
                            || (!tf.is_empty()
                                && pinewasm_hir::check_script_timeframe(&tf).is_err()) =>
                    {
                        if tf.is_empty() {
                            chart_tf = true;
                            tf_token = Some("@chart".to_owned());
                        } else if let Err(message) = pinewasm_hir::check_script_timeframe(&tf) {
                            self.error(
                                codes::E0242,
                                format!("`request.security` {message}"),
                                timeframe_arg.span(),
                                "expected a timeframe string",
                            );
                            ok = false;
                        } else {
                            let requested = timeframe_seconds(&tf);
                            // Generous sanity ceiling (~100 years). A larger value means
                            // an absurd/overflowing numeral (`timeframe_seconds`
                            // saturates rather than panicking) — reject it cleanly
                            // instead of silently accepting a nonsensical timeframe.
                            if requested > pinewasm_hir::MAX_REQUEST_TIMEFRAME_SECONDS {
                                self.error(
                                    codes::E0242,
                                    format!("`request.security` timeframe `{tf}` is out of range"),
                                    timeframe_arg.span(),
                                    "use a realistic timeframe (seconds up to months, e.g. \"1D\", \"1W\", \"3M\")",
                                );
                                ok = false;
                            } else {
                                htf_seconds = requested;
                                tf_token = Some(tf.clone());
                                let trimmed = tf.trim();
                                let (number, unit) = trimmed.split_at(
                                    trimmed.char_indices().last().map_or(0, |(index, _)| index),
                                );
                                // Preserve the W unit through the existing serialized
                                // timeframe-expression lane: nominal seconds alone cannot
                                // distinguish calendar weeks from fixed-width 7D blocks.
                                if unit.eq_ignore_ascii_case("W") {
                                    timeframe_expr = Self::encode_request_string_expr(
                                        pinewasm_hir::request_tree::INPUT_TREE_PREFIX,
                                        &InputActiveExpr::Value {
                                            value: InputValue::String(tf.clone()),
                                        },
                                    );
                                    if timeframe_expr.is_none() {
                                        self.error(
                                            codes::E0242,
                                            "request timeframe encoding is out of range",
                                            timeframe_arg.span(),
                                            "use a bounded timeframe string",
                                        );
                                        ok = false;
                                    }
                                }
                                if unit.eq_ignore_ascii_case("M") {
                                    calendar_months = if number.is_empty() {
                                        Some(1)
                                    } else {
                                        number.parse::<u32>().ok().filter(|months| *months > 0)
                                    };
                                }
                            }
                        }
                    }
                    // A non-string timeframe is a type error (`E0205`), not
                    // one of the request restrictions `E0242` reports.
                    _ if tf_hir.ty != Type::String => {
                        self.error(
                            codes::E0205,
                            format!(
                                "`request.security` argument `timeframe` must be string, found {}",
                                tf_hir.ty.describe()
                            ),
                            timeframe_arg.span(),
                            "expected string",
                        );
                        ok = false;
                    }
                    _ => match self.worked_out_string("timeframe", &tf_hir, timeframe_arg.span()) {
                        Ok(encoded) => {
                            tf_token = Some(encoded.clone());
                            timeframe_expr = Some(encoded);
                        }
                        Err(Unworkable::NotFixed) if read_when_run(&tf_hir) => {
                            dynamic = true;
                        }
                        Err(why) => {
                            if !self.report_long_const_string(&tf_hir, timeframe_arg.span()) {
                                self.refuse_request_string(
                                    "timeframe",
                                    &why,
                                    timeframe_arg.span(),
                                    "pass a timeframe such as \"1D\", `input.timeframe(...)`, \
                                     `timeframe.period`, or \
                                     `timeframe.from_seconds(timeframe.in_seconds() * 4)`",
                                );
                            }
                            ok = false;
                        }
                    },
                }
            }
        } else {
            ok = false;
        }

        // The CFTC code of a symbol is no series of the host. It is read from the
        // present symbol wherever the call runs.
        let cftc_code = (shape != RequestShape::Tuple)
            .then(|| self.requested_cftc_code(expression_arg))
            .flatten();
        let each_time = dynamic || cftc_code.is_some();
        if each_time {
            // Both strings are read again on every pass of a loop, so one that
            // could also be worked out before the run may change there.
            self.looped_arguments.truncate(looped);
        } else if ok {
            self.note_fixed_string(looped, "symbol", &symbol_hir, symbol_arg.span());
            self.note_fixed_string(looped, "timeframe", &tf_hir, timeframe_arg.span());
        }

        // For a per-execution call, the *other* selector can change too.
        // Its initializer may have looked like an explicit chart alias, an
        // empty string or a literal symbol. Keep the read of its current value
        // and leave the established fixed-request rules alone.
        let symbol_changes = each_time && self.loop_changes_value(&symbol_hir);
        let symbol_hir = if symbol_changes {
            evaluator = Evaluator::Either;
            symbol_hir
        } else {
            chart_alias.unwrap_or(symbol_hir)
        };
        if each_time && self.loop_changes_value(&tf_hir) {
            chart_tf = false;
        }

        // --- expression: a plain price series OR a compound HTF sub-program --
        // A plain OHLCV/derived read lowers to `ReadSecurity` (fast path); a
        // tractable compound expression (ta.* / arithmetic over the resampled
        // OHLCV) lowers into an `HtfExpr` tree run by a secondary context.
        // Anything the secondary context cannot yet evaluate is
        // rejected with `E0244`.
        //
        // For the chart's own symbol, an expression that the tree cannot hold
        // becomes a program of its own (`request_program.rs`).
        let count_arg = bound.get(7).copied().flatten();
        // Only the VM runs a program. Any other request with a count is refused below.
        let limited =
            evaluator == Evaluator::Chart && !dynamic && !self.asks_for_all_bars(count_arg);
        let before = self.diagnostics.mark();
        let published = Published {
            older: !dynamic && self.newer_calls.len() == newer,
            in_for_end,
        };
        let requested = if cftc_code.is_some() {
            if ok && !chart_tf {
                self.error(
                    codes::E0244,
                    "`request.security` can only read `syminfo.cftc_code` on the chart's timeframe",
                    timeframe_arg.span(),
                    "pass `\"\"` or `timeframe.period`: the code of a symbol is the same on every timeframe",
                );
                ok = false;
            }
            Some(RequestedExpression {
                tuple_result: false,
                ok: true,
                needs_program: false,
                types: Vec::new(),
                trees: Vec::new(),
                program: None,
                changed: None,
            })
        } else {
            self.analyze_requested(expression_arg, span, shape, evaluator, published, limited)
        };
        if evaluator == Evaluator::Either && cftc_code.is_none() {
            for diagnostic in self.diagnostics.kept_since_mut(before) {
                if diagnostic.code.as_deref() == Some(codes::E0244) {
                    diagnostic.notes.push(
                        "the run works the symbol out, so it can be another one than the chart's; \
                         write `syminfo.tickerid` to request the chart's own"
                            .into(),
                    );
                    if dynamic {
                        diagnostic.notes.push(READ_WHEN_RUN.into());
                    }
                }
            }
        }
        let Some(requested) = requested else {
            return self.error_expr(span);
        };
        ok &= requested.ok;
        let RequestedExpression {
            tuple_result,
            types: result_types,
            trees: sec_exprs,
            program,
            changed,
            ..
        } = requested;

        // --- gaps / lookahead: optional barmerge.* values --------------------
        // They are settled here, so in the end of a `for` a variable that the
        // loop changes cannot give its value from before the loop.
        std::mem::swap(&mut self.for_ends, ends);
        let gaps_on = match self.security_barmerge_flag(
            bound.get(3).copied().flatten(),
            "gaps",
            &Type::BarmergeGaps,
            "barmerge.gaps_off",
            "barmerge.gaps_on",
        ) {
            Ok(v) => v,
            Err(()) => {
                ok = false;
                false
            }
        };
        let lookahead_on = match self.security_barmerge_flag(
            bound.get(4).copied().flatten(),
            "lookahead",
            &Type::BarmergeLookahead,
            "barmerge.lookahead_off",
            "barmerge.lookahead_on",
        ) {
            Ok(v) => v,
            Err(()) => {
                ok = false;
                false
            }
        };
        std::mem::swap(&mut self.for_ends, ends);
        if let Some(arg) = bound.get(5).copied().flatten() {
            let hir = self.analyze_expr_expecting(arg, Some(&Type::Bool));
            if !hir.ty.is_error() && hir.ty != Type::Bool {
                self.error(
                    codes::E0205,
                    format!(
                        "`request.security` `ignore_invalid_symbol` must be bool, found {}",
                        hir.ty.describe()
                    ),
                    arg.span(),
                    "pass `true` or `false`",
                );
                ok = false;
            } else if !hir.ty.is_error() {
                ok &= self.check_argument_qualifier(
                    "request.security",
                    "ignore_invalid_symbol",
                    Qualifier::Input,
                    &hir,
                    arg.span(),
                );
            }
        }

        // --- currency: const string, conversion is a host concern ------------
        // The network-free runtime has no FX rates, so a request for anything
        // other than "no conversion" is rejected rather than silently returning
        // unconverted values (the same rule as `gaps`/`lookahead` above).
        if let Some(arg) = bound.get(6).copied().flatten() {
            let hir = self.analyze_expr_expecting(arg, Some(&Type::String));
            if self.refuse_option_as_string("request.security", "currency", &hir, arg.span()) {
                ok = false;
            } else if !hir.ty.is_error() {
                self.defer_temporal_fixedness_at(&hir, "request.security", "currency", arg.span());
                match &hir.kind {
                    HirExprKind::ConstString(code) if code == "NONE" => {}
                    HirExprKind::ConstString(code) => {
                        self.error(
                            codes::E0242,
                            format!(
                                "`request.security` cannot convert to `{code}`: the runtime has no exchange rates"
                            ),
                            arg.span(),
                            "omit `currency` or pass `currency.NONE`",
                        );
                        ok = false;
                    }
                    _ => {
                        self.error(
                            codes::E0242,
                            "`request.security` `currency` must be a const string",
                            arg.span(),
                            "pass a `currency.*` constant",
                        );
                        ok = false;
                    }
                }
            }
        }

        // --- calc_bars_count: how many requested bars the expression sees -----
        let limit = match self.request_bar_count("request.security", count_arg) {
            Ok(limit) => limit,
            Err(()) => {
                ok = false;
                None
            }
        };
        if let (Some(_), Some(arg)) = (&limit, count_arg) {
            let cause = match evaluator {
                _ if dynamic => Some("a symbol or timeframe that is read each time the call runs"),
                Evaluator::Host => Some("another symbol"),
                Evaluator::Either => Some("a symbol that the run works out"),
                Evaluator::Chart | Evaluator::Intrabars(_) => None,
            };
            if let Some(cause) = cause {
                self.error(
                    codes::E0242,
                    format!("`request.security` cannot use `calc_bars_count` with {cause}"),
                    arg.span(),
                    "omit it or pass `0`, or request `syminfo.tickerid` on a timeframe that is fixed for the run",
                );
                ok = false;
            }
        }

        if !ok {
            return self.error_expr(span);
        }
        if let Some(code) = cftc_code {
            // Published versions take no request of a text, so the end of a `for` holds
            // none. That is the one reason, also where the run works the symbol out.
            self.newer_calls.truncate(newer);
            self.newer_calls.push(Newer::Expression {
                asked: Asked::Security,
                span: expression_arg.span(),
                after_steps: false,
            });
            let fixed = !dynamic && !symbol_changes;
            return self.cftc_code_of_symbol(code, symbol_hir, evaluator, fixed, span);
        }
        let site = price_feed(&sec_exprs, tuple_result).map(|feed| request_limit::Site {
            identity: request_limit::Identity {
                symbol: external_symbol
                    .as_ref()
                    .filter(|_| {
                        evaluator == Evaluator::Host && matches!(symbol_arg, ast::Expr::Str { .. })
                    })
                    .map(|s| s.trim().to_ascii_uppercase())
                    .filter(|s| !s.is_empty()),
                seconds: htf_seconds.max(0),
                months: calendar_months,
                gaps: gaps_on,
                lookahead: lookahead_on,
            },
            feed,
        });
        self.record_request(span, site);

        if dynamic {
            // An expression that needs a program, or that a loop changes, was
            // refused above: neither has a tree here.
            let source = match sec_exprs.as_slice() {
                [SecExpr::Plain(source)] if !tuple_result => source,
                _ => {
                    let mut error = Diagnostic::error(
                        codes::E0244,
                        "`request.security` can only read a price when its symbol or \
                         timeframe is read each time the call runs",
                    )
                    .with_label(
                        expression_arg.span(),
                        "use `close`, `open` or another price",
                    )
                    .with_note(READ_WHEN_RUN);
                    if self.request_expansion.script_is_spent() {
                        error = error.with_note(program_after_steps());
                    }
                    self.diagnostics.push(error);
                    return self.error_expr(span);
                }
            };
            if (gaps_on || lookahead_on) && evaluator != Evaluator::Chart {
                self.error(
                    codes::E0242,
                    "a host price series cannot apply merge modes",
                    span,
                    "use the chart symbol or omit gaps and lookahead",
                );
                return self.error_expr(span);
            }
            let spec = DynamicSecurity {
                source: *source,
                symbol: match evaluator {
                    Evaluator::Chart | Evaluator::Intrabars(_) => SecuritySymbol::Chart,
                    Evaluator::Host => SecuritySymbol::Named,
                    Evaluator::Either => SecuritySymbol::Selected,
                },
                chart_timeframe: chart_tf,
                gaps_on,
                lookahead_on,
            };
            return Self::requested_value(
                HirExprKind::ReadDynamicSecurity {
                    spec,
                    args: vec![symbol_hir, tf_hir],
                },
                Type::Float,
                span,
            );
        }
        // Published versions refuse merge modes for a price of a symbol that the run works
        // out, also where they accept its string. So no loop may change that price.
        let modes = gaps_on || lookahead_on;
        let price = |value: &SecExpr| matches!(value, SecExpr::Plain(_));
        if modes && evaluator == Evaluator::Either && sec_exprs.iter().any(price) {
            if let Some(refusal) = changed {
                let before = self.diagnostics.mark();
                let asked = Asked::Security;
                self.refuse_request_program(asked, expression_arg.span(), &refusal, false);
                for error in self.diagnostics.kept_since_mut(before) {
                    error.notes.push(MERGED.into());
                }
                return self.error_expr(span);
            }
            self.newer_calls.push(Newer::Merged(expression_arg.span()));
        }
        // Each value of the request holds these again.
        let texts = [&external_symbol, &timeframe_expr].into_iter().flatten();
        let bytes = texts.map(String::len).sum();
        if !(result_types.iter()).all(|_| self.copy_request_text(bytes, span)) {
            return self.error_expr(span);
        }
        let mut results = Vec::with_capacity(result_types.len());
        if let Some(program) = program {
            let limit = self.shared_bar_count(limit, result_types.len());
            results.extend((0..).zip(&result_types).map(|(output, ty)| {
                let read = HirExpr {
                    kind: HirExprKind::ReadRequestProgram {
                        program,
                        output,
                        htf_seconds,
                        timeframe_expr: timeframe_expr.clone(),
                        calendar_months,
                        gaps_on,
                        lookahead_on,
                    },
                    ty: ty.clone(),
                    qualifier: Qualifier::Series,
                    span,
                };
                Self::limited_read(read, limit.as_ref())
            }));
        }
        // The host's name for a series: how the script gives the symbol and the
        // timeframe, and what is requested.
        let name = |kind: &str, symbol: &str, timeframe: &str, tail: &str| {
            if chart_tf {
                format!("{kind}_chart/{symbol}/{tail}")
            } else if let Some(input) = tf_input {
                format!("{kind}_input/{input}/{symbol}/{tail}")
            } else {
                format!("{kind}/{symbol}/{timeframe}/{tail}")
            }
        };
        // The name of an expression holds the merge modes, which the host applies.
        let expression_name = |symbol: &str, timeframe: &str, expr: &HtfExpr| {
            let gaps = if gaps_on { "gaps_on" } else { "gaps_off" };
            let lookahead = if lookahead_on {
                "lookahead_on"
            } else {
                "lookahead_off"
            };
            let tail = format!("{gaps}/{lookahead}/{}", expr.selector_fragment());
            name("security_expression", symbol, timeframe, &tail)
        };
        for (sec_expr, result_ty) in sec_exprs.into_iter().zip(result_types) {
            let selector = match (&external_symbol, &sec_expr, tf_token.as_deref()) {
                (Some(symbol), SecExpr::Plain(source), Some(tf)) => {
                    // The name of a price has no merge modes: the host's series of
                    // another symbol is read as it is, for each chart bar. A symbol
                    // that the run works out can be the chart's, so there the price
                    // takes the name that it has as an expression.
                    if modes && evaluator == Evaluator::Host {
                        let flag_span = if gaps_on { bound[3] } else { bound[4] }
                            .map_or(span, pinewasm_syntax::Expr::span);
                        self.error(
                            codes::E0242,
                            "`request.security` `gaps`/`lookahead` are not supported for an external host-backed symbol",
                            flag_span,
                            "host-backed external reads return the host's series verbatim per chart bar; omit `gaps`/`lookahead` (or pass their `_off` defaults), or use `syminfo.tickerid` for same-feed resampling",
                        );
                        return self.error_expr(span);
                    }
                    Some(if modes {
                        expression_name(symbol, tf, &HtfExpr::Source(*source))
                    } else {
                        name("security", symbol, tf, source.name())
                    })
                }
                _ => None,
            };

            if let (
                Some(symbol),
                SecExpr::Compound(expr) | SecExpr::Either(expr, _),
                Some(timeframe),
            ) = (&external_symbol, &sec_expr, tf_token.as_deref())
            {
                let selector = expression_name(symbol, timeframe, expr);
                let read = match sec_expr {
                    // The VM runs the expression when the symbol is the chart's.
                    SecExpr::Either(_, own) => HirExprKind::ReadSecurityExpr {
                        expr: Box::new(own),
                        selector: Some(selector),
                        symbol_input,
                        htf_seconds,
                        timeframe_expr: timeframe_expr.clone(),
                        calendar_months,
                        gaps_on,
                        lookahead_on,
                    },
                    _ => HirExprKind::ReadRequest {
                        func: RequestFunc::SecurityExpression,
                        selector,
                    },
                };
                results.push(Self::requested_value(read, result_ty, span));
                continue;
            }

            let kind = match sec_expr {
                SecExpr::Plain(source) => HirExprKind::ReadSecurity {
                    selector,
                    symbol_input,
                    source,
                    htf_seconds,
                    timeframe_expr: timeframe_expr.clone(),
                    calendar_months,
                    gaps_on,
                    lookahead_on,
                },
                SecExpr::Compound(expr) | SecExpr::Either(_, expr) => {
                    HirExprKind::ReadSecurityExpr {
                        expr: Box::new(expr),
                        selector: None,
                        symbol_input: None,
                        htf_seconds,
                        timeframe_expr: timeframe_expr.clone(),
                        calendar_months,
                        gaps_on,
                        lookahead_on,
                    }
                }
            };
            results.push(Self::requested_value(kind, result_ty, span));
        }
        if tuple_result {
            HirExpr {
                kind: HirExprKind::Tuple { elements: results },
                ty: Type::Void,
                qualifier: Qualifier::Series,
                span,
            }
        } else {
            results.pop().expect("scalar security expression")
        }
    }

    /// Whether `arg`, a `calc_bars_count`, is absent or a constant zero, which asks for all
    /// bars. A request with any other count runs as a program, so this has to be known
    /// before its expression is analyzed. The argument is analyzed for real after that, in
    /// the order of the call, and what this analysis adds is taken back.
    fn asks_for_all_bars(&mut self, arg: Option<&ast::Expr>) -> bool {
        let Some(arg) = arg else {
            return true;
        };
        // A request in the count is no constant whatever its own count is. Looking at
        // that one as well would double the work with each level.
        if std::mem::replace(&mut self.looking_at_a_count, true) {
            return false;
        }
        let before = self.request_checkpoint();
        let (earlier, refused) = (self.earlier_changes.len(), self.refused_expressions);
        let count = self.analyze_expr_expecting(arg, Some(&Type::Int));
        let zero = self.constant_bar_count(&count) == Some(0);
        self.rewind_request(&before);
        self.earlier_changes.truncate(earlier);
        self.refused_expressions = refused;
        self.looking_at_a_count = false;
        zero
    }

    /// The bars that the constant `count` asks for: its whole part, as where the run works
    /// it out.
    fn constant_bar_count(&self, count: &HirExpr) -> Option<i64> {
        match self.fold_const(count).ok()? {
            ConstValue::Int(bars) => Some(bars),
            ConstValue::Float(bars) if count.ty == Type::Int => Some(bars.trunc() as i64),
            _ => None,
        }
    }

    /// How many of the last requested bars the call of `function` asks for with `arg`, its
    /// `calc_bars_count`: `None` for all of them. `Err` after reporting a bad one.
    fn request_bar_count(
        &mut self,
        function: &str,
        arg: Option<&ast::Expr>,
    ) -> Result<Option<HirExpr>, ()> {
        let Some(arg) = arg else {
            return Ok(None);
        };
        let mut count = self.analyze_expr_expecting(arg, Some(&Type::Int));
        let missing = matches!(count.kind, HirExprKind::ConstNa);
        if count.ty.is_error() && !missing {
            return Err(());
        }
        if count.ty != Type::Int && !missing {
            self.error(
                codes::E0205,
                format!(
                    "`{function}` argument `calc_bars_count` must be int, found {}",
                    count.ty.describe()
                ),
                arg.span(),
                "expected int",
            );
            return Err(());
        }
        self.defer_temporal_fixedness_at(&count, function, "calc_bars_count", arg.span());
        let bars = self.constant_bar_count(&count);
        let reason = if missing {
            "must be a number of bars, found na".to_owned()
        } else if count.qualifier > Qualifier::Simple {
            format!(
                "must be a simple int, found {} int",
                count.qualifier.describe()
            )
        } else if let Some(bars) = bars.filter(|bars| *bars < 0) {
            format!("must be 0 or more, found {bars}")
        } else {
            if let Some(bars) = bars {
                count.kind = HirExprKind::ConstInt(bars);
            }
            return Ok((bars != Some(0)).then_some(count));
        };
        self.error(
            codes::E0219,
            format!("invalid `{function}` argument `calc_bars_count`: {reason}"),
            arg.span(),
            "pass how many bars to read, as a value that is fixed for the run",
        );
        Err(())
    }

    /// `count` for the `reads` values of one request, which all state it: worked out once.
    fn shared_bar_count(&mut self, count: Option<HirExpr>, reads: usize) -> Option<HirExpr> {
        let count = count?;
        let plain = matches!(
            count.kind,
            HirExprKind::ConstInt(_)
                | HirExprKind::ReadInput { .. }
                | HirExprKind::ReadVar { offset: 0, .. }
        );
        Some(if plain || reads < 2 {
            count
        } else {
            self.capture_into_slot(count)
        })
    }

    /// `read`, a read of a request program, over the last `limit` bars.
    fn limited_read(read: HirExpr, limit: Option<&HirExpr>) -> HirExpr {
        let Some(limit) = limit else {
            return read;
        };
        HirExpr {
            ty: read.ty.clone(),
            qualifier: read.qualifier,
            span: read.span,
            kind: HirExprKind::LimitRequest {
                bars: Box::new(limit.clone()),
                read: Box::new(read),
            },
        }
    }

    /// The read of `syminfo.cftc_code`, when `expression` is exactly that
    /// variable. A request has no other text result.
    fn requested_cftc_code(&mut self, expression: &ast::Expr) -> Option<HirExpr> {
        let mut inner = expression;
        while let ast::Expr::Group { inner: grouped, .. } = inner {
            inner = grouped;
        }
        let code = BuiltinSeries::SyminfoCftcCode;
        let named = matches!(inner, ast::Expr::Ident(name) if name.name == code.name());
        // A variable of the script can have the same name.
        named
            .then(|| self.analyze_expr(inner))
            .filter(|value| matches!(&value.kind, HirExprKind::ReadBuiltin { series, offset: 0 } if *series == code))
    }

    /// `code`, the chart's `syminfo.cftc_code`, for a request of `symbol`. The host
    /// supplies the code of the chart's symbol alone, so any other symbol gives
    /// `na`. The names of the chart's symbol are those that `request.security`
    /// knows in the run: `""`, `syminfo.tickerid`, `syminfo.ticker` and
    /// `syminfo.prefix + ":" + syminfo.ticker`. A name that the script writes out is
    /// compared too, because there is no host series to prefer.
    ///
    /// A `fixed` symbol, one that is the same for the whole run, can also be `na`, as
    /// for a price. One that is read each time and is `na` gives `na`: a price stops
    /// the run there.
    fn cftc_code_of_symbol(
        &mut self,
        code: HirExpr,
        symbol: HirExpr,
        evaluator: Evaluator,
        fixed: bool,
        span: Span,
    ) -> HirExpr {
        let value = |kind, ty| HirExpr {
            kind,
            ty,
            qualifier: Qualifier::Series,
            span,
        };
        if evaluator == Evaluator::Chart {
            return value(code.kind, Type::String);
        }
        let text = |kind| value(kind, Type::String);
        let info = |series| text(HirExprKind::ReadBuiltin { series, offset: 0 });
        let binary = |op, lhs, rhs, ty| {
            let (lhs, rhs) = (Box::new(lhs), Box::new(rhs));
            value(HirExprKind::Binary { op, lhs, rhs }, ty)
        };
        // The symbol is worked out once, where the request stands.
        let slot = self.allocate_synthetic_slot(Type::String, span);
        let name = || {
            text(HirExprKind::ReadVar {
                symbol: SymbolId(slot.0),
                offset: 0,
            })
        };
        // `na("")` is true as well.
        let unnamed = if fixed {
            let (func, args) = (PureFunc::Na, vec![name()]);
            value(HirExprKind::CallPure { func, args }, Type::Bool)
        } else {
            let empty = text(HirExprKind::ConstString("".into()));
            binary(BinOp::Eq, name(), empty, Type::Bool)
        };
        let prefix = binary(
            BinOp::Add,
            info(BuiltinSeries::SyminfoPrefix),
            text(HirExprKind::ConstString(":".into())),
            Type::String,
        );
        let qualified = binary(
            BinOp::Add,
            prefix,
            info(BuiltinSeries::SyminfoTicker),
            Type::String,
        );
        let charts = [
            info(BuiltinSeries::SyminfoTickerid),
            info(BuiltinSeries::SyminfoTicker),
            qualified,
        ]
        .into_iter()
        .fold(unnamed, |found, own| {
            let same = binary(BinOp::Eq, name(), own, Type::Bool);
            binary(BinOp::Or, found, same, Type::Bool)
        });
        let result = text(HirExprKind::Ternary {
            cond: Box::new(charts),
            then_e: Box::new(code),
            else_e: Box::new(Self::missing_value(&Type::String, span)),
        });
        text(HirExprKind::EvalSequence {
            bindings: vec![(slot, symbol)],
            result: Box::new(result),
        })
    }

    /// The value of type `ty` that `read` gives. A tree and the host work with floats, so
    /// what they give for an int becomes one again.
    fn requested_value(read: HirExprKind, ty: Type, span: Span) -> HirExpr {
        let value = |kind, ty| HirExpr {
            kind,
            ty,
            qualifier: Qualifier::Series,
            span,
        };
        if ty != Type::Int {
            return value(read, ty);
        }
        let cast = HirExprKind::CallPure {
            func: PureFunc::CastInt,
            args: vec![value(read, Type::Float)],
        };
        value(cast, Type::Int)
    }

    /// Lower an already-checked HIR sub-expression into a compact [`HtfExpr`]
    /// tree for a `request.security` secondary context. Returns `None`
    /// for any construct the secondary context cannot evaluate over the
    /// resampled HTF bars (the caller then rejects the call with `E0244`).
    ///
    /// `next_ta_slot` hands out independent per-site `ta.*` state slots in the
    /// secondary context's OWN state space (never shared with `main`).
    ///
    /// A lowering that fails forgets the default-derived `ta.ema` lengths it
    /// recorded (`request_default_ema_lengths`): the request that would have
    /// kept them is rejected, or another route evaluates the expression.
    pub(crate) fn lower_htf_expr(
        &self,
        expr: &HirExpr,
        next_ta_slot: &mut u32,
        next_history_slot: &mut u32,
    ) -> Option<HtfExpr> {
        let recorded = self.request_default_lengths.borrow().len();
        let lowered = self
            .request_expansion
            .level(|| self.lower_htf_node(expr, next_ta_slot, next_history_slot));
        if let Some(tree) = &lowered {
            // Check before an int is widened or compared. The resulting
            // tree no longer distinguishes an int literal from a float.
            if expr.ty == Type::Int
                && matches!(
                    expr.kind,
                    HirExprKind::ConstInt(_)
                        | HirExprKind::Binary { .. }
                        | HirExprKind::TaCall {
                            func: TaFunc::Change,
                            ..
                        }
                        | HirExprKind::TaCallDynamic {
                            func: TaFunc::Change,
                            ..
                        }
                )
                && !self.request_large_int.get()
                && !divides(tree)
                && whole_range(tree).is_none()
            {
                self.request_large_int.set(true);
            }
        } else {
            self.request_default_lengths.borrow_mut().truncate(recorded);
        }
        lowered
    }

    /// Rewrite `ta.macd(source, fast, slow, signal)` in a request expression
    /// into the `ta.ema` trees that define it, one per tuple component:
    ///
    /// - line: `ta.ema(source, fast) - ta.ema(source, slow)`;
    /// - signal: `ta.ema(line, signal)`;
    /// - histogram: `line - ta.ema(line, signal)`.
    ///
    /// The secondary context has no tuple TA node, but it evaluates these
    /// trees. The engine's MACD state is the same three emas, and the trees
    /// give its values bit for bit, warm-up and `na` bars included
    /// (`pinewasm_compiler/tests/request_ta_macd.rs`,
    /// `pinewasm_aot/tests/request_ta_macd.rs`). Each component is its own
    /// tree, exactly as if it had been written by hand. The three `ta.ema`
    /// declarations only carry the lengths: lowering gives every `ta.ema`
    /// node its own secondary-context slot.
    ///
    /// Returns `None` when an input supplies a length. Those bindings target
    /// the MACD's own state parameters, which no `ta.ema` node can carry.
    /// The call is written in the request, so it reads no length when it runs.
    fn request_macd_elements(
        &mut self,
        state: u32,
        args: Vec<HirExpr>,
        span: Span,
    ) -> Option<Vec<HirExpr>> {
        let decl = self.ta_states.get(state as usize)?;
        let [fast, slow, signal] = decl.params[..] else {
            return None;
        };
        debug_assert_eq!(
            decl.runtime_params, 0,
            "a call written in a request reads no length when it runs"
        );
        let follows_input = |param| {
            let target = pinewasm_hir::TaInputTarget::State { state, param };
            self.ta_input_bindings.find(target).is_some()
        };
        if (0..3).any(follows_input) {
            return None;
        }
        let [source] = <[HirExpr; 1]>::try_from(args).ok()?;
        let mut ema_state = |length: i64| {
            let id = self.ta_states.len() as u32;
            self.ta_states.push(TaStateDecl {
                func: TaFunc::Ema,
                params: vec![length],
                runtime_params: 0,
            });
            id
        };
        let (fast, slow, signal) = (ema_state(fast), ema_state(slow), ema_state(signal));
        let series = |kind| HirExpr {
            kind,
            ty: Type::Float,
            qualifier: Qualifier::Series,
            span,
        };
        let ema = |state, source: HirExpr| {
            series(HirExprKind::CallTaState {
                func: TaFunc::Ema,
                state,
                args: vec![source],
            })
        };
        let sub = |lhs, rhs| {
            series(HirExprKind::Binary {
                op: BinOp::Sub,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            })
        };
        let line = || sub(ema(fast, source.clone()), ema(slow, source.clone()));
        Some(vec![
            line(),
            ema(signal, line()),
            sub(line(), ema(signal, line())),
        ])
    }

    /// Analyze the `expression` argument of a `request.security()` call.
    /// `None` after reporting an error that leaves nothing to check.
    ///
    /// An expression becomes a tree where one can hold it. For the chart's own
    /// symbol any other one becomes a program that runs like the script does on
    /// a chart, so it is analyzed again as the chart's own code: its lengths
    /// follow the inputs as they do there, and its operands run left to right.
    /// So does one whose tree would keep a length at the value the input defaults
    /// give, except where only a tree is accepted.
    ///
    /// No expression may depend on something that a loop around the call changes,
    /// with one exception. Published versions accept a tree of a float or a bool in a loop
    /// where no stateful construct (`E0222`) stands in the loop's body, and read what it
    /// depends on as it was before the loop. Those requests stay as they are, if published
    /// versions take the symbol and the timeframe too (`older`), and the merge modes.
    ///
    /// A request that states how many bars it reads (`limited`) is always a program.
    fn analyze_requested(
        &mut self,
        expression_arg: &ast::Expr,
        span: Span,
        shape: RequestShape,
        evaluator: Evaluator<'_>,
        Published { older, in_for_end }: Published,
        limited: bool,
    ) -> Option<RequestedExpression> {
        let intrabars = match evaluator {
            Evaluator::Intrabars(feed) => Some(feed),
            _ => None,
        };
        let asked = match intrabars {
            Some(_) => Asked::LowerTf,
            None => Asked::Security,
        };
        let in_a_loop = !self.inside_request && !self.loops_around.is_empty();
        if in_a_loop && self.refused_expressions > MAX_REFUSED_EXPRESSIONS {
            self.refuse_request_unseen(asked, expression_arg.span());
            return None;
        }
        let before = self.request_checkpoint();
        let analyzed = self.analyzed_expressions;
        let refused = self.refused_expressions;
        let (names, variables) = (self.names_found(), self.symbols.len());
        let stateful = self.stateful_constructs;
        // A request inside another one is refused whatever it holds, so one
        // analysis of it is enough. Two for each level would double with it.
        let nested = std::mem::replace(&mut self.inside_request, true);
        // A plot in the expression stays in it, where it is refused.
        let guarded = std::mem::take(&mut self.guarded_operand_depth);
        // Neither do two for a request of a library that is first used inside another one.
        // The second analysis there finds what the first one learned.
        let external = matches!(evaluator, Evaluator::Host | Evaluator::Either);
        let site = self.site(expression_arg.span());
        let known = !external && !nested && (limited || self.program_sites.contains(&site));
        let outer = self.request_keeps_default.replace(false);
        let requested = if intrabars.is_some() {
            self.analyze_requested_program(expression_arg, span, shape, intrabars)
        } else if known {
            None
        } else {
            self.analyze_requested_as(expression_arg, span, shape, evaluator, nested)
        };
        let keeps_default = self.request_keeps_default.replace(outer);
        let tree = (requested.as_ref()).is_some_and(|requested| {
            requested.ok
                && !requested.needs_program
                && !self.diagnostics.errors_since(before.diagnostics)
        });
        // Published versions take an int only where nothing needs it as one.
        let int = (requested.iter()).any(|requested| requested.types.contains(&Type::Int));
        let as_published =
            older && tree && !int && (self.loop_depth == 0 || self.stateful_constructs == stateful);
        // A program follows the inputs where the tree cannot. The end of a `for`, and a
        // loop that changes what the expression depends on, take only the tree.
        let only_tree =
            as_published && (in_for_end || self.changed_by_a_loop(names, variables).is_some());
        let follows = tree && keeps_default && !external && !nested && !only_tree;
        let as_published = as_published && !follows;
        let requested = if (tree && !follows) || external || nested || intrabars.is_some() {
            requested
        } else {
            self.rewind_request(&before);
            // A library that is first used here has its requests analyzed again, and the
            // errors of those that a loop refused are gone.
            self.refused_expressions = refused;
            // Another call of the same function can leave the count out.
            if !tree && !limited {
                self.program_sites.insert(site);
            }
            self.analyze_requested_program(expression_arg, span, shape, None)
        };
        self.inside_request = nested;
        self.guarded_operand_depth = guarded;
        if nested {
            return requested;
        }
        // The expression runs on the requested bars. What is newer in it makes the request
        // a newer one, which is noted below.
        self.newer_calls.truncate(before.newer_calls);
        let changed = self.changed_by_a_loop(names, variables);
        if let Some(refusal) = changed.as_ref().filter(|_| !as_published) {
            // That a value is not fixed, or that the host cannot evaluate it, can come
            // from the change. Any other error is one of its own.
            let changed = [
                codes::E0206,
                codes::E0219,
                codes::E0222,
                codes::E0244,
                codes::E0246,
            ];
            let changed = changed.map(Some);
            let mut errors = self.diagnostics.kept_since_mut(before.diagnostics).to_vec();
            errors.retain(|error| error.is_error() && !changed.contains(&error.code.as_deref()));
            self.rewind_request(&before);
            self.refused_expressions += self.analyzed_expressions - analyzed;
            self.diagnostics.extend(errors);
            let after_steps =
                intrabars.is_none() && !limited && self.request_expansion.script_is_spent();
            let mark = self.diagnostics.mark();
            self.refuse_request_program(asked, expression_arg.span(), refusal, after_steps);
            if limited {
                for error in self.diagnostics.kept_since_mut(mark) {
                    error.notes.push(LIMITED.into());
                }
            }
            return None;
        }
        let mut requested = requested?;
        if !as_published && requested.ok {
            let span = expression_arg.span();
            self.newer_calls.push(if limited {
                Newer::Limited { asked, span }
            } else {
                Newer::Expression {
                    asked,
                    span,
                    after_steps: intrabars.is_none() && self.request_expansion.script_is_spent(),
                }
            });
        }
        requested.changed = changed;
        Some(requested)
    }

    /// Refuse a request in a loop over [`MAX_REFUSED_EXPRESSIONS`].
    fn refuse_request_unseen(&mut self, asked: Asked, expression: Span) {
        self.diagnostics.push(
            Diagnostic::error(
                asked.code(),
                format!("`{}` was not checked: requests before it depend on what the loops around them change, and it took too much work to find that out", asked.function()),
            )
            .with_label(expression, "the requested expression")
            .with_note("correct the requests that the errors before this one name, then compile again"),
        );
    }

    fn request_checkpoint(&self) -> RequestCheckpoint {
        RequestCheckpoint {
            diagnostics: self.diagnostics.mark(),
            pending_stmts: self.pending_stmts.len(),
            ta_states: self.ta_states.len(),
            ta_input_bindings: self.ta_input_bindings.len(),
            ta_input_formulas: self.ta_input_formulas.len(),
            inputs: self.inputs.len(),
            held_requests: self.held_requests.len(),
            newer_calls: self.newer_calls.len(),
            looped_arguments: self.looped_arguments.len(),
            default_lengths: self.request_default_lengths.borrow().len(),
            fixed_uses: self.temporal_fixedness.borrow().fixed_uses(),
            history_offsets: self.max_bars_back_offsets.len(),
            input_default_warnings: self.input_default_warnings.len(),
            looped_argument_warnings: self.looped_argument_warnings.len(),
            unused_request_warnings: self.unused_request_warnings.len(),
            hidden_member_errors: self.hidden_member_errors.len(),
            folded_widths: self.folded_widths.len(),
            lib_global_stmts: self.lib_global_stmts.len(),
            bar_variables: self.bar_variables.len(),
            lib_units: self.lib_globals.keys().copied().collect(),
            expansion_nodes: self.expansion_nodes,
            expansion_aborted: self.expansion_aborted,
            nesting_reported: self.nesting_reported,
            request_nodes: self.request_nodes,
            request_limit_reported: self.request_limit_reported,
            warned_history: (self.function_scope_bases.iter())
                .map(|frame| frame.warned_history)
                .collect(),
        }
    }

    /// Take back what analyzing an expression since `before` added.
    fn rewind_request(&mut self, before: &RequestCheckpoint) {
        self.diagnostics.rollback(before.diagnostics);
        self.pending_stmts.truncate(before.pending_stmts);
        self.ta_states.truncate(before.ta_states);
        self.ta_input_bindings.truncate(before.ta_input_bindings);
        self.ta_input_formulas.truncate(before.ta_input_formulas);
        self.inputs.truncate(before.inputs);
        self.held_requests.truncate(before.held_requests);
        self.newer_calls.truncate(before.newer_calls);
        self.looped_arguments.truncate(before.looped_arguments);
        self.request_default_lengths
            .borrow_mut()
            .truncate(before.default_lengths);
        self.temporal_fixedness
            .borrow_mut()
            .forget_fixed_uses(before.fixed_uses);
        self.max_bars_back_offsets.truncate(before.history_offsets);
        self.input_default_warnings
            .truncate(before.input_default_warnings);
        self.looped_argument_warnings
            .truncate(before.looped_argument_warnings);
        self.unused_request_warnings
            .truncate(before.unused_request_warnings);
        self.hidden_member_errors
            .truncate(before.hidden_member_errors);
        // A pivot width of code that is gone reads variables without a store.
        self.folded_widths.truncate(before.folded_widths);
        // The globals of a library that the expression was the first to use.
        self.lib_global_stmts.truncate(before.lib_global_stmts);
        // Their states are gone from `ta_states`.
        self.bar_variables.truncate(before.bar_variables);
        self.lib_globals
            .retain(|unit, _| before.lib_units.contains(unit));
        self.expansion_nodes = before.expansion_nodes;
        self.expansion_aborted = before.expansion_aborted;
        self.nesting_reported = before.nesting_reported;
        self.request_nodes = before.request_nodes;
        self.request_limit_reported = before.request_limit_reported;
        // A warning that is gone can be reported again.
        for (frame, &warned) in (self.function_scope_bases.iter_mut()).zip(&before.warned_history) {
            frame.warned_history = warned;
        }
    }

    /// The value or values of a requested expression.
    fn requested_values(
        &mut self,
        expression_arg: &ast::Expr,
        shape: RequestShape,
    ) -> (TupleRhs, bool) {
        // The requested program runs on each requested bar. A chart branch,
        // loop or one-time initializer can guard consumption of its result
        // without making history calls inside the program intermittent.
        let branch = std::mem::take(&mut self.branch_depth);
        let ternary = std::mem::take(&mut self.ternary_branch_depth);
        let changing = std::mem::take(&mut self.changing_controls);
        let conditional = self.conditional_stateful_context.take();
        let initializer = std::mem::take(&mut self.in_var_initializer);
        let loop_depth = std::mem::take(&mut self.loop_depth);
        // The same holds for a condition around a call of the function that
        // contains the request.
        let guards: Vec<_> = (self.function_scope_bases.iter_mut())
            .map(|frame| frame.history_guard.take())
            .collect();
        let mut inner = expression_arg;
        while let ast::Expr::Group { inner: grouped, .. } = inner {
            inner = grouped;
        }
        let result = match (shape, inner) {
            (RequestShape::Scalar, _) => (
                TupleRhs::Elements(vec![self.analyze_expr(expression_arg)]),
                false,
            ),
            (_, ast::Expr::Tuple { elements, span }) => {
                let value = self.analyze_tuple_expr(elements, *span, true);
                match value.kind {
                    HirExprKind::Tuple { elements } => (TupleRhs::Elements(elements), true),
                    _ => (TupleRhs::Error, true),
                }
            }
            (RequestShape::Tuple, _) => (self.analyze_tuple_rhs(expression_arg, 0), true),
            // Preserve a direct TA call for the secondary evaluator, which
            // can lower e.g. MACD without a requested program.
            (RequestShape::Tail, ast::Expr::Call { callee, args, .. })
                if self
                    .builtin_function(&callee.name, false)
                    .is_some_and(|func| {
                        (func.name == "ta.vwap" && Self::ta_vwap_bands(args))
                            || matches!(func.kind, BuiltinFunctionKind::Ta(ta) if ta.is_tuple())
                    }) =>
            {
                (self.analyze_tuple_rhs(expression_arg, 0), true)
            }
            (RequestShape::Tail, _) => {
                self.allow_tuple_expr = true;
                let value = self.analyze_expr(expression_arg);
                match value.kind {
                    HirExprKind::Tuple { elements } => (TupleRhs::Elements(elements), true),
                    _ => (TupleRhs::Elements(vec![value]), false),
                }
            }
        };
        for (frame, guard) in self.function_scope_bases.iter_mut().zip(guards) {
            frame.history_guard = guard;
        }
        self.loop_depth = loop_depth;
        self.in_var_initializer = initializer;
        self.conditional_stateful_context = conditional;
        self.ternary_branch_depth = ternary;
        self.changing_controls = changing;
        self.branch_depth = branch;
        result
    }

    /// Analyze an expression that becomes a program: the chart's own code, in
    /// statements that run once for each requested bar.
    fn analyze_requested_program(
        &mut self,
        expression_arg: &ast::Expr,
        span: Span,
        shape: RequestShape,
        intrabars: Option<&IntrabarFeed>,
    ) -> Option<RequestedExpression> {
        let pending_start = self.pending_stmts.len();
        let repeated = std::mem::take(&mut self.repeated_operand_depth);
        let (values, tuple_result) = self
            .with_arg_order_captures(|analyzer| analyzer.requested_values(expression_arg, shape));
        self.repeated_operand_depth = repeated;
        let values = match values {
            TupleRhs::Elements(values) => values,
            call @ TupleRhs::TaCall { .. } => match self.forward_ta_tuple(call, span).kind {
                HirExprKind::Tuple { elements } => elements,
                _ => return None,
            },
            TupleRhs::Error => return None,
        };
        if values.iter().any(|value| value.ty.is_error()) {
            return None;
        }
        Some(self.requested_program(
            pending_start,
            values,
            expression_arg.span(),
            tuple_result,
            intrabars,
        ))
    }

    /// The reads of a program that works out `values`.
    fn requested_program(
        &mut self,
        pending_start: usize,
        values: Vec<HirExpr>,
        expression: Span,
        tuple_result: bool,
        intrabars: Option<&IntrabarFeed>,
    ) -> RequestedExpression {
        let types: Vec<Type> = values.iter().map(|value| value.ty.clone()).collect();
        let program =
            self.hold_request_program(pending_start, values, expression, intrabars.cloned());
        RequestedExpression {
            tuple_result,
            ok: program.is_some(),
            needs_program: true,
            types,
            trees: Vec::new(),
            program,
            changed: None,
        }
    }

    /// Analyze an expression for a tree or, for another symbol, for the host. For
    /// the chart's own symbol the result may say that the expression needs a
    /// program, which only a nested call gets here.
    fn analyze_requested_as(
        &mut self,
        expression_arg: &ast::Expr,
        span: Span,
        shape: RequestShape,
        evaluator: Evaluator<'_>,
        nested: bool,
    ) -> Option<RequestedExpression> {
        let external = evaluator != Evaluator::Chart;
        let pending_start = self.pending_stmts.len();
        let rows_start = (self.ta_input_bindings.len(), self.ta_input_formulas.len());
        let mut ok = true;
        let was_in_request = std::mem::replace(&mut self.in_request_expression, true);
        let (request_expr, tuple_result) = self.without_arg_order_captures(|analyzer| {
            analyzer.requested_values(expression_arg, shape)
        });
        self.in_request_expression = was_in_request;
        let expr_hirs = match request_expr {
            TupleRhs::Elements(elements) => elements,
            TupleRhs::TaCall {
                call,
                elem_ty,
                arity,
            } => {
                let macd = match &call.kind {
                    HirExprKind::CallTaState {
                        func: TaFunc::Macd,
                        state,
                        args,
                    } => Some(self.request_macd_elements(*state, args.clone(), call.span)),
                    _ => None,
                };
                match macd {
                    Some(Some(elements)) => elements,
                    _ if !external => {
                        let call = TupleRhs::TaCall {
                            call,
                            elem_ty,
                            arity,
                        };
                        match self.forward_ta_tuple(call, span).kind {
                            HirExprKind::Tuple { elements } => elements,
                            _ => return None,
                        }
                    }
                    Some(None) => {
                        self.error(
                            codes::E0244,
                            "`request.security` `ta.macd` lengths must be constants in the secondary context",
                            expression_arg.span(),
                            "write the lengths as literals; a request for another symbol cannot take input lengths",
                        );
                        return None;
                    }
                    None => {
                        self.error(
                            codes::E0244,
                            "`request.security` tuple TA expression cannot be evaluated in the secondary context",
                            expression_arg.span(),
                            "tuple-returning TA calls require secondary-context tuple evaluation",
                        );
                        return None;
                    }
                }
            }
            TupleRhs::Error => return None,
        };
        if external && self.request_limit_reported {
            return None;
        }
        let mut as_program = false;
        let mut replaced_origins = ReplacedOrigins::default();
        if self.pending_stmts.len() > pending_start {
            // Inlined function locals are origins for the requested-context
            // trees, not instructions to execute on chart bars. Only discard
            // a prefix after bounded pure expansion succeeds. Effects,
            // persistent state and unknown bounds remain unsupported.
            let prefix = self.pending_stmts[pending_start..].to_vec();
            self.request_expansion.exceeded.set(false);
            let prefix_supported = match self.prepare_htf_prefix(&prefix) {
                Some(replaced) => {
                    replaced_origins = replaced;
                    true
                }
                None => {
                    !tuple_result
                        && expr_hirs.first().is_some_and(|expression| {
                            self.scalar_request_prefix_can_be_omitted(&prefix, expression)
                        })
                }
            };
            if !prefix_supported && !external {
                as_program = true;
            } else if !prefix_supported && self.request_expansion.script_is_spent() {
                self.refuse_requests_after_too_many_steps(expression_arg.span());
                return None;
            } else if !prefix_supported {
                let (message, note) = if self.request_expansion.exceeded.get() {
                    REQUEST_EXPANSION_REFUSAL
                } else if tuple_result {
                    (
                        "`request.security` tuple expression needs calculations the secondary context cannot evaluate",
                        "a tuple expression, with the functions it calls, may contain pure numeric calculations and bounded constant loops",
                    )
                } else {
                    (
                        "`request.security` expression needs calculations the secondary context cannot evaluate",
                        "the expression, with the functions it calls, must contain supported calculations without effects or carried state",
                    )
                };
                self.error(codes::E0244, message, expression_arg.span(), note);
                return None;
            }
        }
        let mut nodes = self.request_nodes;
        let mut sec_exprs = Vec::with_capacity(expr_hirs.len());
        let mut result_types = Vec::with_capacity(expr_hirs.len());
        for expr_hir in &expr_hirs {
            let result_ty = expr_hir.ty.clone();
            if external && result_ty == Type::Bool {
                self.error(
                    codes::E0244,
                    "`request.security` external host data cannot preserve a boolean expression result",
                    expression_arg.span(),
                    "use the same-feed symbol so the secondary context evaluates the expression locally",
                );
                ok = false;
            }
            // The trees of a tuple give floats and bools.
            let other = tuple_result
                && !expr_hir.ty.is_error()
                && !matches!(expr_hir.ty, Type::Float | Type::Bool);
            if other && !external {
                as_program = true;
            } else if other {
                self.error(
                    codes::E0244,
                    "`request.security` tuple components must currently be float or bool expressions",
                    expr_hir.span,
                    "the secondary context cannot yet preserve this tuple component type",
                );
                ok = false;
            }
            let mut sec_expr = SecExpr::Plain(BuiltinSeries::Close);
            if !expr_hir.ty.is_error() {
                match &expr_hir.kind {
                    _ if as_program => {}
                    HirExprKind::ReadBuiltin { series, offset: 0 } if series.is_price_source() => {
                        sec_expr = SecExpr::Plain(*series);
                    }
                    _ => {
                        let noted = self.request_default_lengths.borrow().len();
                        let lowering = if external {
                            RequestLowering::Host
                        } else {
                            RequestLowering::Chart
                        };
                        self.request_large_int.set(false);
                        self.request_expansion.exceeded.set(false);
                        let mut lowered = self.lower_request_expression(expr_hir, lowering);
                        let mut own = None;
                        if evaluator == Evaluator::Either && !other && lowered.is_some() {
                            own = self.lower_own_form(expr_hir, noted);
                            lowered = lowered.filter(|_| own.is_some());
                        }
                        let large_int = self.request_large_int.take();
                        let exact = |tree: &HtfExpr| {
                            !large_int && (result_ty != Type::Int || whole_range(tree).is_some())
                        };
                        // A symbol that the run works out has two trees.
                        for tree in lowered.iter().chain(&own) {
                            nodes = nodes.saturating_add(tree.node_count());
                        }
                        match lowered {
                            Some(_) if nodes > MAX_REQUEST_NODES_PER_SCRIPT && !external => {
                                as_program = true;
                            }
                            Some(_) if nodes > MAX_REQUEST_NODES_PER_SCRIPT => {
                                self.restore_htf_origins(replaced_origins);
                                self.request_limit_reported = true;
                                self.error(
                                    codes::E0244,
                                    format!(
                                        "the script's `request.security` expressions are too large together: more than {MAX_REQUEST_NODES_PER_SCRIPT} nodes once expanded"
                                    ),
                                    expression_arg.span(),
                                    "request fewer results, or shorten the loops in the helpers they call",
                                );
                                return None;
                            }
                            Some(tree) if !external && !exact(&tree) => as_program = true,
                            Some(tree) => {
                                let tree = if result_ty == Type::Bool {
                                    HtfExpr::BoolResult(Box::new(tree))
                                } else {
                                    tree
                                };
                                if external && result_ty == Type::Int && divides(&tree) {
                                    self.error(
                                        codes::E0244,
                                        "`request.security` external host data cannot preserve the fraction of an int quotient",
                                        expression_arg.span(),
                                        "divide by a float, such as `7 / 2.0`, to request a float",
                                    );
                                    ok = false;
                                } else if external
                                    && !tree.uses_input()
                                    && !(exact(&tree) && own.as_ref().is_none_or(exact))
                                {
                                    self.error(
                                        codes::E0244,
                                        "`request.security` external host data cannot preserve an int of 2^53 or more",
                                        expression_arg.span(),
                                        "an integer in this expression can be that large, and the host works with floats",
                                    );
                                    ok = false;
                                }
                                if external && tree.uses_input() {
                                    self.error(
                                codes::E0244,
                                "`request.security` external compound expression cannot use input-selected secondary values",
                                expression_arg.span(),
                                "the host-backed selector cannot identify an input-selected secondary-context expression",
                            );
                                    ok = false;
                                }
                                // Alias/helper lowering may recover a plain price
                                // source. Keep its canonical host lane and merge
                                // restrictions identical to a direct source read.
                                sec_expr = match tree {
                                    HtfExpr::Source(series) => SecExpr::Plain(series),
                                    compound => match own {
                                        Some(own) => SecExpr::Either(compound, own),
                                        None => SecExpr::Compound(compound),
                                    },
                                };
                            }
                            None if !external => as_program = true,
                            None if self.request_expansion.script_is_spent() => {
                                self.restore_htf_origins(replaced_origins);
                                self.refuse_requests_after_too_many_steps(expression_arg.span());
                                return None;
                            }
                            None => {
                                let (message, note) = if self.request_expansion.exceeded.get() {
                                    REQUEST_EXPANSION_REFUSAL
                                } else {
                                    (
                                        "`request.security` compound expression uses a construct the \
                                         secondary higher-timeframe context cannot evaluate",
                                        "for another symbol the host evaluates the expression, which can hold prices, \
                                         arithmetic, and `ta.sma`, `ta.ema`, `ta.change`, `ta.rsi`, `ta.atr`, \
                                         `ta.wma`, `ta.hma` or `ta.vwma`",
                                    )
                                };
                                let before = self.diagnostics.mark();
                                self.error(codes::E0244, message, expression_arg.span(), note);
                                if result_ty == Type::String {
                                    for error in self.diagnostics.kept_since_mut(before) {
                                        error.notes.push(ONE_TEXT.into());
                                    }
                                }
                                ok = false;
                            }
                        }
                    }
                }
            } else {
                ok = false;
            }
            sec_exprs.push(sec_expr);
            result_types.push(result_ty);
        }
        self.restore_htf_origins(replaced_origins);
        if !as_program {
            self.request_nodes = nodes;
        }
        if as_program && ok && nested {
            return Some(self.requested_program(
                pending_start,
                expr_hirs,
                expression_arg.span(),
                tuple_result,
                None,
            ));
        }
        if self.ta_input_bindings.len() > rows_start.0 {
            let trees = sec_exprs.iter().flat_map(|value| match value {
                SecExpr::Plain(_) => [None, None],
                SecExpr::Compound(tree) => [Some(tree), None],
                SecExpr::Either(host, own) => [Some(host), Some(own)],
            });
            let trees = trees.flatten();
            let statements = pending_start..self.pending_stmts.len();
            self.forget_inputs_of_dropped_calls(rows_start, statements, &expr_hirs, trees);
        }
        self.pending_stmts.truncate(pending_start);
        Some(RequestedExpression {
            tuple_result,
            ok,
            needs_program: as_program,
            types: result_types,
            trees: sec_exprs,
            program: None,
            changed: None,
        })
    }

    /// Refuse a request for another symbol over [`MAX_REQUEST_STEPS_PER_SCRIPT`].
    /// Each later one would be over it too, so one error is enough.
    fn refuse_requests_after_too_many_steps(&mut self, span: Span) {
        self.request_limit_reported = true;
        self.error(
            codes::E0244,
            format!(
                "the script's `request.security` expressions take too much work together: more than {MAX_REQUEST_STEPS_PER_SCRIPT} steps to replace their variables by their values"
            ),
            span,
            REQUEST_STEPS_NOTE,
        );
    }

    /// Lower the expression of a `request.security()` call.
    fn lower_request_expression(
        &self,
        expr: &HirExpr,
        lowering: RequestLowering,
    ) -> Option<HtfExpr> {
        let () = debug_assert_eq!(self.request_lowering.get(), RequestLowering::Chart);
        self.request_lowering.set(lowering);
        let lowered = self.lower_htf_expr(expr, &mut 0, &mut 0);
        self.request_lowering.set(RequestLowering::Chart);
        lowered
    }

    /// The form that the VM evaluates, of an expression whose host form noted the
    /// lengths from `noted` on. On the chart's bars a calculated length follows the
    /// inputs. One that does not is noted for the whole request, not for another
    /// symbol alone.
    fn lower_own_form(&self, expr: &HirExpr, noted: usize) -> Option<HtfExpr> {
        let host = self.request_default_lengths.borrow().len();
        let own = self.lower_request_expression(expr, RequestLowering::OwnForm);
        let mut lengths = self.request_default_lengths.borrow_mut();
        let kept = lengths.split_off(host);
        for length in &mut lengths[noted..] {
            let own = crate::RequestDefaultLength {
                external: false,
                ..*length
            };
            if kept.contains(&own) {
                *length = own;
            } else {
                length.follows_on_chart = true;
            }
        }
        own
    }

    /// Record a TA argument that this request keeps at its default.
    fn record_request_default_length(
        &self,
        target: Option<pinewasm_hir::TaInputTarget>,
        fallback: Span,
        value: i64,
    ) {
        self.request_keeps_default.set(true);
        let site = target.and_then(|target| self.ta_input_sites.get(&target).copied());
        let (span, func, param) = match site {
            Some(site) => (site.span, site.func, site.param),
            None => (fallback, "ta.ema", "length"),
        };
        self.request_default_lengths
            .borrow_mut()
            .push(crate::RequestDefaultLength {
                span,
                func,
                param,
                value,
                external: self.request_lowering.get() == RequestLowering::Host,
                follows_on_chart: false,
            });
    }

    /// The length of the TA call `state` in a tree. A call of the chart that
    /// reads its length when it runs gives the one of the input defaults, and
    /// `None` without a legal one. Its declaration holds only a placeholder.
    fn tree_length(&self, state: u32) -> Option<i64> {
        let decl = self.ta_states.get(state as usize)?;
        if decl.runtime_params & 1 == 0 {
            return decl.params.first().copied();
        }
        let target = pinewasm_hir::TaInputTarget::State { state, param: 0 };
        let length = *self.input_default_lengths.get(&target)?;
        self.record_request_default_length(Some(target), Span::dummy(), length);
        Some(length)
    }

    /// Whether the length stored for a chart TA site is the one its input
    /// defaults give. A chart call that checks its length when it runs may
    /// store the smallest legal length instead, only to start its state. A
    /// request must never read that one, so a site without a real default is
    /// `E0244`.
    fn stored_length_is_default(
        &self,
        binding: Option<&pinewasm_hir::TaInputBinding>,
        length: u32,
    ) -> bool {
        let Some(binding) = binding else {
            return true;
        };
        let default = |input: u32| match self.inputs.get(input as usize)?.defval {
            InputValue::Int(value) => Some(value),
            _ => None,
        };
        let value = match self.ta_input_formula(binding.target) {
            Some(ops) => pinewasm_hir::eval_ta_formula(ops, default),
            None if binding.negated => default(binding.input).and_then(i64::checked_neg),
            None => default(binding.input),
        };
        value == Some(i64::from(length))
    }

    /// The secondary-context node of a TA site with a run-constant length.
    /// A calculated length lowers to [`HtfExpr::TaFormula`] for the chart's
    /// own feed, bound to the program's row unless the symbol is worked out
    /// ([`RequestLowering::OwnForm`]), and keeps its default for another symbol;
    /// a direct input lowers to [`HtfExpr::TaInput`] (`direct_input_external`
    /// keeps the default instead, for sites that compiled that way before).
    #[allow(clippy::too_many_arguments)]
    fn lower_htf_ta_site(
        &self,
        func: TaFunc,
        ta_slot: u32,
        binding: Option<&pinewasm_hir::TaInputBinding>,
        length: u32,
        source: HtfExpr,
        direct_input_external: bool,
    ) -> HtfExpr {
        let lowering = self.request_lowering.get();
        let Some(binding) = binding else {
            return HtfExpr::Ta {
                func,
                ta_slot,
                length,
                source: Box::new(source),
            };
        };
        let formula = self.ta_input_formula(binding.target);
        if lowering == RequestLowering::Host && (formula.is_some() || direct_input_external) {
            self.record_request_default_length(
                Some(binding.target),
                Span::dummy(),
                i64::from(length),
            );
            return HtfExpr::Ta {
                func,
                ta_slot,
                length,
                source: Box::new(source),
            };
        }
        match formula {
            Some(ops) => HtfExpr::TaFormula {
                func,
                ta_slot,
                binding_target: (lowering == RequestLowering::Chart).then_some(binding.target),
                ops: ops.to_vec(),
                default_length: length,
                source: Box::new(source),
            },
            None => HtfExpr::TaInput {
                func,
                ta_slot,
                input: binding.input,
                binding_target: binding.target,
                default_length: length,
                source: Box::new(source),
            },
        }
    }

    fn lower_htf_node(
        &self,
        expr: &HirExpr,
        next_ta_slot: &mut u32,
        next_history_slot: &mut u32,
    ) -> Option<HtfExpr> {
        match &expr.kind {
            HirExprKind::Ternary {
                cond,
                then_e,
                else_e,
            } => {
                let (input, index) = self.htf_enum_condition(cond)?;
                let when_equal = self.lower_htf_expr(then_e, next_ta_slot, next_history_slot)?;
                let otherwise = if matches!(else_e.kind, HirExprKind::ConstNa) {
                    None
                } else {
                    Some(Box::new(self.lower_htf_expr(
                        else_e,
                        next_ta_slot,
                        next_history_slot,
                    )?))
                };
                Some(HtfExpr::EnumSelect {
                    input,
                    index,
                    when_equal: Box::new(when_equal),
                    otherwise,
                })
            }
            HirExprKind::ConstInt(v) => Some(HtfExpr::Const(*v as f64)),
            HirExprKind::ConstFloat(v) => Some(HtfExpr::Const(*v)),
            HirExprKind::ConstBool(v) => Some(HtfExpr::Const(if *v { 1.0 } else { 0.0 })),
            HirExprKind::ReadInput { input }
                if self.inputs.get(*input as usize)?.kind == InputKind::Source =>
            {
                Some(HtfExpr::InputSource { input: *input })
            }
            HirExprKind::ReadVar { symbol, offset } => self.lower_htf_variable_history(
                expr,
                *symbol,
                *offset,
                next_ta_slot,
                next_history_slot,
            ),
            HirExprKind::ReadVarDynamic { symbol, offset } => {
                let source = self.lower_htf_variable_history(
                    expr,
                    *symbol,
                    0,
                    next_ta_slot,
                    next_history_slot,
                )?;
                self.lower_htf_history_offset(source, offset, next_history_slot)
            }
            HirExprKind::IntToFloat(inner) => {
                self.lower_htf_expr(inner, next_ta_slot, next_history_slot)
            }
            HirExprKind::ReadBuiltin { .. } | HirExprKind::ReadBuiltinDynamic { .. } => {
                self.lower_htf_builtin(expr, next_history_slot)
            }
            HirExprKind::MaterializeHistory {
                expr: inner,
                offset,
                ..
            } => {
                let source = self.lower_htf_expr(inner, next_ta_slot, next_history_slot)?;
                let history_slot = *next_history_slot;
                *next_history_slot += 1;
                Some(HtfExpr::History {
                    history_slot,
                    offset: *offset,
                    source: Box::new(source),
                })
            }
            HirExprKind::MaterializeHistoryDynamic {
                expr: inner,
                offset,
                ..
            } => {
                let source = self.lower_htf_expr(inner, next_ta_slot, next_history_slot)?;
                self.lower_htf_history_offset(source, offset, next_history_slot)
            }
            HirExprKind::Unary {
                op: UnOp::Neg,
                operand,
            } => Some(HtfExpr::Neg(Box::new(self.lower_htf_expr(
                operand,
                next_ta_slot,
                next_history_slot,
            )?))),
            HirExprKind::Binary { op, lhs, rhs }
                if matches!(
                    op,
                    BinOp::Add
                        | BinOp::Sub
                        | BinOp::Mul
                        | BinOp::Div
                        | BinOp::Rem
                        | BinOp::Lt
                        | BinOp::Le
                        | BinOp::Gt
                        | BinOp::Ge
                        | BinOp::Eq
                        | BinOp::Ne
                ) =>
            {
                let lhs = self.lower_htf_expr(lhs, next_ta_slot, next_history_slot)?;
                let rhs = self.lower_htf_expr(rhs, next_ta_slot, next_history_slot)?;
                // An integer-typed node (`int OP int -> int`) needs integer
                // semantics for `%` in the float-only secondary context;
                // division still retains its fraction. `Type::Int` is visible
                // on this Binary node even when it feeds a float context
                // through an `IntToFloat` wrapper (which recurses in here,
                // preserving this node's type).
                Some(HtfExpr::Binary {
                    op: *op,
                    int_result: expr.ty == Type::Int,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                })
            }
            _ => self.lower_htf_ta(expr, next_ta_slot, next_history_slot),
        }
    }

    /// The built-in series of [`Self::lower_htf_node`]: a price source or a
    /// supported `barstate.*` flag, with its history. Out of line, like
    /// [`Self::lower_htf_ta`], to keep the frame that recurses per level small.
    #[inline(never)]
    fn lower_htf_builtin(&self, expr: &HirExpr, next_history_slot: &mut u32) -> Option<HtfExpr> {
        match &expr.kind {
            HirExprKind::ReadBuiltin {
                series: series @ (BuiltinSeries::BarstateIslast | BuiltinSeries::BarstateIsrealtime),
                offset,
            } => {
                let source = match series {
                    BuiltinSeries::BarstateIslast => HtfExpr::BarstateIslast,
                    BuiltinSeries::BarstateIsrealtime => HtfExpr::BarstateIsRealtime,
                    _ => unreachable!(),
                };
                if *offset == 0 {
                    Some(source)
                } else {
                    let history_slot = *next_history_slot;
                    *next_history_slot += 1;
                    Some(HtfExpr::History {
                        history_slot,
                        offset: *offset,
                        source: Box::new(source),
                    })
                }
            }
            HirExprKind::ReadBuiltinDynamic {
                series: series @ (BuiltinSeries::BarstateIslast | BuiltinSeries::BarstateIsrealtime),
                offset,
            } => {
                let source = match series {
                    BuiltinSeries::BarstateIslast => HtfExpr::BarstateIslast,
                    BuiltinSeries::BarstateIsrealtime => HtfExpr::BarstateIsRealtime,
                    _ => unreachable!(),
                };
                self.lower_htf_history_offset(source, offset, next_history_slot)
            }
            HirExprKind::ReadBuiltin { series, offset } if series.is_price_source() => {
                let source = HtfExpr::Source(*series);
                if *offset == 0 {
                    Some(source)
                } else {
                    let history_slot = *next_history_slot;
                    *next_history_slot += 1;
                    Some(HtfExpr::History {
                        history_slot,
                        offset: *offset,
                        source: Box::new(source),
                    })
                }
            }
            HirExprKind::ReadBuiltinDynamic { series, offset } if series.is_price_source() => {
                self.lower_htf_history_offset(HtfExpr::Source(*series), offset, next_history_slot)
            }
            _ => None,
        }
    }

    /// The `ta.*` calls of [`Self::lower_htf_node`].
    #[inline(never)]
    fn lower_htf_ta(
        &self,
        expr: &HirExpr,
        next_ta_slot: &mut u32,
        next_history_slot: &mut u32,
    ) -> Option<HtfExpr> {
        // The length is the first parameter of the states here.
        let length_of = |state| pinewasm_hir::TaInputTarget::State { state, param: 0 };
        match &expr.kind {
            // The compact evaluator subtracts numbers. Boolean transitions
            // need typed requested bars. Integer differences also pass the
            // exact-range check in lower_htf_expr.
            HirExprKind::TaCall {
                func,
                slot,
                source,
                length,
            } if expr.ty != Type::Bool && matches!(func, TaFunc::Sma | TaFunc::Change) => {
                let slot = slot.0;
                let binding = self.ta_input_bindings.find(match func {
                    TaFunc::Sma => pinewasm_hir::TaInputTarget::Sma { slot },
                    _ => pinewasm_hir::TaInputTarget::Change { slot },
                });
                if binding.is_some_and(|binding| binding.negated)
                    || !self.stored_length_is_default(binding, *length)
                {
                    return None;
                }
                let src = self.lower_htf_expr(source, next_ta_slot, next_history_slot)?;
                let ta_slot = *next_ta_slot;
                *next_ta_slot += 1;
                Some(self.lower_htf_ta_site(*func, ta_slot, binding, *length, src, false))
            }
            HirExprKind::CallTaState {
                func: TaFunc::Atr,
                state,
                ..
            } => {
                let binding = self.ta_input_bindings.find(length_of(*state));
                let length = self.tree_length(*state)?;
                let length = u32::try_from(length)
                    .ok()
                    .filter(|length| (1..=100_000).contains(length))?;
                if !self.stored_length_is_default(binding, length) {
                    return None;
                }
                let ta_slot = *next_ta_slot;
                *next_ta_slot += 1;
                // A negated input (`ta.atr(-n)`) keeps its default length
                // in the request, as it compiled before, and says so.
                if let Some(binding) = binding.filter(|binding| binding.negated) {
                    self.record_request_default_length(
                        Some(binding.target),
                        Span::dummy(),
                        i64::from(length),
                    );
                    return Some(HtfExpr::Ta {
                        func: TaFunc::Atr,
                        ta_slot,
                        length,
                        source: Box::new(HtfExpr::Const(0.0)),
                    });
                }
                // ATR reads the requested context's high/low/previous close
                // lanes directly through the TA engine. A direct input for
                // another symbol keeps its default, as it compiled before.
                Some(self.lower_htf_ta_site(
                    TaFunc::Atr,
                    ta_slot,
                    binding,
                    length,
                    HtfExpr::Const(0.0),
                    true,
                ))
            }
            HirExprKind::CallTaState {
                func: func @ (TaFunc::Ema | TaFunc::Hma | TaFunc::Vwma | TaFunc::Rsi | TaFunc::Wma),
                state,
                args,
            } if !args.is_empty() => {
                let binding = self.ta_input_bindings.find(length_of(*state));
                if binding.is_some_and(|binding| binding.negated) {
                    return None;
                }
                let length = self.tree_length(*state)?;
                let length = u32::try_from(length).ok().filter(|length| {
                    (*func != TaFunc::Hma || *length >= 2) && (1..=100_000).contains(length)
                })?;
                if !self.stored_length_is_default(binding, length) {
                    return None;
                }
                let src = self.lower_htf_expr(&args[0], next_ta_slot, next_history_slot)?;
                let ta_slot = *next_ta_slot;
                *next_ta_slot += 1;
                Some(self.lower_htf_ta_site(*func, ta_slot, binding, length, src, false))
            }
            // An EMA length computed from inputs is a run-time length on the
            // chart. On the chart's own feed the secondary context evaluates
            // the same formula over the selected inputs. For another symbol,
            // or a length with no formula, it keeps the length the inputs'
            // defaults give. Any other run-time length is `E0244`.
            HirExprKind::TaCallDynamic {
                func: TaFunc::Ema,
                slot,
                source,
                length: length_expr,
            } => {
                let default_length = *self.input_default_ema_lengths.get(slot)?;
                let length = u32::try_from(default_length)
                    .ok()
                    .filter(|length| (1..=100_000).contains(length))?;
                let src = self.lower_htf_expr(source, next_ta_slot, next_history_slot)?;
                let ta_slot = *next_ta_slot;
                *next_ta_slot += 1;
                let formula = self
                    .input_formula_ema_lengths
                    .get(slot)
                    .filter(|_| self.request_lowering.get() != RequestLowering::Host);
                if let Some(ops) = formula {
                    return Some(HtfExpr::TaFormula {
                        func: TaFunc::Ema,
                        ta_slot,
                        binding_target: None,
                        ops: ops.clone(),
                        default_length: length,
                        source: Box::new(src),
                    });
                }
                self.record_request_default_length(None, length_expr.span, default_length);
                Some(HtfExpr::Ta {
                    func: TaFunc::Ema,
                    ta_slot,
                    length,
                    source: Box::new(src),
                })
            }
            // A `ta.sma`, `ta.wma` or `ta.change` of the chart that reads a
            // length without a formula keeps the default here.
            HirExprKind::TaCallDynamic {
                func: func @ (TaFunc::Sma | TaFunc::Wma | TaFunc::Change),
                slot,
                source,
                length: length_expr,
            } if expr.ty != Type::Bool => {
                let target = match func {
                    TaFunc::Change => pinewasm_hir::TaInputTarget::Change { slot: slot.0 },
                    _ => pinewasm_hir::TaInputTarget::Sma { slot: slot.0 },
                };
                let default = *self.input_default_lengths.get(&target)?;
                let length = u32::try_from(default).ok()?;
                let source = self.lower_htf_expr(source, next_ta_slot, next_history_slot)?;
                let ta_slot = *next_ta_slot;
                *next_ta_slot += 1;
                self.record_request_default_length(Some(target), length_expr.span, default);
                Some(HtfExpr::Ta {
                    func: *func,
                    ta_slot,
                    length,
                    source: Box::new(source),
                })
            }
            // Other engine-backed ta.* remain E0244.
            _ => None,
        }
    }

    fn htf_enum_condition(&self, expr: &HirExpr) -> Option<(u32, u32)> {
        let HirExprKind::Binary {
            op: BinOp::Eq,
            lhs,
            rhs,
        } = &expr.kind
        else {
            return None;
        };
        let Type::Enum(name) = &lhs.ty else {
            return None;
        };
        if lhs.ty != rhs.ty {
            return None;
        }
        let (value, label) = if matches!(rhs.kind, HirExprKind::ConstInt(_)) {
            (lhs, rhs)
        } else {
            (rhs, lhs)
        };
        let HirExprKind::ConstInt(index) = label.kind else {
            return None;
        };
        // All of `value` is worked out again each time that the `?:` is read, so
        // each part of it is a step.
        visit_expr(value, &mut |_| self.request_expansion.spend(1));
        let input = self.selected_input_for_expr(value)?;
        let decl = self.inputs.get(input as usize)?;
        if decl.kind != InputKind::Enum
            || !matches!(&decl.defval, InputValue::Enum { name: actual, .. } if actual == name)
        {
            return None;
        }
        Some((input, u32::try_from(index).ok()?))
    }

    /// Reconstruct an immutable variable's value in the requested context
    /// before applying history. A chart-side parameter slot has a different
    /// time axis and must never supply the historical requested value.
    fn lower_htf_variable_history(
        &self,
        expr: &HirExpr,
        symbol: SymbolId,
        offset: u32,
        next_ta_slot: &mut u32,
        next_history_slot: &mut u32,
    ) -> Option<HtfExpr> {
        let declaration = self.symbols.get(symbol.0 as usize)?;
        if declaration.persistent || declaration.varip {
            return None;
        }
        let mut current = expr.clone();
        current.kind = HirExprKind::ReadVar { symbol, offset: 0 };
        let input_source = self.input_origin_for_expr(&current).and_then(|origin| {
            (self.inputs.get(origin.input as usize)?.kind == InputKind::Source && !origin.inverted)
                .then_some(HtfExpr::InputSource {
                    input: origin.input,
                })
        });
        let source = match input_source {
            Some(source) => source,
            None => self.lower_htf_expr(
                self.htf_expr_origins.get(&symbol)?,
                next_ta_slot,
                next_history_slot,
            )?,
        };
        if offset == 0 {
            return Some(source);
        }
        let history_slot = *next_history_slot;
        *next_history_slot += 1;
        Some(HtfExpr::History {
            history_slot,
            offset,
            source: Box::new(source),
        })
    }

    fn lower_htf_history_offset(
        &self,
        source: HtfExpr,
        offset: &HirExpr,
        next_history_slot: &mut u32,
    ) -> Option<HtfExpr> {
        if let HirExprKind::Ternary {
            cond,
            then_e,
            else_e,
        } = &offset.kind
        {
            if let (Some(condition), Some(true_offset), Some(false_offset)) = (
                self.htf_realtime_condition(cond),
                Self::htf_constant_history_offset(then_e),
                Self::htf_constant_history_offset(else_e),
            ) {
                let history_slot = *next_history_slot;
                *next_history_slot = next_history_slot.checked_add(1)?;
                return match condition {
                    RealtimeCondition::Realtime => Some(HtfExpr::HistoryRealtime {
                        history_slot,
                        history_offset: false_offset,
                        realtime_offset: true_offset,
                        source: Box::new(source),
                    }),
                    RealtimeCondition::Historical => Some(HtfExpr::HistoryRealtime {
                        history_slot,
                        history_offset: true_offset,
                        realtime_offset: false_offset,
                        source: Box::new(source),
                    }),
                    RealtimeCondition::Always(true) => Some(HtfExpr::History {
                        history_slot,
                        offset: true_offset,
                        source: Box::new(source),
                    }),
                    RealtimeCondition::Always(false) => Some(HtfExpr::History {
                        history_slot,
                        offset: false_offset,
                        source: Box::new(source),
                    }),
                };
            }
        }
        let offset = self.lower_htf_offset_expr(offset)?;
        let history_slot = *next_history_slot;
        let history = if !offset.uses_input() {
            let value = offset.evaluate(&|_| None)?;
            let offset = match value {
                InputValue::Int(x) => u32::try_from(x).ok()?,
                InputValue::Float(x) if x.floor() >= 0.0 && x.floor() <= f64::from(u32::MAX) => {
                    x.floor() as u32
                }
                _ => return None,
            };
            HtfExpr::History {
                history_slot,
                offset,
                source: Box::new(source),
            }
        } else {
            HtfExpr::HistoryInput {
                history_slot,
                offset,
                source: Box::new(source),
            }
        };
        *next_history_slot += 1;
        Some(history)
    }

    fn htf_constant_history_offset(expr: &HirExpr) -> Option<u32> {
        match &expr.kind {
            HirExprKind::ConstInt(value) => u32::try_from(*value).ok(),
            HirExprKind::ConstFloat(value)
                if value.is_finite()
                    && value.floor() >= 0.0
                    && value.floor() <= f64::from(u32::MAX) =>
            {
                Some(value.floor() as u32)
            }
            HirExprKind::IntToFloat(inner) => Self::htf_constant_history_offset(inner),
            _ => None,
        }
    }

    /// Classify the boolean subset needed by history selectors that depend on
    /// realtime conditions. Function parameters are traced through their
    /// call-site HIR origins, so `not flag and barstate.isrealtime` specializes
    /// correctly when `flag` is a literal.
    fn htf_realtime_condition(&self, expr: &HirExpr) -> Option<RealtimeCondition> {
        self.request_expansion
            .level(|| self.htf_realtime_condition_node(expr))
    }

    fn htf_realtime_condition_node(&self, expr: &HirExpr) -> Option<RealtimeCondition> {
        match &expr.kind {
            HirExprKind::ConstBool(value) => Some(RealtimeCondition::Always(*value)),
            HirExprKind::ReadBuiltin {
                series: BuiltinSeries::BarstateIsrealtime,
                offset: 0,
            } => Some(RealtimeCondition::Realtime),
            HirExprKind::ReadVar { symbol, offset: 0 }
                if self
                    .symbols
                    .get(symbol.0 as usize)
                    .is_some_and(|declaration| !declaration.persistent && !declaration.varip) =>
            {
                match self.const_input_values.get(symbol) {
                    Some(ConstValue::Bool(value)) => {
                        self.defer_temporal_fixedness_at(
                            expr,
                            "request.security",
                            "expression",
                            expr.span,
                        );
                        Some(RealtimeCondition::Always(*value))
                    }
                    _ => self.htf_realtime_condition(self.htf_expr_origins.get(symbol)?),
                }
            }
            HirExprKind::Unary {
                op: UnOp::Not,
                operand,
            } => Some(self.htf_realtime_condition(operand)?.negate()),
            HirExprKind::Binary {
                op: BinOp::And,
                lhs,
                rhs,
            } => Some(
                self.htf_realtime_condition(lhs)?
                    .and(self.htf_realtime_condition(rhs)?),
            ),
            HirExprKind::Binary {
                op: BinOp::Or,
                lhs,
                rhs,
            } => Some(
                self.htf_realtime_condition(lhs)?
                    .or(self.htf_realtime_condition(rhs)?),
            ),
            HirExprKind::Ternary {
                cond,
                then_e,
                else_e,
            } => match self.htf_realtime_condition(cond)? {
                RealtimeCondition::Always(true) => self.htf_realtime_condition(then_e),
                RealtimeCondition::Always(false) => self.htf_realtime_condition(else_e),
                _ => None,
            },
            _ => None,
        }
    }

    fn lower_htf_offset_expr(&self, expr: &HirExpr) -> Option<pinewasm_hir::HtfHistoryOffset> {
        self.request_expansion
            .level(|| self.lower_htf_offset_node(expr))
    }

    fn lower_htf_offset_node(&self, expr: &HirExpr) -> Option<pinewasm_hir::HtfHistoryOffset> {
        use pinewasm_hir::HtfHistoryOffset as O;
        if let Some(origin) = self.input_origin_for_expr(expr) {
            if origin.inverted {
                return None;
            }
            let decl = self.inputs.get(origin.input as usize)?;
            let offset = match decl.defval {
                InputValue::Int(default) if decl.kind == InputKind::Int => Some(O::InputInt {
                    input: origin.input,
                    default,
                }),
                InputValue::Float(default) if decl.kind == InputKind::Float => {
                    Some(O::InputFloat {
                        input: origin.input,
                        default,
                    })
                }
                _ => None,
            };
            if offset.is_some() {
                self.defer_temporal_fixedness_at(expr, "request.security", "expression", expr.span);
            }
            return offset;
        }
        match &expr.kind {
            HirExprKind::ConstInt(x) => Some(O::Int(*x)),
            HirExprKind::ConstFloat(x) => Some(O::Float(*x)),
            HirExprKind::ReadVar { symbol, offset: 0 }
                if self
                    .symbols
                    .get(symbol.0 as usize)
                    .is_some_and(|declaration| !declaration.persistent && !declaration.varip) =>
            {
                self.lower_htf_offset_expr(self.htf_expr_origins.get(symbol)?)
            }
            HirExprKind::IntToFloat(x) => {
                Some(O::CastFloat(Box::new(self.lower_htf_offset_expr(x)?)))
            }
            HirExprKind::Unary {
                op: UnOp::Neg,
                operand,
            } => Some(O::Neg(Box::new(self.lower_htf_offset_expr(operand)?))),
            HirExprKind::CallPure { func, args }
                if matches!(func, PureFunc::CastInt | PureFunc::CastFloat) =>
            {
                let value = Box::new(self.lower_htf_offset_expr(args.first()?)?);
                Some(if *func == PureFunc::CastInt {
                    O::CastInt(value)
                } else {
                    O::CastFloat(value)
                })
            }
            HirExprKind::Binary { op, lhs, rhs }
                if matches!(
                    op,
                    BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem
                ) =>
            {
                Some(O::Binary {
                    op: *op,
                    lhs: Box::new(self.lower_htf_offset_expr(lhs)?),
                    rhs: Box::new(self.lower_htf_offset_expr(rhs)?),
                })
            }
            _ => None,
        }
    }

    /// Resolve an optional `barmerge.*` argument to its on/off flag. `None`
    /// (argument omitted) is the `off` default. Any value of the `expected` type
    /// that the compiler can work out is taken; another one is `E0242`.
    fn security_barmerge_flag(
        &mut self,
        arg: Option<&ast::Expr>,
        param: &str,
        expected: &Type,
        off_token: &str,
        on_token: &str,
    ) -> Result<bool, ()> {
        let Some(arg) = arg else {
            return Ok(false); // omitted → default off
        };
        let hir = self.analyze_expr_expecting(arg, Some(expected));
        if !self.check_merge_mode("request.security", param, expected, &hir, arg.span()) {
            return Err(());
        }
        if let Some(text) = self.constant_request_text(&hir) {
            // The type has these two values.
            debug_assert!([off_token, on_token].contains(&text.as_str()));
            return Ok(text.as_str() == on_token);
        }
        self.diagnostics.push(
            Diagnostic::error(
                codes::E0242,
                format!("`request.security` `{param}` must be known when the script is compiled"),
            )
            .with_label(
                arg.span(),
                format!("pass `{off_token}` or `{on_token}`, or choose with `?:` and constants"),
            )
            .with_note(
                "a choice by an input or by a property of the chart is not supported. A variable \
                 that `:=` assigns to, the value of an `if` or a `switch`, and most function \
                 calls in a condition, such as `str.length()`, are not followed",
            ),
        );
        Err(())
    }

    /// Read the lower-timeframe values of an expression on the chart symbol. The host
    /// supplies those of each price in an entry of its table. A plain price reads its
    /// entry, and any other expression runs as a program on the bars that the entries of
    /// its prices make.
    pub(crate) fn analyze_security_lower_tf_call(
        &mut self,
        args: &[ast::CallArg],
        span: Span,
    ) -> HirExpr {
        self.analyze_security_lower_tf_result(args, span, RequestShape::Scalar)
    }

    /// The same as the last expression of a function, which can hand on a tuple.
    pub(crate) fn analyze_security_lower_tf_tail_call(
        &mut self,
        args: &[ast::CallArg],
        span: Span,
    ) -> HirExpr {
        self.analyze_security_lower_tf_result(args, span, RequestShape::Tail)
    }

    pub(crate) fn analyze_security_lower_tf_tuple_call(
        &mut self,
        args: &[ast::CallArg],
        span: Span,
    ) -> TupleRhs {
        let result = self.security_lower_tf_values(args, RequestShape::Tuple, span);
        result.map_or(TupleRhs::Error, |result| TupleRhs::Elements(result.values))
    }

    fn analyze_security_lower_tf_result(
        &mut self,
        args: &[ast::CallArg],
        span: Span,
        shape: RequestShape,
    ) -> HirExpr {
        let result = self.security_lower_tf_values(args, shape, span);
        let Some(mut result) = result else {
            return self.error_expr(span);
        };
        if result.tuple_result {
            return HirExpr {
                kind: HirExprKind::Tuple {
                    elements: result.values,
                },
                ty: Type::Void,
                qualifier: Qualifier::Series,
                span,
            };
        }
        let value = result.values.pop();
        value.unwrap_or_else(|| self.error_expr(span))
    }

    /// The prices of a `request.security_lower_tf` expression that is nothing else, and
    /// whether they are a tuple. The code of a function around them is the chart's own,
    /// as published versions have it. `None` takes back what the analysis added: the
    /// expression has to become a program.
    fn plain_prices(
        &mut self,
        expression: &ast::Expr,
        shape: RequestShape,
    ) -> Option<(Vec<BuiltinSeries>, bool)> {
        // One analysis is enough to know. A request in an argument of this expression
        // would otherwise be analyzed twice for each level.
        let site = self.site(expression.span());
        if self.program_sites.contains(&site) {
            return None;
        }
        let before = self.request_checkpoint();
        let (earlier, refused) = (self.earlier_changes.len(), self.refused_expressions);
        let mut inner = expression;
        while let ast::Expr::Group { inner: grouped, .. } = inner {
            inner = grouped;
        }
        let (values, tuple_result) = match (shape, inner) {
            (RequestShape::Scalar, _) => (vec![self.analyze_expr(expression)], false),
            (_, ast::Expr::Tuple { elements, .. }) => {
                let values = elements.iter().map(|element| self.analyze_expr(element));
                (values.collect(), true)
            }
            (RequestShape::Tuple, _) => match self.analyze_tuple_rhs(expression, 0) {
                TupleRhs::Elements(values) => (values, true),
                TupleRhs::TaCall { .. } | TupleRhs::Error => (Vec::new(), true),
            },
            (RequestShape::Tail, _) => {
                self.allow_tuple_expr = true;
                let value = self.analyze_expr(expression);
                match value.kind {
                    HirExprKind::Tuple { elements } => (elements, true),
                    _ => (vec![value], false),
                }
            }
        };
        let prices: Option<Vec<_>> = values.iter().map(plain_price).collect();
        let prices = prices.filter(|prices| !prices.is_empty());
        if prices.is_none() || self.diagnostics.errors_since(before.diagnostics) {
            self.rewind_request(&before);
            self.earlier_changes.truncate(earlier);
            self.refused_expressions = refused;
            self.program_sites.insert(site);
            return None;
        }
        prices.map(|prices| (prices, tuple_result))
    }

    /// Bind one call, including the shared arguments of a tuple request.
    fn security_lower_tf_values(
        &mut self,
        args: &[ast::CallArg],
        shape: RequestShape,
        span: Span,
    ) -> Option<IntrabarValues> {
        let member = "security_lower_tf";
        let (bound, overflow) = self.bind_call_args(
            "request.security_lower_tf",
            &SECURITY_LOWER_TF_PARAM_NAMES,
            args,
        )?;
        // symbol, timeframe, expression are required; the remaining
        // parameters include the runtime guard, the count and two host controls.
        if bound[..3].iter().any(Option::is_none) || !overflow.is_empty() {
            self.error(
                codes::E0204,
                format!(
                    "`request.{member}` expects 3 to 7 argument(s), found {}",
                    args.len()
                ),
                span,
                "expected symbol, timeframe, expression, and at most four optional arguments",
            );
            for arg in bound.iter().flatten().chain(overflow.iter()) {
                let _ = self.analyze_expr(arg);
            }
            return None;
        }
        let symbol_arg = bound[0].expect("required argument checked above");
        let timeframe_arg = bound[1].expect("required argument checked above");
        let expression_arg = bound[2].expect("required argument checked above");

        let mut ok = true;
        let symbol = self.lower_tf_symbol(symbol_arg);
        ok &= symbol.is_ok();
        // The host key uses a literal or the original string input default.
        let tf_hir = self.analyze_expr(timeframe_arg);
        self.defer_temporal_fixedness_at(
            &tf_hir,
            "request.security_lower_tf",
            "timeframe",
            timeframe_arg.span(),
        );
        // An input has a check in the run. Nothing else sees a later pass of a loop.
        let changes = tf_hir.qualifier == Qualifier::Const && self.a_pass_changes_value(&tf_hir);
        let option = tf_hir.ty.is_output_option()
            || tf_hir.ty.is_ticker_option()
            || tf_hir.ty.is_merge_mode();
        let known = self.known_request_text(&tf_hir);
        let timeframe = match known.filter(|_| !changes && !option) {
            Some(tf) => tf,
            None => {
                if !tf_hir.ty.is_error() && tf_hir.ty != Type::String {
                    // A non-string timeframe is a type error, not the
                    // order-flow restriction `E0246` reports.
                    self.error(
                        codes::E0205,
                        format!(
                            "`request.{member}` argument `timeframe` must be string, found {}",
                            tf_hir.ty.describe()
                        ),
                        timeframe_arg.span(),
                        "expected string",
                    );
                } else if !tf_hir.ty.is_error()
                    && !self.report_long_const_string(&tf_hir, timeframe_arg.span())
                {
                    self.error(
                        codes::E0246,
                        format!("`request.{member}` timeframe must be a fixed string or timeframe input"),
                        timeframe_arg.span(),
                        "pass a lower-timeframe string literal (e.g. \"1\", \"5\")",
                    );
                }
                ok = false;
                Text::from("")
            }
        };
        if let Err(message) = pinewasm_hir::check_script_timeframe(timeframe.as_str()) {
            self.e0219(
                "request.security_lower_tf",
                "timeframe",
                message,
                timeframe_arg.span(),
            );
            ok = false;
        }

        // Only the expression has a value for each tuple element. Inputs, the guard
        // and its side effects belong to the call.
        let feed = IntrabarFeed {
            // The app supplies one entry, however the script names the chart.
            symbol: BuiltinSeries::SyminfoTickerid.name().to_owned(),
            timeframe: timeframe.as_str().to_owned(),
        };
        let price_array = Type::Array(Box::new(Type::Float));
        let mut reads: Vec<(HirExprKind, Type)> = Vec::new();
        let mut tuple_result = false;
        let program_reads = |program: u32, types: Vec<Type>| {
            (0..).zip(types).map(move |(output, ty)| {
                let read = HirExprKind::ReadLowerTfProgram { program, output };
                (read, Type::Array(Box::new(ty)))
            })
        };
        let plain = self.plain_prices(expression_arg, shape);
        let first_price = plain
            .as_ref()
            .and_then(|(prices, _)| prices.first().copied());
        if let Some((prices, tuple)) = &plain {
            tuple_result = *tuple;
            reads.extend(prices.iter().map(|&price| {
                let selector = feed.key(price);
                let read = HirExprKind::ReadSecurityLowerTf { selector };
                (read, price_array.clone())
            }));
        } else {
            // The bars of the program are not those of the loop's end around the call.
            let ends = std::mem::take(&mut self.for_ends);
            let evaluator = Evaluator::Intrabars(&feed);
            let published = Published {
                older: false,
                in_for_end: false,
            };
            let requested =
                self.analyze_requested(expression_arg, span, shape, evaluator, published, false);
            self.for_ends = ends;
            match requested {
                Some(RequestedExpression {
                    ok: true,
                    program: Some(program),
                    types,
                    tuple_result: tuple,
                    ..
                }) => {
                    tuple_result = tuple;
                    reads.extend(program_reads(program, types));
                }
                _ => ok = false,
            }
        }
        let mut ignore = None;
        for (index, expected) in [
            (3usize, Type::Bool),
            (4usize, Type::String),
            (5usize, Type::Bool),
        ] {
            let Some(arg) = bound[index] else { continue };
            let hir = if index == 5 {
                // This argument executes in the caller. Preserve the order
                // of reads and mutations inside a compound flag expression.
                self.with_arg_order_captures(|this| {
                    this.analyze_expr_expecting(arg, Some(&expected))
                })
            } else {
                self.analyze_expr_expecting(arg, Some(&expected))
            };
            if !hir.ty.is_error() && hir.ty != expected {
                self.error(
                    codes::E0205,
                    format!(
                        "`request.{member}` argument `{}` must be {}, found {}",
                        SECURITY_LOWER_TF_PARAM_NAMES[index],
                        expected.describe(),
                        hir.ty.describe()
                    ),
                    arg.span(),
                    format!("expected {}", expected.describe()),
                );
                ok = false;
            } else if hir.ty.is_error() {
                ok = false;
            } else if index == 5 {
                ignore = Some(hir);
            }
        }

        let limit = match self.request_bar_count("request.security_lower_tf", bound[6]) {
            Ok(limit) => limit,
            Err(()) => {
                ok = false;
                None
            }
        };
        // With a count, prices are a program too: one window for all of them. Code of a
        // function around them stays on the chart, as without a count.
        if let (true, Some(_), Some((prices, _))) = (ok, &limit, plain) {
            let types = vec![Type::Float; prices.len()];
            let values = prices.into_iter().map(|series| HirExpr {
                kind: HirExprKind::ReadBuiltin { series, offset: 0 },
                ty: Type::Float,
                qualifier: Qualifier::Series,
                span: expression_arg.span(),
            });
            let (start, span) = (self.pending_stmts.len(), expression_arg.span());
            let program =
                self.hold_request_program(start, values.collect(), span, Some(feed.clone()));
            reads = program_reads(program?, types).collect();
            self.newer_calls.push(Newer::Limited {
                asked: Asked::LowerTf,
                span,
            });
        }

        // Charge every copy of the host key, including each tuple element.
        if !ok
            || !reads
                .iter()
                .all(|_| self.copy_request_text(timeframe.as_str().len(), span))
        {
            return None;
        }
        // A tuple counts by its first price, as in the run.
        let requested = match &reads[..] {
            [(HirExprKind::ReadSecurityLowerTf { .. }, _), ..] => first_price,
            _ => None,
        };
        self.record_request(
            span,
            Some(request_limit::Site {
                feed: request_limit::Feed::Intrabars(requested),
                identity: request_limit::Identity {
                    symbol: None,
                    seconds: timeframe_seconds(timeframe.as_str()).max(0),
                    months: None,
                    gaps: false,
                    lookahead: false,
                },
            }),
        );
        let limit = self.shared_bar_count(limit, reads.len());
        if let Ok(Some(symbol)) = symbol {
            self.lower_tf_symbol_guard(&symbol, span);
        }
        let higher = self.lower_tf_guard(tf_hir, timeframe.as_str(), ignore, span);
        Some(IntrabarValues {
            tuple_result,
            values: reads
                .into_iter()
                .map(|(kind, ty)| {
                    let read = HirExpr {
                        kind,
                        ty: ty.clone(),
                        qualifier: Qualifier::Series,
                        span,
                    };
                    let read = Self::limited_read(read, limit.as_ref());
                    // Only a suppressed request can reach the higher branch. It
                    // returns a missing handle without reading or allocating an array.
                    let Some(higher) = &higher else { return read };
                    HirExpr {
                        kind: HirExprKind::Ternary {
                            cond: Box::new(higher.clone()),
                            then_e: Box::new(HirExpr {
                                kind: HirExprKind::ConstNa,
                                ty: ty.clone(),
                                qualifier: Qualifier::Series,
                                span,
                            }),
                            else_e: Box::new(read),
                        },
                        ty,
                        qualifier: Qualifier::Series,
                        span,
                    }
                })
                .collect(),
        })
    }

    /// The symbol of a `request.security_lower_tf` call. `None` is the chart's own, known
    /// now. Any other value that can name the chart is kept in a slot, before a later
    /// argument can change what it reads, for [`Self::lower_tf_symbol_guard`]. `Err` is
    /// reported.
    fn lower_tf_symbol(&mut self, arg: &ast::Expr) -> Result<Option<HirExpr>, ()> {
        let callee = "request.security_lower_tf";
        let value = self.with_arg_order_captures(|this| this.analyze_expr(arg));
        if value.ty.is_error() {
            return Err(());
        }
        if value.ty != Type::String {
            self.error(
                codes::E0205,
                format!(
                    "`{callee}` argument `symbol` must be string, found {}",
                    value.ty.describe()
                ),
                arg.span(),
                "expected string",
            );
            return Err(());
        }
        let changes = self.known_value_changes(&value);
        if !changes {
            if self.chart_symbol_for_empty(&value).is_some()
                || self.current_feed_symbol_for_expr(&value).is_some()
            {
                return Ok(None);
            }
            if self.report_long_const_string(&value, arg.span()) {
                return Err(());
            }
            if self.constant_request_text(&value).is_some() || is_other_chart_type(&value) {
                self.error(
                    codes::E0246,
                    format!("`{callee}` can only read the chart's own symbol"),
                    arg.span(),
                    "use `syminfo.tickerid` or an empty string; other symbols are not supported here",
                );
                return Err(());
            }
        }
        if !self.dynamic_requests_enabled() {
            // Below, a value that is not `series` gets the proof that no later bar changes
            // it. Of the `series` ones, only an input is known to stay the same.
            let fixed = if value.qualifier == Qualifier::Series {
                !changes && self.input_origin_for_expr(&value).is_some()
            } else {
                !self.a_pass_changes_value(&value)
            };
            if !fixed {
                self.error(
                    codes::E0242,
                    format!(
                        "`{callee}` symbol must be known to stay the same when the declaration sets `dynamic_requests = false`"
                    ),
                    arg.span(),
                    "use a string that is the same on every bar, or enable `dynamic_requests`",
                );
                return Err(());
            }
            self.defer_temporal_fixedness_at(&value, callee, "symbol", arg.span());
        }
        Ok(Some(self.capture_into_slot(value)))
    }

    /// Stop the run at the call if `symbol` is not one of the chart's own names. They are
    /// those of `Vm::is_chart_symbol`, for `request.security`.
    fn lower_tf_symbol_guard(&mut self, symbol: &HirExpr, span: Span) {
        let read = |series| HirExpr {
            kind: HirExprKind::ReadBuiltin { series, offset: 0 },
            ty: Type::String,
            qualifier: Qualifier::Simple,
            span,
        };
        let text = |s: &str| Self::const_string_expr(s, span);
        let join = |lhs, rhs| guard_binary(BinOp::Add, lhs, rhs, Type::String, span);
        let ticker = read(BuiltinSeries::SyminfoTicker);
        let full = join(
            join(read(BuiltinSeries::SyminfoPrefix), text(":")),
            ticker.clone(),
        );
        let names = [text(""), read(BuiltinSeries::SyminfoTickerid), ticker, full];
        let named = names
            .into_iter()
            .map(|name| guard_binary(BinOp::Eq, symbol.clone(), name, Type::Bool, span))
            .reduce(|lhs, rhs| guard_binary(BinOp::Or, lhs, rhs, Type::Bool, span))
            .expect("the chart has names");
        let call = |func, args, ty| HirExpr {
            kind: HirExprKind::CallPure { func, args },
            ty,
            qualifier: Qualifier::Series,
            span,
        };
        // `na("")` is true, so only a symbol that is none of the names can be missing.
        let missing = call(PureFunc::Na, vec![symbol.clone()], Type::Bool);
        // A message with a very long symbol would itself be too long, and then `na`.
        let number = |value| HirExpr {
            kind: HirExprKind::ConstInt(value),
            ty: Type::Int,
            qualifier: Qualifier::Const,
            span,
        };
        let shown = vec![symbol.clone(), number(0), number(SHOWN_OF_A_SYMBOL)];
        let shown = call(PureFunc::StrSubstring, shown, Type::String);
        let start = "request.security_lower_tf can only read the chart's own symbol, not `";
        let other = join(join(text(start), shown), text("`"));
        let refuse = HirStmt::If {
            cond: missing,
            then_branch: vec![guard_stop(
                text("request.security_lower_tf: the symbol is na"),
                span,
            )],
            else_branch: vec![guard_stop(other, span)],
            span,
        };
        self.pending_stmts.push(HirStmt::If {
            cond: named,
            then_branch: Vec::new(),
            else_branch: vec![refuse],
            span,
        });
    }

    /// Lower the timeframe policy to ordinary control flow. The host read
    /// keeps its published selector, stack effect and wire representation.
    fn lower_tf_guard(
        &mut self,
        timeframe: HirExpr,
        key: &str,
        ignore: Option<HirExpr>,
        span: Span,
    ) -> Option<HirExpr> {
        let string = |s: &str| Self::const_string_expr(s, span);
        let seconds = |tf: HirExpr| HirExpr {
            kind: HirExprKind::CallPure {
                func: PureFunc::TimeframeInSeconds,
                args: vec![tf],
            },
            ty: Type::Int,
            qualifier: Qualifier::Simple,
            span,
        };
        let compare = |op, lhs, rhs| guard_binary(op, lhs, rhs, Type::Bool, span);
        let stop = |message| guard_stop(string(message), span);
        let chart = HirExpr {
            kind: HirExprKind::ReadBuiltin {
                series: BuiltinSeries::TimeframePeriod,
                offset: 0,
            },
            ty: Type::String,
            qualifier: Qualifier::Simple,
            span,
        };
        // An empty timeframe means the chart interval, including on an
        // intraday chart. Let the regular conversion check nonempty inputs.
        let higher = compare(BinOp::Gt, seconds(timeframe.clone()), seconds(chart));
        let higher = if timeframe.qualifier != Qualifier::Const {
            let trimmed = HirExpr {
                kind: HirExprKind::CallPure {
                    func: PureFunc::StrTrim,
                    args: vec![timeframe.clone()],
                },
                ty: Type::String,
                qualifier: timeframe.qualifier,
                span,
            };
            compare(BinOp::And, compare(BinOp::Ne, trimmed, string("")), higher)
        } else if key.trim().is_empty() {
            Self::const_bool_expr(false, span)
        } else {
            higher
        };
        let higher = self.capture_into_slot(higher);
        let mut otherwise = Vec::new();
        if timeframe.qualifier != Qualifier::Const {
            // The current host instruction has no input operand. A different
            // selection must never silently return the default key's rows.
            otherwise.push(HirStmt::If {
                cond: compare(BinOp::Ne, timeframe, string(key)),
                then_branch: vec![stop("request.security_lower_tf cannot use a changed timeframe input with a fixed host selector")],
                else_branch: Vec::new(),
                span,
            });
        }
        let error = stop("request.security_lower_tf timeframe is higher than the chart timeframe");
        let (reject, ignored) = match ignore {
            None
            | Some(HirExpr {
                kind: HirExprKind::ConstBool(false),
                ..
            }) => (vec![error], false),
            Some(HirExpr {
                kind: HirExprKind::ConstBool(true),
                ..
            }) => (Vec::new(), true),
            Some(flag) => {
                // Evaluate even on eligible calls. A guard can consume a
                // collection element or depend on per-bar state.
                let flag = self.capture_into_slot(flag);
                (
                    vec![HirStmt::If {
                        cond: flag,
                        then_branch: Vec::new(),
                        else_branch: vec![error],
                        span,
                    }],
                    true,
                )
            }
        };
        if !reject.is_empty() || !otherwise.is_empty() {
            self.pending_stmts.push(HirStmt::If {
                cond: higher.clone(),
                then_branch: reject,
                else_branch: otherwise,
                span,
            });
        }
        ignored.then_some(higher)
    }

    /// Check the operands of `ta.pivot_point_levels`.
    /// All three operands are series-capable; `developing` defaults to false.
    pub(crate) fn analyze_pivot_point_levels_call(
        &mut self,
        args: &[ast::CallArg],
        span: Span,
    ) -> HirExpr {
        let (bound, overflow) = match self.bind_call_args(
            "ta.pivot_point_levels",
            &PIVOT_POINT_LEVELS_PARAM_NAMES,
            args,
        ) {
            Some(a) => a,
            None => return self.error_expr(span),
        };
        // `type` and `anchor` are required. `developing` is optional.
        if bound[0].is_none() || bound[1].is_none() || !overflow.is_empty() {
            self.error(
                codes::E0204,
                format!(
                    "`ta.pivot_point_levels` expects 2 to 3 argument(s), found {}",
                    args.len()
                ),
                span,
                "expected 2 to 3 argument(s) (type, anchor, developing?)",
            );
            for arg in bound.iter().flatten().chain(overflow.iter()) {
                let _ = self.analyze_expr(arg);
            }
            return self.error_expr(span);
        }
        let type_arg = bound[0].unwrap();
        let type_hir = self.analyze_expr_expecting(type_arg, Some(&Type::String));
        let anchor_arg = bound[1].expect("required argument checked above");
        let anchor_hir = self.analyze_expr_expecting(anchor_arg, Some(&Type::Bool));
        let developing_hir = if let Some(arg) = bound[2] {
            self.analyze_expr_expecting(arg, Some(&Type::Bool))
        } else {
            HirExpr {
                kind: HirExprKind::ConstBool(false),
                ty: Type::Bool,
                qualifier: Qualifier::Const,
                span,
            }
        };
        let mut ok = true;
        for (arg, hir, name, expected) in [
            (type_arg, &type_hir, "type", "string"),
            (anchor_arg, &anchor_hir, "anchor", "bool"),
        ] {
            let valid = match expected {
                "string" => hir.ty == Type::String,
                "bool" => hir.ty == Type::Bool,
                _ => false,
            };
            if !hir.ty.is_error() && !valid {
                self.error(
                    codes::E0205,
                    format!(
                        "`ta.pivot_point_levels` `{name}` must be {expected}, found {}",
                        hir.ty.describe()
                    ),
                    arg.span(),
                    format!("expected a series {expected}"),
                );
                ok = false;
            } else if hir.ty.is_error() {
                ok = false;
            }
        }
        if let Some(arg) = bound[2] {
            if !developing_hir.ty.is_error() && developing_hir.ty != Type::Bool {
                self.error(
                    codes::E0205,
                    format!(
                        "`ta.pivot_point_levels` `developing` must be bool, found {}",
                        developing_hir.ty.describe()
                    ),
                    arg.span(),
                    "expected a series bool",
                );
                ok = false;
            }
        }
        if developing_hir.ty.is_error() {
            ok = false;
        }
        if !ok {
            return self.error_expr(span);
        }
        if self.reject_stateful_in_loop("stateful `ta.pivot_point_levels`", span) {
            return self.error_expr(span);
        }
        HirExpr {
            kind: HirExprKind::CallPivotPointLevels {
                args: vec![type_hir, anchor_hir, developing_hir],
            },
            ty: Type::Array(Box::new(Type::Float)),
            qualifier: Qualifier::Series,
            span,
        }
    }

    /// Analyze the value-producing `time()` / `time_close()` function forms.
    ///
    /// The runtime call shape is fixed:
    /// `time(timeframe, session, timezone, bars_back, timeframe_bars_back)` and
    /// `time_close(timeframe, session, timezone, bars_back, timeframe_bars_back)`.
    /// Missing optional operands are materialized as `""`, `""`, `0`, and `0`.
    pub(crate) fn analyze_time_function_call(
        &mut self,
        name: &'static str,
        pure: PureFunc,
        args: &[ast::CallArg],
        span: Span,
    ) -> HirExpr {
        if args.is_empty() || args.len() > TIME_FUNCTION_PARAM_NAMES.len() {
            self.error(
                codes::E0204,
                format!("`{name}` expects 1 to 5 argument(s), found {}", args.len()),
                span,
                "expected timeframe, with optional session/timezone/offset arguments",
            );
            for arg in args {
                let _ = self.analyze_expr(&arg.value);
            }
            return self.error_expr(span);
        }

        let mut session: Option<(HirExpr, Span)> = None;
        let mut timezone: Option<(HirExpr, Span)> = None;
        let mut bars_back: Option<(HirExpr, Span)> = None;
        let mut timeframe_bars_back: Option<(HirExpr, Span)> = None;
        // Assigned on both binding paths, before the optional operands.
        let timeframe: HirExpr;

        if args.iter().any(|a| a.name.is_some()) {
            let Some((bound, overflow)) =
                self.bind_call_args(name, &TIME_FUNCTION_PARAM_NAMES, args)
            else {
                return self.error_expr(span);
            };
            if !overflow.is_empty() || bound[0].is_none() {
                self.error(
                    codes::E0204,
                    format!("`{name}` expects 1 to 5 argument(s), found {}", args.len()),
                    span,
                    "the `timeframe` argument is required",
                );
                for arg in bound.iter().flatten().chain(overflow.iter()) {
                    let _ = self.analyze_expr(arg);
                }
                return self.error_expr(span);
            }
            // Parameter order: the timeframe runs before the optional
            // operands, so a user function in a later one runs after it.
            timeframe =
                self.analyze_time_string_arg(name, "timeframe", bound[0].expect("checked above"));
            if let Some(arg) = bound[1] {
                session = Some((
                    self.analyze_time_string_arg(name, "session", arg),
                    arg.span(),
                ));
            }
            if let Some(arg) = bound[2] {
                timezone = Some((
                    self.analyze_time_string_arg(name, "timezone", arg),
                    arg.span(),
                ));
            }
            if let Some(arg) = bound[3] {
                bars_back = Some((
                    self.analyze_time_int_arg(name, "bars_back", arg),
                    arg.span(),
                ));
            }
            if let Some(arg) = bound[4] {
                timeframe_bars_back = Some((
                    self.analyze_time_int_arg(name, "timeframe_bars_back", arg),
                    arg.span(),
                ));
            }
        } else {
            timeframe = self.analyze_time_string_arg(name, "timeframe", &args[0].value);
            let mut next_string_slot = 0usize;
            let mut next_int_slot = 0usize;
            for arg in args.iter().skip(1) {
                let hir = self.analyze_expr(&arg.value);
                let hir_ty = hir.ty.clone();
                match hir_ty {
                    Type::String => {
                        if next_string_slot == 0 {
                            session = Some((hir, arg.value.span()));
                        } else if next_string_slot == 1 {
                            timezone = Some((hir, arg.value.span()));
                        } else {
                            self.error(
                                codes::E0204,
                                format!("`{name}` received too many string arguments"),
                                arg.value.span(),
                                "only session and timezone can be strings",
                            );
                        }
                        next_string_slot += 1;
                    }
                    Type::Int => {
                        if next_int_slot == 0 {
                            bars_back = Some((hir, arg.value.span()));
                        } else if next_int_slot == 1 {
                            timeframe_bars_back = Some((hir, arg.value.span()));
                        } else {
                            self.error(
                                codes::E0204,
                                format!("`{name}` received too many offset arguments"),
                                arg.value.span(),
                                "only bars_back and timeframe_bars_back can be offsets",
                            );
                        }
                        next_int_slot += 1;
                    }
                    Type::Error => {}
                    other => {
                        self.error(
                            codes::E0205,
                            format!(
                                "`{name}` optional arguments must be string sessions/timezones or int offsets, found {}",
                                other.describe()
                            ),
                            arg.value.span(),
                            "expected a string or int optional argument",
                        );
                    }
                }
            }
        }

        if timeframe.ty.is_error()
            || session.as_ref().is_some_and(|(h, _)| h.ty.is_error())
            || timezone.as_ref().is_some_and(|(h, _)| h.ty.is_error())
            || bars_back.as_ref().is_some_and(|(h, _)| h.ty.is_error())
            || timeframe_bars_back
                .as_ref()
                .is_some_and(|(h, _)| h.ty.is_error())
        {
            return self.error_expr(span);
        }

        let session = session.map_or_else(|| Self::const_string_expr("", span), |(arg, _)| arg);
        let timezone = timezone.map_or_else(|| Self::const_string_expr("", span), |(arg, _)| arg);
        let bars_back = bars_back.map_or_else(|| Self::const_int_expr(0, span), |(arg, _)| arg);
        let timeframe_bars_back =
            timeframe_bars_back.map_or_else(|| Self::const_int_expr(0, span), |(arg, _)| arg);

        HirExpr {
            kind: HirExprKind::CallPure {
                func: pure,
                args: vec![timeframe, session, timezone, bars_back, timeframe_bars_back],
            },
            ty: Type::Int,
            qualifier: Qualifier::Series,
            span,
        }
    }

    /// Check known operands now. A host override, a series or a persistent
    /// value is checked when the call actually uses its string.
    pub(crate) fn check_const_timeframe(&mut self, name: &str, expr: &HirExpr) -> bool {
        if let Some(text) = self.const_timeframe(expr) {
            if let Err(message) = pinewasm_hir::check_script_timeframe(&text) {
                self.e0219(name, "timeframe", message, expr.span);
                return false;
            }
        }
        true
    }

    /// The text of a timeframe argument that is known when the script compiles.
    pub(crate) fn const_timeframe(&self, expr: &HirExpr) -> Option<String> {
        if expr.ty != Type::String
            || expr.qualifier != Qualifier::Const
            || self.temporal_dependencies(expr)
        {
            return None;
        }
        match self.fold_const(expr) {
            Ok(ConstValue::String(text)) => Some(text.as_str().to_owned()),
            _ => None,
        }
    }

    pub(crate) fn analyze_time_string_arg(
        &mut self,
        name: &str,
        param: &str,
        arg: &ast::Expr,
    ) -> HirExpr {
        let hir = self.analyze_expr_expecting(arg, Some(&Type::String));
        if !hir.ty.is_error() && hir.ty != Type::String {
            self.error(
                codes::E0205,
                format!(
                    "`{name}` argument `{param}` must be string, found {}",
                    hir.ty.describe()
                ),
                arg.span(),
                "expected a string value",
            );
        } else if param == "timeframe" && !self.check_const_timeframe(name, &hir) {
            return self.error_expr(arg.span());
        }
        hir
    }

    pub(crate) fn analyze_time_int_arg(
        &mut self,
        name: &str,
        param: &str,
        arg: &ast::Expr,
    ) -> HirExpr {
        let hir = self.analyze_expr_expecting(arg, Some(&Type::Int));
        if !hir.ty.is_error() && hir.ty != Type::Int {
            self.error(
                codes::E0205,
                format!(
                    "`{name}` argument `{param}` must be int, found {}",
                    hir.ty.describe()
                ),
                arg.span(),
                "expected an int value",
            );
        }
        hir
    }

    /// Whether an identifier or a currency can have another value when the call runs
    /// again than the one known here: a loop around the call changes it further down, or it
    /// has a value from an earlier bar.
    fn identifier_changes(&self, value: &HirExpr) -> bool {
        self.temporal_dependencies(value)
            || self.loop_changes_value(value)
            || self.for_end_changes_value(value)
    }

    /// Whether the run can read `value`, an identifier or the currency, each time the
    /// call runs. Reports why not. `label` says what to pass instead of `na`.
    fn identifier_in_the_run(
        &mut self,
        callee: &str,
        param: &str,
        value: &HirExpr,
        label: &str,
        span: Span,
    ) -> bool {
        if value.ty != Type::String {
            self.error(
                codes::E0205,
                format!(
                    "`{callee}` argument `{param}` must be string, found {}",
                    value.ty.describe()
                ),
                span,
                "expected string",
            );
            return false;
        }
        if matches!(value.kind, HirExprKind::ConstNa) {
            self.error(
                codes::E0242,
                format!("`{callee}` `{param}` cannot be `na`"),
                span,
                label,
            );
            return false;
        }
        if value.qualifier == Qualifier::Const && self.report_long_const_string(value, span) {
            return false;
        }
        if self.dynamic_requests_enabled() {
            return true;
        }
        if value.qualifier == Qualifier::Series {
            self.error(
                codes::E0242,
                format!(
                    "`{callee}` `{param}` cannot change when the declaration sets `dynamic_requests = false`"
                ),
                span,
                "use a string that is the same on every bar, or enable `dynamic_requests`",
            );
            return false;
        }
        self.defer_temporal_fixedness_at(value, callee, param, span);
        true
    }

    /// The currency of a request, or `None` after an error. `of_chart` says that the
    /// requested symbol is the chart's own.
    fn analyze_request_currency(
        &mut self,
        callee: &str,
        value: &HirExpr,
        of_chart: bool,
        span: Span,
    ) -> Option<RequestCurrency> {
        const PARAM: &str = "currency";
        let changes = self.identifier_changes(value);
        if let Some(text) = self.constant_request_text(value).filter(|_| !changes) {
            let code = text.as_str();
            if code == NO_CURRENCY {
                return Some(RequestCurrency::Unnamed);
            }
            if is_request_currency_code(code) {
                return Some(RequestCurrency::Code(code.into()));
            }
            const SHOWN: usize = 40;
            let mut reason = match code.char_indices().nth(SHOWN) {
                Some((end, _)) => format!("unsupported currency \"{}...\"", &code[..end]),
                None => format!("unsupported currency {code:?}"),
            };
            let upper = code.trim().to_ascii_uppercase();
            if is_request_currency_code(&upper) {
                reason.push_str(&format!(", use {upper:?}"));
            }
            self.e0219(callee, PARAM, reason, span);
            return None;
        }
        if self.is_chart_currency(value) && !(self.dynamic_requests_enabled() && changes) {
            self.defer_temporal_fixedness_at(value, callee, PARAM, span);
            // The chart's symbol in the chart's currency is the plain request.
            return Some(if of_chart {
                RequestCurrency::Unnamed
            } else {
                RequestCurrency::Charts
            });
        }
        let label = "pass a currency code, or leave the argument out";
        self.identifier_in_the_run(callee, PARAM, value, label, span)
            .then_some(RequestCurrency::InTheRun)
    }

    /// Store the parts of an operand that the statements of a `later` argument
    /// could change. Those statements run before the whole call.
    fn keep_ahead_of<'a>(
        &mut self,
        value: &mut HirExpr,
        mut later: impl Iterator<Item = &'a ast::Expr>,
    ) {
        if arg_order::order_insensitive(value) {
            return;
        }
        let mut parts = arg_order::HoistingParts::new();
        if later.any(|arg| self.finds_hoisting(arg, &mut parts)) {
            self.capture_order_sensitive(value, arg_order::Settled::Unknown);
        }
    }

    /// Parameter names and arity are fixed per function in this compiler's
    /// signature table. Identifying strings and the currency fold into deterministic
    /// host-table keys; the chart's symbol and currency in corporate-action and
    /// financial requests are resolved against the current feed at run time.
    pub(crate) fn analyze_request_call(
        &mut self,
        func: RequestFunc,
        args: &[ast::CallArg],
        span: Span,
    ) -> HirExpr {
        let param_kinds = request_param_signature(func);
        let member = func.member();
        let callee = format!("request.{member}");
        let param_names = func.param_names();
        let required = func.required_count();
        assert_eq!(param_names.len(), param_kinds.len());
        let (bound, overflow) = match self.bind_call_args(&callee, param_names, args) {
            Some(bound) => bound,
            None => return self.error_expr(span),
        };

        let missing_required = bound[..required].iter().any(Option::is_none);
        if missing_required || !overflow.is_empty() {
            self.error(
                codes::E0204,
                format!(
                    "`request.{member}` expects {} to {} argument(s), found {}",
                    required,
                    param_names.len(),
                    args.len()
                ),
                span,
                format!(
                    "expected {} required argument(s) ({}) and at most {} total",
                    required,
                    param_names[..required].join(", "),
                    param_names.len()
                ),
            );
            for arg in bound.iter().flatten().chain(overflow.iter()) {
                let _ = self.analyze_expr(arg);
            }
            return self.error_expr(span);
        }

        let mut ok = true;
        let mut selector = String::from(member);
        let mut oversized_argument = None;
        let mut ignore_quandl = None;
        // The operands of a read whose identifiers or currency are known only in the
        // run.
        let mut operands = Vec::new();
        let mut in_the_run = false;
        let mut of_chart = false;
        let mut currency = RequestCurrency::Unnamed;
        let ignores_nothing = || HirExpr {
            kind: HirExprKind::ConstBool(false),
            ty: Type::Bool,
            qualifier: Qualifier::Const,
            span,
        };
        for (idx, ((param, kind), arg)) in param_names
            .iter()
            .zip(param_kinds.iter())
            .zip(bound.iter())
            .enumerate()
        {
            let Some(arg) = arg else {
                // These two fields have fixed default values. Include the
                // resolved value in the host selector so the shorthand call
                // cannot collide with a different field.
                let default_selector = match (func, idx) {
                    (RequestFunc::Dividends, 1) => Some("dividends.gross"),
                    (RequestFunc::Earnings, 1) => Some("earnings.actual"),
                    _ => None,
                };
                if let Some(value) = default_selector {
                    selector.push('/');
                    selector.push_str(value);
                    operands.push(HirExpr {
                        kind: HirExprKind::ConstString(value.into()),
                        ty: Type::String,
                        qualifier: Qualifier::Const,
                        span,
                    });
                }
                continue;
            };
            let mut hir = self.analyze_expr_expecting(
                arg,
                match kind {
                    RequestParamKind::String
                    | RequestParamKind::Selector
                    | RequestParamKind::Currency => Some(&Type::String),
                    RequestParamKind::Gaps => Some(&Type::BarmergeGaps),
                    RequestParamKind::Lookahead => Some(&Type::BarmergeLookahead),
                    RequestParamKind::Bool => Some(&Type::Bool),
                    RequestParamKind::Int => Some(&Type::Int),
                    RequestParamKind::Numeric => Some(&Type::Float),
                },
            );
            if hir.ty.is_error() {
                ok = false;
                continue;
            }
            // The app decides what its series holds, so a merge setting is
            // checked and then dropped.
            if let Some(expected) = kind.merge_mode() {
                ok &= self.check_merge_mode(&callee, param, &expected, &hir, arg.span());
                continue;
            }
            if matches!(
                kind,
                RequestParamKind::Selector | RequestParamKind::Currency
            ) && self.refuse_option_as_string(&callee, param, &hir, arg.span())
            {
                ok = false;
                continue;
            }

            if matches!(kind, RequestParamKind::Selector) {
                if let HirExprKind::ConstString(value) = &hir.kind {
                    // Once joined, the key cannot distinguish slashes within
                    // an argument from the separators between arguments.
                    if pinewasm_hir::exceeds_string_limit(value.as_str()) {
                        oversized_argument.get_or_insert_with(|| hir.clone());
                    } else {
                        selector.push('/');
                        selector.push_str(value.as_str());
                    }
                } else if let Some(value) = self
                    .constant_request_text(&hir)
                    .filter(|_| !self.identifier_changes(&hir))
                {
                    // The program holds a copy of the text of the constant.
                    if !self.copy_request_text(value.as_str().len(), span) {
                        return self.error_expr(span);
                    }
                    selector.push('/');
                    selector.push_str(value.as_str());
                } else if idx == 0
                    && matches!(
                        func,
                        RequestFunc::Dividends
                            | RequestFunc::Splits
                            | RequestFunc::Earnings
                            | RequestFunc::Financial
                    )
                    && self.current_feed_symbol_for_expr(&hir).is_some()
                    && !(self.dynamic_requests_enabled() && self.identifier_changes(&hir))
                {
                    self.defer_temporal_fixedness_at(&hir, &callee, param, arg.span());
                    of_chart = true;
                    let series = self.current_feed_symbol_for_expr(&hir).unwrap();
                    selector.push_str(match series {
                        BuiltinSeries::SyminfoTicker => "_chart_ticker",
                        BuiltinSeries::SyminfoTickerid => "_chart_tickerid",
                        _ => unreachable!("chart symbol provenance has only two builtins"),
                    });
                } else if self.identifier_in_the_run(
                    &callee,
                    param,
                    &hir,
                    "pass the text that names the data",
                    arg.span(),
                ) {
                    in_the_run = true;
                } else {
                    ok = false;
                }
                self.keep_ahead_of(&mut hir, bound[idx + 1..].iter().flatten().copied());
                operands.push(hir);
                continue;
            }
            // The last argument, so nothing runs after it.
            if matches!(kind, RequestParamKind::Currency) {
                match self.analyze_request_currency(&callee, &hir, of_chart, arg.span()) {
                    Some(RequestCurrency::Unnamed) => {}
                    Some(named) => {
                        currency = named;
                        if operands.len() == func.identifiers().len() {
                            operands.push(ignores_nothing());
                        }
                        operands.push(hir);
                    }
                    None => ok = false,
                }
                continue;
            }

            let valid = match kind {
                RequestParamKind::Selector
                | RequestParamKind::Currency
                | RequestParamKind::Gaps
                | RequestParamKind::Lookahead => {
                    unreachable!("names of the data and merge settings handled above")
                }
                RequestParamKind::String => hir.ty == Type::String,
                RequestParamKind::Bool => hir.ty == Type::Bool,
                RequestParamKind::Int => hir.ty == Type::Int,
                RequestParamKind::Numeric => matches!(hir.ty, Type::Int | Type::Float),
            };
            if !valid {
                let expected = match kind {
                    RequestParamKind::Selector
                    | RequestParamKind::Currency
                    | RequestParamKind::Gaps
                    | RequestParamKind::Lookahead
                    | RequestParamKind::String => "string",
                    RequestParamKind::Bool => "bool",
                    RequestParamKind::Int => "int",
                    RequestParamKind::Numeric => "int or float series",
                };
                self.error(
                    codes::E0205,
                    format!(
                        "`request.{member}` argument `{param}` must be {expected}, found {}",
                        hir.ty.describe()
                    ),
                    arg.span(),
                    format!("expected {expected}"),
                );
                ok = false;
            } else if *param == "ignore_invalid_symbol"
                && !self.check_argument_qualifier(
                    &callee,
                    param,
                    Qualifier::Input,
                    &hir,
                    arg.span(),
                )
            {
                ok = false;
            } else if func == RequestFunc::Quandl && matches!(kind, RequestParamKind::Bool) {
                ignore_quandl = Some(hir);
            } else if func == RequestFunc::Quandl
                && !matches!(
                    hir.kind,
                    HirExprKind::ConstString(_) | HirExprKind::ConstInt(_)
                )
            {
                // An argument can have effects even when no feed exists.
                self.pending_stmts.push(HirStmt::Eval {
                    span: hir.span,
                    expr: hir,
                });
            } else if matches!(kind, RequestParamKind::Bool)
                && (in_the_run
                    || func.takes_currency() && bound[idx + 1..].iter().any(Option::is_some))
            {
                // The one bool: whether a request without data gives `na`. A currency
                // after it can still make it an operand.
                self.keep_ahead_of(&mut hir, bound[idx + 1..].iter().flatten().copied());
                operands.push(hir);
            }
        }

        if !ok {
            return self.error_expr(span);
        }
        let code = match &currency {
            RequestCurrency::Code(code) => Some(Some(&**code)),
            RequestCurrency::Charts => Some(None),
            RequestCurrency::Unnamed | RequestCurrency::InTheRun => None,
        };
        // Whether the currency is the chart's own depends on the symbol. With a slash in
        // an identifier the selector does not tell where a symbol in it ends.
        let finds_symbol = of_chart || selector.matches('/').count() == func.identifiers().len();
        if let Some(code) = code.filter(|_| !in_the_run && finds_symbol) {
            let plain = &selector;
            selector = CurrencySelector { code, plain }.text();
        } else if in_the_run || !matches!(currency, RequestCurrency::Unnamed) {
            if operands.len() == func.identifiers().len() {
                operands.push(ignores_nothing());
            }
            let currency = match currency {
                RequestCurrency::Unnamed => CurrencyOperand::Absent,
                _ if in_the_run => CurrencyOperand::Given,
                _ => CurrencyOperand::GivenForFixedIdentifiers,
            };
            let read = HirExprKind::ReadDynamicRequest {
                func,
                currency,
                args: operands,
            };
            return Self::requested_value(read, Type::Float, span);
        }
        if func == RequestFunc::Quandl {
            self.warning(
                codes::W0014,
                "`request.quandl` is deprecated",
                span,
                "the Quandl feed is unavailable. Use a current data source instead",
            );
        }
        if let Some(argument) = oversized_argument {
            // Use the normal string push at the call site. Skipped requests
            // stay skipped, and a fault always precedes any host lookup or
            // folding of identical currencies. The result is unreachable.
            let slot = self.allocate_synthetic_slot(Type::String, argument.span);
            self.temporal_binding(SymbolId(slot.0), &argument);
            return HirExpr {
                kind: HirExprKind::EvalSequence {
                    bindings: vec![(slot, argument)],
                    result: Box::new(HirExpr {
                        kind: HirExprKind::ConstNa,
                        ty: Type::Float,
                        qualifier: Qualifier::Series,
                        span,
                    }),
                },
                ty: Type::Float,
                qualifier: Qualifier::Series,
                span,
            };
        }
        if func == RequestFunc::Quandl {
            // Emit ordinary control flow at the call site. This preserves
            // lazy branches, including the right operand of 'and' and 'or'.
            let stop = HirStmt::RuntimeError {
                message: Self::const_string_expr(
                    "request.quandl is deprecated and the feed is unavailable",
                    span,
                ),
                span,
            };
            match ignore_quandl {
                None
                | Some(HirExpr {
                    kind: HirExprKind::ConstBool(false),
                    ..
                }) => self.pending_stmts.push(stop),
                Some(HirExpr {
                    kind: HirExprKind::ConstBool(true),
                    ..
                }) => {}
                Some(cond) => self.pending_stmts.push(HirStmt::If {
                    cond,
                    then_branch: Vec::new(),
                    else_branch: vec![stop],
                    span,
                }),
            }
            return HirExpr {
                kind: HirExprKind::ConstNa,
                ty: Type::Float,
                qualifier: Qualifier::Series,
                span,
            };
        }
        // Equal from and to currencies yield 1. Both currencies are constant
        // strings here, so the rate needs no host data.
        if func == RequestFunc::CurrencyRate {
            let mut parts = selector.split('/').skip(1);
            if let (Some(from), Some(to)) = (parts.next(), parts.next()) {
                if from == to {
                    return HirExpr {
                        kind: HirExprKind::ConstFloat(1.0),
                        ty: Type::Float,
                        qualifier: Qualifier::Series,
                        span,
                    };
                }
            }
        }
        self.record_request(span, request_limit::Site::external(func, &selector, span));
        HirExpr {
            kind: HirExprKind::ReadRequest { func, selector },
            ty: Type::Float,
            qualifier: Qualifier::Series,
            span,
        }
    }
}

/// What the `currency` argument of a request asks for.
enum RequestCurrency {
    /// Nothing: no argument, `currency.NONE`, or what the chart's symbol has anyway.
    Unnamed,
    Code(Box<str>),
    /// `syminfo.currency`, which the run knows.
    Charts,
    /// A string that is read each time the call runs.
    InTheRun,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The range of an int tree covers every choice of its inputs.
    #[test]
    fn the_range_of_an_int_covers_its_choices_and_stays_below_2_53() {
        let int = |value: f64| Box::new(HtfExpr::Const(value));
        let either = |one: f64, other: f64| {
            Box::new(HtfExpr::EnumSelect {
                input: 0,
                index: 0,
                when_equal: int(one),
                otherwise: Some(int(other)),
            })
        };
        let of = |op, lhs, rhs| {
            whole_range(&HtfExpr::Binary {
                op,
                int_result: true,
                lhs,
                rhs,
            })
        };
        for (op, range) in [
            (BinOp::Add, Some((-6.0, 8.0))),
            (BinOp::Sub, Some((-5.0, 9.0))),
            (BinOp::Mul, Some((-20.0, 15.0))),
            // The remainder is smaller than the larger of the right sides.
            (BinOp::Rem, Some((-2.0, 3.0))),
            (BinOp::Div, None),
        ] {
            assert_eq!(
                of(op, either(-2.0, 5.0), either(3.0, -4.0)),
                range,
                "{op:?}"
            );
        }
        let negated = HtfExpr::Neg(either(-2.0, 5.0));
        assert_eq!(whole_range(&negated), Some((-5.0, 2.0)));
        let most = INEXACT_INTS - 1.0;
        assert_eq!(of(BinOp::Add, int(most), int(0.0)), Some((most, most)));
        assert_eq!(of(BinOp::Add, int(most), int(1.0)), None);
        assert_eq!(of(BinOp::Sub, int(-most), int(1.0)), None);
        // A part that is too large, or has a fraction, counts whatever becomes of it.
        assert_eq!(of(BinOp::Rem, int(INEXACT_INTS), int(2.0)), None);
        assert_eq!(of(BinOp::Mul, int(3.5), int(2.0)), None);
        assert_eq!(whole_range(&HtfExpr::Source(BuiltinSeries::Close)), None);
    }

    /// A loop of a helper can copy a large value that no result reads, so its
    /// steps count apart from those of the trees.
    #[test]
    fn the_steps_of_a_loop_count_toward_the_limit_of_the_script() {
        // `x` has 1,023 nodes.
        let steps = |copies: usize| {
            let source = format!(
                "//@version=6\nindicator(\"t\")\nf() =>\n    x = close\n    for i = 1 to 9\n        x := x + x\n    y = close\n    for i = 1 to {copies}\n        y := x\n    close\nplot(request.security(syminfo.tickerid, \"D\", f()))\n"
            );
            let (steps, errors) = after_steps(0, &source);
            assert_eq!(errors, [""; 0]);
            steps
        };
        assert!(steps(20) >= steps(10) + 10 * 1_023);
    }

    /// The condition of an enum choice is worked out again for each read of the choice.
    #[test]
    fn every_part_of_an_enum_condition_is_a_step() {
        let steps = |parts: usize| {
            let source = format!(
                "//@version=6\nindicator(\"t\")\nenum E\n    A\n    B\ne = input.enum(E.A)\nf() =>\n    x = (false and {} == 0 ? e : e) == E.A ? close : open\n    x + x + x + x\nplot(request.security(syminfo.tickerid, \"D\", f()))\n",
                vec!["1"; parts].join(" + ")
            );
            let (steps, errors) = after_steps(0, &source);
            assert_eq!(errors, [""; 0]);
            steps
        };
        // Four reads, and each further number is two more parts.
        assert!(steps(60) >= steps(10) + 4 * 2 * 50);
    }

    /// Where a request can only read a price, or cannot be a program, the steps can be
    /// the reason why this one is refused.
    #[test]
    fn a_request_that_cannot_be_a_program_names_the_limit_of_steps() {
        let notes = |spent: usize, last: &str| {
            let source =
                format!("//@version=6\nindicator(\"t\")\nf(p) =>\n    q = p\n    q\n{last}\n");
            let found = diagnostics_after_steps(spent, &source).1.into_iter();
            found.map(|error| error.notes.concat()).collect::<Vec<_>>()
        };
        for last in [
            "plot(request.security(syminfo.tickerid, close > open ? \"1D\" : \"1W\", f(close)))",
            "n = 0\nfor i = 0 to request.security(syminfo.tickerid, \"D\", f(close))\n    n += 1\nplot(n)",
        ] {
            assert_eq!(notes(0, last), [""; 0], "{last}");
            let after = notes(MAX_REQUEST_STEPS_PER_SCRIPT + 1, last);
            assert_eq!(after.len(), 1, "{last}: {after:?}");
            assert!(after[0].contains(&program_after_steps()), "{after:?}");
        }
    }

    /// The steps of a script whose requests have taken `spent` already, and its errors.
    fn after_steps(spent: usize, source: &str) -> (usize, Vec<String>) {
        let (steps, found) = diagnostics_after_steps(spent, source);
        let errors = found.into_iter().map(|diagnostic| diagnostic.message);
        (steps, errors.collect())
    }

    fn diagnostics_after_steps(spent: usize, source: &str) -> (usize, Vec<Diagnostic>) {
        let parsed = pinewasm_parse::parse(source);
        let mut analyzer = Analyzer::new(
            BuiltinRegistry::standard_ref(),
            ImportedLibraries::default(),
        );
        analyzer.request_expansion.spend(spent);
        analyzer.analyze_program(&parsed.program);
        let found = analyzer.diagnostics.finish();
        (analyzer.request_expansion.script_steps.get(), found)
    }

    /// One error is enough for all requests for another symbol after the limit of the
    /// script, whatever they request. A plain price needs no steps. A symbol that the
    /// run works out can be another one.
    #[test]
    fn requests_for_another_symbol_after_the_limit_are_refused_once() {
        let errors = |symbol: &str, expression: &str| {
            let request = format!("plot(request.security({symbol}, \"D\", {expression}))\n");
            let source = format!(
                "//@version=6\nindicator(\"t\")\nf() =>\n    x = close\n    x + 1\n{request}{request}"
            );
            after_steps(MAX_REQUEST_STEPS_PER_SCRIPT + 1, &source).1
        };
        for symbol in ["\"NASDAQ:AAPL\"", "input.symbol(\"NASDAQ:AAPL\")"] {
            assert_eq!(errors(symbol, "close"), [""; 0]);
            for expression in ["close + 1", "f()"] {
                let found = errors(symbol, expression);
                assert_eq!(found.len(), 1, "{symbol}, {expression}: {found:?}");
                assert!(
                    found[0].contains("take too much work together"),
                    "{found:?}"
                );
            }
        }
    }

    /// The errors of a script that analyzed `refused` expressions for requests that a
    /// loop refused already, and how many it analyzed itself.
    fn after_refusals(refused: usize, body: &str) -> (Vec<String>, usize) {
        let source = format!("//@version=6\nindicator(\"t\")\n{body}\n");
        let parsed = pinewasm_parse::parse(&source);
        let mut analyzer = Analyzer::new(
            BuiltinRegistry::standard_ref(),
            ImportedLibraries::default(),
        );
        analyzer.refused_expressions = refused;
        analyzer.analyze_program(&parsed.program);
        let found = analyzer.diagnostics.finish().into_iter();
        let errors = found.filter(Diagnostic::is_error);
        let errors = errors.map(|diagnostic| diagnostic.message).collect();
        (errors, analyzer.analyzed_expressions)
    }

    /// A refused request gives back what it used of the limit for inlined functions, so
    /// many of them could each use all of it.
    #[test]
    fn requests_that_a_loop_refuses_have_a_limit_of_work() {
        let sum = |term: &str, terms: usize| vec![term; terms].join(" + ");
        let functions = format!(
            "p(x) => x\nq(x) => {}\nu(x) => {}\nv(x) => {}\n",
            sum("p(x)", 30),
            sum("q(x)", 30),
            sum("u(x)", 10)
        );
        let request = "    request.security(\"\", \"D\", v(i))\n";
        let body = format!(
            "{functions}for i = 0 to 1\n{}plot(close)",
            request.repeat(30)
        );
        let (errors, analyzed) = after_refusals(0, &body);
        assert_eq!(errors.len(), 30);
        assert!(errors[0].contains("it uses `i`, which changes in the loop"));
        assert!(errors[29].contains("was not checked"), "{}", errors[29]);
        // Without the limit it is 1.7 million.
        assert!(analyzed < 2 * MAX_REFUSED_EXPRESSIONS, "{analyzed}");
    }

    #[test]
    fn only_requests_in_a_loop_count_toward_the_limit_of_refused_ones() {
        let after = |body: &str| after_refusals(MAX_REFUSED_EXPRESSIONS + 1, body).0;
        assert_eq!(
            after("f(x) => x + 1\nplot(request.security(\"\", \"D\", f(close)))"),
            [""; 0]
        );
        let looped = after(
            "s = 0.0\nfor i = 0 to 1\n    s += request.security(\"\", \"D\", close)\nplot(s)",
        );
        assert_eq!(looped.len(), 1, "{looped:?}");
        assert!(looped[0].contains("was not checked"), "{looped:?}");
    }
}
