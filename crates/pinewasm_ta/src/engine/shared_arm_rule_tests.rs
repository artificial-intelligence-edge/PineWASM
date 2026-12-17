//! Absolute checks on rules that live in the arm macros the shipped engine
//! and its Aeneas generic twin share.
//!
//! The twin tests compare the twin with the shipped engine, so a change to a
//! shared macro body changes both sides and those tests still pass. The
//! checks here pin each rule to values derived by hand from the documented
//! rule (the Pine reference scripts for `ta.supertrend` and `ta.sar`), so a
//! change to the shared body fails here.

extern crate std;

use super::{Engine, Lanes};
use crate::state::{Layout, State};
use crate::{Decl, TaFunc};
use std::{format, vec, vec::Vec};

/// Per-bar market data. Out-of-range bars and the open and volume lanes
/// read as na; `time` is the bar's time in milliseconds.
#[derive(Default)]
struct Bars {
    high: Vec<f64>,
    low: Vec<f64>,
    close: Vec<f64>,
    time: Vec<i64>,
}

fn lane(v: &[f64], bar: u32) -> f64 {
    v.get(bar as usize).copied().unwrap_or(f64::NAN)
}

impl Lanes for Bars {
    fn open(&self, _bar: u32) -> f64 {
        f64::NAN
    }
    fn high(&self, bar: u32) -> f64 {
        lane(&self.high, bar)
    }
    fn low(&self, bar: u32) -> f64 {
        lane(&self.low, bar)
    }
    fn close(&self, bar: u32) -> f64 {
        lane(&self.close, bar)
    }
    fn volume(&self, _bar: u32) -> f64 {
        f64::NAN
    }
    fn time_ms(&self, bar: u32) -> i64 {
        self.time.get(bar as usize).copied().unwrap_or(0)
    }
}

/// Run every decl over `bars` bars (source `sources[bar]`, na past its end)
/// and return each site's `[value, extra0, extra1]` per bar.
fn run(decls: &[Decl], lanes: &Bars, sources: &[f64], bars: u32) -> Vec<Vec<[f64; 3]>> {
    let layout = Layout::plan(decls);
    let mut states = vec![State::Invalid; decls.len()];
    let mut cells = vec![f64::NAN; layout.cells as usize];
    let mut scratch = vec![f64::NAN; layout.scratch as usize];
    let mut engine = Engine::init(decls, &mut states, &mut cells, &mut scratch);
    let mut out = vec![Vec::new(); decls.len()];
    for bar in 0..bars {
        let x = lane(sources, bar);
        for (site, rows) in out.iter_mut().enumerate() {
            let o = engine.advance(site as u32, [x; 3], lanes, bar).unwrap();
            rows.push([o.value, o.extra[0], o.extra[1]]);
        }
    }
    out
}

/// Bits of a row, with every NaN mapped to the canonical `f64::NAN` so na
/// compares equal to na.
fn bits(rows: &[[f64; 3]]) -> Vec<[u64; 3]> {
    rows.iter()
        .map(|r| r.map(|v| if v.is_nan() { f64::NAN } else { v }.to_bits()))
        .collect()
}

const NA: f64 = f64::NAN;

/// `ta.mom(x, 2)` / `ta.roc(x, 2)`: na until `length` bars precede the
/// current one, then `x - x[2]` and `100 * (x - x[2]) / x[2]`. Only the two
/// endpoints are read, so an na bar in between does not poison, and an na
/// endpoint is na.
#[test]
fn mom_and_roc_wait_for_length_bars_and_read_only_the_endpoints() {
    let decls = [
        Decl::new(TaFunc::Mom, &[2]).unwrap(),
        Decl::new(TaFunc::Roc, &[2]).unwrap(),
    ];
    let sources = [1.0, 4.0, 9.0, 16.0, NA, 36.0, 49.0];
    let out = run(&decls, &Bars::default(), &sources, 7);
    let col = |rows: &[[f64; 3]]| rows.iter().map(|r| [r[0], NA, NA]).collect::<Vec<_>>();
    // Bar 5 reads 36 and x[2] = 16 across the na bar 4; bar 6 has the na
    // bar 4 as its oldest endpoint.
    assert_eq!(
        bits(&col(&out[0])),
        bits(&[
            [NA, NA, NA],
            [NA, NA, NA],
            [8.0, NA, NA],
            [12.0, NA, NA],
            [NA, NA, NA],
            [20.0, NA, NA],
            [NA, NA, NA],
        ])
    );
    assert_eq!(
        bits(&col(&out[1])),
        bits(&[
            [NA, NA, NA],
            [NA, NA, NA],
            [800.0, NA, NA],
            [300.0, NA, NA],
            [NA, NA, NA],
            [125.0, NA, NA],
            [NA, NA, NA],
        ])
    );
}

/// `ta.linreg(x, 3, offset)` on the line `x = 2 * bar`: the least-squares
/// line through the window is the input line itself, evaluated at
/// `length - 1 - offset`, so the result is the input `offset` bars back.
/// All the sums are small integers, so the values are exact.
#[test]
fn linreg_evaluates_the_line_offset_bars_before_the_newest() {
    let decls = [
        Decl::new(TaFunc::Linreg, &[3, 0]).unwrap(),
        Decl::new(TaFunc::Linreg, &[3, 1]).unwrap(),
        Decl::new(TaFunc::Linreg, &[3, 2]).unwrap(),
        Decl::new(TaFunc::Linreg, &[3, 4]).unwrap(),
    ];
    let sources = [0.0, 2.0, 4.0, 6.0];
    let out = run(&decls, &Bars::default(), &sources, 4);
    let values = |site: usize| out[site].iter().map(|r| r[0]).collect::<Vec<_>>();
    let expect = |want: [f64; 4], site: usize| {
        let got = values(site);
        let same = got
            .iter()
            .zip(want)
            .all(|(g, w)| (g.is_nan() && w.is_nan()) || g.to_bits() == w.to_bits());
        assert!(same, "site {site}: got {got:?}, want {want:?}");
    };
    expect([NA, NA, 4.0, 6.0], 0);
    expect([NA, NA, 2.0, 4.0], 1);
    expect([NA, NA, 0.0, 2.0], 2);
    // An offset past the window extrapolates the line backwards.
    expect([NA, NA, -4.0, -2.0], 3);
}

/// `timeframe.change(tf)` buckets the time by `tf * 1000` ms, and that
/// product saturates at `i64::MAX` instead of wrapping. With
/// `tf = i64::MAX` the divisor is `i64::MAX`, so 0, 1000 and `i64::MAX - 1`
/// share bucket 0 and only `i64::MAX` is in bucket 1. (A wrapped product
/// would be -1000, which puts 1000 in a new bucket.) With
/// `tf = i64::MAX / 1000` the product is exact and the bucket boundary is at
/// `tf * 1000`.
#[test]
fn timeframe_change_saturates_the_bucket_length() {
    let sat = i64::MAX / 1000;
    let decls = [
        Decl::new(TaFunc::TimeframeChange, &[i64::MAX]).unwrap(),
        Decl::new(TaFunc::TimeframeChange, &[sat + 1]).unwrap(),
        Decl::new(TaFunc::TimeframeChange, &[sat]).unwrap(),
    ];
    let lanes = Bars {
        time: vec![0, 1000, sat * 1000 - 1, sat * 1000, i64::MAX - 1, i64::MAX],
        ..Bars::default()
    };
    let out = run(&decls, &lanes, &[], 6);
    let values = |site: usize| out[site].iter().map(|r| r[0]).collect::<Vec<_>>();
    assert_eq!(values(0), [1.0, 0.0, 0.0, 0.0, 0.0, 1.0]);
    assert_eq!(values(1), [1.0, 0.0, 0.0, 0.0, 0.0, 1.0]);
    assert_eq!(values(2), [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
}

/// `ta.supertrend(1, 1)` over five bars, derived by hand from the Pine
/// reference script: `atr` with period 1 is the bar's true range (`high -
/// low` on the first bar), the basic bands are `hl2 ± atr`, the upper band
/// keeps its previous value unless `basic < prev` or `close[1] > prev`, the
/// lower band keeps its previous value unless `basic > prev` or
/// `close[1] < prev`. Direction is 1 on the first bar; then, when the
/// previous supertrend was the upper band, -1 only if `close > upper`
/// (strictly), else -1 unless `close < lower`. The output is
/// `[supertrend, direction, na]`.
///
/// - bar 0: tr 2, bands 11/7, direction 1 -> 11.
/// - bar 1: tr 3, basic 14/8; upper keeps 11, lower takes 8. The previous
///   supertrend was the upper band and `close = 11` equals it, so the
///   direction stays 1 -> 11.
/// - bar 2: tr 9, basic 28/10; upper keeps 11, lower takes 10;
///   `close = 19 > 11` -> direction -1 -> 10.
/// - bar 3: tr 2, basic 20/16; `close[1] = 19 > 11` so upper takes 20, lower
///   takes 16; previous supertrend 10 is not the upper band and
///   `18 >= 16` -> -1 -> 16.
/// - bar 4: tr 10, basic 19/-1; upper takes 19 (`19 < 20`), lower keeps 16;
///   `close = 9 < 16` -> direction 1 -> 19.
#[test]
fn supertrend_follows_the_reference_band_and_direction_rules() {
    let factor = 1.0f64.to_bits() as i64;
    let decls = [Decl::new(TaFunc::Supertrend, &[factor, 1]).unwrap()];
    let lanes = Bars {
        high: vec![10.0, 12.0, 20.0, 19.0, 10.0],
        low: vec![8.0, 10.0, 18.0, 17.0, 8.0],
        close: vec![9.0, 11.0, 19.0, 18.0, 9.0],
        ..Bars::default()
    };
    let out = run(&decls, &lanes, &[], 5);
    assert_eq!(
        bits(&out[0]),
        bits(&[
            [11.0, 1.0, NA],
            [11.0, 1.0, NA],
            [10.0, -1.0, NA],
            [16.0, -1.0, NA],
            [19.0, 1.0, NA],
        ])
    );
}

/// The Pine reference script of `ta.sar(start, inc, max)`, written out over
/// a hole-free history. Returns the value per bar and the largest
/// acceleration used in each trend direction (below = uptrend).
fn reference_sar(
    start: f64,
    inc: f64,
    max: f64,
    high: &[f64],
    low: &[f64],
    close: &[f64],
) -> (Vec<f64>, f64, f64) {
    let mut result = f64::NAN;
    let mut max_min = f64::NAN;
    let mut accel = f64::NAN;
    let mut is_below = false;
    let mut top_accel = [0.0f64; 2];
    let mut out = Vec::new();
    for bar in 0..high.len() {
        let mut first_trend_bar = false;
        if bar == 1 {
            if close[1] > close[0] {
                is_below = true;
                max_min = high[1];
                result = low[0];
            } else {
                is_below = false;
                max_min = low[1];
                result = high[0];
            }
            first_trend_bar = true;
            accel = start;
        }
        result += accel * (max_min - result);
        if is_below {
            if result > low[bar] {
                first_trend_bar = true;
                is_below = false;
                result = high[bar].max(max_min);
                max_min = low[bar];
                accel = start;
            }
        } else if result < high[bar] {
            first_trend_bar = true;
            is_below = true;
            result = low[bar].min(max_min);
            max_min = high[bar];
            accel = start;
        }
        if !first_trend_bar {
            if is_below {
                if high[bar] > max_min {
                    max_min = high[bar];
                    accel = (accel + inc).min(max);
                }
            } else if low[bar] < max_min {
                max_min = low[bar];
                accel = (accel + inc).min(max);
            }
        }
        if bar >= 1 {
            if is_below {
                result = result.min(low[bar - 1]);
                if bar > 1 {
                    result = result.min(low[bar - 2]);
                }
            } else {
                result = result.max(high[bar - 1]);
                if bar > 1 {
                    result = result.max(high[bar - 2]);
                }
            }
            let k = usize::from(!is_below);
            top_accel[k] = top_accel[k].max(accel);
        }
        out.push(if bar == 0 { f64::NAN } else { result });
    }
    (out, top_accel[0], top_accel[1])
}

/// `ta.sar(0.1, 0.1, 0.25)` through a long uptrend and then a long
/// downtrend, each making a new extreme every bar, so the acceleration
/// reaches the 0.25 cap in both directions. The engine must give the
/// reference script's values bit for bit.
#[test]
fn sar_caps_the_acceleration_in_both_trend_directions() {
    let (start, inc, max) = (0.1f64, 0.1f64, 0.25f64);
    let mut high = Vec::new();
    let mut low = Vec::new();
    let mut close = Vec::new();
    for i in 0..20 {
        let mid = 100.0 + 2.0 * f64::from(i);
        high.push(mid + 1.0);
        low.push(mid - 1.0);
        close.push(mid + 0.5);
    }
    for i in 1..=25 {
        let mid = 138.0 - 3.0 * f64::from(i);
        high.push(mid + 1.0);
        low.push(mid - 1.0);
        close.push(mid - 0.5);
    }
    let (want, top_up, top_down) = reference_sar(start, inc, max, &high, &low, &close);
    assert_eq!(
        top_up.to_bits(),
        max.to_bits(),
        "the uptrend reaches the cap"
    );
    assert_eq!(
        top_down.to_bits(),
        max.to_bits(),
        "the downtrend reaches the cap"
    );
    let decls = [Decl::new(
        TaFunc::Sar,
        &[
            start.to_bits() as i64,
            inc.to_bits() as i64,
            max.to_bits() as i64,
        ],
    )
    .unwrap()];
    let n = high.len() as u32;
    let lanes = Bars {
        high,
        low,
        close,
        ..Bars::default()
    };
    let out = run(&decls, &lanes, &[], n);
    for (bar, (row, w)) in out[0].iter().zip(&want).enumerate() {
        let ctx = format!("bar {bar}: got {}, want {w}", row[0]);
        if w.is_nan() {
            assert!(row[0].is_nan(), "{ctx}");
        } else {
            assert_eq!(row[0].to_bits(), w.to_bits(), "{ctx}");
        }
    }
    // Bar 1 by hand: the uptrend starts at low[0] = 99, moves 0.1 of the
    // way to high[1] = 103 (99.4) and is then held at or below low[0] = 99.
    assert_eq!(out[0][1][0], 99.0);
}
