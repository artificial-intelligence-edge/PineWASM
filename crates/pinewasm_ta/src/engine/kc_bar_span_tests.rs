//! `ta.kc`/`ta.kcw` with `useTrueRange = false`: the bar range is
//! `high - low`, and a bar with a missing or non-finite high or low has no
//! range (na bands, range recursion untouched).

extern crate std;

use super::{Engine, Lanes};
use crate::state::{Layout, State};
use crate::{Decl, TaFunc};
use std::{vec, vec::Vec};

struct Bars {
    high: Vec<f64>,
    low: Vec<f64>,
    close: Vec<f64>,
}

impl Lanes for Bars {
    fn open(&self, _bar: u32) -> f64 {
        f64::NAN
    }
    fn high(&self, bar: u32) -> f64 {
        self.high[bar as usize]
    }
    fn low(&self, bar: u32) -> f64 {
        self.low[bar as usize]
    }
    fn close(&self, bar: u32) -> f64 {
        self.close[bar as usize]
    }
    fn volume(&self, _bar: u32) -> f64 {
        f64::NAN
    }
    fn time_ms(&self, bar: u32) -> i64 {
        i64::from(bar)
    }
}

/// Length 1 (alpha 1, so every output is the current bar's input) and
/// multiplier 2. Bar 1 has an na high and bar 2 an infinite high: both
/// have na bands and an na width while the basis follows the source. Bar 3
/// uses `high - low = 1`, not the true range `100 - 4 = 96` that the
/// previous close would give, which the `useTrueRange = true` site shows
/// beside it.
#[test]
fn keltner_without_true_range_uses_high_minus_low_and_is_na_on_a_missing_side() {
    let mult = 2.0f64.to_bits() as i64;
    let decls = [
        Decl::new(TaFunc::Kc, &[1, mult, 0]).unwrap(),
        Decl::new(TaFunc::Kcw, &[1, mult, 0]).unwrap(),
        Decl::new(TaFunc::Kc, &[1, mult, 1]).unwrap(),
    ];
    let lanes = Bars {
        high: vec![3.0, f64::NAN, f64::INFINITY, 5.0],
        low: vec![1.0, 1.0, 0.0, 4.0],
        close: vec![2.0, 2.0, 100.0, 4.5],
    };
    let sources = [2.0, 4.0, 10.0, 10.0];
    let layout = Layout::plan(&decls);
    let mut states = vec![State::Invalid; decls.len()];
    let mut cells = vec![f64::NAN; layout.cells as usize];
    let mut scratch = vec![f64::NAN; layout.scratch as usize];
    let mut engine = Engine::init(&decls, &mut states, &mut cells, &mut scratch);
    let mut kc = Vec::new();
    let mut kcw = Vec::new();
    let mut kc_tr = Vec::new();
    for (bar, &x) in sources.iter().enumerate() {
        let bar = bar as u32;
        let o = engine.advance(0, [x; 3], &lanes, bar).unwrap();
        kc.push([o.value, o.extra[0], o.extra[1]]);
        kcw.push(engine.advance(1, [x; 3], &lanes, bar).unwrap().value);
        let o = engine.advance(2, [x; 3], &lanes, bar).unwrap();
        kc_tr.push([o.value, o.extra[0], o.extra[1]]);
    }
    let bits = |rows: &[[f64; 3]]| rows.iter().map(|r| r.map(f64::to_bits)).collect::<Vec<_>>();
    let nan = f64::NAN;
    assert_eq!(
        bits(&kc),
        bits(&[
            [2.0, 6.0, -2.0],
            [4.0, nan, nan],
            [10.0, nan, nan],
            [10.0, 12.0, 8.0],
        ])
    );
    // `2 * mult * range / basis`.
    assert_eq!(kcw[0], 4.0);
    assert!(kcw[1].is_nan() && kcw[2].is_nan());
    assert_eq!(kcw[3], 0.4);
    // With the true range bar 0 has no range (no previous close), and bar 3
    // reaches back to the close of 100.
    assert!(kc_tr[0][1].is_nan());
    assert_eq!(kc_tr[3], [10.0, 10.0 + 2.0 * 96.0, 10.0 - 2.0 * 96.0]);
}
