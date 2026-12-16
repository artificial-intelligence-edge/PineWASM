//! Every other extracted twin at `F = f64` against the shipped engine.
//!
//! Each test feeds the same inputs to the shipped `Engine::advance` and to
//! the `*_arm_generic::<f64>` twin of the arm (with its own ring, cells and
//! scalar state, in the shipped shapes) and asserts all three outputs bit for
//! bit (any two NaNs agree). There is no third, frozen implementation: the
//! twin is what the Lean proofs are about, and the shipped engine is what
//! runs, so these tests are the bridge between them.
//!
//! Two twins are known to compute a different rule from the shipped arm, and
//! are checked against that rule instead of bit for bit:
//!
//! - `kcw_arm_generic` returns the Keltner width as a percent of the basis
//!   (`2·mult·range / basis · 100`), while the shipped `ta.kcw`
//!   (`kcw_ratio`) returns the ratio `2·mult·range / basis`. Both are
//!   checked against those two formulas over the same smoothed basis and
//!   range.
//! - `vwma_arm_generic` is one pair window (`Σ src·vol / Σ vol` over the last
//!   `length` bars, na while a bar in it misses either side), while the
//!   shipped `ta.vwma` (`vwma_independent`) is the ratio of two independent
//!   SMAs that skip missing inputs separately. On a hole-free history the
//!   two windows hold the same bars: they then agree on presence, and bit
//!   for bit when the length is a power of two (both divisions by the length
//!   are exact there, and the sums of these half-integer inputs are exact).

extern crate std;

use super::{bars, same_f64, sample, Bars, Rng, SPECIALS};
use crate::arena::{ExtremumWindow, PairRing, Ring};
use crate::engine::{
    accdist_arm_generic, alma_arm_generic, bar_span_generic, barssince_arm_generic, bb_arm_generic,
    bbw_arm_generic, cci_arm_generic, cmo_arm_generic, cog_arm_generic, correlation_arm_generic,
    cross_arm_generic, cum_arm_generic, dmi_arm_generic, extremum_arm_generic,
    extremum_bars_short_arm_generic, extremum_short_arm_generic, fixnan_arm_generic,
    hma_arm_generic, iii_arm_generic, kc_arm_generic, kcw_arm_generic, linreg_arm_generic,
    macd_arm_generic, math_sum_arm_generic, median_arm_generic, mfi_arm_generic, mode_arm_generic,
    mom_roc_arm_generic, obv_arm_generic, percent_rank_arm_generic,
    percentile_linear_interpolation_arm_generic, percentile_nearest_rank_arm_generic,
    pivot_arm_generic, pvt_arm_generic, range_arm_generic, rci_arm_generic, rising_arm_generic,
    sar_arm_generic, stdev_family_arm_generic, step_if_generic, stoch_arm_generic,
    supertrend_arm_generic, swma_arm_generic, tie_at_generic, timeframe_change_arm_generic,
    tr_arm_generic, true_range, true_range_generic, tsi_arm_generic, valuewhen_arm_generic,
    volume_index_arm_generic, vwap_arm_generic, vwap_bands_arm_generic, vwma_arm_generic,
    wad_arm_generic, window_extremum_arm_generic, wma_arm_generic, wpr_arm_generic,
    wvad_arm_generic, Engine, Lanes,
};
use crate::state::{cells_for, ema_alpha_generic, f64_op, hma_outer, length_of, FloatOps};
use crate::state::{Layout, Sar, Smoother, State};
use crate::{Decl, TaFunc};
use std::{format, vec, vec::Vec};

/// A fresh engine over `decls`, with the buffers it borrows.
struct Run {
    decls: Vec<Decl>,
    states: Vec<State>,
    cells: Vec<f64>,
    scratch: Vec<f64>,
}

impl Run {
    fn new(decls: &[Decl]) -> Run {
        let layout = Layout::plan(decls);
        Run {
            decls: decls.to_vec(),
            states: vec![State::Invalid; decls.len()],
            cells: vec![f64::NAN; layout.cells as usize],
            scratch: vec![f64::NAN; layout.scratch as usize],
        }
    }

    fn engine(&mut self) -> Engine<'_> {
        Engine::init(
            &self.decls,
            &mut self.states,
            &mut self.cells,
            &mut self.scratch,
        )
    }
}

/// The shipped engine's three outputs.
fn advance<L: Lanes>(
    engine: &mut Engine<'_>,
    k: usize,
    args: [f64; 3],
    lanes: &L,
    bar: u32,
) -> [f64; 3] {
    let out = engine.advance(k as u32, args, lanes, bar).unwrap();
    [out.value, out.extra[0], out.extra[1]]
}

fn nan3(v: f64) -> [f64; 3] {
    [v, f64::NAN, f64::NAN]
}

/// The decl's first four const params, for messages.
fn params(decl: &Decl) -> [Option<i64>; 4] {
    [decl.param(0), decl.param(1), decl.param(2), decl.param(3)]
}

/// A finite value, else na (`engine::norm`'s rule, restated).
fn finite_or_na(v: f64) -> f64 {
    if v.is_finite() {
        v
    } else {
        f64::NAN
    }
}

fn bits_param(decl: &Decl, i: usize) -> f64 {
    f64::from_bits(decl.param(i).unwrap_or(0) as u64)
}

/// `engine::param_len`: a length param clamped to `1..=100_000`.
fn param_len(decl: &Decl, i: usize) -> u32 {
    decl.param(i).unwrap_or(1).clamp(1, 100_000) as u32
}

fn assert_same3(twin: [f64; 3], shipped: [f64; 3], ctx: &dyn Fn() -> std::string::String) {
    for j in 0..3 {
        assert!(
            same_f64(twin[j], shipped[j]),
            "out {j} {}: twin {} vs shipped {}",
            ctx(),
            twin[j],
            shipped[j]
        );
    }
}

/// `true_range_generic` (fed the raw reads, with a random previous close on
/// bar 0, where `first` must make it ignored) against the shipped
/// `true_range`, in both `handle_na` forms, one bar past the data included.
#[test]
fn generic_true_range_matches_the_shipped_true_range() {
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    let mut present = 0usize;
    for mode in 0..4 {
        let lanes = bars(&mut rng, mode, 3000);
        for bar in 0..3001u32 {
            for handle_na in [false, true] {
                let shipped = true_range(&lanes, bar, handle_na);
                let pc = if bar == 0 {
                    f64::from_bits(rng.next())
                } else {
                    lanes.close(bar - 1)
                };
                let twin =
                    true_range_generic(lanes.high(bar), lanes.low(bar), bar == 0, pc, handle_na);
                assert!(
                    same_f64(shipped, twin),
                    "mode {mode} bar {bar} {handle_na}: {shipped} vs {twin}"
                );
                present += usize::from(!shipped.is_nan());
            }
        }
    }
    assert!(present > 3000, "{present}");
    // Bar 0 has no previous close: high - low with `handle_na`, else na.
    let lanes = Bars {
        open: vec![],
        high: vec![12.0],
        low: vec![8.0],
        close: vec![10.0],
        volume: vec![],
    };
    assert_eq!(true_range(&lanes, 0, true), 4.0);
    assert!(true_range(&lanes, 0, false).is_nan());
    assert_eq!(true_range_generic(12.0, 8.0, true, 100.0, true), 4.0);
    assert!(true_range_generic(12.0, 8.0, true, 100.0, false).is_nan());
}

/// Scalar twin state of one site.
#[derive(Clone, Copy)]
struct ScalarSite {
    v: [f64; 2],
    seen: bool,
    since: i64,
    s: [Smoother<f64>; 3],
    /// `ta.kcw`: the basis and range smoothers behind the expected ratio
    /// and percent.
    kcw: [Smoother<f64>; 2],
}

#[allow(clippy::too_many_arguments)]
fn scalar_twin<L: Lanes>(
    func: TaFunc,
    decl: &Decl,
    st: &mut ScalarSite,
    args: [f64; 3],
    lanes: &L,
    bar: u32,
    pc: f64,
) -> [f64; 3] {
    let (h, l, first) = (lanes.high(bar), lanes.low(bar), bar == 0);
    match func {
        TaFunc::Fixnan | TaFunc::FixnanInt => nan3(fixnan_arm_generic(&mut st.v[0], args[0])),
        TaFunc::Tr => nan3(tr_arm_generic(
            h,
            l,
            first,
            pc,
            decl.param(0).unwrap_or(0) != 0,
        )),
        TaFunc::Cum => nan3(cum_arm_generic(&mut st.v[0], args[0])),
        TaFunc::Max | TaFunc::Min => nan3(extremum_arm_generic(
            &mut st.v[0],
            args[0],
            func == TaFunc::Max,
        )),
        TaFunc::Crossover | TaFunc::Crossunder | TaFunc::Cross => {
            let [mut pa, mut pb] = st.v;
            let r = cross_arm_generic(func, &mut pa, &mut pb, &mut st.seen, args[0], args[1]);
            st.v = [pa, pb];
            nan3(r)
        }
        TaFunc::Macd => {
            let [fast, slow, signal] = &mut st.s;
            let (a, b, c) = macd_arm_generic(
                fast,
                slow,
                signal,
                param_len(decl, 0),
                param_len(decl, 1),
                param_len(decl, 2),
                args[0],
            );
            [a, b, c]
        }
        TaFunc::Kc | TaFunc::Kcw => {
            let length = length_of(decl);
            let mult = bits_param(decl, 1);
            let use_tr = decl.param(2).unwrap_or(1) != 0;
            let [basis, range_ema, _] = &mut st.s;
            if func == TaFunc::Kcw {
                return nan3(kcw_arm_generic(
                    basis, range_ema, length, mult, use_tr, args[0], h, l, first, pc,
                ));
            }
            let (a, b, c) = kc_arm_generic(
                basis, range_ema, length, mult, use_tr, args[0], h, l, first, pc,
            );
            [a, b, c]
        }
        TaFunc::BarsSince => nan3(barssince_arm_generic(&mut st.since, args[0] == 1.0)),
        TaFunc::Obv => {
            let [mut total, mut prev] = st.v;
            let r = obv_arm_generic(&mut total, &mut prev, lanes.close(bar), lanes.volume(bar));
            st.v = [total, prev];
            nan3(r)
        }
        TaFunc::AccDist => nan3(accdist_arm_generic(
            &mut st.v[0],
            h,
            l,
            lanes.close(bar),
            lanes.volume(bar),
        )),
        TaFunc::Pvt => {
            let [mut total, mut prev] = st.v;
            let r = pvt_arm_generic(&mut total, &mut prev, lanes.close(bar), lanes.volume(bar));
            st.v = [total, prev];
            nan3(r)
        }
        TaFunc::Wad => {
            let [mut total, mut prev] = st.v;
            let r = wad_arm_generic(&mut total, &mut prev, h, l, lanes.close(bar));
            st.v = [total, prev];
            nan3(r)
        }
        _ => unreachable!("{func:?}"),
    }
}

/// The scalar and smoother arms (`ta.fixnan` both forms, `ta.tr` both
/// forms, `ta.cum`, `ta.max`/`ta.min`, the cross family, `ta.macd`,
/// `ta.kc`, `ta.kcw`, `ta.barssince`, `ta.obv`, `ta.accdist`, `ta.pvt`,
/// `ta.wad`): twin and shipped engine agree on all three outputs, through
/// clamped lengths, multipliers 0, ±finite, ∞ and NaN, both `useTrueRange`
/// forms and every input mode. `ta.kcw` is the known divergence (see the
/// module docs): the shipped ratio and the twin's percent are each checked
/// against their formula over the same smoothed basis and range.
#[test]
#[allow(clippy::too_many_lines)]
fn generic_scalar_and_smoother_twins_match_the_shipped_engine() {
    let mults = [0.0f64, 1.5, 2.0, -3.25, f64::INFINITY, f64::NAN];
    let mut rng = Rng(0x0123_4567_89ab_cdef);
    let mut kcw_present = [0usize; 2];
    for param in [i64::MIN, 0, 1, 2, 3, 14, 100, i64::MAX] {
        let mut decls = vec![
            Decl::new(TaFunc::Fixnan, &[]).unwrap(),
            Decl::new(TaFunc::FixnanInt, &[]).unwrap(),
            Decl::new(TaFunc::Tr, &[0]).unwrap(),
            Decl::new(TaFunc::Tr, &[1]).unwrap(),
            Decl::new(TaFunc::Cum, &[]).unwrap(),
            Decl::new(TaFunc::Max, &[]).unwrap(),
            Decl::new(TaFunc::Min, &[]).unwrap(),
            Decl::new(TaFunc::Crossover, &[]).unwrap(),
            Decl::new(TaFunc::Crossunder, &[]).unwrap(),
            Decl::new(TaFunc::Cross, &[]).unwrap(),
            Decl::new(TaFunc::Macd, &[param, param.saturating_add(3), 2]).unwrap(),
            Decl::new(TaFunc::Macd, &[1, param, param]).unwrap(),
            Decl::new(TaFunc::BarsSince, &[]).unwrap(),
            Decl::new(TaFunc::Obv, &[]).unwrap(),
            Decl::new(TaFunc::AccDist, &[]).unwrap(),
            Decl::new(TaFunc::Pvt, &[]).unwrap(),
            Decl::new(TaFunc::Wad, &[]).unwrap(),
        ];
        for (k, &m) in mults.iter().enumerate() {
            let use_tr = i64::from(k % 2 == 0);
            decls.push(Decl::new(TaFunc::Kc, &[param, m.to_bits() as i64, use_tr]).unwrap());
            decls.push(Decl::new(TaFunc::Kcw, &[param, m.to_bits() as i64, use_tr]).unwrap());
        }
        decls.push(Decl::new(TaFunc::Kc, &[param]).unwrap());
        decls.push(Decl::new(TaFunc::Kcw, &[param]).unwrap());
        let mut present = vec![[0usize; 3]; decls.len()];
        for mode in 0..4 {
            let n = 400;
            let lanes = bars(&mut rng, mode, n);
            let mut run = Run::new(&decls);
            let mut engine = run.engine();
            // Initial values as `state::scalar_state`: `ta.cum` and
            // `ta.accdist` start at 0, the running totals of `ta.obv`,
            // `ta.pvt`, `ta.wad` at 0 with an na previous close, the other
            // scalars at na.
            let mut sites: Vec<ScalarSite> = decls
                .iter()
                .map(|d| ScalarSite {
                    v: match d.func() {
                        Some(TaFunc::Cum | TaFunc::AccDist) => [0.0; 2],
                        Some(TaFunc::Obv | TaFunc::Pvt | TaFunc::Wad) => [0.0, f64::NAN],
                        _ => [f64::NAN; 2],
                    },
                    seen: false,
                    since: i64::MIN,
                    s: [Smoother::default(); 3],
                    kcw: [Smoother::default(); 2],
                })
                .collect();
            for bar in 0..n as u32 {
                let args = [
                    sample(&mut rng, mode, bar as usize),
                    sample(&mut rng, mode, bar as usize + 1),
                    f64::NAN,
                ];
                let pc = if bar == 0 {
                    f64::from_bits(rng.next())
                } else {
                    lanes.close(bar - 1)
                };
                for (k, decl) in decls.iter().enumerate() {
                    let func = decl.func().unwrap();
                    let shipped = advance(&mut engine, k, args, &lanes, bar);
                    let twin = scalar_twin(func, decl, &mut sites[k], args, &lanes, bar, pc);
                    let ctx = || {
                        format!(
                            "{func:?} {:?} mode {mode} bar {bar} args {args:?}",
                            params(decl)
                        )
                    };
                    for j in 0..3 {
                        present[k][j] += usize::from(!shipped[j].is_nan());
                    }
                    if func == TaFunc::Kcw {
                        let length = length_of(decl);
                        let mult = bits_param(decl, 1);
                        let use_tr = decl.param(2).unwrap_or(1) != 0;
                        let alpha: f64 = ema_alpha_generic(length);
                        let span =
                            bar_span_generic(lanes.high(bar), lanes.low(bar), bar == 0, pc, use_tr);
                        let [b, r] = &mut sites[k].kcw;
                        let basis = step_if_generic(b, args[0], length, alpha);
                        let range = step_if_generic(r, span, length, alpha);
                        let (ratio, percent) = if !basis.is_nan() && !range.is_nan() {
                            let width = 2.0 * mult * range / basis;
                            (finite_or_na(width), finite_or_na(width * 100.0))
                        } else {
                            (f64::NAN, f64::NAN)
                        };
                        assert!(
                            same_f64(shipped[0], ratio),
                            "shipped ratio {}: {} vs {ratio}",
                            ctx(),
                            shipped[0]
                        );
                        assert!(
                            same_f64(twin[0], percent),
                            "twin percent {}: {} vs {percent}",
                            ctx(),
                            twin[0]
                        );
                        assert!(shipped[1].is_nan() && shipped[2].is_nan(), "{}", ctx());
                        assert!(twin[1].is_nan() && twin[2].is_nan(), "{}", ctx());
                        kcw_present[0] += usize::from(!ratio.is_nan());
                        kcw_present[1] += usize::from(
                            !ratio.is_nan()
                                && !percent.is_nan()
                                && ratio != 0.0
                                && percent != ratio,
                        );
                        continue;
                    }
                    assert_same3(twin, shipped, &ctx);
                }
            }
        }
        // Non-vacuity: every site produces a present value once its
        // smoothers can seed (a non-finite multiplier makes the bands and
        // the width na).
        if length_of(&decls[decls.len() - 1]) <= 100 {
            for (k, decl) in decls.iter().enumerate() {
                let func = decl.func().unwrap();
                let finite_mult = decl
                    .param(1)
                    .is_none_or(|_| bits_param(decl, 1).is_finite());
                let need = match func {
                    TaFunc::Macd => [true; 3],
                    TaFunc::Kc => [true, finite_mult, finite_mult],
                    TaFunc::Kcw => [finite_mult, false, false],
                    _ => [true, false, false],
                };
                for j in 0..3 {
                    assert!(
                        !need[j] || present[k][j] > 0,
                        "{func:?} {:?} out {j}: no present output",
                        params(decl)
                    );
                }
            }
        }
    }
    // The width is present, and the twin's percent is not the ratio.
    assert!(
        kcw_present[0] > 1000 && kcw_present[1] > 1000,
        "{kcw_present:?}"
    );
}

/// The running-sum state of one vwap site.
#[derive(Clone, Copy)]
struct VwapSite {
    pv: f64,
    p2v: f64,
    vol: f64,
    active: bool,
}

/// `ta.stdev`/`ta.variance` (both bias flags, a non-0/1 flag), `ta.dev`,
/// `ta.bb`, `ta.bbw` (multipliers 0, -0, ±finite, ∞, NaN) and the four
/// `ta.vwap` forms (random anchors, band multipliers): twin and shipped
/// engine agree on all three outputs through warm-up, holes, specials and
/// clamped lengths, and every site whose output can be present produces
/// present values.
#[test]
#[allow(clippy::too_many_lines)]
fn generic_window_stats_and_vwap_twins_match_the_shipped_engine() {
    let mults = [0.0f64, -0.0, 1.5, 2.0, -3.25, f64::INFINITY, f64::NAN];
    let mut rng = Rng(0x5851_f42d_4c95_7f2d);
    for param in [i64::MIN, 0, 1, 2, 3, 5, 14, 100, i64::MAX] {
        let mut decls = vec![
            Decl::new(TaFunc::Stdev, &[param]).unwrap(),
            Decl::new(TaFunc::Stdev, &[param, 0]).unwrap(),
            Decl::new(TaFunc::Stdev, &[param, 1]).unwrap(),
            Decl::new(TaFunc::Stdev, &[param, 7]).unwrap(),
            Decl::new(TaFunc::Variance, &[param]).unwrap(),
            Decl::new(TaFunc::Variance, &[param, 0]).unwrap(),
            Decl::new(TaFunc::Variance, &[param, 1]).unwrap(),
            Decl::new(TaFunc::Dev, &[param]).unwrap(),
            Decl::new(TaFunc::Bb, &[param]).unwrap(),
            Decl::new(TaFunc::Bbw, &[param]).unwrap(),
            Decl::new(TaFunc::Vwap, &[]).unwrap(),
            Decl::new(TaFunc::VwapSource, &[]).unwrap(),
            Decl::new(TaFunc::VwapAnchored, &[]).unwrap(),
            Decl::new(TaFunc::VwapBands, &[]).unwrap(),
        ];
        for &m in &mults {
            decls.push(Decl::new(TaFunc::Bb, &[param, m.to_bits() as i64]).unwrap());
            decls.push(Decl::new(TaFunc::Bbw, &[param, m.to_bits() as i64]).unwrap());
        }
        let mut present = vec![[0usize; 3]; decls.len()];
        for mode in 0..5 {
            let n = 300;
            let lanes = bars(&mut rng, mode, n);
            let mut run = Run::new(&decls);
            let mut engine = run.engine();
            // Initial vwap state as `state::scalar_state`: zero sums, active
            // from bar 0 for the unanchored forms.
            let mut sites: Vec<(Ring, Vec<f64>, VwapSite)> = decls
                .iter()
                .map(|d| {
                    let cap = length_of(d);
                    let vwap = VwapSite {
                        pv: 0.0,
                        p2v: 0.0,
                        vol: 0.0,
                        active: matches!(d.func(), Some(TaFunc::Vwap | TaFunc::VwapSource)),
                    };
                    (Ring::new(0, cap), vec![f64::NAN; cap as usize], vwap)
                })
                .collect();
            for bar in 0..n as u32 {
                // arg 1 is the anchor condition (0/1/na, sometimes an
                // arbitrary value), arg 2 the bands multiplier.
                let anchor = match rng.next() % 8 {
                    0 => 1.0,
                    1 => f64::NAN,
                    2 => sample(&mut rng, mode, bar as usize),
                    _ => 0.0,
                };
                let args = [
                    sample(&mut rng, mode, bar as usize),
                    anchor,
                    if rng.next() % 4 == 0 {
                        mults[(rng.next() % mults.len() as u64) as usize]
                    } else {
                        sample(&mut rng, mode, bar as usize + 2)
                    },
                ];
                for (k, decl) in decls.iter().enumerate() {
                    let func = decl.func().unwrap();
                    let shipped = advance(&mut engine, k, args, &lanes, bar);
                    let (ring, cells, t) = &mut sites[k];
                    let mult = bits_param(decl, 1);
                    let biased = decl.param(1).unwrap_or(1) != 0;
                    let twin = match func {
                        TaFunc::Bbw => nan3(bbw_arm_generic(ring, cells, args[0], mult)),
                        TaFunc::Stdev | TaFunc::Variance | TaFunc::Dev => {
                            nan3(stdev_family_arm_generic(
                                ring,
                                cells,
                                args[0],
                                func == TaFunc::Dev,
                                func == TaFunc::Variance,
                                biased,
                            ))
                        }
                        TaFunc::Bb => {
                            let (a, b, c) =
                                bb_arm_generic(ring, cells, args[0], length_of(decl), mult);
                            [a, b, c]
                        }
                        TaFunc::VwapBands => {
                            let (a, b, c) = vwap_bands_arm_generic(
                                &mut t.pv,
                                &mut t.p2v,
                                &mut t.vol,
                                &mut t.active,
                                args[0],
                                lanes.volume(bar),
                                args[1] == 1.0,
                                args[2],
                            );
                            [a, b, c]
                        }
                        _ => nan3(vwap_arm_generic(
                            &mut t.pv,
                            &mut t.p2v,
                            &mut t.vol,
                            &mut t.active,
                            func != TaFunc::Vwap,
                            args[0],
                            lanes.high(bar),
                            lanes.low(bar),
                            lanes.close(bar),
                            lanes.volume(bar),
                            func == TaFunc::VwapAnchored && args[1] == 1.0,
                        )),
                    };
                    for j in 0..3 {
                        present[k][j] += usize::from(!shipped[j].is_nan());
                    }
                    assert_same3(twin, shipped, &|| {
                        format!("{func:?} {:?} mode {mode} bar {bar}", params(decl))
                    });
                }
            }
        }
        // Non-vacuity: every site produces present values once its window
        // can fill (lengths up to 100 within 300 bars). A non-finite
        // multiplier makes `ta.bbw` and the `ta.bb` bands na throughout; an
        // unbiased variance of one sample is 0/0.
        if param != i64::MAX {
            for (k, decl) in decls.iter().enumerate() {
                let func = decl.func().unwrap();
                let finite_mult = bits_param(decl, 1).is_finite();
                let one_unbiased = matches!(func, TaFunc::Stdev | TaFunc::Variance)
                    && decl.param(1) == Some(0)
                    && length_of(decl) == 1;
                let need = match func {
                    _ if one_unbiased => [false; 3],
                    TaFunc::Bbw => [finite_mult, false, false],
                    TaFunc::Bb => [true, finite_mult, finite_mult],
                    TaFunc::VwapBands => [true, true, true],
                    _ => [true, false, false],
                };
                for (j, &needed) in need.iter().enumerate() {
                    assert!(
                        !needed || present[k][j] > 0,
                        "{func:?} {param} out {j}: no present output"
                    );
                }
            }
        }
    }
}

/// One ring-backed site's twin state.
struct WindowSite {
    ring: Ring,
    ring2: Ring,
    pring: PairRing,
    cells: Vec<f64>,
    scratch: Vec<f64>,
}

impl WindowSite {
    /// A site with rings of `cap` (and a second ring of `cap2` after it)
    /// and `cells` cells.
    fn new(cap: u32, cap2: u32, cells: u32) -> WindowSite {
        WindowSite {
            ring: Ring::new(0, cap),
            ring2: Ring::new(cap, cap2),
            pring: PairRing::new(0, cap),
            cells: vec![f64::NAN; cells as usize],
            scratch: vec![f64::NAN; cap as usize],
        }
    }
}

/// `ta.valuewhen` (all four source types, every occurrence index),
/// `ta.pivothigh`/`ta.pivotlow` (left/right shapes, defaults), `ta.median`
/// (both source types), `ta.linreg` (offsets up to `i64::MIN`/`MAX`) and
/// `ta.alma` (offset/sigma/floor classes): twin and shipped engine agree,
/// the extra outputs of these single-output arms are na, and every site
/// whose window can fill produces present values except the documented na
/// classes.
#[test]
#[allow(clippy::too_many_lines)]
fn generic_selection_and_weighting_twins_match_the_shipped_engine() {
    let alma_offsets = [0.85f64, 0.0, 1.0, -0.5, 1.5, f64::INFINITY, f64::NAN];
    let alma_sigmas = [6.0f64, 0.5, 1e-3, 0.0, -2.0, f64::INFINITY, f64::NAN];
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    for param in [i64::MIN, -1, 0, 1, 2, 3, 4, 5, 14, 100, i64::MAX] {
        let mut decls = vec![
            Decl::new(TaFunc::ValueWhen, &[param]).unwrap(),
            Decl::new(TaFunc::ValueWhenInt, &[param]).unwrap(),
            Decl::new(TaFunc::ValueWhenBool, &[param]).unwrap(),
            Decl::new(TaFunc::ValueWhenColor, &[param]).unwrap(),
            Decl::new(TaFunc::Median, &[param]).unwrap(),
            Decl::new(TaFunc::MedianInt, &[param]).unwrap(),
            Decl::new(TaFunc::Linreg, &[param]).unwrap(),
            Decl::new(TaFunc::Alma, &[param]).unwrap(),
        ];
        for right in [0i64, 1, 3, -4] {
            for func in [TaFunc::PivotHigh, TaFunc::PivotLow] {
                decls.push(Decl::new(func, &[param.clamp(-8, 8), right]).unwrap());
                decls.push(Decl::new(func, &[right, param.clamp(-8, 8)]).unwrap());
            }
        }
        decls.push(Decl::new(TaFunc::PivotHigh, &[]).unwrap());
        decls.push(Decl::new(TaFunc::PivotLow, &[]).unwrap());
        for offset in [0i64, 1, 3, -2, 100_000, i64::MIN, i64::MAX] {
            decls.push(Decl::new(TaFunc::Linreg, &[param, offset]).unwrap());
        }
        for (k, &offset) in alma_offsets.iter().enumerate() {
            for (j, &sigma) in alma_sigmas.iter().enumerate() {
                let o = offset.to_bits() as i64;
                let s = sigma.to_bits() as i64;
                decls.push(match (k + j) % 3 {
                    0 => Decl::new(TaFunc::Alma, &[param, o, s]).unwrap(),
                    1 => Decl::new(TaFunc::Alma, &[param, o, s, 0]).unwrap(),
                    _ => Decl::new(TaFunc::Alma, &[param, o, s, 1]).unwrap(),
                });
            }
        }
        let mut present = vec![0usize; decls.len()];
        for mode in 0..5 {
            let n = 300;
            let lanes = bars(&mut rng, mode, n);
            let mut run = Run::new(&decls);
            let mut engine = run.engine();
            let mut sites: Vec<WindowSite> = decls
                .iter()
                .map(|d| {
                    let cap = cells_for(d);
                    WindowSite::new(cap, 0, cap)
                })
                .collect();
            for bar in 0..n as u32 {
                let x = sample(&mut rng, mode, bar as usize);
                // The valuewhen condition: true, false, na, or an arbitrary
                // value (true only when exactly 1.0).
                let cond = match rng.next() % 4 {
                    0 | 1 => 1.0,
                    2 => [0.0, f64::NAN][(rng.next() % 2) as usize],
                    _ => sample(&mut rng, mode, bar as usize + 1),
                };
                let vw_args = [cond, sample(&mut rng, mode, bar as usize + 2), f64::NAN];
                let win_args = [x, f64::NAN, f64::NAN];
                for (k, decl) in decls.iter().enumerate() {
                    let func = decl.func().unwrap();
                    let site = &mut sites[k];
                    let (ring, cells) = (&mut site.ring, &mut site.cells);
                    let (args, twin) = match func {
                        TaFunc::ValueWhen
                        | TaFunc::ValueWhenInt
                        | TaFunc::ValueWhenBool
                        | TaFunc::ValueWhenColor => (
                            vw_args,
                            valuewhen_arm_generic(ring, cells, vw_args[0] == 1.0, vw_args[1]),
                        ),
                        TaFunc::PivotHigh | TaFunc::PivotLow => (
                            win_args,
                            pivot_arm_generic(
                                ring,
                                cells,
                                x,
                                decl.param(0).unwrap_or(1).clamp(0, 100_000) as u32,
                                func == TaFunc::PivotHigh,
                            ),
                        ),
                        TaFunc::Median | TaFunc::MedianInt => (
                            win_args,
                            median_arm_generic(ring, cells, &mut site.scratch, x),
                        ),
                        TaFunc::Linreg => (
                            win_args,
                            linreg_arm_generic(ring, cells, x, decl.param(1).unwrap_or(0)),
                        ),
                        _ => (
                            win_args,
                            alma_arm_generic(
                                ring,
                                cells,
                                x,
                                bits_param(decl, 1),
                                bits_param(decl, 2),
                                decl.param(3).unwrap_or(0) != 0,
                            ),
                        ),
                    };
                    let shipped = advance(&mut engine, k, args, &lanes, bar);
                    present[k] += usize::from(!shipped[0].is_nan());
                    assert_same3(nan3(twin), shipped, &|| {
                        format!("{func:?} {:?} mode {mode} bar {bar}", params(decl))
                    });
                }
            }
        }
        // Non-vacuity, except the documented na classes: linreg of length 1
        // is 0/0, a non-finite alma offset or sigma is na.
        let length = length_of(&decls[4]);
        if length <= 100 {
            for (k, decl) in decls.iter().enumerate() {
                let func = decl.func().unwrap();
                let need = match func {
                    TaFunc::ValueWhen
                    | TaFunc::ValueWhenInt
                    | TaFunc::ValueWhenBool
                    | TaFunc::ValueWhenColor => param <= 5,
                    TaFunc::PivotHigh | TaFunc::PivotLow => cells_for(decl) <= 9,
                    TaFunc::Linreg => {
                        length > 1 && decl.param(1).is_none_or(|o| o.unsigned_abs() <= 100_000)
                    }
                    TaFunc::Alma => {
                        bits_param(decl, 1).is_finite() && bits_param(decl, 2).is_finite()
                    }
                    _ => true,
                };
                assert!(
                    !need || present[k] > 0,
                    "{func:?} {:?}: no present output",
                    params(decl)
                );
            }
        }
    }
}

/// One site's recursive twin state (`ta.sar`, `ta.tsi`, `ta.supertrend`,
/// `ta.dmi`).
#[derive(Default)]
struct RecursiveSite {
    sar: Sar<f64>,
    prev: f64,
    s: [Smoother<f64>; 4],
    bands_seeded: bool,
    st_prev: [f64; 4],
    prev_hl: [f64; 2],
}

/// `ta.stoch`, `ta.sar` (start/inc/max classes, defaults), `ta.tsi`
/// (short/long pairs), `ta.supertrend` (factors 0, -0, ±finite, 1e300, ∞,
/// NaN), `ta.range` (both source types) and `ta.rci`: twin and shipped
/// engine agree on all three outputs (supertrend's direction in the first
/// extra, the second extra na), and every site whose output can be present
/// produces present values.
#[test]
#[allow(clippy::too_many_lines)]
fn generic_oscillator_and_trend_twins_match_the_shipped_engine() {
    let bits = |x: f64| x.to_bits() as i64;
    let factors = [3.0f64, 0.0, -0.0, -2.5, 1e300, f64::INFINITY, f64::NAN];
    let sar_params: [[f64; 3]; 9] = [
        [0.02, 0.02, 0.2],
        [0.1, 0.05, 0.5],
        [0.0, 0.0, 0.0],
        [-0.02, 0.02, 0.2],
        [1.0, 1.0, 1.0],
        [2.0, 0.5, 10.0],
        [0.02, 0.02, 0.01],
        [f64::INFINITY, 0.02, 0.2],
        [0.02, f64::NAN, 0.2],
    ];
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    for param in [i64::MIN, -1, 0, 1, 2, 3, 5, 14, 100, 100_001, i64::MAX] {
        let mut decls = vec![
            Decl::new(TaFunc::Stoch, &[param]).unwrap(),
            Decl::new(TaFunc::Range, &[param]).unwrap(),
            Decl::new(TaFunc::RangeInt, &[param]).unwrap(),
            Decl::new(TaFunc::Rci, &[param]).unwrap(),
            Decl::new(TaFunc::Tsi, &[param]).unwrap(),
            Decl::new(TaFunc::Supertrend, &[bits(3.0), param]).unwrap(),
        ];
        for other in [1i64, 2, 13, 25, -3] {
            decls.push(Decl::new(TaFunc::Tsi, &[param, other]).unwrap());
            decls.push(Decl::new(TaFunc::Tsi, &[other, param]).unwrap());
        }
        for &factor in &factors {
            decls
                .push(Decl::new(TaFunc::Supertrend, &[bits(factor), param.clamp(-2, 10)]).unwrap());
        }
        for p in &sar_params {
            decls.push(Decl::new(TaFunc::Sar, &[bits(p[0]), bits(p[1]), bits(p[2])]).unwrap());
        }
        decls.push(Decl::new(TaFunc::Sar, &[]).unwrap());
        decls.push(Decl::new(TaFunc::Supertrend, &[]).unwrap());
        decls.push(Decl::new(TaFunc::Tsi, &[]).unwrap());
        let mut present = vec![0usize; decls.len()];
        for mode in 0..5 {
            let n = 300;
            let lanes = bars(&mut rng, mode, n);
            let mut run = Run::new(&decls);
            let mut engine = run.engine();
            let mut sites: Vec<(WindowSite, RecursiveSite)> = decls
                .iter()
                .map(|d| {
                    let cap = length_of(d);
                    let site = WindowSite::new(cap, 0, cells_for(d).max(2 * cap));
                    let rec = RecursiveSite {
                        prev: f64::NAN,
                        ..RecursiveSite::default()
                    };
                    (site, rec)
                })
                .collect();
            for bar in 0..n as u32 {
                let args = [
                    sample(&mut rng, mode, bar as usize),
                    sample(&mut rng, mode, bar as usize + 1),
                    sample(&mut rng, mode, bar as usize + 2),
                ];
                let (h, l, c) = (lanes.high(bar), lanes.low(bar), lanes.close(bar));
                let first = bar == 0;
                let pc = if first {
                    f64::NAN
                } else {
                    lanes.close(bar - 1)
                };
                for (k, decl) in decls.iter().enumerate() {
                    let func = decl.func().unwrap();
                    let (site, rec) = &mut sites[k];
                    let twin = match func {
                        TaFunc::Stoch => nan3(stoch_arm_generic(
                            &mut site.pring,
                            &mut site.cells,
                            args[0],
                            args[1],
                            args[2],
                        )),
                        TaFunc::Sar => nan3(sar_arm_generic(
                            &mut rec.sar,
                            bits_param(decl, 0),
                            bits_param(decl, 1),
                            bits_param(decl, 2),
                            h,
                            l,
                            c,
                        )),
                        TaFunc::Tsi => {
                            let [a, b, cc, d] = &mut rec.s;
                            nan3(tsi_arm_generic(
                                &mut rec.prev,
                                a,
                                b,
                                cc,
                                d,
                                args[0],
                                param_len(decl, 0),
                                param_len(decl, 1),
                            ))
                        }
                        TaFunc::Supertrend => {
                            let [pu, pl, ps, pd] = &mut rec.st_prev;
                            let (a, b, cc) = supertrend_arm_generic(
                                &mut rec.s[0],
                                &mut rec.bands_seeded,
                                pu,
                                pl,
                                ps,
                                pd,
                                param_len(decl, 1),
                                bits_param(decl, 0),
                                h,
                                l,
                                c,
                                first,
                                pc,
                            );
                            [a, b, cc]
                        }
                        TaFunc::Rci => nan3(rci_arm_generic(
                            &mut site.ring,
                            &mut site.cells,
                            &mut site.scratch,
                            args[0],
                        )),
                        _ => nan3(range_arm_generic(&mut site.ring, &mut site.cells, args[0])),
                    };
                    let shipped = advance(&mut engine, k, args, &lanes, bar);
                    present[k] += usize::from(!shipped[0].is_nan());
                    assert!(shipped[2].is_nan(), "{func:?} extra[1]");
                    assert_same3(twin, shipped, &|| {
                        format!("{func:?} {:?} mode {mode} bar {bar}", params(decl))
                    });
                }
            }
        }
        // Non-vacuity, except the documented na classes: rci of length 1
        // has zero rank variance; a non-finite supertrend factor or sar
        // parameter is na.
        for (k, decl) in decls.iter().enumerate() {
            let func = decl.func().unwrap();
            let len = |i: usize| param_len(decl, i);
            let finite_params = (0..3).all(|i| bits_param(decl, i).is_finite());
            let need = match func {
                TaFunc::Stoch | TaFunc::Range | TaFunc::RangeInt => len(0) <= 100,
                TaFunc::Rci => (2..=100).contains(&len(0)),
                TaFunc::Tsi => len(0) + len(1) <= 200,
                TaFunc::Supertrend => len(1) <= 100 && bits_param(decl, 0).is_finite(),
                TaFunc::Sar => finite_params,
                _ => true,
            };
            assert!(
                !need || present[k] > 0,
                "{func:?} {:?}: no present output",
                params(decl)
            );
        }
    }
}

/// `ta.vwma` (the known divergence, see the module docs), `ta.hma`,
/// `ta.dmi` (di/adx length pairs), `ta.rising`/`ta.falling`, `ta.mode`
/// (both source types) and `ta.percentile_nearest_rank` (percentage
/// classes): twin and shipped engine agree on all three outputs, and every
/// site whose output can be present produces present values
/// (rising/falling: a true value).
#[test]
#[allow(clippy::too_many_lines)]
fn generic_volume_hull_dmi_and_rank_twins_match_the_shipped_engine() {
    let bits = |x: f64| x.to_bits() as i64;
    let percents = [
        0.0f64,
        -0.0,
        1.0,
        25.0,
        50.0,
        99.9,
        100.0,
        100.000_000_1,
        150.0,
        -10.0,
        5e-324,
        1e300,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
    ];
    let mut rng = Rng(0xd1b5_4a32_d192_ed03);
    let mut vwma_bit_equal = 0usize;
    for param in [i64::MIN, -1, 0, 1, 2, 3, 5, 14, 100, 100_001, i64::MAX] {
        let mut decls = vec![
            Decl::new(TaFunc::Vwma, &[param]).unwrap(),
            Decl::new(TaFunc::Hma, &[param]).unwrap(),
            Decl::new(TaFunc::Rising, &[param]).unwrap(),
            Decl::new(TaFunc::Falling, &[param]).unwrap(),
            Decl::new(TaFunc::Mode, &[param]).unwrap(),
            Decl::new(TaFunc::ModeInt, &[param]).unwrap(),
            Decl::new(TaFunc::PercentileNearestRank, &[param]).unwrap(),
            Decl::new(TaFunc::Dmi, &[param]).unwrap(),
        ];
        for &p in &percents {
            decls.push(Decl::new(TaFunc::PercentileNearestRank, &[param, bits(p)]).unwrap());
        }
        for other in [1i64, 2, 14, -3] {
            decls.push(Decl::new(TaFunc::Dmi, &[param, other]).unwrap());
            decls.push(Decl::new(TaFunc::Dmi, &[other, param]).unwrap());
        }
        decls.push(Decl::new(TaFunc::Dmi, &[]).unwrap());
        let mut present = vec![0usize; decls.len()];
        for mode in 0..5 {
            let n = 300;
            let lanes = bars(&mut rng, mode, n);
            let mut run = Run::new(&decls);
            let mut engine = run.engine();
            let mut sites: Vec<(WindowSite, RecursiveSite)> = decls
                .iter()
                .map(|d| {
                    let func = d.func().unwrap();
                    let length = length_of(d);
                    // The shipped ring shapes (`state::site_shape`).
                    let (cap, cap2) = match func {
                        TaFunc::Vwma => (length, length),
                        TaFunc::Rising | TaFunc::Falling => (length.saturating_add(1), 1),
                        TaFunc::Hma => {
                            let len = length.max(2);
                            (len, hma_outer(len))
                        }
                        _ => (length, 1),
                    };
                    let rec = RecursiveSite {
                        prev_hl: [f64::NAN; 2],
                        ..RecursiveSite::default()
                    };
                    (WindowSite::new(cap, cap2, 2 * cap + cap2), rec)
                })
                .collect();
            for bar in 0..n as u32 {
                let args = [
                    sample(&mut rng, mode, bar as usize),
                    sample(&mut rng, mode, bar as usize + 1),
                    sample(&mut rng, mode, bar as usize + 2),
                ];
                let (h, l, v) = (lanes.high(bar), lanes.low(bar), lanes.volume(bar));
                let first = bar == 0;
                let pc = if first {
                    f64::NAN
                } else {
                    lanes.close(bar - 1)
                };
                for (k, decl) in decls.iter().enumerate() {
                    let func = decl.func().unwrap();
                    let (site, rec) = &mut sites[k];
                    let twin = match func {
                        TaFunc::Vwma => nan3(vwma_arm_generic(
                            &mut site.pring,
                            &mut site.cells,
                            args[0],
                            v,
                        )),
                        TaFunc::Hma => nan3(hma_arm_generic(
                            &mut site.ring,
                            &mut site.ring2,
                            &mut site.cells,
                            args[0],
                        )),
                        TaFunc::Dmi => {
                            let [ph, pl] = &mut rec.prev_hl;
                            let [tr, plus, minus, adx] = &mut rec.s;
                            let (a, b, c) = dmi_arm_generic(
                                ph,
                                pl,
                                tr,
                                plus,
                                minus,
                                adx,
                                param_len(decl, 0),
                                param_len(decl, 1),
                                h,
                                l,
                                first,
                                pc,
                            );
                            [a, b, c]
                        }
                        TaFunc::Rising | TaFunc::Falling => nan3(rising_arm_generic(
                            &mut site.ring,
                            &mut site.cells,
                            args[0],
                            func == TaFunc::Rising,
                        )),
                        TaFunc::Mode | TaFunc::ModeInt => nan3(mode_arm_generic(
                            &mut site.ring,
                            &mut site.cells,
                            &mut site.scratch,
                            args[0],
                        )),
                        _ => nan3(percentile_nearest_rank_arm_generic(
                            &mut site.ring,
                            &mut site.cells,
                            &mut site.scratch,
                            args[0],
                            bits_param(decl, 1),
                        )),
                    };
                    let shipped = advance(&mut engine, k, args, &lanes, bar);
                    present[k] += usize::from(match func {
                        TaFunc::Rising | TaFunc::Falling => shipped[0] == 1.0,
                        _ => !shipped[0].is_nan(),
                    });
                    let ctx = || format!("{func:?} {:?} mode {mode} bar {bar}", params(decl));
                    if func == TaFunc::Vwma {
                        // Hole-free history (modes 0 and 4): the same bars in
                        // both windows, so the same presence, and the same
                        // bits when both divisions by the length are exact.
                        if mode == 0 || mode == 4 {
                            assert_eq!(twin[0].is_nan(), shipped[0].is_nan(), "{}", ctx());
                            if length_of(decl).is_power_of_two() {
                                assert!(
                                    same_f64(twin[0], shipped[0]),
                                    "{}: {} vs {}",
                                    ctx(),
                                    twin[0],
                                    shipped[0]
                                );
                                vwma_bit_equal += usize::from(!shipped[0].is_nan());
                            }
                        }
                        assert!(shipped[1].is_nan() && shipped[2].is_nan(), "{}", ctx());
                        continue;
                    }
                    assert_same3(twin, shipped, &ctx);
                }
            }
        }
        // Non-vacuity, except the documented na classes (a percentage above
        // 100 or infinite ranks past the window).
        for (k, decl) in decls.iter().enumerate() {
            let func = decl.func().unwrap();
            let len = |i: usize| param_len(decl, i);
            let p = bits_param(decl, 1);
            let need = match func {
                TaFunc::Vwma | TaFunc::Mode | TaFunc::ModeInt | TaFunc::Hma | TaFunc::Dmi => {
                    len(0) <= 100
                }
                TaFunc::Rising | TaFunc::Falling => len(0) <= 14,
                TaFunc::PercentileNearestRank => len(0) <= 100 && (p.is_nan() || p <= 100.0),
                _ => true,
            };
            assert!(
                !need || present[k] > 0,
                "{func:?} {:?}: no present output",
                params(decl)
            );
        }
    }
    assert!(vwma_bit_equal > 500, "{vwma_bit_equal}");
}

/// `ta.mom`, `ta.roc`, `ta.wma`, `ta.cci`, `ta.cmo`,
/// `ta.percentile_linear_interpolation` (percentage classes),
/// `ta.correlation` and `ta.wpr`: twin and shipped engine agree through
/// warm-up, holes, specials, flat windows and clamped lengths; the extra
/// outputs are na; every site whose output can be present produces present
/// values.
#[test]
#[allow(clippy::too_many_lines)]
fn generic_momentum_and_interpolation_twins_match_the_shipped_engine() {
    let bits = |x: f64| x.to_bits() as i64;
    let percents = [
        0.0f64,
        -0.0,
        1.0,
        25.0,
        33.3,
        50.0,
        99.9,
        100.0,
        100.000_000_1,
        150.0,
        -10.0,
        -250.0,
        5e-324,
        1e300,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
    ];
    let mut rng = Rng(0x6a09_e667_f3bc_c909);
    let window_funcs = [
        TaFunc::Mom,
        TaFunc::Roc,
        TaFunc::Wma,
        TaFunc::Cci,
        TaFunc::Cmo,
        TaFunc::PercentileLinearInterpolation,
    ];
    for param in [i64::MIN, -1, 0, 1, 2, 3, 5, 14, 100, 100_001, i64::MAX] {
        let mut decls = vec![
            Decl::new(TaFunc::Correlation, &[param]).unwrap(),
            Decl::new(TaFunc::Wpr, &[param]).unwrap(),
        ];
        for func in window_funcs {
            decls.push(Decl::new(func, &[param]).unwrap());
        }
        for &p in &percents {
            decls
                .push(Decl::new(TaFunc::PercentileLinearInterpolation, &[param, bits(p)]).unwrap());
        }
        let mut present = vec![0usize; decls.len()];
        for mode in 0..5 {
            let n = 300;
            let lanes = bars(&mut rng, mode, n);
            let mut run = Run::new(&decls);
            let mut engine = run.engine();
            let mut sites: Vec<WindowSite> = decls
                .iter()
                .map(|d| {
                    let length = length_of(d);
                    // The shipped ring shapes (`state::site_shape`).
                    let cap = match d.func().unwrap() {
                        TaFunc::Mom | TaFunc::Roc | TaFunc::Cmo => length.saturating_add(1),
                        _ => length,
                    };
                    WindowSite::new(cap, cap, 2 * cap)
                })
                .collect();
            for bar in 0..n as u32 {
                let args = [
                    sample(&mut rng, mode, bar as usize),
                    sample(&mut rng, mode, bar as usize + 1),
                    sample(&mut rng, mode, bar as usize + 2),
                ];
                for (k, decl) in decls.iter().enumerate() {
                    let func = decl.func().unwrap();
                    let site = &mut sites[k];
                    let (ring, cells, x) = (&mut site.ring, &mut site.cells, args[0]);
                    let twin = match func {
                        TaFunc::Correlation => {
                            correlation_arm_generic(&mut site.pring, cells, args[0], args[1])
                        }
                        TaFunc::Wpr => wpr_arm_generic(
                            ring,
                            &mut site.ring2,
                            cells,
                            lanes.high(bar),
                            lanes.low(bar),
                            lanes.close(bar),
                        ),
                        TaFunc::Mom | TaFunc::Roc => {
                            mom_roc_arm_generic(ring, cells, x, func == TaFunc::Mom)
                        }
                        TaFunc::Wma => wma_arm_generic(ring, cells, x),
                        TaFunc::Cci => cci_arm_generic(ring, cells, x),
                        TaFunc::Cmo => cmo_arm_generic(ring, cells, x),
                        _ => percentile_linear_interpolation_arm_generic(
                            ring,
                            cells,
                            &mut site.scratch,
                            x,
                            bits_param(decl, 1),
                        ),
                    };
                    let shipped = advance(&mut engine, k, args, &lanes, bar);
                    present[k] += usize::from(!shipped[0].is_nan());
                    assert_same3(nan3(twin), shipped, &|| {
                        format!("{func:?} {:?} mode {mode} bar {bar}", params(decl))
                    });
                }
            }
        }
        // Non-vacuity, except the documented na classes: a one-bar
        // cci/correlation window (0/0), and a percentage whose rank leaves
        // the window or is not finite past a one-bar window.
        for (k, decl) in decls.iter().enumerate() {
            let func = decl.func().unwrap();
            let len = length_of(decl);
            let p = bits_param(decl, 1);
            let need = len <= 100
                && match func {
                    TaFunc::Cci | TaFunc::Correlation => len >= 2,
                    TaFunc::PercentileLinearInterpolation => {
                        p.is_finite() && (p <= 100.0 || len == 1)
                    }
                    _ => true,
                };
            assert!(
                !need || present[k] > 0,
                "{func:?} {:?}: no present output",
                params(decl)
            );
        }
    }
}

/// `ta.math_sum`, `ta.swma`, `ta.cog`, `ta.percentrank`, `ta.wvad`,
/// `ta.iii`, `ta.mfi`, `ta.nvi` and `ta.pvi`: twin and shipped engine agree
/// through warm-up, holes, specials, flat windows and clamped lengths
/// (31/32 around the window-kind switch included); the extra outputs are
/// na; every site whose output can be present produces present values, and
/// nvi/pvi move off their start value 1.
#[test]
#[allow(clippy::too_many_lines)]
fn generic_sum_and_volume_twins_match_the_shipped_engine() {
    let mut rng = Rng(0xbb67_ae85_84ca_a73b);
    let window_funcs = [
        TaFunc::MathSum,
        TaFunc::Swma,
        TaFunc::Cog,
        TaFunc::PercentRank,
    ];
    for param in [
        i64::MIN,
        -1,
        0,
        1,
        2,
        3,
        4,
        5,
        14,
        31,
        32,
        100,
        100_001,
        i64::MAX,
    ] {
        let mut decls = vec![
            Decl::new(TaFunc::Mfi, &[param]).unwrap(),
            Decl::new(TaFunc::Wvad, &[]).unwrap(),
            Decl::new(TaFunc::Iii, &[]).unwrap(),
            Decl::new(TaFunc::Nvi, &[]).unwrap(),
            Decl::new(TaFunc::Pvi, &[]).unwrap(),
        ];
        for func in window_funcs {
            decls.push(Decl::new(func, &[param]).unwrap());
        }
        let mut present = vec![0usize; decls.len()];
        let mut moved = vec![0usize; decls.len()];
        for mode in 0..5 {
            let n = 300;
            let lanes = bars(&mut rng, mode, n);
            let mut run = Run::new(&decls);
            let mut engine = run.engine();
            // mfi's previous source; nvi/pvi's value, previous close and
            // previous volume.
            let mut sites: Vec<(WindowSite, [f64; 4])> = decls
                .iter()
                .map(|d| {
                    let length = length_of(d);
                    let cap = match d.func().unwrap() {
                        TaFunc::PercentRank => length.saturating_add(1),
                        TaFunc::Swma => 4,
                        _ => length,
                    };
                    (
                        WindowSite::new(cap, 0, 2 * cap),
                        [f64::NAN, 1.0, f64::NAN, f64::NAN],
                    )
                })
                .collect();
            for bar in 0..n as u32 {
                let args = [
                    sample(&mut rng, mode, bar as usize),
                    sample(&mut rng, mode, bar as usize + 1),
                    sample(&mut rng, mode, bar as usize + 2),
                ];
                let (o, h, l, c, v) = (
                    lanes.open(bar),
                    lanes.high(bar),
                    lanes.low(bar),
                    lanes.close(bar),
                    lanes.volume(bar),
                );
                for (k, decl) in decls.iter().enumerate() {
                    let func = decl.func().unwrap();
                    let (site, [prev, value, prev_close, prev_volume]) = &mut sites[k];
                    let (ring, cells, x) = (&mut site.ring, &mut site.cells, args[0]);
                    let twin = match func {
                        TaFunc::Wvad => wvad_arm_generic(o, h, l, c, v),
                        TaFunc::Iii => iii_arm_generic(h, l, c, v),
                        TaFunc::Mfi => mfi_arm_generic(prev, &mut site.pring, cells, x, v),
                        TaFunc::Nvi | TaFunc::Pvi => {
                            volume_index_arm_generic(func, value, prev_close, prev_volume, c, v)
                        }
                        TaFunc::MathSum => math_sum_arm_generic(ring, cells, x),
                        TaFunc::Swma => swma_arm_generic(ring, cells, x),
                        TaFunc::Cog => cog_arm_generic(ring, cells, x),
                        _ => percent_rank_arm_generic(ring, cells, x),
                    };
                    let shipped = advance(&mut engine, k, args, &lanes, bar);
                    present[k] += usize::from(!shipped[0].is_nan());
                    moved[k] += usize::from(shipped[0] != 1.0);
                    assert_same3(nan3(twin), shipped, &|| {
                        format!("{func:?} {param} mode {mode} bar {bar}")
                    });
                }
            }
        }
        for (k, decl) in decls.iter().enumerate() {
            let func = decl.func().unwrap();
            let need = length_of(decl) <= 100
                || matches!(
                    func,
                    TaFunc::Wvad | TaFunc::Iii | TaFunc::Nvi | TaFunc::Pvi | TaFunc::Swma
                );
            assert!(
                !need || present[k] > 0,
                "{func:?} {param}: no present output"
            );
            if matches!(func, TaFunc::Nvi | TaFunc::Pvi) {
                assert!(moved[k] > 0, "{func:?}: never moved off 1");
            }
        }
    }
}

/// A time lane only (prices read na), for `timeframe.change`.
struct TimeBars {
    time: Vec<i64>,
}

impl Lanes for TimeBars {
    fn open(&self, _bar: u32) -> f64 {
        f64::NAN
    }
    fn high(&self, _bar: u32) -> f64 {
        f64::NAN
    }
    fn low(&self, _bar: u32) -> f64 {
        f64::NAN
    }
    fn close(&self, _bar: u32) -> f64 {
        f64::NAN
    }
    fn volume(&self, _bar: u32) -> f64 {
        f64::NAN
    }
    fn time_ms(&self, bar: u32) -> i64 {
        self.time.get(bar as usize).copied().unwrap_or(0)
    }
}

/// `timeframe_change_arm_generic` against the shipped
/// `State::TimeframeChange` arm, bit for bit, over timeframe params absent,
/// `i64::MIN`, negative, 0, ordinary, at the `saturating_mul` edge and
/// `i64::MAX`, and times at `i64::MIN`/`MAX`, bucket edges, repeats,
/// monotone runs and raw bits. The first bar is a change (1), every output
/// is 0 or 1, the extras are na, and every site sees both changed and
/// unchanged bars.
#[test]
#[allow(clippy::too_many_lines)]
fn generic_timeframe_change_twin_matches_the_shipped_engine() {
    let mut rng = Rng(0x3c6e_f372_fe94_f82b);
    let sat = i64::MAX / 1000;
    let params: [Option<i64>; 13] = [
        None,
        Some(i64::MIN),
        Some(-86_400),
        Some(-1),
        Some(0),
        Some(1),
        Some(60),
        Some(3_600),
        Some(86_400),
        Some(sat),
        Some(sat + 1),
        Some(i64::MAX - 1),
        Some(i64::MAX),
    ];
    let decls: Vec<Decl> = params
        .iter()
        .map(|p| match p {
            Some(p) => Decl::new(TaFunc::TimeframeChange, &[*p]).unwrap(),
            None => Decl::new(TaFunc::TimeframeChange, &[]).unwrap(),
        })
        .collect();
    let edges = [
        i64::MIN,
        i64::MIN + 1,
        -1_000_000_000_000,
        -86_400_000,
        -60_001,
        -60_000,
        -59_999,
        -1_001,
        -1_000,
        -999,
        -1,
        0,
        1,
        999,
        1_000,
        1_001,
        59_999,
        60_000,
        86_399_999,
        86_400_000,
        1_700_000_000_000,
        sat * 1000 - 1,
        sat * 1000,
        i64::MAX - 1,
        i64::MAX,
    ];
    let mut changed = vec![0usize; decls.len()];
    let mut unchanged = vec![0usize; decls.len()];
    for mode in 0..4 {
        let n = 400usize;
        let time: Vec<i64> = match mode {
            // Edge values, each repeated so unchanged bars occur.
            0 => (0..n).map(|i| edges[(i / 2) % edges.len()]).collect(),
            1 => (0..n).map(|_| rng.next() as i64).collect(),
            // A monotone 1-minute-ish run through 0 with jitter and repeats.
            2 => {
                let mut t = -12_000_000i64;
                (0..n)
                    .map(|_| {
                        t += (rng.next() % 61_000) as i64;
                        t
                    })
                    .collect()
            }
            // Random picks among the edges and small offsets of them.
            _ => (0..n)
                .map(|_| {
                    let e = edges[(rng.next() % edges.len() as u64) as usize];
                    e.wrapping_add((rng.next() % 3) as i64 - 1)
                })
                .collect(),
        };
        let lanes = TimeBars { time };
        let mut run = Run::new(&decls);
        let mut engine = run.engine();
        let mut prev = vec![i64::MIN; decls.len()];
        for bar in 0..n as u32 {
            for (k, decl) in decls.iter().enumerate() {
                let twin: f64 =
                    timeframe_change_arm_generic(&mut prev[k], decl.param(0), lanes.time_ms(bar));
                let shipped = advance(&mut engine, k, [f64::NAN; 3], &lanes, bar);
                let ctx = || format!("mode {mode} bar {bar} param {:?}", params[k]);
                assert_eq!(twin.to_bits(), shipped[0].to_bits(), "{}", ctx());
                assert!(shipped[1].is_nan() && shipped[2].is_nan(), "{}", ctx());
                if bar == 0 {
                    assert_eq!(shipped[0], 1.0, "first bar is a change: {}", ctx());
                }
                if shipped[0] == 1.0 {
                    changed[k] += 1;
                } else {
                    assert_eq!(shipped[0].to_bits(), 0.0f64.to_bits(), "{}", ctx());
                    unchanged[k] += 1;
                }
            }
        }
    }
    for k in 0..decls.len() {
        assert!(
            changed[k] > 4 && unchanged[k] > 0,
            "param {:?}: changed {} unchanged {}",
            params[k],
            changed[k],
            unchanged[k]
        );
    }
}

const EXTREMUM_FUNCS: [TaFunc; 4] = [
    TaFunc::Highest,
    TaFunc::Lowest,
    TaFunc::HighestBars,
    TaFunc::LowestBars,
];

/// What the extremum runs saw (non-vacuity).
#[derive(Default)]
struct ExtremumStats {
    present: [usize; 4],
    na: usize,
    /// `*bars` outputs whose best value occurs more than once.
    ties: usize,
    /// `*bars` outputs that are not the newest bar.
    older: usize,
    /// Scalar outputs equal to zero, by sign bit, short and long sites.
    pos_zero: [usize; 2],
    neg_zero: [usize; 2],
}

/// Feed `xs` to fresh sites of the four extremum functions at length
/// `param` and check bar by bar, bit for bit: the shipped engine
/// (`State::Window` below length 32, `State::WindowExtremum` from 32), the
/// short-window twins and the long-window twin agree; na is the canonical
/// `f64::NAN` bit pattern; and the `*bars` tie-break is the most recent bar
/// that no other bar in the window beats.
fn check_extremum_run(param: i64, xs: &[f64], stats: &mut ExtremumStats) {
    let decls: Vec<Decl> = EXTREMUM_FUNCS
        .iter()
        .map(|f| Decl::new(*f, &[param]).unwrap())
        .collect();
    let cap = length_of(&decls[0]);
    let long = usize::from(cap >= 32);
    let mut run = Run::new(&decls);
    let mut engine = run.engine();
    let lanes = TimeBars { time: vec![] };
    let mut short: Vec<(Ring, Vec<f64>)> = (0..4)
        .map(|_| (Ring::new(0, cap), vec![f64::NAN; cap as usize]))
        .collect();
    let mut queued: Vec<(ExtremumWindow, Vec<f64>)> = (0..4)
        .map(|_| (ExtremumWindow::new(0, cap), vec![f64::NAN; cap as usize]))
        .collect();
    for (bar, &x) in xs.iter().enumerate() {
        let start = (bar + 1).saturating_sub(cap as usize);
        let window = &xs[start..=bar];
        let full = window.len() == cap as usize;
        for (k, &func) in EXTREMUM_FUNCS.iter().enumerate() {
            let highest = matches!(func, TaFunc::Highest | TaFunc::HighestBars);
            let bars = matches!(func, TaFunc::HighestBars | TaFunc::LowestBars);
            let shipped = advance(&mut engine, k, [x, f64::NAN, f64::NAN], &lanes, bar as u32);
            let (ring, ring_cells) = &mut short[k];
            let twin = if bars {
                extremum_bars_short_arm_generic(ring, ring_cells, x, highest)
            } else {
                extremum_short_arm_generic(ring, ring_cells, x, highest)
            };
            let (w, w_cells) = &mut queued[k];
            let long_twin = window_extremum_arm_generic(w, w_cells, x, highest, bars);
            let ctx = || format!("{func:?} {param} bar {bar} of {xs:?}");
            assert_eq!(twin.to_bits(), shipped[0].to_bits(), "short twin {}", ctx());
            assert_eq!(
                long_twin.to_bits(),
                shipped[0].to_bits(),
                "long twin {}",
                ctx()
            );
            assert!(shipped[1].is_nan() && shipped[2].is_nan(), "{}", ctx());
            let value = shipped[0];
            if value.is_nan() {
                assert_eq!(
                    value.to_bits(),
                    f64::NAN.to_bits(),
                    "canonical na {}",
                    ctx()
                );
                stats.na += 1;
                continue;
            }
            assert!(full, "present before the window is full: {}", ctx());
            stats.present[k] += 1;
            if bars {
                // An independent reading of the tie-break: the most recent
                // cell that no other cell beats.
                let last_best = (0..window.len())
                    .rev()
                    .find(|&i| {
                        window.iter().all(|&v| {
                            if highest {
                                window[i] >= v
                            } else {
                                window[i] <= v
                            }
                        })
                    })
                    .unwrap();
                let want = -((window.len() - 1 - last_best) as f64);
                assert_eq!(value.to_bits(), want.to_bits(), "tie-break {}", ctx());
                let copies = window.iter().filter(|&&v| v == window[last_best]).count();
                stats.ties += usize::from(copies > 1);
                stats.older += usize::from(last_best + 1 != window.len());
            } else if value == 0.0 {
                if value.is_sign_negative() {
                    stats.neg_zero[long] += 1;
                } else {
                    stats.pos_zero[long] += 1;
                }
            }
        }
    }
}

/// `ta.highest`/`ta.lowest`/`ta.highestbars`/`ta.lowestbars`: the shipped
/// engine, the short-window twins (`extremum_short_arm_generic`,
/// `extremum_bars_short_arm_generic`) and the long-window twin
/// (`window_extremum_arm_generic`) agree bit for bit for lengths 1 to 40
/// and the clamped ones, on random values, specials, raw bits, flat
/// stretches with and without holes, signed zeros, two-value ties,
/// infinities, monotone runs and a hole swept through every window
/// position. Window extrema never return `-0.0`.
#[test]
fn generic_extremum_twins_match_the_shipped_engine() {
    const ZEROS: [f64; 5] = [0.0, -0.0, 0.0, -0.0, f64::NAN];
    const INFS: [f64; 6] = [
        f64::INFINITY,
        f64::NEG_INFINITY,
        0.0,
        -0.0,
        1.0,
        f64::from_bits(0xfff8_0000_0000_1234),
    ];
    let mut rng = Rng(0x3c6e_f372_fe94_f82b);
    let mut total = ExtremumStats::default();
    for param in (1..=40).chain([i64::MIN, -1, 0, 100, 100_001, i64::MAX]) {
        let cap = param.clamp(1, 100_000) as usize;
        let mut stats = ExtremumStats::default();
        for mode in 0..10u32 {
            let xs: Vec<f64> = (0..200)
                .map(|i| match mode {
                    0..=4 => sample(&mut rng, mode, i),
                    5 => ZEROS[(rng.next() % 5) as usize],
                    6 => (rng.next() % 2) as f64 + 1.0,
                    7 => INFS[(rng.next() % 6) as usize],
                    8 => i as f64,
                    _ => -(i as f64),
                })
                .collect();
            check_extremum_run(param, &xs, &mut stats);
        }
        // One hole every `cap + 1` bars: each full window holds at most one
        // hole and every position is hit.
        if cap <= 40 {
            for phase in 0..=cap {
                for flavour in 0..3u64 {
                    let hole = if phase % 2 == 0 {
                        f64::NAN
                    } else {
                        f64::from_bits(0x7ff8_0000_0000_0abc)
                    };
                    let xs: Vec<f64> = (0..3 * cap + 3)
                        .map(|i| {
                            let raw = rng.next();
                            if i % (cap + 1) == phase {
                                hole
                            } else if flavour == 0 {
                                (raw % 3) as f64
                            } else if flavour == 1 {
                                ZEROS[(raw % 4) as usize]
                            } else {
                                (raw % 2001) as f64 * 0.5 - 500.0
                            }
                        })
                        .collect();
                    check_extremum_run(param, &xs, &mut stats);
                }
            }
        }
        if cap <= 100 {
            assert!(
                stats.present.iter().all(|&c| c > 0) && stats.na > 0,
                "{param}: present {:?} na {}",
                stats.present,
                stats.na
            );
        }
        if (2..=40).contains(&cap) {
            assert!(stats.ties > 0 && stats.older > 0, "{param}");
            let long = usize::from(cap >= 32);
            assert!(stats.pos_zero[long] > 0, "{param}");
        }
        for k in 0..4 {
            total.present[k] += stats.present[k];
        }
        for k in 0..2 {
            total.pos_zero[k] += stats.pos_zero[k];
            total.neg_zero[k] += stats.neg_zero[k];
        }
    }
    assert!(
        total.present.iter().all(|&c| c > 10_000),
        "{:?}",
        total.present
    );
    assert!(total.pos_zero.iter().all(|&c| c > 0));
    assert_eq!(total.neg_zero, [0, 0]);
}

/// `arena::tie_block` and its twin `tie_block_generic` (and the `tie_at`
/// lookup over a sorted prefix, `tie_at_generic`) agree on sorted slices of
/// lengths 0 to 39 with tie runs, signed zeros, infinities, raw bits and
/// NaN probes; plus absolute cases: the block starts at the totalOrder
/// lower bound of the probe and runs while the elements are `==` to it.
#[test]
fn tie_block_twin_matches_the_shipped_tie_block() {
    use crate::arena::{tie_block, tie_block_generic};
    let mut rng = Rng(0x0123_4567_89ab_cdef);
    let mut nonempty = 0usize;
    for len in 0..40usize {
        for mode in 0..4u32 {
            let mut v: Vec<f64> = (0..len)
                .map(|i| match mode {
                    0 => (rng.next() % 4) as f64,
                    1 => SPECIALS[(rng.next() % SPECIALS.len() as u64) as usize],
                    2 => f64::from_bits(rng.next()),
                    _ => [0.0, -0.0, 1.0, f64::INFINITY][(i + rng.next() as usize) % 4],
                })
                .collect();
            v.sort_by(f64::total_cmp);
            let mut probes: Vec<f64> = v.clone();
            probes.extend_from_slice(&SPECIALS);
            for x in probes {
                let shipped = tie_block(&v, x);
                assert_eq!(tie_block_generic(&v, x), shipped, "{v:?} {x}");
                for prefix in [0, len / 2, len, len + 1] {
                    let want = v.get(..prefix).map_or((0, 1), |s| tie_block(s, x));
                    assert_eq!(tie_at_generic(&v, prefix, x), want, "{v:?} {prefix} {x}");
                }
                nonempty += usize::from(shipped.1 > 0);
            }
        }
    }
    assert!(nonempty > 1000, "{nonempty}");
    let sorted = [-0.0, 0.0, 0.0, 1.0];
    for (x, want) in [
        (0.0, (1, 2)),
        (-0.0, (0, 3)),
        (1.0, (3, 1)),
        (2.0, (4, 0)),
        (f64::NAN, (4, 0)),
        (-f64::NAN, (0, 0)),
    ] {
        assert_eq!(tie_block(&sorted, x), want, "{x}");
        assert_eq!(tie_block_generic(&sorted, x), want, "{x}");
    }
}

/// `Ring::last`/`Ring::last_window_ready` and their twins
/// (`last_generic`, `last_window_ready_generic`) agree on rings of caps 1
/// to 7 at every fill level (empty included), with an na cell at every
/// position and every `k` up to `cap + 1`.
#[test]
fn ring_twins_match_the_shipped_ring_methods() {
    let mut ready = 0usize;
    for cap in 1..8u32 {
        for pushes in 0..(2 * cap + 2) {
            for hole in 0..=pushes {
                let mut ring = Ring::new(0, cap);
                let mut cells = vec![0.0f64; cap as usize];
                for j in 0..pushes {
                    let x = if j == hole { f64::NAN } else { f64::from(j) };
                    ring.push(&mut cells, x);
                }
                let ctx = format!("{cap} {pushes} {hole}");
                let last = ring.last(&cells);
                assert!(same_f64(ring.last_generic(&cells), last), "{ctx}");
                if pushes == 0 {
                    assert!(last.is_nan(), "{ctx}");
                } else if hole + 1 != pushes {
                    assert_eq!(last, f64::from(pushes - 1), "{ctx}");
                }
                for k in 0..=cap + 1 {
                    let shipped = ring.last_window_ready(&cells, k);
                    assert_eq!(
                        ring.last_window_ready_generic(&cells, k),
                        shipped,
                        "{ctx} {k}"
                    );
                    ready += usize::from(shipped);
                }
            }
        }
    }
    assert!(ready > 100, "{ready}");
}

/// Every method of `<f64 as FloatOps>` returns, bit for bit, the `f64_op`
/// operation it stands for, on specials, raw bit patterns and integers.
#[test]
#[allow(clippy::too_many_lines)]
fn float_ops_for_f64_is_the_f64_op_dictionary() {
    let mut rng = Rng(0x6a09_e667_f3bc_c909);
    let mut values: Vec<f64> = SPECIALS.to_vec();
    values.extend([
        -f64::NAN,
        f64::from_bits(0x7ff8_0000_0000_0abc),
        0.5,
        -2.5,
        1e300,
        -1e-300,
        4.5,
        -4.5,
    ]);
    values.extend((0..24).map(|_| f64::from_bits(rng.next())));
    let same = |a: f64, b: f64| a.to_bits() == b.to_bits();
    assert!(same(<f64 as FloatOps>::one(), f64_op!(one)));
    assert!(same(<f64 as FloatOps>::two(), f64_op!(two)));
    assert!(<f64 as FloatOps>::nan().is_nan() && f64_op!(nan).is_nan());
    assert!(same(<f64 as FloatOps>::nan(), f64_op!(nan)));
    assert!(same(<f64 as FloatOps>::zero(), f64_op!(zero)));
    assert!(same(<f64 as FloatOps>::hundred(), f64_op!(hundred)));
    assert!(same(<f64 as FloatOps>::neg_one(), f64_op!(neg_one)));
    assert!(same(<f64 as FloatOps>::three(), f64_op!(three)));
    assert!(same(<f64 as FloatOps>::six(), f64_op!(six)));
    assert!(same(<f64 as FloatOps>::lowest(), f64_op!(lowest)));
    assert!(same(<f64 as FloatOps>::highest(), f64_op!(highest)));
    assert!(same(<f64 as FloatOps>::lambert(), f64_op!(lambert)));
    // The constants are the literals they name.
    for (got, want) in [
        (<f64 as FloatOps>::one(), 1.0),
        (<f64 as FloatOps>::two(), 2.0),
        (<f64 as FloatOps>::zero(), 0.0),
        (<f64 as FloatOps>::hundred(), 100.0),
        (<f64 as FloatOps>::neg_one(), -1.0),
        (<f64 as FloatOps>::three(), 3.0),
        (<f64 as FloatOps>::six(), 6.0),
        (<f64 as FloatOps>::lowest(), f64::MIN),
        (<f64 as FloatOps>::highest(), f64::MAX),
        (<f64 as FloatOps>::lambert(), 0.015),
    ] {
        assert!(same(got, want), "{got} {want}");
    }
    for n in [0u32, 1, 7, u32::MAX] {
        assert!(same(<f64 as FloatOps>::from_u32(n), f64_op!(from_u32 n)));
    }
    for n in [0i64, -1, 7, i64::MIN, i64::MAX, (1 << 53) + 1] {
        assert!(same(<f64 as FloatOps>::from_i64(n), f64_op!(from_i64 n)));
    }
    for n in [0usize, 1, 7, usize::MAX, (1 << 53) + 1] {
        assert!(same(
            <f64 as FloatOps>::from_usize(n),
            f64_op!(from_usize n)
        ));
    }
    for &a in &values {
        let ctx = || format!("{a:e} ({:#x})", a.to_bits());
        assert_eq!(<f64 as FloatOps>::is_nan(a), f64_op!(is_nan a), "{}", ctx());
        assert_eq!(
            <f64 as FloatOps>::is_finite(a),
            f64_op!(is_finite a),
            "{}",
            ctx()
        );
        assert_eq!(
            <f64 as FloatOps>::eq_zero(a),
            f64_op!(eq_zero a),
            "{}",
            ctx()
        );
        assert_eq!(
            <f64 as FloatOps>::to_usize(a),
            f64_op!(to_usize a),
            "{}",
            ctx()
        );
        for (name, got, want) in [
            ("neg", <f64 as FloatOps>::neg(a), f64_op!(neg a)),
            ("max_min", <f64 as FloatOps>::max_min(a), f64_op!(max_min a)),
            ("min_max", <f64 as FloatOps>::min_max(a), f64_op!(min_max a)),
            ("abs", <f64 as FloatOps>::abs(a), f64_op!(abs a)),
            ("sqrt", <f64 as FloatOps>::sqrt(a), f64_op!(sqrt a)),
            ("floor", <f64 as FloatOps>::floor(a), f64_op!(floor a)),
            ("ceil", <f64 as FloatOps>::ceil(a), f64_op!(ceil a)),
            ("exp", <f64 as FloatOps>::exp(a), f64_op!(exp a)),
        ] {
            assert!(same_f64(got, want), "{name} {}: {got} vs {want}", ctx());
        }
        for &b in &values {
            let ctx = || format!("{a:e} {b:e} ({:#x} {:#x})", a.to_bits(), b.to_bits());
            for (name, got, want) in [
                ("ge", <f64 as FloatOps>::ge(a, b), f64_op!(ge a, b)),
                ("le", <f64 as FloatOps>::le(a, b), f64_op!(le a, b)),
                ("gt", <f64 as FloatOps>::gt(a, b), f64_op!(gt a, b)),
                ("lt", <f64 as FloatOps>::lt(a, b), f64_op!(lt a, b)),
                ("feq", <f64 as FloatOps>::feq(a, b), f64_op!(feq a, b)),
                (
                    "total_gt",
                    <f64 as FloatOps>::total_gt(a, b),
                    f64_op!(total_gt a, b),
                ),
                (
                    "total_lt",
                    <f64 as FloatOps>::total_lt(a, b),
                    f64_op!(total_lt a, b),
                ),
            ] {
                assert_eq!(got, want, "{name} {}", ctx());
            }
            // `max`/`min` pick an operand (or `+0.0`/`-0.0` on a tie), so
            // they are exact on bits, NaN payload included.
            for (name, got, want, exact) in [
                (
                    "add",
                    <f64 as FloatOps>::add(a, b),
                    f64_op!(add a, b),
                    false,
                ),
                (
                    "sub",
                    <f64 as FloatOps>::sub(a, b),
                    f64_op!(sub a, b),
                    false,
                ),
                (
                    "mul",
                    <f64 as FloatOps>::mul(a, b),
                    f64_op!(mul a, b),
                    false,
                ),
                (
                    "div",
                    <f64 as FloatOps>::div(a, b),
                    f64_op!(div a, b),
                    false,
                ),
                (
                    "midpoint",
                    <f64 as FloatOps>::midpoint(a, b),
                    f64_op!(midpoint a, b),
                    false,
                ),
                ("max", <f64 as FloatOps>::max(a, b), f64_op!(max a, b), true),
                ("min", <f64 as FloatOps>::min(a, b), f64_op!(min a, b), true),
            ] {
                let ok = if exact {
                    same(got, want)
                } else {
                    same_f64(got, want)
                };
                assert!(ok, "{name} {}: {got} vs {want}", ctx());
            }
        }
    }
    // Spot values that tell the operations apart.
    assert_eq!(<f64 as FloatOps>::sub(5.0, 3.0), 2.0);
    assert_eq!(<f64 as FloatOps>::div(6.0, 3.0), 2.0);
    assert!(same(<f64 as FloatOps>::max(-0.0, 0.0), 0.0));
    assert!(same(<f64 as FloatOps>::min(0.0, -0.0), -0.0));
    assert_eq!(<f64 as FloatOps>::max(f64::NAN, 1.0), 1.0);
    assert_eq!(<f64 as FloatOps>::min(1.0, f64::NAN), 1.0);
    assert_eq!(<f64 as FloatOps>::max_min(f64::NEG_INFINITY), f64::MIN);
    assert_eq!(<f64 as FloatOps>::min_max(f64::INFINITY), f64::MAX);
    assert_eq!(<f64 as FloatOps>::to_usize(-3.5), 0);
    assert_eq!(<f64 as FloatOps>::to_usize(f64::NAN), 0);
    assert_eq!(<f64 as FloatOps>::to_usize(3.9), 3);
    assert_eq!(<f64 as FloatOps>::midpoint(f64::MAX, f64::MAX), f64::MAX);
    assert_eq!(<f64 as FloatOps>::floor(-2.5), -3.0);
    assert_eq!(<f64 as FloatOps>::ceil(-2.5), -2.0);
    assert_eq!(<f64 as FloatOps>::sqrt(9.0), 3.0);
    assert!(<f64 as FloatOps>::total_lt(-0.0, 0.0) && !<f64 as FloatOps>::lt(-0.0, 0.0));
    assert!(<f64 as FloatOps>::feq(-0.0, 0.0) && !<f64 as FloatOps>::feq(f64::NAN, f64::NAN));
}
