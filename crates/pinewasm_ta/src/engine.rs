//! The advance rules: one bar of one call site.
//!
//! This module implements the interpreter's advance rules, with
//! `Option<f64>` replaced by `f64` + `NAN`, `Vec`/`VecDeque` windows replaced
//! by [`crate::arena`] rings, and market-data reads routed through [`Lanes`].
//! Nothing else moved: the arithmetic, the accumulation order, and the
//! warm-up/na rules are the same expressions in the same sequence, because
//! the compiled artifact and the interpreter have to agree in every bit.
//!
//! Warm-up/na rules (see `docs/language-support.md`):
//! - extrema and pivots keep present observations and measure warm-up and
//!   offsets in chart bars;
//! - sums, weighted averages, medians, modes, ranges, comparisons, money flows, Bollinger
//!   bands, deviations, variances and correlations use the last length present
//!   observations, retaining the completed window on a missing source;
//! - `ta.cmo` takes the change from the preceding bar and keeps its gains and its losses in
//!   separate windows. A missing change adds a zero gain and no loss;
//! - `ta.stoch` and `ta.wpr` count present highs and present lows separately. A missing
//!   source of `ta.stoch` holds its last result. A missing close of `ta.wpr` gives na on
//!   its own bar only;
//! - most other windows require a full window without holes.
//!   `ta.mom`/`ta.roc` only need the two endpoint values;
//! - recursive functions seed with the mean of the first `length` non-na
//!   inputs, then recurse; an na input yields na that bar but does **not**
//!   reset the state.

use crate::arena::{select_pair_total, select_total, sort_total, tie_block, Ring};
#[cfg(feature = "aeneas")]
use crate::arena::{sort_total_generic, tie_block_generic, PairRing};
#[cfg(feature = "aeneas")]
use crate::state::Sar;
use crate::state::{ema_alpha, f64_op, length_of, rma_alpha, smooth_advance, Smoother, State};
#[cfg(feature = "aeneas")]
use crate::state::{ema_alpha_generic, generic_op, FloatOps};
use crate::{Decl, TaFunc};

/// Market data the engine reads directly (the functions with no source
/// operand: `ta.tr`, `ta.obv`, `ta.sar`, ...).
///
/// The interpreter implements this over `MarketData`; an emitted artifact
/// implements it over its own builtin lanes. Out-of-range bars read as na,
/// which is also how a data hole reads, so neither side needs bounds logic.
pub trait Lanes {
    fn open(&self, bar: u32) -> f64;
    fn high(&self, bar: u32) -> f64;
    fn low(&self, bar: u32) -> f64;
    fn close(&self, bar: u32) -> f64;
    fn volume(&self, bar: u32) -> f64;
    /// Bar open time in epoch milliseconds (`MarketData::time_at`).
    fn time_ms(&self, bar: u32) -> i64;
}

/// One `CALL_TA` result: the pushed value plus the extra elements a
/// tuple-returning function produces. na is `NAN` throughout; int and bool
/// results ride the same lane (`0.0`/`1.0` for bools, exact integers for
/// `ta.barssince` and the `*bars` family), which is what the compiled ABI
/// has always done.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Out {
    pub value: f64,
    pub extra: [f64; 2],
}

impl Out {
    fn scalar(value: f64) -> Out {
        Out {
            value,
            extra: [f64::NAN; 2],
        }
    }
}

/// `Value::from_f64`'s rule: anything non-finite is na.
#[inline]
fn norm(v: f64) -> f64 {
    if v.is_finite() {
        v
    } else {
        f64::NAN
    }
}

/// A finite market-data read (`None` for NaN/±Inf holes) as na-or-value.
#[inline]
fn finite(v: f64) -> f64 {
    norm(v)
}

#[inline]
fn present(v: f64) -> bool {
    !v.is_nan()
}

#[inline]
fn bool_out(b: bool) -> f64 {
    if b {
        1.0
    } else {
        0.0
    }
}

/// `true_range`'s body over an operation dictionary: `f64_op`
/// for the shipped function, `generic_op` for the extracted twin. The market
/// reads are macro arguments: the shipped function reads `high`/`low` at `bar`
/// and, only when `bar != 0`, `close` at `bar - 1`; the twin takes the four
/// raw reads as values (`first` is `bar == 0`).
macro_rules! true_range_fn {
    (
        $op:ident, $f:ty, $(#[$m:meta])* $vis:vis fn $name:ident
        [$($g:tt)*] ($($p:ident: $t:ty),*)
        { high: $high:expr, low: $low:expr, first: $first:expr, prev_close: $pc:expr }
    ) => {
        $(#[$m])*
        $vis fn $name<$($g)*>($($p: $t,)* handle_na: bool) -> $f {
            let high = $op!(finite $high);
            let low = $op!(finite $low);
            if $op!(is_nan high) || $op!(is_nan low) {
                return $op!(nan);
            }
            let hl = $op!(sub high, low);
            let prev_close = if $first {
                $op!(nan)
            } else {
                $op!(finite $pc)
            };
            if $op!(present prev_close) {
                $op!(max
                    $op!(max hl, $op!(abs $op!(sub high, prev_close))),
                    $op!(abs $op!(sub low, prev_close)))
            } else if handle_na {
                hl
            } else {
                $op!(nan)
            }
        }
    };
}

true_range_fn!(
    f64_op,
    f64,
    /// True range at `bar`: `max(high - low, |high - close[1]|, |low - close[1]|)`.
    /// With no previous close (`bar` 0 or a non-finite hole), `handle_na` selects
    /// `high - low` or na. na when high/low are data holes.
    fn true_range[L: Lanes](lanes: &L, bar: u32)
    { high: lanes.high(bar), low: lanes.low(bar), first: bar == 0, prev_close: lanes.close(bar - 1) }
);

#[cfg(feature = "aeneas")]
true_range_fn!(
    generic_op,
    F,
    /// `true_range_fn!` over `generic_op`: the true range from the raw reads
    /// `high(bar)`, `low(bar)`, `close(bar - 1)` (ignored when `first`).
    pub(crate) fn true_range_generic[F: FloatOps](h: F, l: F, first: bool, pc: F)
    { high: h, low: l, first: first, prev_close: pc }
);

/// The engine's `State::Smooth` arm (`ta.ema`/`ta.rma`/`ta.atr`) after
/// `length`: the input and alpha by function (atr smooths the true range,
/// `handle_na = true` form, with the rma alpha; no source operand), then
/// `smooth_advance!`. `$src` is the source operand and `$tr` the true range,
/// each evaluated only in its arm.
macro_rules! smooth_arm {
    ($op:ident, $s:expr, $step:ident, $func:expr, $length:expr, $src:expr, $tr:expr) => {{
        let (x, alpha) = match $func {
            // atr smooths the true range (handle_na = true form) with
            // the rma alpha; no source operand.
            TaFunc::Atr => ($tr, rma_alpha!($op, $length)),
            TaFunc::Rma => ($src, rma_alpha!($op, $length)),
            _ => ($src, ema_alpha!($op, $length)),
        };
        // `if present(x) { norm(s.step(x, length, alpha)) } else { NAN }`;
        // the generic twin is `Smoother::advance_generic`.
        smooth_advance!($op, $s, $step, x, $length, alpha)
    }};
}

/// The engine's `State::Rsi` arm after `length`: the rma alpha, then a
/// present input replaces `prev`; with a present previous value the change is
/// split into a gain `max(change, 0)` and a loss `max(-change, 0)`, each
/// smoothed, and the output is `norm(100 * gain / (gain + loss))` once both
/// are seeded. An na input yields na and leaves the state untouched.
macro_rules! rsi_arm {
    ($op:ident, $prev:expr, $up:expr, $down:expr, $step:ident, $x:expr, $length:expr) => {{
        let alpha = $op!(div $op!(one), $op!(from_u32 $length));
        let x = $x;
        if $op!(present x) {
            let p = core::mem::replace($prev, x);
            if $op!(present p) {
                let change = $op!(sub x, p);
                let gain = $up.$step($op!(max_raw change, $op!(zero)), $length, alpha);
                let loss = $down.$step($op!(max_raw $op!(neg change), $op!(zero)), $length, alpha);
                if $op!(present gain) && $op!(present loss) {
                    // 100 * up / (up + down); flat windows (0/0)
                    // normalize to na.
                    $op!(norm $op!(div $op!(mul $op!(hundred), gain), $op!(add gain, loss)))
                } else {
                    $op!(nan)
                }
            } else {
                $op!(nan)
            }
        } else {
            $op!(nan)
        }
    }};
}

/// `smooth_arm!` over `generic_op`: the extracted `State::Smooth` arm. `src`
/// is `arg(0)`; `high`, `low`, `first`, `prev_close` are the true range's raw
/// reads (used only for `ta.atr`). The tag parameter is not named `func`
/// (it would shadow the extracted module `func`; see `cells_for`).
#[cfg(feature = "aeneas")]
#[allow(clippy::too_many_arguments)]
pub(crate) fn smooth_arm_generic<F: FloatOps>(
    s: &mut Smoother<F>,
    ta_func: TaFunc,
    length: u32,
    src: F,
    high: F,
    low: F,
    first: bool,
    prev_close: F,
) -> F {
    smooth_arm!(
        generic_op,
        s,
        step_generic,
        ta_func,
        length,
        src,
        true_range_generic(high, low, first, prev_close, true)
    )
}

/// `rsi_arm!` over `generic_op`: the extracted `State::Rsi` arm.
#[cfg(feature = "aeneas")]
pub(crate) fn rsi_arm_generic<F: FloatOps>(
    prev: &mut F,
    up: &mut Smoother<F>,
    down: &mut Smoother<F>,
    x: F,
    length: u32,
) -> F {
    rsi_arm!(generic_op, prev, up, down, step_generic, x, length)
}

/// A tuple-returning arm's result in the shipped engine: return it from
/// `advance_state` as an [`Out`] (the output hook of the
/// tuple-arm macros; the generic twins use `out_tuple!`).
macro_rules! out_return {
    ($value:expr, $a:expr, $b:expr) => {
        return Some(Out {
            value: $value,
            extra: [$a, $b],
        })
    };
    // `$value` with both extra outputs na.
    ($value:expr; na) => {
        return Some(Out {
            value: $value,
            extra: [f64::NAN; 2],
        })
    };
}

/// The generic twins' output hook: the three values as a tuple.
#[cfg(feature = "aeneas")]
macro_rules! out_tuple {
    ($value:expr, $a:expr, $b:expr) => {
        ($value, $a, $b)
    };
    ($value:expr; na) => {
        ($value, F::nan(), F::nan())
    };
}

/// The generic twins' output hook for arms with an early output: return the
/// three values as a tuple (`out_return!`'s twin).
#[cfg(feature = "aeneas")]
macro_rules! out_return_tuple {
    ($value:expr, $a:expr, $b:expr) => {
        return ($value, $a, $b)
    };
    ($value:expr; na) => {
        return ($value, F::nan(), F::nan())
    };
}

/// `step_if`'s body over an operation dictionary: advance a smoother only
/// for a present input (an na input leaves the recursion untouched and
/// yields na). `$step` is the smoother method the dictionary pairs with.
macro_rules! step_if_fn {
    (
        $op:ident, $f:ty, $step:ident, $(#[$m:meta])* $vis:vis fn $name:ident
        [$($g:tt)*] ($sm:ty)
    ) => {
        $(#[$m])*
        $vis fn $name<$($g)*>(s: &mut $sm, x: $f, length: u32, alpha: $f) -> $f {
            if $op!(present x) {
                s.$step(x, length, alpha)
            } else {
                $op!(nan)
            }
        }
    };
}

/// `bar_span`'s body over an operation dictionary. The shipped function reads
/// the true range and `high`/`low` at `bar` (each only in its branch); the
/// twin takes the raw reads as values.
macro_rules! bar_span_fn {
    (
        $op:ident, $f:ty, $(#[$m:meta])* $vis:vis fn $name:ident
        [$($g:tt)*] ($($p:ident: $t:ty),*)
        { tr: $tr:expr, high: $high:expr, low: $low:expr }
    ) => {
        $(#[$m])*
        $vis fn $name<$($g)*>($($p: $t,)* use_true_range: bool) -> $f {
            if use_true_range {
                $tr
            } else {
                let h = $op!(finite $high);
                let l = $op!(finite $low);
                if $op!(present h) && $op!(present l) {
                    $op!(sub h, l)
                } else {
                    $op!(nan)
                }
            }
        }
    };
}

/// The `ta.tr` arm (`State::Stateless`, the default case) after `handle_na`:
/// the normalized true range.
macro_rules! tr_arm {
    ($op:ident, $tr:expr) => {
        $op!(norm $tr)
    };
}

/// The `State::Fixnan` arm: remember a present input; output the last
/// present input (normalized), na until one exists.
macro_rules! fixnan_arm {
    ($op:ident, $last:expr, $x:expr) => {{
        let x = $x;
        if $op!(present x) {
            *$last = x;
        }
        $op!(norm *$last)
    }};
}

/// The `State::Cum` arm: a present input is added to the running total and
/// the (normalized) total is the output; an na input yields na and leaves
/// the total untouched.
macro_rules! cum_arm {
    ($op:ident, $total:expr, $x:expr) => {{
        let x = $x;
        if $op!(present x) {
            $op!(add_assign *$total, x);
            $op!(norm *$total)
        } else {
            // na input: na output, running total untouched.
            $op!(nan)
        }
    }};
}

/// The `State::Extremum` arm (`ta.max`/`ta.min`): an na input is ignored;
/// the first present input starts the running extremum. `$value` is the
/// state place, `$recv` its current value (`*value`).
macro_rules! extremum_arm {
    ($op:ident, $value:expr, $recv:expr, $x:expr, $is_max:expr) => {{
        let x = $x;
        if $op!(present x) {
            *$value = if !$op!(present *$value) {
                x
            } else if $is_max {
                $op!(max $recv, x)
            } else {
                $op!(min $recv, x)
            };
        }
        $op!(norm *$value)
    }};
}

/// The `State::Cross` arm (`ta.crossover`/`ta.crossunder`/`ta.cross`): a
/// cross needs a previous bar and all four values present; the operands
/// always become the previous values.
macro_rules! cross_arm {
    ($op:ident, $func:expr, $prev_a:expr, $prev_b:expr, $seen:expr, $a:expr, $b:expr) => {{
        let a = $a;
        let b = $b;
        let crossed = if *$seen
            && $op!(present a)
            && $op!(present b)
            && $op!(present *$prev_a)
            && $op!(present *$prev_b)
        {
            let (pa, pb) = (*$prev_a, *$prev_b);
            match $func {
                TaFunc::Crossover => $op!(gt a, b) && $op!(le pa, pb),
                TaFunc::Crossunder => $op!(lt a, b) && $op!(ge pa, pb),
                _ => ($op!(gt a, b) && $op!(le pa, pb)) || ($op!(lt a, b) && $op!(ge pa, pb)),
            }
        } else {
            // First bar, or any na among the four values: no cross.
            false
        };
        *$prev_a = a;
        *$prev_b = b;
        *$seen = true;
        $op!(bool_out crossed)
    }};
}

/// The `State::Macd` arm after the three lengths: `macdLine = ema(source,
/// fast) − ema(source, slow)`; the signal is an ema of the macd line, so it
/// only advances once the macd line exists. `$alpha` is the ema alpha
/// function, `$out` the output hook.
macro_rules! macd_arm {
    (
        $op:ident, $out:ident, $step:ident, $alpha:path,
        $fast:expr, $slow:expr, $signal:expr, $fast_len:expr, $slow_len:expr, $sig_len:expr,
        $x:expr
    ) => {{
        let fast_len = $fast_len;
        let slow_len = $slow_len;
        let sig_len = $sig_len;
        let x = $x;
        let macd = if $op!(present x) {
            let f = $fast.$step(x, fast_len, $alpha(fast_len));
            let s = $slow.$step(x, slow_len, $alpha(slow_len));
            if $op!(present f) && $op!(present s) {
                $op!(sub f, s)
            } else {
                $op!(nan)
            }
        } else {
            $op!(nan)
        };
        let sig = if $op!(present macd) {
            $signal.$step(macd, sig_len, $alpha(sig_len))
        } else {
            $op!(nan)
        };
        let hist = if $op!(present macd) && $op!(present sig) {
            $op!(sub macd, sig)
        } else {
            $op!(nan)
        };
        $out!($op!(norm macd), $op!(norm sig), $op!(norm hist))
    }};
}

/// The `State::Keltner` arm of `ta.kc`: the ema of the source (`middle`) and
/// of the bar range, each advanced only on a present input; the bands are
/// `middle ± range * mult`. `$use_tr` names the flag the `$span` operand
/// reads.
macro_rules! kc_arm {
    (
        $op:ident, $out:ident, $step_if:ident, $alpha:path, $basis:expr, $range_ema:expr,
        $length:expr, $mult:expr, $use_tr:ident = $use_tr_e:expr, $span:expr, $src:expr
    ) => {{
        let length = $length;
        let mult = $mult;
        let $use_tr = $use_tr_e;
        let alpha = $alpha(length);
        let span = $span;
        let middle = $step_if($basis, $src, length, alpha);
        let range = $step_if($range_ema, span, length, alpha);
        let (upper, lower) = if $op!(present middle) && $op!(present range) {
            (
                $op!(add middle, $op!(mul range, mult)),
                $op!(sub middle, $op!(mul range, mult)),
            )
        } else {
            ($op!(nan), $op!(nan))
        };
        $out!($op!(norm middle), $op!(norm upper), $op!(norm lower))
    }};
}

/// The `State::Keltner` arm of `ta.kcw`: as `kc_arm!` (the alpha inline),
/// then the band width as a ratio of the basis, `(upper − lower) / basis =
/// 2·mult·range / basis` (not multiplied by 100). `kcw_ratio` expands it
/// with `f64_op` and `kcw_arm_generic` with `generic_op`.
macro_rules! kcw_arm {
    (
        $op:ident, $step_if:ident, $basis:expr, $range_ema:expr,
        $length:expr, $mult:expr, $use_tr:ident = $use_tr_e:expr, $span:expr, $src:expr
    ) => {{
        let length = $length;
        let mult = $mult;
        let $use_tr = $use_tr_e;
        let alpha = ema_alpha!($op, length);
        let span = $span;
        let basis_out = $step_if($basis, $src, length, alpha);
        let range_out = $step_if($range_ema, span, length, alpha);
        if $op!(present basis_out) && $op!(present range_out) {
            // ((basis + r*mult) - (basis - r*mult)) / basis — the width as
            // a ratio of the basis.
            $op!(norm $op!(div $op!(mul $op!(mul $op!(two), mult), range_out), basis_out))
        } else {
            $op!(nan)
        }
    }};
}

/// The shipped `ta.kcw` arm: `kcw_arm!` over `f64_op`. Keltner channel
/// width is a ratio, `(upper - lower) / basis`.
fn kcw_ratio(
    basis: &mut Smoother,
    range_ema: &mut Smoother,
    length: u32,
    mult: f64,
    src: f64,
    span: f64,
) -> f64 {
    kcw_arm!(
        f64_op,
        step_if,
        basis,
        range_ema,
        length,
        mult,
        _use_tr = (),
        span,
        src
    )
}

/// `tr_arm!` over `generic_op`: the extracted `ta.tr` arm.
#[cfg(feature = "aeneas")]
pub(crate) fn tr_arm_generic<F: FloatOps>(h: F, l: F, first: bool, pc: F, handle_na: bool) -> F {
    tr_arm!(generic_op, true_range_generic(h, l, first, pc, handle_na))
}

/// `fixnan_arm!` over `generic_op`.
#[cfg(feature = "aeneas")]
pub(crate) fn fixnan_arm_generic<F: FloatOps>(last: &mut F, x: F) -> F {
    fixnan_arm!(generic_op, last, x)
}

/// `cum_arm!` over `generic_op`.
#[cfg(feature = "aeneas")]
pub(crate) fn cum_arm_generic<F: FloatOps>(total: &mut F, x: F) -> F {
    cum_arm!(generic_op, total, x)
}

/// `extremum_arm!` over `generic_op` (`is_max` is `func == TaFunc::Max`).
#[cfg(feature = "aeneas")]
pub(crate) fn extremum_arm_generic<F: FloatOps>(value: &mut F, x: F, is_max: bool) -> F {
    extremum_arm!(generic_op, value, *value, x, is_max)
}

/// `cross_arm!` over `generic_op`.
#[cfg(feature = "aeneas")]
pub(crate) fn cross_arm_generic<F: FloatOps>(
    ta_func: TaFunc,
    prev_a: &mut F,
    prev_b: &mut F,
    seen: &mut bool,
    a: F,
    b: F,
) -> F {
    cross_arm!(generic_op, ta_func, prev_a, prev_b, seen, a, b)
}

/// `macd_arm!` over `generic_op`: `(macd, signal, hist)`.
#[cfg(feature = "aeneas")]
#[allow(clippy::too_many_arguments)]
pub(crate) fn macd_arm_generic<F: FloatOps>(
    fast: &mut Smoother<F>,
    slow: &mut Smoother<F>,
    signal: &mut Smoother<F>,
    fast_len: u32,
    slow_len: u32,
    sig_len: u32,
    x: F,
) -> (F, F, F) {
    macd_arm!(
        generic_op,
        out_tuple,
        step_generic,
        ema_alpha_generic::<F>,
        fast,
        slow,
        signal,
        fast_len,
        slow_len,
        sig_len,
        x
    )
}

/// `kc_arm!` over `generic_op`: `(middle, upper, lower)`. `high`, `low`,
/// `first`, `prev_close` are the bar range's raw reads.
#[cfg(feature = "aeneas")]
#[allow(clippy::too_many_arguments)]
pub(crate) fn kc_arm_generic<F: FloatOps>(
    basis: &mut Smoother<F>,
    range_ema: &mut Smoother<F>,
    length: u32,
    mult: F,
    use_true_range: bool,
    src: F,
    high: F,
    low: F,
    first: bool,
    prev_close: F,
) -> (F, F, F) {
    kc_arm!(
        generic_op,
        out_tuple,
        step_if_generic,
        ema_alpha_generic::<F>,
        basis,
        range_ema,
        length,
        mult,
        use_tr = use_true_range,
        bar_span_generic(high, low, first, prev_close, use_tr),
        src
    )
}

/// `kcw_arm!` over `generic_op`.
#[cfg(feature = "aeneas")]
#[allow(clippy::too_many_arguments)]
pub(crate) fn kcw_arm_generic<F: FloatOps>(
    basis: &mut Smoother<F>,
    range_ema: &mut Smoother<F>,
    length: u32,
    mult: F,
    use_true_range: bool,
    src: F,
    high: F,
    low: F,
    first: bool,
    prev_close: F,
) -> F {
    kcw_arm!(
        generic_op,
        step_if_generic,
        basis,
        range_ema,
        length,
        mult,
        use_tr = use_true_range,
        bar_span_generic(high, low, first, prev_close, use_tr),
        src
    )
}

/// The `State::TimeframeChange` arm (`timeframe.change(timeframe)`) before
/// its output: the bar's time is bucketed by the timeframe length, `$changed`
/// is bound to whether the bucket differs from the previous bar's
/// (`i64::MIN` = none, so the first bar is a change), and the bucket is
/// stored. `$prev_bucket` is the state place, `$tf_param` the baked const
/// param (`Option<i64>`, timeframe seconds), `$time_ms` the raw
/// `time_ms(bar)` read; the caller emits `$op!(bool_out $changed)`.
///
/// It is a statement macro (invoked with `;`) rather than an expression
/// block so the shipped arm expands to exactly the scalar block: an
/// expression macro would be wrapped by rustfmt in a second, nested block.
macro_rules! timeframe_change_step {
    ($prev_bucket:expr, $tf_param:expr, $time_ms:expr, $changed:ident) => {
        // The baked const param is the timeframe length in seconds (>= 1);
        // clamp defensively so the divisor is never zero.
        let tf_secs = $tf_param.unwrap_or(1).max(1);
        let tf_ms = tf_secs.saturating_mul(1000);
        let bucket = $time_ms.div_euclid(tf_ms);
        let $changed = *$prev_bucket != bucket;
        // No `;`: the invocation's own `;` ends this statement, so the
        // expansion has no empty statement.
        *$prev_bucket = bucket
    };
}

/// The `State::BarsSince` arm after the condition: a true condition restarts
/// the count, otherwise a started count advances (saturating); na until the
/// condition has been true once (`i64::MIN` = never).
macro_rules! barssince_arm {
    ($op:ident, $since:expr, $cond:expr) => {{
        if $cond {
            *$since = 0;
        } else if *$since != i64::MIN {
            *$since = $since.saturating_add(1);
        }
        if *$since == i64::MIN {
            $op!(nan)
        } else {
            $op!(from_i64 * $since)
        }
    }};
}

/// The `State::Obv` arm: `cum(sign(change(close)) * volume)`; an na term is
/// na this bar without touching the total; the close always becomes the
/// previous close. `$close`/`$volume` are the raw lane reads.
macro_rules! obv_arm {
    ($op:ident, $total:expr, $prev_close:expr, $close:expr, $volume:expr) => {{
        let close = $op!(finite $close);
        let volume = $op!(finite $volume);
        // cum(sign(change(close)) * volume): an na term is na this bar
        // without touching the total (the ta.cum rule).
        let value = if $op!(present close) && $op!(present *$prev_close) && $op!(present volume) {
            let sign = if $op!(gt close, *$prev_close) {
                $op!(one)
            } else if $op!(lt close, *$prev_close) {
                $op!(neg_one)
            } else {
                $op!(zero)
            };
            $op!(add_assign *$total, $op!(mul sign, volume));
            $op!(norm *$total)
        } else {
            $op!(nan)
        };
        *$prev_close = close;
        value
    }};
}

/// The `State::AccDist` arm: cum of `clv * volume` (a flat bar contributes
/// `0`); a data hole is na and leaves the total.
macro_rules! accdist_arm {
    ($op:ident, $total:expr, $high:expr, $low:expr, $close:expr, $volume:expr) => {{
        let h = $op!(finite $high);
        let l = $op!(finite $low);
        let c = $op!(finite $close);
        let v = $op!(finite $volume);
        if $op!(present h) && $op!(present l) && $op!(present c) && $op!(present v) {
            // cum of clv * volume; a flat bar contributes 0.
            let term = if $op!(feq h, l) {
                $op!(zero)
            } else {
                $op!(mul $op!(div $op!(sub $op!(sub $op!(mul $op!(two), c), l), h), $op!(sub h, l)), v)
            };
            $op!(add_assign *$total, term);
            $op!(norm *$total)
        } else {
            // Data hole: na this bar, total untouched.
            $op!(nan)
        }
    }};
}

/// The `State::Pvt` arm: cum of `change(close) / close[1] * volume`; a
/// non-finite term (zero previous close) is na and leaves the total.
macro_rules! pvt_arm {
    ($op:ident, $total:expr, $prev_close:expr, $close:expr, $volume:expr) => {{
        let close = $op!(finite $close);
        let volume = $op!(finite $volume);
        // cum(change(close) / close[1] * volume); a zero previous close
        // divides to a non-finite term → na.
        let value = if $op!(present close) && $op!(present *$prev_close) && $op!(present volume) {
            let term = $op!(mul $op!(div $op!(sub close, *$prev_close), *$prev_close), volume);
            if $op!(is_finite term) {
                $op!(add_assign *$total, term);
                $op!(norm *$total)
            } else {
                $op!(nan)
            }
        } else {
            $op!(nan)
        };
        *$prev_close = close;
        value
    }};
}

/// The `State::Wad` arm: `gain = mom > 0 ? close - min(low, close[1]) : mom
/// < 0 ? close - max(high, close[1]) : 0` (an na momentum takes the final
/// else branch); an na gain (a hole in the needed high/low) is na and leaves
/// the total. `$high`/`$low`/`$close` are the raw lane reads.
macro_rules! wad_arm {
    ($op:ident, $total:expr, $prev_close:expr, $high:expr, $low:expr, $close:expr) => {{
        let high = $op!(finite $high);
        let low = $op!(finite $low);
        let close = $op!(finite $close);
        // gain = mom > 0 ? close - min(low, close[1])
        //      : mom < 0 ? close - max(high, close[1]) : 0,
        // where an **na** momentum takes the final else branch.
        let gain = if $op!(present close) && $op!(present *$prev_close) {
            let p = *$prev_close;
            if $op!(gt close, p) {
                if $op!(present low) {
                    $op!(sub close, $op!(min_raw low, p))
                } else {
                    $op!(nan)
                }
            } else if $op!(lt close, p) {
                if $op!(present high) {
                    $op!(sub close, $op!(max_raw high, p))
                } else {
                    $op!(nan)
                }
            } else {
                $op!(zero)
            }
        } else {
            $op!(zero)
        };
        let value = if $op!(present gain) {
            $op!(add_assign *$total, gain);
            $op!(norm *$total)
        } else {
            // A hole in the needed high/low: na, total untouched.
            $op!(nan)
        };
        *$prev_close = close;
        value
    }};
}

/// `barssince_arm!` over `generic_op` (`c` is `cond(0)`).
#[cfg(feature = "aeneas")]
pub(crate) fn barssince_arm_generic<F: FloatOps>(since: &mut i64, c: bool) -> F {
    barssince_arm!(generic_op, since, c)
}

/// `timeframe_change_step!` then `generic_op!(bool_out …)`: the extracted
/// `timeframe.change` arm (`tf_param` is `decl.param(0)`, `time_ms` the raw
/// `time_ms(bar)` read).
#[cfg(feature = "aeneas")]
pub(crate) fn timeframe_change_arm_generic<F: FloatOps>(
    prev_bucket: &mut i64,
    tf_param: Option<i64>,
    time_ms: i64,
) -> F {
    timeframe_change_step!(prev_bucket, tf_param, time_ms, changed);
    generic_op!(bool_out changed)
}

/// `obv_arm!` over `generic_op` (`close`, `volume`: the raw lane reads).
#[cfg(feature = "aeneas")]
pub(crate) fn obv_arm_generic<F: FloatOps>(
    total: &mut F,
    prev_close: &mut F,
    close: F,
    volume: F,
) -> F {
    obv_arm!(generic_op, total, prev_close, close, volume)
}

/// `accdist_arm!` over `generic_op`.
#[cfg(feature = "aeneas")]
pub(crate) fn accdist_arm_generic<F: FloatOps>(
    total: &mut F,
    high: F,
    low: F,
    close: F,
    volume: F,
) -> F {
    accdist_arm!(generic_op, total, high, low, close, volume)
}

/// `pvt_arm!` over `generic_op`.
#[cfg(feature = "aeneas")]
pub(crate) fn pvt_arm_generic<F: FloatOps>(
    total: &mut F,
    prev_close: &mut F,
    close: F,
    volume: F,
) -> F {
    pvt_arm!(generic_op, total, prev_close, close, volume)
}

/// `wad_arm!` over `generic_op`.
#[cfg(feature = "aeneas")]
pub(crate) fn wad_arm_generic<F: FloatOps>(
    total: &mut F,
    prev_close: &mut F,
    high: F,
    low: F,
    close: F,
) -> F {
    wad_arm!(generic_op, total, prev_close, high, low, close)
}

/// `window_sum`'s body over an operation dictionary: the plain window sum,
/// oldest to newest. `$get` is the ring read the dictionary pairs with.
macro_rules! window_sum_fn {
    ($op:ident, $f:ty, $get:ident, $(#[$m:meta])* $vis:vis fn $name:ident [$($g:tt)*]) => {
        $(#[$m])*
        $vis fn $name<$($g)*>(ring: Ring, cells: &[$f]) -> $f {
            let mut sum = $op!(zero);
            let mut i = 0u32;
            while i < ring.cap() {
                $op!(add_assign sum, ring.$get(cells, i));
                i += 1;
            }
            sum
        }
    };
}

/// The `ta.stdev` / `ta.variance` / `ta.dev` case of `window_value` once the
/// window is ready (`$count` cells, `$n = f64::from($count)`): the mean, then
/// the mean absolute deviation (`$is_dev`), or the sum of squared deviations
/// over `n` (`$biased`) or `n - 1`, as the variance (`$is_variance`) or its
/// square root. `$get`/`$sum` are the ring read and window sum the
/// dictionary pairs with.
macro_rules! stdev_arm {
    (
        $op:ident, $get:ident, $sum:ident, $ring:expr, $cells:expr, $count:expr, $n:expr,
        $is_dev:expr, $is_variance:expr, $biased:expr
    ) => {{
        let mean = $op!(div $sum($ring, $cells), $n);
        if $is_dev {
            let mut abs_dev = $op!(zero);
            let mut i = 0u32;
            while i < $count {
                $op!(add_assign abs_dev, $op!(abs $op!(sub $ring.$get($cells, i), mean)));
                i += 1;
            }
            return $op!(norm $op!(div abs_dev, $n));
        }
        let biased = $biased;
        let mut ssd = $op!(zero);
        let mut i = 0u32;
        while i < $count {
            let d = $op!(sub $ring.$get($cells, i), mean);
            $op!(add_assign ssd, $op!(mul d, d));
            i += 1;
        }
        // Unbiased variance of a single sample divides by zero and
        // normalizes to na.
        let variance = $op!(div ssd, if biased { $n } else { $op!(sub $n, $op!(one)) });
        if $is_variance {
            $op!(norm variance)
        } else {
            $op!(norm $op!(sqrt variance))
        }
    }};
}

/// Only callers whose window counts observations use this push. Missing
/// sources leave the ring intact, including its warm-up and write position.
/// The production and generic arms read the same window afterwards.
macro_rules! push_present {
    ($op:ident, $push:ident, $ring:expr, $cells:expr, $x:expr) => {{
        let x = $x;
        if $op!(present x) {
            $ring.$push($cells, x);
        }
    }};
}

/// The `ta.bbw` case of `window_value` once the window is ready:
/// `((basis + dev) - (basis - dev)) / basis * 100` with basis = sma, dev =
/// mult * stdev (population).
macro_rules! bbw_arm {
    (
        $op:ident, $get:ident, $sum:ident, $ring:expr, $cells:expr, $count:expr, $n:expr,
        $mult:expr
    ) => {{
        let mult = $mult;
        let basis = $op!(div $sum($ring, $cells), $n);
        let mut ssd = $op!(zero);
        let mut i = 0u32;
        while i < $count {
            let d = $op!(sub $ring.$get($cells, i), basis);
            $op!(add_assign ssd, $op!(mul d, d));
            i += 1;
        }
        let stdev = $op!(sqrt $op!(div ssd, $n));
        $op!(norm $op!(mul $op!(div $op!(mul $op!(mul $op!(two), mult), stdev), basis), $op!(hundred)))
    }};
}

/// The `State::Bb` arm (`ta.bb`): push a present source; na until the window is
/// ready; then the window mean and `mean ± mult * stdev` (population).
/// `$out` is the output hook (both of its forms return).
macro_rules! bb_arm {
    (
        $op:ident, $out:ident, $push:ident, $ready:ident, $get:ident, $sum:ident,
        $ring:expr, $cells:expr, $x:expr, $length:expr, $mult:expr
    ) => {{
        push_present!($op, $push, $ring, $cells, $x);
        let length = $length;
        let mult = $mult;
        if !$ring.$ready($cells) {
            $out!($op!(nan); na);
        }
        let n = $op!(from_u32 length);
        let mean = $op!(div $sum(*$ring, $cells), n);
        // Population (biased) standard deviation.
        let mut ssd = $op!(zero);
        let mut i = 0u32;
        while i < $ring.cap() {
            let d = $op!(sub $ring.$get($cells, i), mean);
            $op!(add_assign ssd, $op!(mul d, d));
            i += 1;
        }
        let dev = $op!(mul mult, $op!(sqrt $op!(div ssd, n)));
        $out!($op!(norm mean), $op!(norm $op!(add mean, dev)), $op!(norm $op!(sub mean, dev)))
    }};
}

/// `vwap_source`'s body over an operation dictionary: the source argument
/// for the tags that take one (`$use_src`), else hlc3 of the bar (na on a
/// data hole). The shipped function reads the lanes as operands; the twin
/// takes the raw reads as values.
macro_rules! vwap_source_fn {
    (
        $op:ident, $f:ty, $(#[$m:meta])* $vis:vis fn $name:ident
        [$($g:tt)*] ($($p:ident: $t:ty),*)
        { use_src: $use_src:expr, src: $src:expr, high: $high:expr, low: $low:expr, close: $close:expr }
    ) => {
        $(#[$m])*
        $vis fn $name<$($g)*>($($p: $t),*) -> $f {
            if $use_src {
                $src
            } else {
                let h = $op!(finite $high);
                let l = $op!(finite $low);
                let c = $op!(finite $close);
                if $op!(present h) && $op!(present l) && $op!(present c) {
                    // `TaFunc::Vwap` accumulates hlc3 from bar 0.
                    $op!(div $op!(add $op!(add h, l), c), $op!(three))
                } else {
                    $op!(nan)
                }
            }
        }
    };
}

/// `advance_vwap_segment`'s body over an operation dictionary: an anchor
/// restarts the segment; before the first segment starts (anchored forms)
/// the output is na; a present `(source, volume)` pair accumulates `pv`,
/// `p2v`, `vol`; the mean is `pv / vol` once the volume is positive.
macro_rules! vwap_segment_fn {
    ($op:ident, $f:ty, $(#[$m:meta])* $vis:vis fn $name:ident [$($g:tt)*]) => {
        $(#[$m])*
        $vis fn $name<$($g)*>(
            pv: &mut $f,
            p2v: &mut $f,
            vol: &mut $f,
            active: &mut bool,
            source: $f,
            volume: $f,
            anchor: bool,
        ) -> ($f, $f) {
            if anchor {
                *pv = $op!(zero);
                *p2v = $op!(zero);
                *vol = $op!(zero);
                *active = true;
            }
            if !*active {
                return ($op!(nan), $op!(nan));
            }
            if $op!(present source) && $op!(present volume) {
                $op!(add_assign *pv, $op!(mul source, volume));
                $op!(add_assign *p2v, $op!(mul $op!(mul source, source), volume));
                $op!(add_assign *vol, volume);
                if $op!(gt *vol, $op!(zero)) {
                    let mean = $op!(div *pv, *vol);
                    ($op!(norm mean), mean)
                } else {
                    ($op!(nan), $op!(nan))
                }
            } else {
                ($op!(nan), $op!(nan))
            }
        }
    };
}

/// The `State::Vwap` arm of `ta.vwap`, `ta.vwap(source)` and
/// `ta.vwap(source, anchor)`: advance the segment with the source and the
/// (finite) bar volume; the output is the pushed value. `$volume` is the raw
/// lane read.
macro_rules! vwap_arm {
    (
        $op:ident, $segment:ident, $pv:expr, $p2v:expr, $vol:expr, $active:expr,
        $source:expr, $volume:expr, $anchor:expr
    ) => {{
        let source = $source;
        let anchor = $anchor;
        $segment(
            $pv,
            $p2v,
            $vol,
            $active,
            source,
            $op!(finite $volume),
            anchor,
        )
        .0
    }};
}

/// The `State::Vwap` arm of `ta.vwap(source, anchor, stdev_mult)`: as
/// `vwap_arm!`, plus the bands `mean ± sqrt(max(p2v / vol - mean², 0)) *
/// mult` once the mean and the multiplier are present.
macro_rules! vwap_bands_arm {
    (
        $op:ident, $out:ident, $segment:ident, $pv:expr, $p2v:expr, $vol:expr, $active:expr,
        $source:expr, $volume:expr, $anchor:expr, $mult:expr
    ) => {{
        let source = $source;
        let anchor = $anchor;
        let (vwap, mean) = $segment(
            $pv,
            $p2v,
            $vol,
            $active,
            source,
            $op!(finite $volume),
            anchor,
        );
        let mult = $mult;
        if $op!(present mean) && $op!(present mult) {
            // Deterministic `max`: with a negative volume sum the difference
            // can be `-0.0`, and the sign of the zero variance reaches the
            // bands through `sqrt` and `mean ± dev`.
            let variance = $op!(max $op!(sub $op!(div *$p2v, *$vol), $op!(mul mean, mean)), $op!(zero));
            let dev = $op!(mul $op!(sqrt variance), mult);
            $out!(vwap, $op!(norm $op!(add mean, dev)), $op!(norm $op!(sub mean, dev)));
        }
        $out!(vwap; na)
    }};
}

/// `stdev_arm!` over `generic_op`, with the `State::Window` push and the
/// readiness check of `window_value` in front: the extracted `ta.stdev`
/// (`is_dev = false`, `is_variance = false`), `ta.variance`
/// (`is_variance = true`) and `ta.dev` (`is_dev = true`) arm.
#[cfg(feature = "aeneas")]
pub(crate) fn stdev_family_arm_generic<F: FloatOps>(
    ring: &mut Ring,
    cells: &mut [F],
    x: F,
    is_dev: bool,
    is_variance: bool,
    biased: bool,
) -> F {
    push_present!(generic_op, push_generic, ring, cells, x);
    let ring = *ring;
    let cells: &[F] = cells;
    if !ring.window_ready_generic(cells) {
        return F::nan();
    }
    let count = ring.cap();
    let n = F::from_u32(count);
    stdev_arm!(
        generic_op,
        get_generic,
        window_sum_generic,
        ring,
        cells,
        count,
        n,
        is_dev,
        is_variance,
        biased
    )
}

/// `bbw_arm!` over `generic_op`, with the `State::Window` push and the
/// readiness check of `window_value` in front: the extracted `ta.bbw` arm.
#[cfg(feature = "aeneas")]
pub(crate) fn bbw_arm_generic<F: FloatOps>(ring: &mut Ring, cells: &mut [F], x: F, mult: F) -> F {
    push_present!(generic_op, push_generic, ring, cells, x);
    let ring = *ring;
    let cells: &[F] = cells;
    if !ring.window_ready_generic(cells) {
        return F::nan();
    }
    let count = ring.cap();
    let n = F::from_u32(count);
    bbw_arm!(
        generic_op,
        get_generic,
        window_sum_generic,
        ring,
        cells,
        count,
        n,
        mult
    )
}

/// `bb_arm!` over `generic_op`: `(basis, upper, lower)`.
#[cfg(feature = "aeneas")]
pub(crate) fn bb_arm_generic<F: FloatOps>(
    ring: &mut Ring,
    cells: &mut [F],
    x: F,
    length: u32,
    mult: F,
) -> (F, F, F) {
    bb_arm!(
        generic_op,
        out_return_tuple,
        push_generic,
        window_ready_generic,
        get_generic,
        window_sum_generic,
        ring,
        cells,
        x,
        length,
        mult
    )
}

/// `vwap_arm!` over `generic_op` with the source from `vwap_source_generic`
/// (`use_src`, `src`, and the raw reads `high`, `low`, `close`, `volume`).
#[cfg(feature = "aeneas")]
#[allow(clippy::too_many_arguments)]
pub(crate) fn vwap_arm_generic<F: FloatOps>(
    pv: &mut F,
    p2v: &mut F,
    vol: &mut F,
    active: &mut bool,
    use_src: bool,
    src: F,
    high: F,
    low: F,
    close: F,
    volume: F,
    anchor: bool,
) -> F {
    vwap_arm!(
        generic_op,
        advance_vwap_segment_generic,
        pv,
        p2v,
        vol,
        active,
        vwap_source_generic(use_src, src, high, low, close),
        volume,
        anchor
    )
}

/// `vwap_bands_arm!` over `generic_op`: `(vwap, upper, lower)`. The source is
/// `src` (`vwap_source` of the bands tag is its source argument).
#[cfg(feature = "aeneas")]
#[allow(clippy::too_many_arguments)]
pub(crate) fn vwap_bands_arm_generic<F: FloatOps>(
    pv: &mut F,
    p2v: &mut F,
    vol: &mut F,
    active: &mut bool,
    src: F,
    volume: F,
    anchor: bool,
    mult: F,
) -> (F, F, F) {
    vwap_bands_arm!(
        generic_op,
        out_return_tuple,
        advance_vwap_segment_generic,
        pv,
        p2v,
        vol,
        active,
        src,
        volume,
        anchor,
        mult
    )
}

/// `at`'s body over an operation dictionary: element `i` of a slice, or na
/// when out of range.
macro_rules! at_fn {
    ($op:ident, $f:ty, $(#[$m:meta])* $vis:vis fn $name:ident [$($g:tt)*]) => {
        $(#[$m])*
        $vis fn $name<$($g)*>(slice: &[$f], i: usize) -> $f {
            match slice.get(i) {
                Some(&v) => v,
                None => $op!(nan),
            }
        }
    };
}

/// `sorted_window`'s body over a cell type: `$get` and `$sort` are the ring
/// read and the `total_cmp` heapsort the dictionary pairs with.
macro_rules! sorted_window_fn {
    ($f:ty, $get:ident, $sort:ident, $(#[$m:meta])* $vis:vis fn $name:ident [$($g:tt)*]) => {
        $(#[$m])*
        $vis fn $name<$($g)*>(ring: Ring, cells: &[$f], scratch: &mut [$f]) -> usize {
            let n = ring.cap() as usize;
            if scratch.len() < n {
                return 0;
            }
            let mut i = 0u32;
            while (i as usize) < n {
                if let Some(slot) = scratch.get_mut(i as usize) {
                    *slot = ring.$get(cells, i);
                }
                i += 1;
            }
            if let Some(head) = scratch.get_mut(..n) {
                $sort(head);
            }
            n
        }
    };
}

/// The `State::ValueWhen` arm (`ta.valuewhen`, all four source types): a
/// true condition captures the source; the output is the oldest capture once
/// the ring holds `occurrence + 1` of them. `$push`/`$get` are the ring
/// methods the dictionary pairs with.
macro_rules! valuewhen_arm {
    ($op:ident, $push:ident, $get:ident, $vals:expr, $cells:expr, $cond:expr, $x:expr) => {{
        if $cond {
            $vals.$push($cells, $x);
        }
        // The ring holds `occurrence + 1` captures; once full its oldest
        // cell is the requested occurrence.
        if $vals.full() {
            $op!(norm $vals.$get($cells, 0))
        } else {
            $op!(nan)
        }
    }};
}

/// Which result to read from a window of present observations.
#[derive(Clone, Copy)]
enum ExtremeResult {
    Value,
    Offset,
}

/// One clock for observations, another for the offset. An absent sample or
/// a skipped invocation does not evict a value. Recording the bar in a
/// parallel lane avoids an unbounded scan across gaps. All u32 indices and
/// their differences are exact in a double.
macro_rules! extreme_result {
    ($op:ident, $get:ident, $ring:expr, $cells:expr, $bar:expr, $best:expr, $kind:expr) => {{
        let ring = $ring;
        if $bar < ring.cap() - 1 || ring.len() == 0 {
            $op!(nan)
        } else if let Some(best) = $best {
            let value = ring.$get($cells, best);
            match $kind {
                ExtremeResult::Value => $op!(norm $op!(canon_zero value)),
                ExtremeResult::Offset => {
                    let at = ring.bar_indices().$get($cells, best);
                    $op!(neg $op!(sub $op!(from_u32 $bar), at))
                }
            }
        } else {
            $op!(nan)
        }
    }};
}

/// A short extremum. The latest observation wins a tie.
macro_rules! short_extreme {
    ($op:ident, $push:ident, $get:ident, $ring:expr, $cells:expr, $x:expr, $bar:expr, $high:expr, $kind:expr) => {{
        let kind = $kind;
        if !$op!(is_nan $x) {
            if !matches!(kind, ExtremeResult::Value) {
                $ring.bar_indices().$push($cells, $op!(from_u32 $bar));
            }
            $ring.$push($cells, $x);
        }
        extreme_result!($op, $get, *$ring, $cells, $bar, {
            let mut best = 0;
            let mut value = $ring.$get($cells, 0);
            let mut i = 1;
            while i < $ring.len() {
                let x = $ring.$get($cells, i);
                if if $high { $op!(ge x, value) } else { $op!(le x, value) } {
                    best = i;
                    value = x;
                }
                i += 1;
            }
            Some(best)
        }, kind)
    }};
}

/// A pivot: the newest extreme of the window, if it is the observation of the
/// chart bar exactly `right` bars back. Observed bars ascend, so bisection
/// finds that observation, and most bars stop at its first better neighbour
/// instead of scanning the whole window.
macro_rules! pivot_extreme {
    ($op:ident, $push:ident, $get:ident, $ring:expr, $cells:expr, $x:expr, $bar:expr, $high:expr, $right:expr) => {{
        if !$op!(is_nan $x) {
            $ring.bar_indices().$push($cells, $op!(from_u32 $bar));
            $ring.$push($cells, $x);
        }
        let ring = *$ring;
        let right = $right;
        if $bar < ring.cap() - 1 || right > $bar {
            $op!(nan)
        } else {
            let target = $op!(from_u32 $bar - right);
            let mut at = 0u32;
            let mut end = ring.len();
            while at < end {
                let middle = at + (end - at) / 2;
                if $op!(lt ring.bar_indices().$get($cells, middle), target) {
                    at = middle + 1;
                } else {
                    end = middle;
                }
            }
            let mut wins =
                at < ring.len() && $op!(feq ring.bar_indices().$get($cells, at), target);
            let value = ring.$get($cells, at);
            // A newer observation wins a tie, an older one does not.
            let mut i = at + 1;
            while wins && i < ring.len() {
                let x = ring.$get($cells, i);
                wins = if $high { $op!(gt value, x) } else { $op!(lt value, x) };
                i += 1;
            }
            i = at;
            while wins && i > 0 {
                i -= 1;
                let x = ring.$get($cells, i);
                wins = if $high { $op!(ge value, x) } else { $op!(le value, x) };
            }
            if wins {
                $op!(norm value)
            } else {
                $op!(nan)
            }
        }
    }};
}

/// Long windows keep the same observation and index lanes. Their monotonic
/// queue finds the winning cell without scanning the window on each bar.
macro_rules! queued_extreme {
    ($op:ident, $push:ident, $get:ident, $window_push:ident, $window:expr, $cells:expr, $x:expr, $bar:expr, $high:expr, $bars:expr) => {{
        let bars = $bars;
        if !$op!(is_nan $x) {
            if bars {
                $window.ring.bar_indices().$push($cells, $op!(from_u32 $bar));
            }
            $window.$window_push($cells, $x, $high);
        }
        let kind = if bars { ExtremeResult::Offset } else { ExtremeResult::Value };
        extreme_result!($op, $get, $window.ring, $cells, $bar, $window.best_index(), kind)
    }};
}

/// The `ta.median` case of `window_value` once the window is ready: sort a
/// copy into the scratch region; the middle value, or the midpoint of the
/// two middle values for an even length. `$sorted`/`$at` are the sorted copy
/// and the slice read the dictionary pairs with. The shipped `f64` engine
/// uses `median_select_arm!`; this sorted form is the generic (extracted) arm
/// and the reference the selection is tested against.
#[cfg(any(test, feature = "aeneas"))]
macro_rules! median_arm {
    ($op:ident, $sorted:ident, $at:ident, $ring:expr, $cells:expr, $scratch:expr) => {{
        // Average of the two middle values for even lengths.
        let len = $sorted($ring, $cells, $scratch);
        if len == 0 {
            return $op!(nan);
        }
        let mid = len / 2;
        if len % 2 == 1 {
            $op!(norm $at($scratch, mid))
        } else {
            $op!(norm $op!(midpoint $at($scratch, mid - 1), $at($scratch, mid)))
        }
    }};
}

/// The shipped `f64` form of `median_arm!`: the window is copied unsorted
/// and only the middle rank (odd length) or the two middle ranks (even
/// length) are selected with `$select2` (`select_pair_total`), which leaves
/// at those indices the cells a full sort would, bit for bit.
macro_rules! median_select_arm {
    (
        $op:ident, $copied:ident, $select2:ident, $at:ident, $ring:expr, $cells:expr,
        $scratch:expr
    ) => {{
        let len = $copied($ring, $cells, $scratch);
        if len == 0 {
            return $op!(nan);
        }
        let mid = len / 2;
        if len % 2 == 1 {
            if let Some(head) = $scratch.get_mut(..len) {
                $select2(head, mid, mid);
            }
            $op!(norm $at($scratch, mid))
        } else {
            if let Some(head) = $scratch.get_mut(..len) {
                $select2(head, mid - 1, mid);
            }
            $op!(norm $op!(midpoint $at($scratch, mid - 1), $at($scratch, mid)))
        }
    }};
}

/// The `ta.linreg` case of `window_value` once the window is ready (`$count`
/// cells, `$n = f64::from($count)`): the least-squares line over x = 0
/// (oldest) .. n-1, evaluated at `n - 1 - offset`. `$offset` is the raw
/// integer parameter.
macro_rules! linreg_arm {
    ($op:ident, $get:ident, $ring:expr, $cells:expr, $count:expr, $n:expr, $offset:expr) => {{
        // Least squares over x = 0 (oldest) .. n-1 (newest), evaluated at
        // x = length - 1 - offset.
        let offset = $op!(from_i64 $offset);
        let sum_x = $op!(div $op!(mul $n, $op!(sub $n, $op!(one))), $op!(two));
        let sum_xx = $op!(div
            $op!(mul $op!(mul $op!(sub $n, $op!(one)), $n), $op!(sub $op!(mul $op!(two), $n), $op!(one))),
            $op!(six));
        let mut sum_y = $op!(zero);
        let mut sum_xy = $op!(zero);
        let mut i = 0u32;
        while i < $count {
            let y = $ring.$get($cells, i);
            $op!(add_assign sum_y, y);
            $op!(add_assign sum_xy, $op!(mul $op!(from_u32 i), y));
            i += 1;
        }
        // length 1 has an undefined slope (0/0) and normalizes to na.
        let slope = $op!(div
            $op!(sub $op!(mul $n, sum_xy), $op!(mul sum_x, sum_y)),
            $op!(sub $op!(mul $n, sum_xx), $op!(mul sum_x, sum_x)));
        let intercept = $op!(div $op!(sub sum_y, $op!(mul slope, sum_x)), $n);
        $op!(norm $op!(add intercept, $op!(mul slope, $op!(sub $op!(sub $n, $op!(one)), offset))))
    }};
}

/// The `ta.alma` case of `window_value` once the window is ready: Gaussian
/// weights centred at `offset * (n - 1)` (floored when `$floor`) with width
/// `n / sigma`, through the crate's `exp` function.
macro_rules! alma_arm {
    (
        $op:ident, $get:ident, $ring:expr, $cells:expr, $count:expr, $n:expr,
        $offset:expr, $sigma:expr, $floor:expr
    ) => {{
        // m = offset * (length - 1), s = length / sigma,
        // w_i = exp(-(i - m)^2 / (2 s^2)) with i = 0 the oldest bar.
        let offset = $offset;
        let sigma = $sigma;
        // `floor = true` truncates the weighting center to a whole bar.
        let floor = $floor;
        let m = if floor {
            $op!(floor $op!(mul offset, $op!(sub $n, $op!(one))))
        } else {
            $op!(mul offset, $op!(sub $n, $op!(one)))
        };
        let s = $op!(div $n, sigma);
        let mut weighted = $op!(zero);
        let mut norm_sum = $op!(zero);
        let mut i = 0u32;
        while i < $count {
            let d = $op!(sub $op!(from_u32 i), m);
            // The Gaussian kernel uses the crate's `exp`, like every other
            // transcendental a script can reach: the compiled artifact and
            // the interpreter must agree in the last ulp.
            let w = $op!(exp $op!(div $op!(neg $op!(mul d, d)), $op!(mul $op!(mul $op!(two), s), s)));
            $op!(add_assign weighted, $op!(mul w, $ring.$get($cells, i)));
            $op!(add_assign norm_sum, w);
            i += 1;
        }
        $op!(norm $op!(div weighted, norm_sum))
    }};
}

/// `valuewhen_arm!` over `generic_op`: the extracted `ta.valuewhen` arm
/// (`cond` is the condition, `x` the source read only when it holds).
#[cfg(feature = "aeneas")]
pub(crate) fn valuewhen_arm_generic<F: FloatOps>(
    vals: &mut Ring,
    cells: &mut [F],
    cond: bool,
    x: F,
) -> F {
    valuewhen_arm!(generic_op, push_generic, get_generic, vals, cells, cond, x)
}

/// Generic twin of the fixed pivot arm.
#[cfg(feature = "aeneas")]
pub(crate) fn pivot_arm_generic<F: FloatOps>(
    ring: &mut Ring,
    cells: &mut [F],
    x: F,
    right: u32,
    is_high: bool,
    bar: u32,
) -> F {
    pivot_extreme!(
        generic_op,
        push_generic,
        get_generic,
        ring,
        cells,
        x,
        bar,
        is_high,
        right
    )
}

/// `median_arm!` over `generic_op`, with the `State::Window` push and the
/// readiness check of `window_value` in front: the extracted `ta.median`
/// arm (both source types).
#[cfg(feature = "aeneas")]
pub(crate) fn median_arm_generic<F: FloatOps>(
    ring: &mut Ring,
    cells: &mut [F],
    scratch: &mut [F],
    x: F,
) -> F {
    push_present!(generic_op, push_generic, ring, cells, x);
    let ring = *ring;
    let cells: &[F] = cells;
    if !ring.window_ready_generic(cells) {
        return F::nan();
    }
    median_arm!(
        generic_op,
        sorted_window_generic,
        at_generic,
        ring,
        cells,
        scratch
    )
}

/// `linreg_arm!` over `generic_op`, with the `State::Window` push and the
/// readiness check of `window_value` in front: the extracted `ta.linreg` arm
/// (`offset` is the raw integer parameter).
#[cfg(feature = "aeneas")]
pub(crate) fn linreg_arm_generic<F: FloatOps>(
    ring: &mut Ring,
    cells: &mut [F],
    x: F,
    offset: i64,
) -> F {
    ring.push_generic(cells, x);
    let ring = *ring;
    let cells: &[F] = cells;
    if !ring.window_ready_generic(cells) {
        return F::nan();
    }
    let count = ring.cap();
    let n = F::from_u32(count);
    linreg_arm!(generic_op, get_generic, ring, cells, count, n, offset)
}

/// `alma_arm!` over `generic_op`, with the `State::Window` push and the
/// readiness check of `window_value` in front: the extracted `ta.alma` arm
/// (`offset`, `sigma` the parameter floats, `floor` the floor flag).
#[cfg(feature = "aeneas")]
pub(crate) fn alma_arm_generic<F: FloatOps>(
    ring: &mut Ring,
    cells: &mut [F],
    x: F,
    offset: F,
    sigma: F,
    floor: bool,
) -> F {
    ring.push_generic(cells, x);
    let ring = *ring;
    let cells: &[F] = cells;
    if !ring.window_ready_generic(cells) {
        return F::nan();
    }
    let count = ring.cap();
    let n = F::from_u32(count);
    alma_arm!(
        generic_op,
        get_generic,
        ring,
        cells,
        count,
        n,
        offset,
        sigma,
        floor
    )
}

/// A scalar arm's early result in the shipped engine: return it from
/// `advance_state` as [`Out::scalar`] (the early-output hook
/// of the scalar-arm macros; the generic twins use `value_return!`).
macro_rules! out_scalar_return {
    ($value:expr) => {
        return Some(Out::scalar($value))
    };
}

/// The generic twins' early-output hook for scalar arms: return the value.
#[cfg(feature = "aeneas")]
macro_rules! value_return {
    ($value:expr) => {
        return $value
    };
}

/// The `State::Stoch` arm (`ta.stoch(source, high, low, length)`): push a
/// present high and a present low, each into its own window; once both are
/// ready and the source present,
/// `100 * (source - lowest low) / (highest high - lowest low)`. A missing
/// source gives the last present result, which `$last` (place) keeps.
/// `$push`/`$ready`/`$get` are the ring methods the dictionary pairs with.
macro_rules! stoch_arm {
    (
        $op:ident, $push:ident, $ready:ident, $get:ident, $highs:expr, $lows:expr,
        $last:expr, $cells:expr, $source:expr, $high:expr, $low:expr
    ) => {{
        let source = $source;
        push_present!($op, $push, $highs, $cells, $high);
        push_present!($op, $push, $lows, $cells, $low);
        if !$op!(present source) {
            *$last
        } else if $highs.$ready($cells) && $lows.$ready($cells) {
            let mut hh = $op!(lowest);
            let mut ll = $op!(highest);
            let mut i = 0u32;
            while i < $highs.cap() {
                hh = $op!(max_raw hh, $highs.$get($cells, i));
                i += 1;
            }
            i = 0;
            while i < $lows.cap() {
                ll = $op!(min_raw ll, $lows.$get($cells, i));
                i += 1;
            }
            // Window extrema never return `-0.0`: a zero lowest low is
            // `+0.0` on every target. (A zero `hh` needs no such step: it
            // only enters `hh - ll`, which is `-ll` when `ll` is not zero
            // and a zero, so the quotient is na, when `ll` is zero too.)
            let ll = $op!(canon_zero ll);
            // A flat window (hh == ll) divides by zero → na, which is not a
            // result to hold.
            let value = $op!(norm
                $op!(div $op!(mul $op!(hundred), $op!(sub source, ll)), $op!(sub hh, ll)));
            if $op!(present value) {
                *$last = value;
            }
            value
        } else {
            $op!(nan)
        }
    }};
}

/// The `State::Sar` arm (`ta.sar(start, inc, max)`): the parabolic
/// stop-and-reverse over the market data. `$high`/`$low`/`$close` are the
/// raw reads (the arm applies `finite`); a data hole returns na through
/// `$ret` with the recursion frozen.
macro_rules! sar_arm {
    (
        $op:ident, $ret:ident, $s:expr, $start:expr, $inc:expr, $max:expr,
        $high:expr, $low:expr, $close:expr
    ) => {{
        let start = $start;
        let inc = $inc;
        let max = $max;
        let high = $op!(finite $high);
        let low = $op!(finite $low);
        let close = $op!(finite $close);
        if !$op!(present high) || !$op!(present low) || !$op!(present close) {
            // Data hole: na, recursion frozen.
            $ret!($op!(nan));
        }
        // Parabolic stop-and-reverse; `s.bars` counts executed
        // advances (the site's own bar_index).
        let value = if $s.bars == 0 {
            $op!(nan)
        } else {
            let mut is_first_trend_bar = false;
            if $s.bars == 1 {
                if $op!(gt close, $s.prev_close) {
                    $s.is_below = true;
                    $s.max_min = high;
                    $s.result = $s.prev1_low;
                } else {
                    $s.is_below = false;
                    $s.max_min = low;
                    $s.result = $s.prev1_high;
                }
                is_first_trend_bar = true;
                $s.accel = start;
            }
            $op!(add_assign $s.result, $op!(mul $s.accel, $op!(sub $s.max_min, $s.result)));
            if $s.is_below {
                if $op!(gt $s.result, low) {
                    is_first_trend_bar = true;
                    $s.is_below = false;
                    $s.result = $op!(max high, $s.max_min);
                    $s.max_min = low;
                    $s.accel = start;
                }
            } else if $op!(lt $s.result, high) {
                is_first_trend_bar = true;
                $s.is_below = true;
                $s.result = $op!(min low, $s.max_min);
                $s.max_min = high;
                $s.accel = start;
            }
            if !is_first_trend_bar {
                if $s.is_below {
                    if $op!(gt high, $s.max_min) {
                        $s.max_min = high;
                        $s.accel = $op!(min $op!(add $s.accel, inc), max);
                    }
                } else if $op!(lt low, $s.max_min) {
                    $s.max_min = low;
                    $s.accel = $op!(min $op!(add $s.accel, inc), max);
                }
            }
            if $s.is_below {
                $s.result = $op!(min $s.result, $s.prev1_low);
                if $s.bars > 1 {
                    $s.result = $op!(min $s.result, $s.prev2_low);
                }
            } else {
                $s.result = $op!(max $s.result, $s.prev1_high);
                if $s.bars > 1 {
                    $s.result = $op!(max $s.result, $s.prev2_high);
                }
            }
            $op!(norm $s.result)
        };
        $s.prev2_high = $s.prev1_high;
        $s.prev2_low = $s.prev1_low;
        $s.prev1_high = high;
        $s.prev1_low = low;
        $s.prev_close = close;
        $s.bars += 1;
        value
    }};
}

/// The `State::Tsi` arm (`ta.tsi(source, short, long)`): the double-smoothed
/// momentum over the double-smoothed absolute momentum (ema alphas of the
/// clamped lengths). An na input yields na and leaves the state untouched.
/// `$step` is the smoother method the dictionary pairs with.
macro_rules! tsi_arm {
    (
        $op:ident, $step:ident, $prev:expr, $pc_long:expr, $pc_short:expr, $abs_long:expr,
        $abs_short:expr, $x:expr, $short:expr, $long:expr
    ) => {{
        let short = $short;
        let long = $long;
        let alpha_short = ema_alpha!($op, short);
        let alpha_long = ema_alpha!($op, long);
        let x = $x;
        if $op!(present x) {
            let p = core::mem::replace($prev, x);
            if $op!(present p) {
                let mom = $op!(sub x, p);
                let long_pc = $pc_long.$step(mom, long, alpha_long);
                let smoothed_pc = if $op!(present long_pc) {
                    $pc_short.$step(long_pc, short, alpha_short)
                } else {
                    $op!(nan)
                };
                let long_abs = $abs_long.$step($op!(abs mom), long, alpha_long);
                let smoothed_abs = if $op!(present long_abs) {
                    $abs_short.$step(long_abs, short, alpha_short)
                } else {
                    $op!(nan)
                };
                if $op!(present smoothed_pc) && $op!(present smoothed_abs) {
                    // In [-1, 1]; an all-flat history (0/0) → na.
                    $op!(norm $op!(div smoothed_pc, smoothed_abs))
                } else {
                    $op!(nan)
                }
            } else {
                $op!(nan)
            }
        } else {
            // na input: na output, state untouched.
            $op!(nan)
        }
    }};
}

/// The `State::Supertrend` arm (`ta.supertrend(factor, atrPeriod)`):
/// `(supertrend, direction)`. `$tr` is the true range (`handle_na = true`
/// form), `$high`/`$low`/`$close` the raw reads at `bar`, `$first` is
/// `bar == 0` and `$pc` the raw previous close (read only when not
/// `$first`). `$ret` returns the all-na output early; `$out` produces the
/// final output.
macro_rules! supertrend_arm {
    (
        $op:ident, $ret:ident, $out:ident, $step:ident, $atr:expr, $bands_seeded:expr,
        $prev_upper:expr, $prev_lower:expr, $prev_supertrend:expr, $prev_direction:expr,
        $atr_period:expr, $factor:expr, $tr:expr, $high:expr, $low:expr, $close:expr,
        $first:expr, $pc:expr
    ) => {{
        let atr_period = $atr_period;
        let factor = $factor;
        // atr = ta.atr(atr_period): the rma of the true range with
        // the handle_na = true form. An na true range freezes the state.
        let tr_now = $tr;
        let atr_now = if $op!(present tr_now) {
            $atr.$step(tr_now, atr_period, rma_alpha!($op, atr_period))
        } else {
            $op!(nan)
        };
        let high = $op!(finite $high);
        let low = $op!(finite $low);
        let close = $op!(finite $close);
        if !($op!(present atr_now) && $op!(present high) && $op!(present low) && $op!(present close)) {
            $ret!($op!(nan); na);
        }
        let src = $op!(midpoint high, low);
        let upper_basic = $op!(add src, $op!(mul factor, atr_now));
        let lower_basic = $op!(sub src, $op!(mul factor, atr_now));
        // prevUpperBand/prevLowerBand default to the current basic on the
        // first valid bar.
        let (prev_up, prev_lo) = if *$bands_seeded {
            (*$prev_upper, *$prev_lower)
        } else {
            (upper_basic, lower_basic)
        };
        let prev_close = if $first {
            $op!(nan)
        } else {
            $op!(finite $pc)
        };
        let upper_band = if $op!(present prev_close)
            && !($op!(lt upper_basic, prev_up) || $op!(gt prev_close, prev_up))
        {
            prev_up
        } else {
            upper_basic
        };
        let lower_band = if $op!(present prev_close)
            && !($op!(gt lower_basic, prev_lo) || $op!(lt prev_close, prev_lo))
        {
            prev_lo
        } else {
            lower_basic
        };
        // direction: +1 downtrend, −1 uptrend. On the first valid bar
        // start at +1 (down).
        let direction = if !*$bands_seeded {
            $op!(one)
        } else if $op!(feq *$prev_supertrend, *$prev_upper) {
            if $op!(gt close, upper_band) {
                $op!(neg_one)
            } else {
                $op!(one)
            }
        } else if $op!(lt close, lower_band) {
            $op!(one)
        } else {
            $op!(neg_one)
        };
        let supertrend = if $op!(feq direction, $op!(neg_one)) {
            lower_band
        } else {
            upper_band
        };
        *$bands_seeded = true;
        *$prev_upper = upper_band;
        *$prev_lower = lower_band;
        *$prev_supertrend = supertrend;
        *$prev_direction = direction;
        $out!($op!(norm supertrend), $op!(norm direction), $op!(nan))
    }};
}

/// The `ta.range` case of `window_value` once the window is ready (`$count`
/// cells): the window's maximum minus its minimum.
macro_rules! range_arm {
    ($op:ident, $get:ident, $ring:expr, $cells:expr, $count:expr) => {{
        let mut max = $op!(lowest);
        let mut min = $op!(highest);
        let mut i = 0u32;
        while i < $count {
            let x = $ring.$get($cells, i);
            max = $op!(max_raw max, x);
            min = $op!(min_raw min, x);
            i += 1;
        }
        // Window extrema never return `-0.0`: a zero maximum is `+0.0` on
        // every target. (That fixes the difference whatever the sign of a
        // zero minimum: `+0.0 - ±0.0` is `+0.0`, and with a non-zero
        // maximum the difference is the maximum.)
        let max = $op!(canon_zero max);
        $op!(norm $op!(sub max, min))
    }};
}

/// `ta.rci`'s tie-block lookup: the first index and the size of `$x`'s tie
/// block in the sorted prefix `$scratch[..$len]` (`(0, 1)` if the prefix is
/// out of range, which a planned layout never is).
macro_rules! tie_at {
    ($tie:ident, $scratch:expr, $len:expr, $x:expr) => {
        match $scratch.get(..$len) {
            Some(sorted) => $tie(sorted, $x),
            None => (0, 1),
        }
    };
}

/// `rci_arm!`'s lookup hook in the generic twin: a call to
/// [`tie_at_generic`] (`$tie` is implied).
#[cfg(feature = "aeneas")]
macro_rules! tie_at_call {
    ($tie:ident, $scratch:expr, $len:expr, $x:expr) => {
        tie_at_generic($scratch, $len, $x)
    };
}

/// The `ta.rci` case of `window_value` once the window is ready (`$count`
/// cells, `$n = f64::from($count)`): Spearman's rank correlation between the
/// source and the bar index, scaled to [-100, 100]. `$sorted`/`$tie` are
/// the sorted scratch copy and the tie-block search the dictionary pairs
/// with; `$tie_at` is the tie-block lookup in the sorted prefix
/// (`tie_at!` inline in the shipped expansion, a call to `tie_at_generic`
/// in the twin, because the extractable form cannot join the
/// `Option<&[F]>` match inside the loop).
macro_rules! rci_arm {
    (
        $op:ident, $sorted:ident, $tie:ident, $get:ident, $ring:expr, $cells:expr,
        $scratch:expr, $tie_at:ident, $count:expr, $n:expr
    ) => {{
        // Spearman's rank correlation between the source and the bar
        // index, scaled to [-100, 100]. Price ties take average ranks, so
        // the coefficient is Pearson on (position, rank).
        let len = $sorted($ring, $cells, $scratch);
        if len == 0 {
            return $op!(nan);
        }
        let mean = $op!(div $op!(sub $n, $op!(one)), $op!(two)); // both rank sets average this + 1
        let (mut cov, mut var_x, mut var_y) = ($op!(zero), $op!(zero), $op!(zero));
        let mut j = 0u32;
        while j < $count {
            let x = $ring.$get($cells, j);
            let (first, ties) = $tie_at!($tie, $scratch, len, x);
            // Ranks are 1-based; a tie block shares the average of the
            // ranks it spans.
            let rank = $op!(add
                $op!(add $op!(from_usize first), $op!(div $op!(from_usize ties.max(1) - 1), $op!(two))),
                $op!(one));
            let dx = $op!(sub $op!(from_u32 j), mean);
            let dy = $op!(sub $op!(sub rank, $op!(one)), mean);
            $op!(add_assign cov, $op!(mul dx, dy));
            $op!(add_assign var_x, $op!(mul dx, dx));
            $op!(add_assign var_y, $op!(mul dy, dy));
            j += 1;
        }
        // A flat window has zero rank variance (0/0) → na.
        $op!(norm $op!(div $op!(mul $op!(hundred), cov), $op!(mul $op!(sqrt var_x), $op!(sqrt var_y))))
    }};
}

/// `stoch_arm!` over `generic_op`: the extracted `ta.stoch` arm (`source`
/// is `arg(0)`, `high`/`low` the pushed operands `arg(1)`/`arg(2)`).
#[cfg(feature = "aeneas")]
pub(crate) fn stoch_arm_generic<F: FloatOps>(
    highs: &mut Ring,
    lows: &mut Ring,
    last: &mut F,
    cells: &mut [F],
    source: F,
    high: F,
    low: F,
) -> F {
    stoch_arm!(
        generic_op,
        push_generic,
        window_ready_generic,
        get_generic,
        highs,
        lows,
        last,
        cells,
        source,
        high,
        low
    )
}

/// `sar_arm!` over `generic_op`: the extracted `ta.sar` arm (`start`, `inc`,
/// `max` the parameter floats; `high`, `low`, `close` the raw reads at the
/// bar).
#[cfg(feature = "aeneas")]
pub(crate) fn sar_arm_generic<F: FloatOps>(
    s: &mut Sar<F>,
    start: F,
    inc: F,
    max: F,
    high: F,
    low: F,
    close: F,
) -> F {
    sar_arm!(
        generic_op,
        value_return,
        s,
        start,
        inc,
        max,
        high,
        low,
        close
    )
}

/// `tsi_arm!` over `generic_op`: the extracted `ta.tsi` arm (`short`, `long`
/// the clamped lengths).
#[cfg(feature = "aeneas")]
#[allow(clippy::too_many_arguments)]
pub(crate) fn tsi_arm_generic<F: FloatOps>(
    prev: &mut F,
    pc_long: &mut Smoother<F>,
    pc_short: &mut Smoother<F>,
    abs_long: &mut Smoother<F>,
    abs_short: &mut Smoother<F>,
    x: F,
    short: u32,
    long: u32,
) -> F {
    tsi_arm!(
        generic_op,
        step_generic,
        prev,
        pc_long,
        pc_short,
        abs_long,
        abs_short,
        x,
        short,
        long
    )
}

/// `supertrend_arm!` over `generic_op`: the extracted `ta.supertrend` arm,
/// `(supertrend, direction, na)`. `high`, `low`, `close` are the raw reads
/// at the bar, `prev_close` the raw `close(bar - 1)` (ignored when `first`).
#[cfg(feature = "aeneas")]
#[allow(clippy::too_many_arguments)]
pub(crate) fn supertrend_arm_generic<F: FloatOps>(
    atr: &mut Smoother<F>,
    bands_seeded: &mut bool,
    prev_upper: &mut F,
    prev_lower: &mut F,
    prev_supertrend: &mut F,
    prev_direction: &mut F,
    atr_period: u32,
    factor: F,
    high: F,
    low: F,
    close: F,
    first: bool,
    prev_close: F,
) -> (F, F, F) {
    supertrend_arm!(
        generic_op,
        out_return_tuple,
        out_tuple,
        step_generic,
        atr,
        bands_seeded,
        prev_upper,
        prev_lower,
        prev_supertrend,
        prev_direction,
        atr_period,
        factor,
        true_range_generic(high, low, first, prev_close, true),
        high,
        low,
        close,
        first,
        prev_close
    )
}

/// `range_arm!` over `generic_op`, with the `State::Window` push and the
/// readiness check of `window_value` in front: the extracted `ta.range` arm
/// (both source types).
#[cfg(feature = "aeneas")]
pub(crate) fn range_arm_generic<F: FloatOps>(ring: &mut Ring, cells: &mut [F], x: F) -> F {
    push_present!(generic_op, push_generic, ring, cells, x);
    let ring = *ring;
    let cells: &[F] = cells;
    if !ring.window_ready_generic(cells) {
        return F::nan();
    }
    let count = ring.cap();
    range_arm!(generic_op, get_generic, ring, cells, count)
}

/// `rci_arm!` over `generic_op`, with the `State::Window` push and the
/// readiness check of `window_value` in front: the extracted `ta.rci` arm.
#[cfg(feature = "aeneas")]
pub(crate) fn rci_arm_generic<F: FloatOps>(
    ring: &mut Ring,
    cells: &mut [F],
    scratch: &mut [F],
    x: F,
) -> F {
    ring.push_generic(cells, x);
    let ring = *ring;
    let cells: &[F] = cells;
    if !ring.window_ready_generic(cells) {
        return F::nan();
    }
    let count = ring.cap();
    let n = F::from_u32(count);
    rci_arm!(
        generic_op,
        sorted_window_generic,
        tie_block_generic,
        get_generic,
        ring,
        cells,
        scratch,
        tie_at_call,
        count,
        n
    )
}

/// `tie_at!` over the generic tie-block search: the lookup `rci_arm!`'s
/// twin calls once per cell.
#[cfg(feature = "aeneas")]
pub(crate) fn tie_at_generic<F: FloatOps>(scratch: &[F], len: usize, x: F) -> (usize, usize) {
    tie_at!(tie_block_generic, scratch, len, x)
}

/// `weighted_mean_last`'s body over an operation dictionary: the linearly
/// weighted mean of the newest `k` cells (oldest weight 1, newest weight
/// `k`). `$get` is the ring read the dictionary pairs with.
macro_rules! weighted_mean_last_fn {
    ($op:ident, $f:ty, $get:ident, $(#[$m:meta])* $vis:vis fn $name:ident [$($g:tt)*]) => {
        $(#[$m])*
        $vis fn $name<$($g)*>(ring: Ring, cells: &[$f], k: u32) -> $f {
            let n = $op!(from_u32 k);
            let mut sum = $op!(zero);
            let start = ring.len() - k;
            let mut i = 0u32;
            while i < k {
                $op!(add_assign sum, $op!(mul $op!(add $op!(from_u32 i), $op!(one)), ring.$get(cells, start + i)));
                i += 1;
            }
            $op!(div sum, $op!(div $op!(mul n, $op!(add n, $op!(one))), $op!(two)))
        }
    };
}

weighted_mean_last_fn!(
    f64_op,
    f64,
    get,
    /// Linearly weighted mean of the newest `k` cells (oldest weight 1, newest
    /// weight `k`), the shared core of `ta.wma` and `ta.hma`.
    fn weighted_mean_last[]
);

#[cfg(feature = "aeneas")]
weighted_mean_last_fn!(
    generic_op,
    F,
    get_generic,
    /// `weighted_mean_last_fn!` over `generic_op`.
    pub(crate) fn weighted_mean_last_generic[F: FloatOps]
);

/// A shipped arm's final tuple result: an [`Out`] (the output
/// constructor hook; the generic twins use `out_tuple!`).
macro_rules! out_value {
    ($value:expr, $a:expr, $b:expr) => {
        Out {
            value: $value,
            extra: [$a, $b],
        }
    };
    // `$value` with both extra outputs na.
    ($value:expr; na) => {
        Out {
            value: $value,
            extra: [f64::NAN; 2],
        }
    };
}

/// A shipped arm's built [`Out`], returned from `advance_state` (the generic
/// twins use `value_return!`).
macro_rules! out_some_return {
    ($out:expr) => {
        return Some($out)
    };
}

/// The `State::WindowPair` arm (`ta.vwma(source, length)`): push the
/// (source, volume) pair; once the window is ready, the volume-weighted mean
/// `Σ source·volume / Σ volume`. `$volume` is the raw volume read (the arm
/// applies `finite`); `$push`/`$ready`/`$get` are the pair-ring methods the
/// dictionary pairs with.
macro_rules! vwma_arm {
    (
        $op:ident, $push:ident, $ready:ident, $get:ident, $ring:expr, $cells:expr,
        $x:expr, $volume:expr
    ) => {{
        $ring.$push($cells, $x, $op!(finite $volume));
        if $ring.$ready($cells) {
            let mut weighted = $op!(zero);
            let mut volumes = $op!(zero);
            let mut i = 0u32;
            while i < $ring.cap() {
                let (s, v) = $ring.$get($cells, i);
                $op!(add_assign weighted, $op!(mul s, v));
                $op!(add_assign volumes, v);
                i += 1;
            }
            $op!(norm $op!(div weighted, volumes))
        } else {
            $op!(nan)
        }
    }};
}

/// `vwma_independent`'s body over an operation dictionary: `f64_op` for
/// the shipped `State::VwmaIndependent` arm, `generic_op` for the extracted
/// twin. `ta.vwma` is the ratio of two independent SMAs,
/// `sma(source·volume, length) / sma(volume, length)`, each over its own
/// non-na inputs: a missing source suppresses its weighted product, not the
/// volume input. `$push`/`$ready` are the ring methods and `$sum` the window
/// sum the dictionary pairs with.
macro_rules! vwma_independent_arm {
    (
        $op:ident, $push:ident, $ready:ident, $sum:ident, $weighted:expr, $volumes:expr,
        $cells:expr, $src:expr, $volume:expr
    ) => {{
        let volume = $op!(finite $volume);
        let product = $op!(norm $op!(mul $src, volume));
        if $op!(present product) {
            $weighted.$push($cells, product);
        }
        if $op!(present volume) {
            $volumes.$push($cells, volume);
        }
        if $weighted.$ready($cells) && $volumes.$ready($cells) {
            let numerator = $op!(norm $op!(div
                $sum(*$weighted, $cells),
                $op!(from_u32 $weighted.cap())));
            let denominator = $op!(norm $op!(div
                $sum(*$volumes, $cells),
                $op!(from_u32 $volumes.cap())));
            $op!(norm $op!(div numerator, denominator))
        } else {
            $op!(nan)
        }
    }};
}

/// `ta.vwma` is the ratio of two independent SMAs.
/// A missing source suppresses its weighted product, not the volume input.
fn vwma_independent(
    weighted: &mut Ring,
    volumes: &mut Ring,
    cells: &mut [f64],
    src: f64,
    volume: f64,
) -> f64 {
    vwma_independent_arm!(
        f64_op,
        push,
        window_ready,
        window_sum,
        weighted,
        volumes,
        cells,
        src,
        volume
    )
}

/// The `State::Hma` arm (`ta.hma(source, length)`). Only present source
/// observations advance either ring. For each such observation the
/// inner series `2·wma(source, length/2) − wma(source, length)` (na unless
/// both windows are ready and the value finite) is pushed to the second
/// ring, whose full-window wma is the output. `$push`/`$ready`/`$last_ready`
/// are the ring methods and `$wml` the weighted mean the dictionary pairs
/// with.
macro_rules! hma_arm {
    (
        $op:ident, $push:ident, $ready:ident, $last_ready:ident, $wml:ident, $src:expr,
        $inter:expr, $cells:expr, $x:expr
    ) => {{
        let x = $x;
        if $op!(present x) {
            $src.$push($cells, x);
            let half = ($src.cap() / 2).max(1);
            let inter_value = if $src.$last_ready($cells, half) && $src.$ready($cells) {
                let v = $op!(sub
                    $op!(mul $op!(two), $wml(*$src, $cells, half)),
                    $wml(*$src, $cells, $src.cap()));
                if $op!(is_finite v) {
                    v
                } else {
                    $op!(nan)
                }
            } else {
                $op!(nan)
            };
            $inter.$push($cells, inter_value);
        }
        if $inter.$ready($cells) {
            $op!(norm $wml(*$inter, $cells, $inter.cap()))
        } else {
            $op!(nan)
        }
    }};
}

/// The `State::Dmi` arm (`ta.dmi(diLength, adxSmoothing)`):
/// `(+DI, −DI, ADX)` over the rma (alpha `1 / di_len`). `$high`/`$low`
/// are the raw reads (the arm applies `finite`) and `$tr_now` the true range
/// (`handle_na = false` form), evaluated only when both bars are present.
/// `$mk` builds the output, `$ret` returns it; `$step` is the smoother
/// method the dictionary pairs with.
macro_rules! dmi_arm {
    (
        $op:ident, $mk:ident, $ret:ident, $step:ident, $prev_high:expr, $prev_low:expr,
        $tr:expr, $plus_dm:expr, $minus_dm:expr, $adx:expr, $di_len:expr, $adx_len:expr,
        $high:expr, $low:expr, $tr_now:expr
    ) => {{
        let di_len = $di_len;
        let adx_len = $adx_len;
        let alpha = rma_alpha!($op, di_len); // the rma smoothing.
        let high = $op!(finite $high);
        let low = $op!(finite $low);
        let mut out = $mk!($op!(nan); na);
        if $op!(present high)
            && $op!(present low)
            && $op!(present *$prev_high)
            && $op!(present *$prev_low)
        {
            let up_move = $op!(sub high, *$prev_high);
            let down_move = $op!(sub *$prev_low, low);
            let plus = if $op!(gt up_move, down_move) && $op!(gt up_move, $op!(zero)) {
                up_move
            } else {
                $op!(zero)
            };
            let minus = if $op!(gt down_move, up_move) && $op!(gt down_move, $op!(zero)) {
                down_move
            } else {
                $op!(zero)
            };
            let tr_v = $tr_now;
            if $op!(present tr_v) {
                let str_ = $tr.$step(tr_v, di_len, alpha);
                let splus = $plus_dm.$step(plus, di_len, alpha);
                let sminus = $minus_dm.$step(minus, di_len, alpha);
                if $op!(present str_)
                    && $op!(present splus)
                    && $op!(present sminus)
                    && $op!(gt str_, $op!(zero))
                {
                    let plus_di = $op!(div $op!(mul $op!(hundred), splus), str_);
                    let minus_di = $op!(div $op!(mul $op!(hundred), sminus), str_);
                    let di_sum = $op!(add plus_di, minus_di);
                    // A zero DI sum makes DX na (leaves ADX untouched,
                    // like an na smoother input).
                    let adx_v = if $op!(gt di_sum, $op!(zero)) {
                        let dx = $op!(div
                            $op!(mul $op!(hundred), $op!(abs $op!(sub plus_di, minus_di))),
                            di_sum);
                        $adx.$step(dx, adx_len, alpha)
                    } else {
                        $op!(nan)
                    };
                    out = $mk!($op!(norm plus_di), $op!(norm minus_di), $op!(norm adx_v));
                }
            }
        }
        *$prev_high = high;
        *$prev_low = low;
        $ret!(out);
    }};
}

/// The `ta.rising` / `ta.falling` case of `window_value` after the push:
/// bool-valued, plain false during warm-up. When the window is full,
/// check whether the newest cell is above (`$rising`) or below
/// every earlier one. Returns from the enclosing function. `$ready`/`$get`
/// are the ring methods the dictionary pairs with.
macro_rules! rising_arm {
    ($op:ident, $ready:ident, $get:ident, $ring:expr, $cells:expr, $rising:expr) => {{
        if !$ring.$ready($cells) {
            return $op!(zero);
        }
        let last = $ring.cap() - 1;
        let current = $ring.$get($cells, last);
        let mut ok = true;
        let mut i = 0u32;
        while i < last {
            let prev = $ring.$get($cells, i);
            let good = if $rising {
                $op!(gt current, prev)
            } else {
                $op!(lt current, prev)
            };
            if !good {
                ok = false;
                break;
            }
            i += 1;
        }
        return $op!(bool_out ok);
    }};
}

/// The `ta.mode` case of `window_value` once the window is ready: the most
/// frequent value of the sorted scratch copy; ties resolve to the smallest.
/// `$sorted`/`$at` are the sorted copy and the scratch read the dictionary
/// pairs with.
macro_rules! mode_arm {
    ($op:ident, $sorted:ident, $at:ident, $ring:expr, $cells:expr, $scratch:expr) => {{
        // The most frequent value; ties resolve to the smallest.
        let len = $sorted($ring, $cells, $scratch);
        if len == 0 {
            return $op!(nan);
        }
        let first = $at($scratch, 0);
        let (mut best, mut best_len) = (first, 0usize);
        let (mut run_value, mut run_len) = (first, 0usize);
        let mut i = 0usize;
        while i < len {
            let x = $at($scratch, i);
            if $op!(feq x, run_value) {
                run_len += 1;
            } else {
                run_value = x;
                run_len = 1;
            }
            if run_len > best_len {
                best = run_value;
                best_len = run_len;
            }
            i += 1;
        }
        $op!(norm best)
    }};
}

/// The `ta.percentile_nearest_rank` case of `window_value` once the window
/// is ready: the smallest window value with at least `$p`% of the data at or
/// below it; percentage 0 selects the smallest value. `$p` is the percentage
/// float; `$sorted`/`$at` as for `mode_arm!`. The shipped `f64` engine uses
/// `percentile_nearest_rank_select_arm!`; this sorted form is the generic
/// (extracted) arm and the reference the selection is tested against.
#[cfg(any(test, feature = "aeneas"))]
macro_rules! percentile_nearest_rank_arm {
    (
        $op:ident, $sorted:ident, $at:ident, $ring:expr, $cells:expr, $scratch:expr,
        $p:expr
    ) => {{
        // Nearest rank: the smallest window value with at least p% of the
        // data at or below it; percentage 0 selects the smallest value.
        let p = $p;
        let len = $sorted($ring, $cells, $scratch);
        if len == 0 {
            return $op!(nan);
        }
        let rank = $op!(to_usize $op!(ceil $op!(mul $op!(div p, $op!(hundred)), $op!(from_usize len))));
        $op!(norm $at($scratch, rank.max(1) - 1))
    }};
}

/// The shipped `f64` form of `percentile_nearest_rank_arm!`: the same
/// rank, but the window is copied unsorted and only the one order
/// statistic the rank names is selected (`select_total`), in linear
/// rather than `n log n` time. `select_total` leaves at that index the cell
/// `sort_total` would, bit for bit, so the result is unchanged;
/// `percentile_nearest_rank_arm!` over the sorted copy stays the reference.
macro_rules! percentile_nearest_rank_select_arm {
    (
        $op:ident, $copied:ident, $select:ident, $at:ident, $ring:expr, $cells:expr,
        $scratch:expr, $p:expr
    ) => {{
        let p = $p;
        let len = $copied($ring, $cells, $scratch);
        if len == 0 {
            return $op!(nan);
        }
        let rank = $op!(to_usize $op!(ceil $op!(mul $op!(div p, $op!(hundred)), $op!(from_usize len))));
        let k = rank.max(1) - 1;
        if let Some(head) = $scratch.get_mut(..len) {
            $select(head, k);
        }
        $op!(norm $at($scratch, k))
    }};
}

/// The `ta.mom` / `ta.roc` case of `window_value` after the push: only the
/// window's endpoints are read, so na cells in between do not poison. `$mom`
/// selects `newest − oldest` over `100·(newest − oldest)/oldest`. Returns
/// from the enclosing function. `$get`/`$last` are the ring reads the
/// dictionary pairs with.
macro_rules! mom_roc_arm {
    ($op:ident, $get:ident, $last:ident, $ring:expr, $cells:expr, $mom:expr) => {{
        if !$ring.full() {
            return $op!(nan);
        }
        let oldest = $ring.$get($cells, 0);
        let newest = $ring.$last($cells);
        if !$op!(present oldest) || !$op!(present newest) {
            return $op!(nan);
        }
        return if $mom {
            $op!(norm $op!(sub newest, oldest))
        } else {
            $op!(norm $op!(div $op!(mul $op!(hundred), $op!(sub newest, oldest)), oldest))
        };
    }};
}

/// The `ta.wma` case of `window_value` once the window is ready: the
/// linearly weighted mean of the whole window. `$wml` is the weighted mean
/// the dictionary pairs with.
macro_rules! wma_arm {
    ($op:ident, $wml:ident, $ring:expr, $cells:expr, $count:expr) => {
        $op!(norm $wml($ring, $cells, $count))
    };
}

/// The `ta.cci` case of `window_value` once the window is ready:
/// `(source − sma) / (0.015 · mean absolute deviation)`; a flat window
/// divides by 0 → na. `$get`/`$last`/`$window_sum` are the ring reads and
/// window sum the dictionary pairs with; `$count`/`$n` the window length as
/// `u32` and float.
macro_rules! cci_arm {
    (
        $op:ident, $get:ident, $last:ident, $window_sum:ident, $ring:expr, $cells:expr,
        $count:expr, $n:expr
    ) => {{
        // (source - sma) / (0.015 * dev); a flat window divides by 0 → na.
        let mean = $op!(div $window_sum($ring, $cells), $n);
        let mut dev = $op!(zero);
        let mut i = 0u32;
        while i < $count {
            $op!(add_assign dev, $op!(abs $op!(sub $ring.$get($cells, i), mean)));
            i += 1;
        }
        $op!(div_assign dev, $n);
        $op!(norm $op!(div $op!(sub $ring.$last($cells), mean), $op!(mul $op!(lambert), dev)))
    }};
}

/// The `State::Cmo` arm (`ta.cmo(source, length)`): split the change from the
/// preceding call into a gain, `change >= 0 ? change : 0`, and a loss,
/// `change >= 0 ? 0 : -change`, and push each into its own window. The change
/// is na when either source is; it fails the comparison, so it pushes a zero
/// gain, and its loss is na and is not pushed. Once both windows are ready,
/// `100·(Σgain − Σloss)/(Σgain + Σloss)`; all-flat (0/0) → na. `$prev` is the
/// previous source (place); `$push`/`$ready`/`$sum` are the ring functions
/// the dictionary pairs with.
macro_rules! cmo_arm {
    (
        $op:ident, $push:ident, $ready:ident, $sum:ident, $prev:expr, $gains:expr,
        $losses:expr, $cells:expr, $source:expr
    ) => {{
        let source = $source;
        let change = if $op!(present source) && $op!(present *$prev) {
            $op!(sub source, *$prev)
        } else {
            $op!(nan)
        };
        *$prev = source;
        // Infinite sources can also subtract to na.
        let (gain, loss) = if !$op!(present change) {
            ($op!(zero), $op!(nan))
        } else if $op!(ge change, $op!(zero)) {
            (change, $op!(zero))
        } else {
            ($op!(zero), $op!(neg change))
        };
        $gains.$push($cells, gain);
        push_present!($op, $push, $losses, $cells, loss);
        if $gains.$ready($cells) && $losses.$ready($cells) {
            let up = $sum(*$gains, $cells);
            let down = $sum(*$losses, $cells);
            $op!(norm $op!(div $op!(mul $op!(hundred), $op!(sub up, down)), $op!(add up, down)))
        } else {
            $op!(nan)
        }
    }};
}

/// The `ta.percentile_linear_interpolation` case of `window_value` once the
/// window is ready: linear interpolation between the two nearest ranks over
/// rank positions `0 ..= n−1` (the inclusive method). `$p` is the percentage
/// float; `$sorted`/`$at` as for `mode_arm!`. The shipped `f64` engine uses
/// `percentile_linear_interpolation_select_arm!`; this sorted form is the
/// generic (extracted) arm and the reference the selection is tested against.
#[cfg(any(test, feature = "aeneas"))]
macro_rules! percentile_linear_interpolation_arm {
    (
        $op:ident, $sorted:ident, $at:ident, $ring:expr, $cells:expr, $scratch:expr,
        $p:expr
    ) => {{
        // Linear interpolation between the two nearest ranks over rank
        // positions 0 ..= n-1 (the inclusive method).
        let p = $p;
        let len = $sorted($ring, $cells, $scratch);
        if len == 0 {
            return $op!(nan);
        }
        let rank = $op!(mul $op!(div p, $op!(hundred)), $op!(from_usize (len - 1)));
        let lo = $op!(to_usize $op!(floor rank));
        let hi = $op!(to_usize $op!(ceil rank));
        let frac = $op!(sub rank, $op!(from_usize lo));
        $op!(norm $op!(add
            $at($scratch, lo),
            $op!(mul frac, $op!(sub $at($scratch, hi), $at($scratch, lo)))))
    }};
}

/// The shipped `f64` form of `percentile_linear_interpolation_arm!`: the
/// same ranks, but the window is copied unsorted and only the `floor` and
/// `ceil` ranks are selected with `$select2` (`select_pair_total`). An
/// index at or past the window length is not touched by the selection, so
/// it reads the same scratch cell the sorted form reads.
macro_rules! percentile_linear_interpolation_select_arm {
    (
        $op:ident, $copied:ident, $select2:ident, $at:ident, $ring:expr, $cells:expr,
        $scratch:expr, $p:expr
    ) => {{
        let p = $p;
        let len = $copied($ring, $cells, $scratch);
        if len == 0 {
            return $op!(nan);
        }
        let rank = $op!(mul $op!(div p, $op!(hundred)), $op!(from_usize (len - 1)));
        let lo = $op!(to_usize $op!(floor rank));
        let hi = $op!(to_usize $op!(ceil rank));
        let frac = $op!(sub rank, $op!(from_usize lo));
        if let Some(head) = $scratch.get_mut(..len) {
            $select2(head, lo, hi);
        }
        $op!(norm $op!(add
            $at($scratch, lo),
            $op!(mul frac, $op!(sub $at($scratch, hi), $at($scratch, lo)))))
    }};
}

/// The `State::Corr` arm (`ta.correlation(source1, source2, length)`): push
/// complete pairs only. Retain the time relationship of the two sources.
/// Once ready, calculate the Pearson correlation
/// mean-first. `$push`/`$ready`/`$get` are the pair-ring methods the
/// dictionary pairs with.
macro_rules! correlation_arm {
    (
        $op:ident, $push:ident, $ready:ident, $get:ident, $ring:expr, $cells:expr,
        $a:expr, $b:expr
    ) => {{
        let (a, b) = ($a, $b);
        if $op!(present a) && $op!(present b) {
            $ring.$push($cells, a, b);
        }
        if $ring.$ready($cells) {
            // Pearson correlation, computed mean-first to limit float
            // cancellation. A zero variance on either side is 0/0 → na.
            let n = $op!(from_u32 $ring.cap());
            let (mut mean_a, mut mean_b) = ($op!(zero), $op!(zero));
            let mut i = 0u32;
            while i < $ring.cap() {
                let (a, b) = $ring.$get($cells, i);
                $op!(add_assign mean_a, a);
                $op!(add_assign mean_b, b);
                i += 1;
            }
            $op!(div_assign mean_a, n);
            $op!(div_assign mean_b, n);
            let (mut cov, mut var_a, mut var_b) = ($op!(zero), $op!(zero), $op!(zero));
            i = 0;
            while i < $ring.cap() {
                let (a, b) = $ring.$get($cells, i);
                $op!(add_assign cov, $op!(mul $op!(sub a, mean_a), $op!(sub b, mean_b)));
                $op!(add_assign var_a, $op!(mul $op!(sub a, mean_a), $op!(sub a, mean_a)));
                $op!(add_assign var_b, $op!(mul $op!(sub b, mean_b), $op!(sub b, mean_b)));
                i += 1;
            }
            $op!(norm $op!(div cov, $op!(mul $op!(sqrt var_a), $op!(sqrt var_b))))
        } else {
            $op!(nan)
        }
    }};
}

/// The `State::Wpr` arm (`ta.wpr(length)`): push a present high and a present
/// low, each into its own window; once both are ready and the close present,
/// `100·(close − highest)/(highest − lowest)`. `$high`/`$low`/`$close` are
/// the raw reads (the arm applies `finite`); `$push`/`$ready`/`$get` are the
/// ring methods the dictionary pairs with.
macro_rules! wpr_arm {
    (
        $op:ident, $push:ident, $ready:ident, $get:ident, $highs:expr, $lows:expr,
        $cells:expr, $high:expr, $low:expr, $close:expr
    ) => {{
        push_present!($op, $push, $highs, $cells, $op!(finite $high));
        push_present!($op, $push, $lows, $cells, $op!(finite $low));
        let close = $op!(finite $close);
        if $highs.$ready($cells) && $lows.$ready($cells) && $op!(present close) {
            let mut hh = $op!(lowest);
            let mut ll = $op!(highest);
            let mut i = 0u32;
            while i < $highs.cap() {
                hh = $op!(max_raw hh, $highs.$get($cells, i));
                i += 1;
            }
            i = 0;
            while i < $lows.cap() {
                ll = $op!(min_raw ll, $lows.$get($cells, i));
                i += 1;
            }
            // Window extrema never return `-0.0`: a zero highest high is
            // `+0.0` on every target. (A zero `ll` needs no such step: it
            // only enters `hh - ll`, which is `hh` when `hh` is not zero
            // and a zero, so the quotient is na, when `hh` is zero too.)
            let hh = $op!(canon_zero hh);
            // 100 * (close - highest(high)) / (highest - lowest).
            $op!(norm $op!(div $op!(mul $op!(hundred), $op!(sub close, hh)), $op!(sub hh, ll)))
        } else {
            $op!(nan)
        }
    }};
}

/// The `ta.math_sum` case of `window_value` once the window is ready.
/// `$window_sum` is the window sum the dictionary pairs with.
macro_rules! math_sum_arm {
    ($op:ident, $window_sum:ident, $ring:expr, $cells:expr) => {
        $op!(norm $window_sum($ring, $cells))
    };
}

/// The `ta.swma` case of `window_value` once the (four-cell) window is
/// ready: weights 1, 2, 2, 1 over 6. `$at`/`$get` are the slice and ring
/// reads the dictionary pairs with.
macro_rules! swma_arm {
    ($op:ident, $at:ident, $get:ident, $ring:expr, $cells:expr, $count:expr) => {{
        // x[3]*1/6 + x[2]*2/6 + x[1]*2/6 + x[0]*1/6 (oldest → newest).
        let weights = [$op!(one), $op!(two), $op!(two), $op!(one)];
        let mut sum = $op!(zero);
        let mut i = 0u32;
        while i < $count && (i as usize) < weights.len() {
            $op!(add_assign sum, $op!(mul $at(&weights, i as usize), $ring.$get($cells, i)));
            i += 1;
        }
        $op!(norm $op!(div sum, $op!(six)))
    }};
}

/// The `ta.cog` case of `window_value` once the window is ready:
/// `−Σ source[i]·(i+1) / Σ source[i]` with `i = 0` the newest bar; a zero
/// window sum divides by zero → na. `$get`/`$window_sum` are the ring read
/// and window sum the dictionary pairs with.
macro_rules! cog_arm {
    ($op:ident, $get:ident, $window_sum:ident, $ring:expr, $cells:expr, $count:expr) => {{
        // -Σ source[i]·(i+1) / Σ source[i], where i = 0 is the newest observation;
        // a zero window sum divides by zero → na.
        let sum = $window_sum($ring, $cells);
        let mut num = $op!(zero);
        let mut j = 0u32;
        while j < $count {
            // Window is oldest → newest; the newest cell gets weight 1.
            $op!(add_assign num, $op!(mul $ring.$get($cells, j), $op!(from_u32 $count - j)));
            j += 1;
        }
        $op!(norm $op!(div $op!(neg num), sum))
    }};
}

/// The `ta.percentrank` case of `window_value` once the window is ready:
/// the percent of the `length` previous values `<=` the current one (the
/// window holds `length + 1` cells). `$get` is the ring read the dictionary
/// pairs with.
macro_rules! percent_rank_arm {
    ($op:ident, $get:ident, $ring:expr, $cells:expr, $count:expr) => {{
        // Percent of the `length` previous values <= the current value
        // (the window holds length + 1 cells).
        let last = $count - 1;
        let current = $ring.$get($cells, last);
        // Compare the prior values in time order across the ring boundary.
        let Some((first, second)) = $ring.history_slices($cells) else {
            return $op!(nan);
        };
        let mut hits = 0u32;
        let mut i = 0usize;
        while let Some(&value) = first.get(i) {
            hits += u32::from($op!(le value, current));
            i += 1;
        }
        i = 0;
        while let Some(&value) = second.get(i) {
            hits += u32::from($op!(le value, current));
            i += 1;
        }
        $op!(norm $op!(div $op!(mul $op!(hundred), $op!(from_u32 hits)), $op!(from_u32 last)))
    }};
}

/// The `ta.wvad` case of the `State::Stateless` arm:
/// `(close − open)/(high − low)·volume` per bar, na when any read is.
/// `$o`/`$h`/`$l`/`$c`/`$v` are the raw reads (the arm applies `finite`).
macro_rules! wvad_arm {
    ($op:ident, $o:expr, $h:expr, $l:expr, $c:expr, $v:expr) => {{
        let o = $op!(finite $o);
        let h = $op!(finite $h);
        let l = $op!(finite $l);
        let c = $op!(finite $c);
        let v = $op!(finite $v);
        if $op!(present o) && $op!(present h) && $op!(present l) && $op!(present c) && $op!(present v)
        {
            $op!(norm $op!(mul $op!(div $op!(sub c, o), $op!(sub h, l)), v))
        } else {
            $op!(nan)
        }
    }};
}

/// The `ta.iii` case of the `State::Stateless` arm:
/// `(2·close − high − low)/((high − low)·volume)` per bar, na when any read
/// is. `$h`/`$l`/`$c`/`$v` are the raw reads (the arm applies `finite`).
macro_rules! iii_arm {
    ($op:ident, $h:expr, $l:expr, $c:expr, $v:expr) => {{
        let h = $op!(finite $h);
        let l = $op!(finite $l);
        let c = $op!(finite $c);
        let v = $op!(finite $v);
        if $op!(present h) && $op!(present l) && $op!(present c) && $op!(present v) {
            $op!(norm $op!(div
                $op!(sub $op!(sub $op!(mul $op!(two), c), h), l),
                $op!(mul $op!(sub h, l), v)))
        } else {
            $op!(nan)
        }
    }};
}

/// The `State::Mfi` arm (`ta.mfi(source, length)`): the bar's up/down money
/// flows from the source change, pushed as a pair; once the window is
/// ready, `100 − 100/(1 + Σup/Σdown)`. `$prev` is the previous source
/// (place), `$source` the source operand, `$volume` the raw volume read (the
/// arm applies `finite`); `$push`/`$ready`/`$get` are the pair-ring methods
/// the dictionary pairs with.
macro_rules! mfi_arm {
    (
        $op:ident, $push:ident, $ready:ident, $get:ident, $prev:expr, $ring:expr, $cells:expr,
        $source:expr, $volume:expr
    ) => {{
        let source = $source;
        let volume = $op!(finite $volume);
        let (up, down) = if $op!(present source) && $op!(present volume) {
            // Money flows, split by the sign of the source change:
            // `volume * (change <= 0 ? 0 : src)` and
            // `volume * (change >= 0 ? 0 : src)`; an **na** change (first
            // bar, or after an na source) takes both else branches,
            // contributing `volume * src` to both flows.
            let change = if $op!(present *$prev) {
                $op!(sub source, *$prev)
            } else {
                $op!(nan)
            };
            let up = if $op!(present change) && $op!(le change, $op!(zero)) {
                $op!(zero)
            } else {
                source
            };
            let down = if $op!(present change) && $op!(ge change, $op!(zero)) {
                $op!(zero)
            } else {
                source
            };
            ($op!(mul volume, up), $op!(mul volume, down))
        } else {
            ($op!(nan), $op!(nan))
        };
        // The source change compares adjacent bars. Each money-flow sum,
        // like math.sum, counts present products. A missing row still
        // affects the next change without evicting an older flow.
        *$prev = source;
        if $op!(present up) && $op!(present down) {
            $ring.$push($cells, up, down);
        }
        if $ring.$ready($cells) {
            let (mut upper, mut lower) = ($op!(zero), $op!(zero));
            let mut i = 0u32;
            while i < $ring.cap() {
                let (u, d) = $ring.$get($cells, i);
                $op!(add_assign upper, u);
                $op!(add_assign lower, d);
                i += 1;
            }
            // lower == 0 → upper/lower = inf → mfi = 100; 0/0 → na.
            $op!(norm $op!(sub
                $op!(hundred),
                $op!(paren $op!(div $op!(hundred), $op!(add $op!(one), $op!(div upper, lower))))))
        } else {
            $op!(nan)
        }
    }};
}

/// The `State::VolumeIndex` arm (`ta.nvi` / `ta.pvi`): starting at 1, a
/// volume decrease (nvi, `$func` = `TaFunc::Nvi`) or increase (pvi) versus
/// the previous volume applies the close's rate of change; zero or na closes
/// carry the value. `$value`/`$prev_close`/`$prev_volume` are the state
/// places; `$close`/`$volume` the raw reads (the arm applies `finite`).
macro_rules! volume_index_arm {
    (
        $op:ident, $func:expr, $value:expr, $prev_close:expr, $prev_volume:expr, $close:expr,
        $volume:expr
    ) => {{
        let close = $op!(finite $close);
        let volume = $op!(finite $volume);
        // Starts at 1.0. The value is carried unchanged when either close is
        // zero or na; otherwise a volume decrease (nvi) or increase (pvi)
        // against the previous volume applies the close's rate of change.
        if $op!(present close)
            && $op!(present *$prev_close)
            && $op!(fne close, $op!(zero))
            && $op!(fne *$prev_close, $op!(zero))
        {
            let prev_vol = if $op!(present *$prev_volume) {
                *$prev_volume
            } else {
                $op!(zero)
            };
            let trigger = $op!(present volume)
                && match $func {
                    TaFunc::Nvi => $op!(lt volume, prev_vol),
                    TaFunc::Pvi => $op!(gt volume, prev_vol),
                    _ => false,
                };
            if trigger {
                let next = $op!(add
                    *$value,
                    $op!(mul
                        $op!(paren $op!(div $op!(sub close, *$prev_close), *$prev_close)),
                        *$value));
                if $op!(is_finite next) {
                    *$value = next;
                }
            }
        }
        *$prev_close = close;
        *$prev_volume = volume;
        $op!(norm *$value)
    }};
}

/// `mom_roc_arm!` over `generic_op`, with the `State::Window` push in front:
/// the extracted `ta.mom` (`mom`) / `ta.roc` arm.
#[cfg(feature = "aeneas")]
pub(crate) fn mom_roc_arm_generic<F: FloatOps>(
    ring: &mut Ring,
    cells: &mut [F],
    x: F,
    mom: bool,
) -> F {
    ring.push_generic(cells, x);
    let ring = *ring;
    let cells: &[F] = cells;
    mom_roc_arm!(generic_op, get_generic, last_generic, ring, cells, mom)
}

/// `wma_arm!` over `generic_op`, with the `State::Window` push and the
/// readiness check of `window_value` in front: the extracted `ta.wma` arm.
#[cfg(feature = "aeneas")]
pub(crate) fn wma_arm_generic<F: FloatOps>(ring: &mut Ring, cells: &mut [F], x: F) -> F {
    push_present!(generic_op, push_generic, ring, cells, x);
    let ring = *ring;
    let cells: &[F] = cells;
    if !ring.window_ready_generic(cells) {
        return F::nan();
    }
    wma_arm!(
        generic_op,
        weighted_mean_last_generic,
        ring,
        cells,
        ring.cap()
    )
}

/// `cci_arm!` over `generic_op`, with the `State::Window` push and the
/// readiness check of `window_value` in front: the extracted `ta.cci` arm.
#[cfg(feature = "aeneas")]
pub(crate) fn cci_arm_generic<F: FloatOps>(ring: &mut Ring, cells: &mut [F], x: F) -> F {
    if !generic_op!(present x) {
        return F::nan();
    }
    ring.push_generic(cells, x);
    let ring = *ring;
    let cells: &[F] = cells;
    if !ring.window_ready_generic(cells) {
        return F::nan();
    }
    let count = ring.cap();
    let n = F::from_u32(count);
    cci_arm!(
        generic_op,
        get_generic,
        last_generic,
        window_sum_generic,
        ring,
        cells,
        count,
        n
    )
}

/// `cmo_arm!` over `generic_op`: the extracted `ta.cmo` arm (`x` is `arg(0)`).
#[cfg(feature = "aeneas")]
pub(crate) fn cmo_arm_generic<F: FloatOps>(
    prev: &mut F,
    gains: &mut Ring,
    losses: &mut Ring,
    cells: &mut [F],
    x: F,
) -> F {
    cmo_arm!(
        generic_op,
        push_generic,
        window_ready_generic,
        window_sum_generic,
        prev,
        gains,
        losses,
        cells,
        x
    )
}

/// `percentile_linear_interpolation_arm!` over `generic_op`, with the
/// `State::Window` push and the readiness check of `window_value` in front:
/// the extracted `ta.percentile_linear_interpolation` arm (`p` the
/// percentage).
#[cfg(feature = "aeneas")]
pub(crate) fn percentile_linear_interpolation_arm_generic<F: FloatOps>(
    ring: &mut Ring,
    cells: &mut [F],
    scratch: &mut [F],
    x: F,
    p: F,
) -> F {
    ring.push_generic(cells, x);
    let ring = *ring;
    let cells: &[F] = cells;
    if !ring.window_ready_generic(cells) {
        return F::nan();
    }
    percentile_linear_interpolation_arm!(
        generic_op,
        sorted_window_generic,
        at_generic,
        ring,
        cells,
        scratch,
        p
    )
}

/// `correlation_arm!` over `generic_op`: the extracted `ta.correlation` arm
/// (`a`, `b` are `arg(0)`, `arg(1)`).
#[cfg(feature = "aeneas")]
pub(crate) fn correlation_arm_generic<F: FloatOps>(
    ring: &mut PairRing,
    cells: &mut [F],
    a: F,
    b: F,
) -> F {
    correlation_arm!(
        generic_op,
        push_generic,
        ready_generic,
        get_generic,
        ring,
        cells,
        a,
        b
    )
}

/// `wpr_arm!` over `generic_op`: the extracted `ta.wpr` arm (`high`, `low`,
/// `close` the raw reads at the bar).
#[cfg(feature = "aeneas")]
pub(crate) fn wpr_arm_generic<F: FloatOps>(
    highs: &mut Ring,
    lows: &mut Ring,
    cells: &mut [F],
    high: F,
    low: F,
    close: F,
) -> F {
    wpr_arm!(
        generic_op,
        push_generic,
        window_ready_generic,
        get_generic,
        highs,
        lows,
        cells,
        high,
        low,
        close
    )
}

/// `math_sum_arm!` over `generic_op`, with the `State::Window` push and the
/// readiness check of `window_value` in front: the extracted `ta.math_sum`
/// arm.
#[cfg(feature = "aeneas")]
pub(crate) fn math_sum_arm_generic<F: FloatOps>(ring: &mut Ring, cells: &mut [F], x: F) -> F {
    push_present!(generic_op, push_generic, ring, cells, x);
    let ring = *ring;
    let cells: &[F] = cells;
    if !ring.window_ready_generic(cells) {
        return F::nan();
    }
    math_sum_arm!(generic_op, window_sum_generic, ring, cells)
}

/// `swma_arm!` over `generic_op`, with the `State::Window` push and the
/// readiness check of `window_value` in front: the extracted `ta.swma` arm.
#[cfg(feature = "aeneas")]
pub(crate) fn swma_arm_generic<F: FloatOps>(ring: &mut Ring, cells: &mut [F], x: F) -> F {
    ring.push_generic(cells, x);
    let ring = *ring;
    let cells: &[F] = cells;
    if !ring.window_ready_generic(cells) {
        return F::nan();
    }
    swma_arm!(generic_op, at_generic, get_generic, ring, cells, ring.cap())
}

/// `cog_arm!` over `generic_op`, with the `State::Window` push and the
/// readiness check of `window_value` in front: the extracted `ta.cog` arm.
#[cfg(feature = "aeneas")]
pub(crate) fn cog_arm_generic<F: FloatOps>(ring: &mut Ring, cells: &mut [F], x: F) -> F {
    push_present!(generic_op, push_generic, ring, cells, x);
    let ring = *ring;
    let cells: &[F] = cells;
    if !ring.window_ready_generic(cells) {
        return F::nan();
    }
    cog_arm!(
        generic_op,
        get_generic,
        window_sum_generic,
        ring,
        cells,
        ring.cap()
    )
}

/// `percent_rank_arm!` over `generic_op`, with the `State::Window` push and
/// the readiness check of `window_value` in front: the extracted
/// `ta.percentrank` arm.
#[cfg(feature = "aeneas")]
pub(crate) fn percent_rank_arm_generic<F: FloatOps>(ring: &mut Ring, cells: &mut [F], x: F) -> F {
    ring.push_generic(cells, x);
    let ring = *ring;
    let cells: &[F] = cells;
    if !ring.window_ready_generic(cells) {
        return F::nan();
    }
    percent_rank_arm!(generic_op, get_generic, ring, cells, ring.cap())
}

/// `wvad_arm!` over `generic_op`: the extracted `ta.wvad` arm (the raw
/// `open`/`high`/`low`/`close`/`volume` reads at the bar).
#[cfg(feature = "aeneas")]
pub(crate) fn wvad_arm_generic<F: FloatOps>(o: F, h: F, l: F, c: F, v: F) -> F {
    wvad_arm!(generic_op, o, h, l, c, v)
}

/// `iii_arm!` over `generic_op`: the extracted `ta.iii` arm (the raw
/// `high`/`low`/`close`/`volume` reads at the bar).
#[cfg(feature = "aeneas")]
pub(crate) fn iii_arm_generic<F: FloatOps>(h: F, l: F, c: F, v: F) -> F {
    iii_arm!(generic_op, h, l, c, v)
}

/// `mfi_arm!` over `generic_op`: the extracted `ta.mfi` arm (`source` is
/// `arg(0)`, `volume` the raw `volume(bar)` read).
#[cfg(feature = "aeneas")]
pub(crate) fn mfi_arm_generic<F: FloatOps>(
    prev: &mut F,
    ring: &mut PairRing,
    cells: &mut [F],
    source: F,
    volume: F,
) -> F {
    mfi_arm!(
        generic_op,
        push_generic,
        ready_generic,
        get_generic,
        prev,
        ring,
        cells,
        source,
        volume
    )
}

/// `volume_index_arm!` over `generic_op`: the extracted `ta.nvi` / `ta.pvi`
/// arm (`close`/`volume` the raw reads at the bar).
#[cfg(feature = "aeneas")]
pub(crate) fn volume_index_arm_generic<F: FloatOps>(
    ta_func: TaFunc,
    value: &mut F,
    prev_close: &mut F,
    prev_volume: &mut F,
    close: F,
    volume: F,
) -> F {
    volume_index_arm!(
        generic_op,
        ta_func,
        value,
        prev_close,
        prev_volume,
        close,
        volume
    )
}

/// `vwma_independent_arm!` over `generic_op`: the extracted `ta.vwma` arm,
/// the shipped `State::VwmaIndependent` arm (`weighted`/`volumes` the two
/// windows `PairRing::independent_windows` makes, `x` is `arg(0)`, `volume`
/// the raw `volume(bar)` read).
#[cfg(feature = "aeneas")]
pub(crate) fn vwma_arm_generic<F: FloatOps>(
    weighted: &mut Ring,
    volumes: &mut Ring,
    cells: &mut [F],
    x: F,
    volume: F,
) -> F {
    vwma_independent_arm!(
        generic_op,
        push_generic,
        window_ready_generic,
        window_sum_generic,
        weighted,
        volumes,
        cells,
        x,
        volume
    )
}

/// `hma_arm!` over `generic_op`: the extracted `ta.hma` arm.
#[cfg(feature = "aeneas")]
pub(crate) fn hma_arm_generic<F: FloatOps>(
    src: &mut Ring,
    inter: &mut Ring,
    cells: &mut [F],
    x: F,
) -> F {
    hma_arm!(
        generic_op,
        push_generic,
        window_ready_generic,
        last_window_ready_generic,
        weighted_mean_last_generic,
        src,
        inter,
        cells,
        x
    )
}

/// `dmi_arm!` over `generic_op`: the extracted `ta.dmi` arm,
/// `(+DI, −DI, ADX)`. `di_len`, `adx_len` are the clamped lengths; `high`,
/// `low` the raw reads at the bar and `prev_close` the raw `close(bar - 1)`
/// (ignored when `first`).
#[cfg(feature = "aeneas")]
#[allow(clippy::too_many_arguments)]
pub(crate) fn dmi_arm_generic<F: FloatOps>(
    prev_high: &mut F,
    prev_low: &mut F,
    tr: &mut Smoother<F>,
    plus_dm: &mut Smoother<F>,
    minus_dm: &mut Smoother<F>,
    adx: &mut Smoother<F>,
    di_len: u32,
    adx_len: u32,
    high: F,
    low: F,
    first: bool,
    prev_close: F,
) -> (F, F, F) {
    dmi_arm!(
        generic_op,
        out_tuple,
        value_return,
        step_generic,
        prev_high,
        prev_low,
        tr,
        plus_dm,
        minus_dm,
        adx,
        di_len,
        adx_len,
        high,
        low,
        true_range_generic(high, low, first, prev_close, false)
    )
}

/// `rising_arm!` over `generic_op`, with the `State::Window` push in front:
/// the extracted `ta.rising` (`rising`) / `ta.falling` arm.
#[cfg(feature = "aeneas")]
pub(crate) fn rising_arm_generic<F: FloatOps>(
    ring: &mut Ring,
    cells: &mut [F],
    x: F,
    rising: bool,
) -> F {
    if !generic_op!(present x) {
        return generic_op!(zero);
    }
    ring.push_generic(cells, x);
    let ring = *ring;
    let cells: &[F] = cells;
    rising_arm!(
        generic_op,
        window_ready_generic,
        get_generic,
        ring,
        cells,
        rising
    )
}

/// `mode_arm!` over `generic_op`, with the `State::Window` push and the
/// readiness check of `window_value` in front: the extracted `ta.mode` arm
/// (both source types).
#[cfg(feature = "aeneas")]
pub(crate) fn mode_arm_generic<F: FloatOps>(
    ring: &mut Ring,
    cells: &mut [F],
    scratch: &mut [F],
    x: F,
) -> F {
    push_present!(generic_op, push_generic, ring, cells, x);
    let ring = *ring;
    let cells: &[F] = cells;
    if !ring.window_ready_generic(cells) {
        return F::nan();
    }
    mode_arm!(
        generic_op,
        sorted_window_generic,
        at_generic,
        ring,
        cells,
        scratch
    )
}

/// `percentile_nearest_rank_arm!` over `generic_op`, with the
/// `State::Window` push and the readiness check of `window_value` in front:
/// the extracted `ta.percentile_nearest_rank` arm (`p` the percentage).
#[cfg(feature = "aeneas")]
pub(crate) fn percentile_nearest_rank_arm_generic<F: FloatOps>(
    ring: &mut Ring,
    cells: &mut [F],
    scratch: &mut [F],
    x: F,
    p: F,
) -> F {
    ring.push_generic(cells, x);
    let ring = *ring;
    let cells: &[F] = cells;
    if !ring.window_ready_generic(cells) {
        return F::nan();
    }
    percentile_nearest_rank_arm!(
        generic_op,
        sorted_window_generic,
        at_generic,
        ring,
        cells,
        scratch,
        p
    )
}

/// Generic twins of the scalar and offset windows, for the extraction.
#[cfg(feature = "aeneas")]
pub(crate) fn extremum_short_arm_generic<F: FloatOps>(
    ring: &mut Ring,
    cells: &mut [F],
    x: F,
    highest: bool,
    bar: u32,
) -> F {
    short_extreme!(
        generic_op,
        push_generic,
        get_generic,
        ring,
        cells,
        x,
        bar,
        highest,
        ExtremeResult::Value
    )
}

#[cfg(feature = "aeneas")]
pub(crate) fn extremum_bars_short_arm_generic<F: FloatOps>(
    ring: &mut Ring,
    cells: &mut [F],
    x: F,
    highest: bool,
    bar: u32,
) -> F {
    short_extreme!(
        generic_op,
        push_generic,
        get_generic,
        ring,
        cells,
        x,
        bar,
        highest,
        ExtremeResult::Offset
    )
}

#[cfg(feature = "aeneas")]
pub(crate) fn window_extremum_arm_generic<F: FloatOps>(
    window: &mut crate::arena::ExtremumWindow,
    cells: &mut [F],
    x: F,
    highest: bool,
    bars: bool,
    bar: u32,
) -> F {
    queued_extreme!(
        generic_op,
        push_generic,
        get_generic,
        push_generic,
        window,
        cells,
        x,
        bar,
        highest,
        bars
    )
}

window_sum_fn!(
    f64_op,
    f64,
    get,
    /// The plain window sum, oldest to newest (`Iterator::sum`'s fold order).
    fn window_sum[]
);

#[cfg(feature = "aeneas")]
window_sum_fn!(
    generic_op,
    F,
    get_generic,
    /// `window_sum_fn!` over `generic_op`.
    pub(crate) fn window_sum_generic[F: FloatOps]
);

sorted_window_fn!(
    f64,
    get,
    sort_total,
    /// Copy the (na-free, full) window into `scratch` and sort it ascending.
    /// Returns the number of cells written, which is 0 when the scratch region
    /// is too small — impossible for a planned layout, and na-safe if it ever is.
    fn sorted_window[]
);

/// The no-op "sort" `copied_window` passes to `sorted_window_fn!`.
#[inline(always)]
fn leave_unsorted(_: &mut [f64]) {}

sorted_window_fn!(
    f64,
    get,
    leave_unsorted,
    /// Copy the (na-free, full) window into `scratch` without sorting it, for
    /// arms that select one order statistic. Returns the number of cells
    /// written, 0 when the scratch region is too small (as `sorted_window`).
    fn copied_window[]
);

#[cfg(feature = "aeneas")]
sorted_window_fn!(
    F,
    get_generic,
    sort_total_generic,
    /// `sorted_window_fn!` over the generic ring read and heapsort.
    pub(crate) fn sorted_window_generic[F: FloatOps]
);

at_fn!(
    f64_op,
    f64,
    #[inline]
    fn at[]
);

#[cfg(feature = "aeneas")]
at_fn!(
    generic_op,
    F,
    /// `at_fn!` over `generic_op`.
    pub(crate) fn at_generic[F: FloatOps]
);

/// The engine for one program run: one [`State`] per declaration over a
/// shared cell array.
///
/// Both regions are sized by [`crate::Layout::plan`] from the same
/// declarations, so construction cannot under-allocate; a short slice
/// degrades to na rather than panicking.
pub struct Engine<'a> {
    decls: &'a [Decl],
    states: &'a mut [State],
    cells: &'a mut [f64],
    scratch: &'a mut [f64],
}

impl<'a> Engine<'a> {
    /// Bind regions that already hold initialized state — the per-bar path,
    /// where re-initializing would erase the history the engine exists to
    /// carry.
    pub fn bind(
        decls: &'a [Decl],
        states: &'a mut [State],
        cells: &'a mut [f64],
        scratch: &'a mut [f64],
    ) -> Engine<'a> {
        Engine {
            decls,
            states,
            cells,
            scratch,
        }
    }

    /// Bind and initialize every site's state, assigning each its slice of
    /// `cells`. Also the reset path: calling it again on the same regions is
    /// exactly "a fresh run over the same program".
    pub fn init(
        decls: &'a [Decl],
        states: &'a mut [State],
        cells: &'a mut [f64],
        scratch: &'a mut [f64],
    ) -> Engine<'a> {
        let mut engine = Engine::bind(decls, states, cells, scratch);
        engine.reset();
        engine
    }

    /// Re-initialize every site (a fresh run over the same program).
    pub fn reset(&mut self) {
        // Each site's base is the saturating prefix sum of `cells_for`; the
        // reset itself lives in `reset_region` so it can be extracted.
        crate::state::reset_region(self.decls, self.states, self.cells);
        for state in self.states.iter_mut().take(self.decls.len()) {
            if let State::WindowPair { ring } = *state {
                *state = match ring.independent_windows() {
                    Some((weighted, volumes)) => State::VwmaIndependent { weighted, volumes },
                    None => State::Invalid,
                };
            }
        }
    }

    /// Advance site `index` with this bar's operands (in argument order;
    /// unused trailing operands are ignored) and return its value.
    ///
    /// `None` means the declaration is not advanceable — a slot-based
    /// function in the engine table, which the program validator rejects before
    /// a program can reach here.
    pub fn advance<L: Lanes>(
        &mut self,
        index: u32,
        args: [f64; 3],
        lanes: &L,
        bar: u32,
    ) -> Option<Out> {
        let Engine {
            decls,
            states,
            cells,
            scratch,
        } = self;
        let decl = decls.get(index as usize)?;
        let func = decl.func()?;
        let state = states.get_mut(index as usize)?;
        advance_state(func, decl, state, args, lanes, bar, cells, scratch)
    }

    /// The states, for the interpreter's own inspection in tests.
    pub fn states(&self) -> &[State] {
        self.states
    }
}

/// The advance rules proper, split out so [`Engine::advance`] can hand it
/// disjoint borrows of the state and the cell array.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn advance_state<L: Lanes>(
    func: TaFunc,
    decl: &Decl,
    state: &mut State,
    args: [f64; 3],
    lanes: &L,
    bar: u32,
    cells: &mut [f64],
    scratch: &mut [f64],
) -> Option<Out> {
    let arg = |i: usize| args.get(i).copied().unwrap_or(f64::NAN);
    // A bool operand arrives as 0.0/1.0/NaN; an na condition is false
    // (consistent with `if`).
    let cond = |i: usize| arg(i) == 1.0;
    let value = match state {
        State::Invalid => return None,

        State::TimeframeChange { prev_bucket } => {
            timeframe_change_step!(prev_bucket, decl.param(0), lanes.time_ms(bar), changed);
            f64_op!(bool_out changed)
        }

        State::Fixnan { last } => fixnan_arm!(f64_op, last, arg(0)),

        State::Window { ring } => match func {
            TaFunc::Highest | TaFunc::Lowest | TaFunc::HighestBars | TaFunc::LowestBars => {
                let kind = if matches!(func, TaFunc::HighestBars | TaFunc::LowestBars) {
                    ExtremeResult::Offset
                } else {
                    ExtremeResult::Value
                };
                short_extreme!(
                    f64_op,
                    push,
                    get,
                    ring,
                    cells,
                    arg(0),
                    bar,
                    matches!(func, TaFunc::Highest | TaFunc::HighestBars),
                    kind
                )
            }
            // Comparisons require today's price. A missing observation
            // leaves the preceding values in place for the next call.
            TaFunc::Rising | TaFunc::Falling if arg(0).is_nan() => 0.0,
            // A missing current price makes the CCI numerator unavailable.
            // Retain the existing window for the next present price.
            TaFunc::Cci if arg(0).is_nan() => f64::NAN,
            TaFunc::Wma
            | TaFunc::Median
            | TaFunc::MedianInt
            | TaFunc::Mode
            | TaFunc::ModeInt
            | TaFunc::Range
            | TaFunc::RangeInt
            | TaFunc::MathSum
            | TaFunc::Cog
            | TaFunc::Bbw
            | TaFunc::Dev
            | TaFunc::Stdev
            | TaFunc::Variance => {
                push_present!(f64_op, push, ring, cells, arg(0));
                window_value(func, decl, *ring, cells, scratch)
            }
            _ => {
                ring.push(cells, arg(0));
                window_value(func, decl, *ring, cells, scratch)
            }
        },

        State::WindowExtremum { window } => queued_extreme!(
            f64_op,
            push,
            get,
            push,
            window,
            cells,
            arg(0),
            bar,
            matches!(func, TaFunc::Highest | TaFunc::HighestBars),
            matches!(func, TaFunc::HighestBars | TaFunc::LowestBars)
        ),

        State::WindowPair { ring } => vwma_arm!(
            f64_op,
            push,
            ready,
            get,
            ring,
            cells,
            arg(0),
            lanes.volume(bar)
        ),

        State::VwmaIndependent { weighted, volumes } => {
            vwma_independent(weighted, volumes, cells, arg(0), lanes.volume(bar))
        }

        State::Hma { src, inter } => hma_arm!(
            f64_op,
            push,
            window_ready,
            last_window_ready,
            weighted_mean_last,
            src,
            inter,
            cells,
            arg(0)
        ),

        State::Smooth { s } => {
            let length = length_of(decl);
            smooth_arm!(
                f64_op,
                s,
                step,
                func,
                length,
                arg(0),
                true_range(lanes, bar, true)
            )
        }

        State::Rsi { prev, up, down } => {
            let length = length_of(decl);
            rsi_arm!(f64_op, prev, up, down, step, arg(0), length)
        }

        State::Stateless => match func {
            // ta.wvad: (close - open) / (high - low) * volume, per bar.
            TaFunc::Wvad => wvad_arm!(
                f64_op,
                lanes.open(bar),
                lanes.high(bar),
                lanes.low(bar),
                lanes.close(bar),
                lanes.volume(bar)
            ),
            // ta.iii: (2*close - high - low) / ((high - low) * volume).
            TaFunc::Iii => iii_arm!(
                f64_op,
                lanes.high(bar),
                lanes.low(bar),
                lanes.close(bar),
                lanes.volume(bar)
            ),
            // ta.tr(handle_na): computed from market data, no state.
            _ => {
                let handle_na = decl.param(0).unwrap_or(0) != 0;
                tr_arm!(f64_op, true_range(lanes, bar, handle_na))
            }
        },

        State::Cum { total } => cum_arm!(f64_op, total, arg(0)),

        // ta.max / ta.min: all-time running extremum. An na input is ignored;
        // the result is na until the first non-na input has been seen.
        State::Extremum { value } => {
            extremum_arm!(f64_op, value, *value, arg(0), func == TaFunc::Max)
        }

        State::Cross {
            prev_a,
            prev_b,
            seen,
        } => cross_arm!(f64_op, func, prev_a, prev_b, seen, arg(0), arg(1)),

        State::BarsSince { since } => barssince_arm!(f64_op, since, cond(0)),

        State::ValueWhen { vals } => {
            valuewhen_arm!(f64_op, push, get, vals, cells, cond(0), arg(1))
        }

        State::Corr { ring } => {
            correlation_arm!(f64_op, push, ready, get, ring, cells, arg(0), arg(1))
        }

        State::Stoch { highs, lows, last } => stoch_arm!(
            f64_op,
            push,
            window_ready,
            get,
            highs,
            lows,
            last,
            cells,
            arg(0),
            arg(1),
            arg(2)
        ),

        State::Cmo {
            prev,
            gains,
            losses,
        } => cmo_arm!(
            f64_op,
            push,
            window_ready,
            window_sum,
            prev,
            gains,
            losses,
            cells,
            arg(0)
        ),

        State::Mfi { prev, ring } => mfi_arm!(
            f64_op,
            push,
            ready,
            get,
            prev,
            ring,
            cells,
            arg(0),
            lanes.volume(bar)
        ),

        State::Wpr { highs, lows } => wpr_arm!(
            f64_op,
            push,
            window_ready,
            get,
            highs,
            lows,
            cells,
            lanes.high(bar),
            lanes.low(bar),
            lanes.close(bar)
        ),

        State::Obv { total, prev_close } => obv_arm!(
            f64_op,
            total,
            prev_close,
            lanes.close(bar),
            lanes.volume(bar)
        ),

        State::AccDist { total } => accdist_arm!(
            f64_op,
            total,
            lanes.high(bar),
            lanes.low(bar),
            lanes.close(bar),
            lanes.volume(bar)
        ),

        State::VolumeIndex {
            value,
            prev_close,
            prev_volume,
        } => volume_index_arm!(
            f64_op,
            func,
            value,
            prev_close,
            prev_volume,
            lanes.close(bar),
            lanes.volume(bar)
        ),

        State::Pvt { total, prev_close } => pvt_arm!(
            f64_op,
            total,
            prev_close,
            lanes.close(bar),
            lanes.volume(bar)
        ),

        State::Wad { total, prev_close } => wad_arm!(
            f64_op,
            total,
            prev_close,
            lanes.high(bar),
            lanes.low(bar),
            lanes.close(bar)
        ),

        State::Vwap {
            pv,
            p2v,
            vol,
            active,
        } if func != TaFunc::VwapBands => vwap_arm!(
            f64_op,
            advance_vwap_segment,
            pv,
            p2v,
            vol,
            active,
            vwap_source(func, args, lanes, bar),
            lanes.volume(bar),
            matches!(func, TaFunc::VwapAnchored) && cond(1)
        ),

        State::Sar { s } => sar_arm!(
            f64_op,
            out_scalar_return,
            s,
            f64::from_bits(decl.param(0).unwrap_or(0) as u64),
            f64::from_bits(decl.param(1).unwrap_or(0) as u64),
            f64::from_bits(decl.param(2).unwrap_or(0) as u64),
            lanes.high(bar),
            lanes.low(bar),
            lanes.close(bar)
        ),

        State::Tsi {
            prev,
            pc_long,
            pc_short,
            abs_long,
            abs_short,
        } => tsi_arm!(
            f64_op,
            step,
            prev,
            pc_long,
            pc_short,
            abs_long,
            abs_short,
            arg(0),
            param_len(decl, 0),
            param_len(decl, 1)
        ),

        State::Keltner { basis, range_ema } if func == TaFunc::Kcw => kcw_ratio(
            basis,
            range_ema,
            length_of(decl),
            f64::from_bits(decl.param(1).unwrap_or(0) as u64),
            arg(0),
            bar_span(lanes, bar, decl.param(2).unwrap_or(1) != 0),
        ),

        State::Pivot { ring } => pivot_extreme!(
            f64_op,
            push,
            get,
            ring,
            cells,
            arg(0),
            bar,
            func == TaFunc::PivotHigh,
            decl.param(1).unwrap_or(1).clamp(0, 100_000) as u32
        ),

        // ------------------------------------------------------------------
        // Tuple-returning functions.
        // ------------------------------------------------------------------
        State::Macd { fast, slow, signal } => macd_arm!(
            f64_op,
            out_return,
            step,
            ema_alpha,
            fast,
            slow,
            signal,
            param_len(decl, 0),
            param_len(decl, 1),
            param_len(decl, 2),
            arg(0)
        ),

        State::Bb { ring } => bb_arm!(
            f64_op,
            out_return,
            push,
            window_ready,
            get,
            window_sum,
            ring,
            cells,
            arg(0),
            length_of(decl),
            f64::from_bits(decl.param(1).unwrap_or(0) as u64)
        ),

        State::Keltner { basis, range_ema } => kc_arm!(
            f64_op,
            out_return,
            step_if,
            ema_alpha,
            basis,
            range_ema,
            length_of(decl),
            f64::from_bits(decl.param(1).unwrap_or(0) as u64),
            use_tr = decl.param(2).unwrap_or(1) != 0,
            bar_span(lanes, bar, use_tr),
            arg(0)
        ),

        State::Dmi {
            prev_high,
            prev_low,
            tr,
            plus_dm,
            minus_dm,
            adx,
        } => dmi_arm!(
            f64_op,
            out_value,
            out_some_return,
            step,
            prev_high,
            prev_low,
            tr,
            plus_dm,
            minus_dm,
            adx,
            param_len(decl, 0),
            param_len(decl, 1),
            lanes.high(bar),
            lanes.low(bar),
            true_range(lanes, bar, false)
        ),

        State::Supertrend {
            atr,
            bands_seeded,
            prev_upper,
            prev_lower,
            prev_supertrend,
            prev_direction,
        } => supertrend_arm!(
            f64_op,
            out_return,
            out_return,
            step,
            atr,
            bands_seeded,
            prev_upper,
            prev_lower,
            prev_supertrend,
            prev_direction,
            param_len(decl, 1),
            f64::from_bits(decl.param(0).unwrap_or(0) as u64),
            true_range(lanes, bar, true),
            lanes.high(bar),
            lanes.low(bar),
            lanes.close(bar),
            bar == 0,
            lanes.close(bar - 1)
        ),

        // The only remaining arm is `ta.vwap(source, anchor, stdev_mult)`.
        State::Vwap {
            pv,
            p2v,
            vol,
            active,
        } => vwap_bands_arm!(
            f64_op,
            out_return,
            advance_vwap_segment,
            pv,
            p2v,
            vol,
            active,
            vwap_source(func, args, lanes, bar),
            lanes.volume(bar),
            cond(1),
            arg(2)
        ),
    };
    Some(Out::scalar(value))
}

/// 2 / (length + 1) — the ema alpha shared by macd and kc.
fn ema_alpha(length: u32) -> f64 {
    2.0 / (f64::from(length) + 1.0)
}

/// Const param `i` as a clamped window length.
fn param_len(decl: &Decl, i: usize) -> u32 {
    decl.param(i).unwrap_or(1).clamp(1, 100_000) as u32
}

step_if_fn!(
    f64_op,
    f64,
    step,
    /// Advance a smoother only for a present input (an na input leaves the
    /// recursion untouched and yields na).
    fn step_if[](Smoother)
);

#[cfg(feature = "aeneas")]
step_if_fn!(
    generic_op,
    F,
    step_generic,
    /// `step_if_fn!` over `generic_op`.
    pub(crate) fn step_if_generic[F: FloatOps](Smoother<F>)
);

bar_span_fn!(
    f64_op,
    f64,
    /// `ta.kc`/`ta.kcw`'s bar range: the true range (`handle_na` = false, so bar 0
    /// is na) or `high − low`, per `useTrueRange`.
    fn bar_span[L: Lanes](lanes: &L, bar: u32)
    { tr: true_range(lanes, bar, false), high: lanes.high(bar), low: lanes.low(bar) }
);

#[cfg(feature = "aeneas")]
bar_span_fn!(
    generic_op,
    F,
    /// `bar_span_fn!` over `generic_op`: from the raw reads `high(bar)`,
    /// `low(bar)`, `close(bar - 1)` (ignored when `first`).
    pub(crate) fn bar_span_generic[F: FloatOps](h: F, l: F, first: bool, pc: F)
    { tr: true_range_generic(h, l, first, pc, false), high: h, low: l }
);

vwap_source_fn!(
    f64_op,
    f64,
    fn vwap_source[L: Lanes](func: TaFunc, args: [f64; 3], lanes: &L, bar: u32)
    {
        use_src: matches!(
            func,
            TaFunc::VwapSource | TaFunc::VwapAnchored | TaFunc::VwapBands
        ),
        src: args.first().copied().unwrap_or(f64::NAN),
        high: lanes.high(bar),
        low: lanes.low(bar),
        close: lanes.close(bar)
    }
);

#[cfg(feature = "aeneas")]
vwap_source_fn!(
    generic_op,
    F,
    /// `vwap_source_fn!` over `generic_op`: from `use_src` (the tag takes a
    /// source argument), the source argument and the raw reads `high(bar)`,
    /// `low(bar)`, `close(bar)`.
    pub(crate) fn vwap_source_generic[F: FloatOps](use_src: bool, src: F, h: F, l: F, c: F)
    { use_src: use_src, src: src, high: h, low: l, close: c }
);

vwap_segment_fn!(
    f64_op,
    f64,
    /// Returns `(pushed value, segment mean)`; the mean is na when the segment
    /// has no volume yet.
    fn advance_vwap_segment[]
);

#[cfg(feature = "aeneas")]
vwap_segment_fn!(
    generic_op,
    F,
    /// `vwap_segment_fn!` over `generic_op`.
    pub(crate) fn advance_vwap_segment_generic[F: FloatOps]
);

/// Compute a pure window function's value after its ring has been advanced.
#[allow(clippy::too_many_lines)]
fn window_value(func: TaFunc, decl: &Decl, ring: Ring, cells: &[f64], scratch: &mut [f64]) -> f64 {
    // mom/roc only need the window's endpoints; na cells in between do not
    // poison (the formula never reads them).
    if matches!(func, TaFunc::Mom | TaFunc::Roc) {
        mom_roc_arm!(f64_op, get, last, ring, cells, func == TaFunc::Mom);
    }

    // The current observation is present. The comparison still needs
    // length earlier observations and returns false during warm-up.
    if matches!(func, TaFunc::Rising | TaFunc::Falling) {
        rising_arm!(
            f64_op,
            window_ready,
            get,
            ring,
            cells,
            func == TaFunc::Rising
        );
    }

    if !ring.window_ready(cells) {
        return f64::NAN;
    }
    let count = ring.cap();
    let n = f64::from(count);
    match func {
        TaFunc::MathSum => math_sum_arm!(f64_op, window_sum, ring, cells),
        TaFunc::Wma => wma_arm!(f64_op, weighted_mean_last, ring, cells, count),
        TaFunc::Swma => swma_arm!(f64_op, at, get, ring, cells, count),
        TaFunc::Alma => alma_arm!(
            f64_op,
            get,
            ring,
            cells,
            count,
            n,
            f64::from_bits(decl.param(1).unwrap_or(0) as u64),
            f64::from_bits(decl.param(2).unwrap_or(0) as u64),
            decl.param(3).unwrap_or(0) != 0
        ),
        TaFunc::Stdev | TaFunc::Variance | TaFunc::Dev => stdev_arm!(
            f64_op,
            get,
            window_sum,
            ring,
            cells,
            count,
            n,
            func == TaFunc::Dev,
            func == TaFunc::Variance,
            decl.param(1).unwrap_or(1) != 0
        ),
        TaFunc::Linreg => linreg_arm!(
            f64_op,
            get,
            ring,
            cells,
            count,
            n,
            decl.param(1).unwrap_or(0)
        ),
        TaFunc::Cci => cci_arm!(f64_op, get, last, window_sum, ring, cells, count, n),
        TaFunc::Cog => cog_arm!(f64_op, get, window_sum, ring, cells, count),
        TaFunc::Median | TaFunc::MedianInt => median_select_arm!(
            f64_op,
            copied_window,
            select_pair_total,
            at,
            ring,
            cells,
            scratch
        ),
        TaFunc::Mode | TaFunc::ModeInt => {
            mode_arm!(f64_op, sorted_window, at, ring, cells, scratch)
        }
        TaFunc::PercentileLinearInterpolation => percentile_linear_interpolation_select_arm!(
            f64_op,
            copied_window,
            select_pair_total,
            at,
            ring,
            cells,
            scratch,
            f64::from_bits(decl.param(1).unwrap_or(0) as u64)
        ),
        TaFunc::PercentileNearestRank => percentile_nearest_rank_select_arm!(
            f64_op,
            copied_window,
            select_total,
            at,
            ring,
            cells,
            scratch,
            f64::from_bits(decl.param(1).unwrap_or(0) as u64)
        ),
        TaFunc::PercentRank => percent_rank_arm!(f64_op, get, ring, cells, count),
        TaFunc::Range | TaFunc::RangeInt => range_arm!(f64_op, get, ring, cells, count),
        TaFunc::Rci => rci_arm!(
            f64_op,
            sorted_window,
            tie_block,
            get,
            ring,
            cells,
            scratch,
            tie_at,
            count,
            n
        ),
        TaFunc::Bbw => bbw_arm!(
            f64_op,
            get,
            window_sum,
            ring,
            cells,
            count,
            n,
            f64::from_bits(decl.param(1).unwrap_or(0) as u64)
        ),
        _ => f64::NAN,
    }
}

/// The sorted rank arms the shipped selection replaced (`ta.median` in both
/// source types, `ta.percentile_linear_interpolation`,
/// `ta.percentile_nearest_rank`), over the same ring, cells and scratch as
/// `window_value`: the reference the selection is tested against bit for
/// bit. The ring must already hold a ready window.
#[cfg(test)]
fn sorted_rank_reference(
    func: TaFunc,
    decl: &Decl,
    ring: Ring,
    cells: &[f64],
    scratch: &mut [f64],
) -> f64 {
    let p = f64::from_bits(decl.param(1).unwrap_or(0) as u64);
    match func {
        TaFunc::Median | TaFunc::MedianInt => {
            median_arm!(f64_op, sorted_window, at, ring, cells, scratch)
        }
        TaFunc::PercentileLinearInterpolation => {
            percentile_linear_interpolation_arm!(f64_op, sorted_window, at, ring, cells, scratch, p)
        }
        TaFunc::PercentileNearestRank => {
            percentile_nearest_rank_arm!(f64_op, sorted_window, at, ring, cells, scratch, p)
        }
        _ => f64::NAN,
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use crate::state::Smoother;
    use crate::{Decl, TaFunc};
    use std::{vec, vec::Vec};

    /// Bit equality, except that any two NaNs agree (Rust leaves the NaN
    /// payload of arithmetic unspecified; see `state::tests::same_f64`).
    fn same_f64(a: f64, b: f64) -> bool {
        a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan())
    }

    /// The shipped selection arms (`ta.median` float and int,
    /// `ta.percentile_linear_interpolation`, `ta.percentile_nearest_rank`)
    /// return, bit for bit, what the sorted arms they replaced return:
    /// lengths 1, 2, 3, 4, 5, 16, 17, 50, 257 and 2,000 (even and odd
    /// medians); percentages 0, 100, integral, fractional, above 100, below
    /// 0, NaN and ±∞; windows with ties, signed zeros and infinities; and a
    /// scratch region wider than the window, prefilled with distinct cells, so
    /// a rank at or past the window length reads the same stale cell in both.
    #[test]
    #[allow(clippy::too_many_lines)]
    fn rank_selection_arms_match_the_sorted_arms_bit_for_bit() {
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let percents = [
            0.0,
            -0.0,
            100.0,
            50.0,
            90.0,
            25.0,
            1.0,
            99.0,
            12.5,
            33.3,
            66.67,
            99.999,
            1e-300,
            150.0,
            100.0000001,
            -10.0,
            -1e-12,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::MAX,
            f64::MIN,
        ];
        let specials = [
            0.0,
            -0.0,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::MAX,
            f64::MIN,
            f64::MIN_POSITIVE,
            -5e-324,
            1.0,
            -1.0,
        ];
        let bits = |x: f64| x.to_bits() as i64;
        let mut compared = 0usize;
        for len in [1u32, 2, 3, 4, 5, 16, 17, 50, 257, 2000] {
            let mut decls = vec![
                Decl::new(TaFunc::Median, &[i64::from(len)]).unwrap(),
                Decl::new(TaFunc::MedianInt, &[i64::from(len)]).unwrap(),
            ];
            for &p in &percents {
                decls.push(
                    Decl::new(
                        TaFunc::PercentileLinearInterpolation,
                        &[i64::from(len), bits(p)],
                    )
                    .unwrap(),
                );
                decls.push(
                    Decl::new(TaFunc::PercentileNearestRank, &[i64::from(len), bits(p)]).unwrap(),
                );
            }
            // Bars per window kind: enough to fill the window and roll it.
            let bars = (len as usize) + if len >= 257 { 24 } else { 64 };
            for kind in 0..6u32 {
                let series: Vec<f64> = (0..bars)
                    .map(|i| match kind {
                        // Random prices.
                        0 => (next() % 1_000_000) as f64 / 7.0,
                        // Few distinct values: long tie runs.
                        1 => (next() % 3) as f64 - 1.0,
                        // Signed zeros only.
                        2 => {
                            if next() % 2 == 0 {
                                0.0
                            } else {
                                -0.0
                            }
                        }
                        // Specials mixed with small integers.
                        3 => {
                            if next() % 3 == 0 {
                                specials[(next() % specials.len() as u64) as usize]
                            } else {
                                (next() % 9) as f64 - 4.0
                            }
                        }
                        // Monotone rising, then organ pipe.
                        4 => i as f64,
                        _ => (i.min(bars - i)) as f64 * 0.5,
                    })
                    .collect();
                for decl in &decls {
                    let func = decl.func().unwrap();
                    let mut ring = crate::arena::Ring::new(0, len);
                    let mut cells = vec![0.0f64; len as usize];
                    // Scratch wider than the window, with distinct stale
                    // cells past it (a percentage above 100 or ±∞ reads one).
                    let width = len as usize + 3;
                    let stale = |i: usize| -1.0e6 - i as f64;
                    for &x in &series {
                        ring.push(&mut cells, x);
                        if !ring.window_ready(&cells) {
                            continue;
                        }
                        let mut shipped_scratch: Vec<f64> = (0..width).map(stale).collect();
                        let mut sorted_scratch = shipped_scratch.clone();
                        let shipped =
                            super::window_value(func, decl, ring, &cells, &mut shipped_scratch);
                        let sorted = super::sorted_rank_reference(
                            func,
                            decl,
                            ring,
                            &cells,
                            &mut sorted_scratch,
                        );
                        assert_eq!(
                            shipped.to_bits(),
                            sorted.to_bits(),
                            "{func:?} len={len} kind={kind} p={:?}: {shipped} vs {sorted}",
                            f64::from_bits(decl.param(1).unwrap_or(0) as u64)
                        );
                        // Exact-width scratch: out-of-range ranks read na.
                        let mut shipped_exact = vec![0.0f64; len as usize];
                        let mut sorted_exact = vec![0.0f64; len as usize];
                        let shipped =
                            super::window_value(func, decl, ring, &cells, &mut shipped_exact);
                        let sorted = super::sorted_rank_reference(
                            func,
                            decl,
                            ring,
                            &cells,
                            &mut sorted_exact,
                        );
                        assert_eq!(shipped.to_bits(), sorted.to_bits());
                        compared += 2;
                    }
                }
            }
        }
        assert!(compared > 100_000, "compared {compared}");
    }

    #[test]
    fn kcw_production_ratio_matches_expected_values() {
        for (src, span, mult, expected) in [
            (10.0, 4.0, 1.0, 0.8),
            (-10.0, 4.0, 1.0, -0.8),
            (10.0, 0.0, 1.0, 0.0),
            (10.0, 4.0, -1.0, -0.8),
            // A ratio can remain finite when multiplying it by 100 would
            // overflow. Scaling the already-normalized percent output fails.
            (1e-308, 1.0, 0.5, 1e308),
        ] {
            let mut basis = Smoother::default();
            let mut range = Smoother::default();
            let actual = super::kcw_ratio(&mut basis, &mut range, 1, mult, src, span);
            assert!(same_f64(actual, expected), "{src} {span} {mult}: {actual}");
        }
        let mut basis = Smoother::default();
        let mut range = Smoother::default();
        assert!(super::kcw_ratio(&mut basis, &mut range, 1, 1.0, 0.0, 4.0).is_nan());

        let mut basis = Smoother::default();
        let mut range = Smoother::default();
        assert_eq!(
            super::kcw_ratio(&mut basis, &mut range, 1, 1.0, 10.0, 4.0),
            0.8
        );
        assert!(super::kcw_ratio(&mut basis, &mut range, 1, 1.0, f64::NAN, 4.0).is_nan());
        assert_eq!(
            super::kcw_ratio(&mut basis, &mut range, 1, 1.0, 10.0, 4.0),
            0.8
        );

        // The extracted twin returns the same ratio (`useTrueRange =
        // false`, so the span is `high - low`).
        #[cfg(feature = "aeneas")]
        for (src, span, mult, expected) in [
            (10.0, 4.0, 1.0, 0.8),
            (-10.0, 4.0, 1.0, -0.8),
            (10.0, 0.0, 1.0, 0.0),
            (10.0, 4.0, -1.0, -0.8),
            (1e-308, 1.0, 0.5, 1e308),
            (0.0, 4.0, 1.0, f64::NAN),
        ] {
            let mut basis = Smoother::default();
            let mut range = Smoother::default();
            let twin = super::kcw_arm_generic(
                &mut basis,
                &mut range,
                1,
                mult,
                false,
                src,
                span,
                0.0,
                true,
                f64::NAN,
            );
            assert!(
                same_f64(twin, expected),
                "twin {src} {span} {mult}: {twin}, not the shipped ratio {expected}"
            );
        }
    }
}

#[cfg(test)]
mod signed_zero_tie_tests;

#[cfg(test)]
mod kc_bar_span_tests;

#[cfg(test)]
mod shared_arm_rule_tests;

#[cfg(all(test, feature = "aeneas"))]
mod generic_twin_tests;
