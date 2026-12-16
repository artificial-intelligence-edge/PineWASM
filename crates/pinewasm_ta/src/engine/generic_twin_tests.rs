//! The extracted generic twins at `F = f64` against the shipped engine.
//!
//! The twins are what the Aeneas extraction translates, so they are only
//! compiled with `--features aeneas`. At `f64` every twin must return, bit
//! for bit, what the shipped `f64_op` expansion returns through
//! [`Engine::advance`] (any two NaNs agree: Rust leaves the NaN payload of
//! arithmetic unspecified). Two twins compute a different rule from the
//! shipped arm, `kcw_arm_generic` (percent, not ratio) and
//! `vwma_arm_generic` (one pair window, not two independent SMAs); `arms`
//! documents them and checks each against its rule.

extern crate std;

use super::{barssince_arm_generic, rsi_arm_generic, smooth_arm_generic, Engine, Lanes};
use crate::state::{ema_alpha_generic, length_of, rma_alpha_generic, Layout, Smoother, State};
use crate::{Decl, TaFunc};
use std::{vec, vec::Vec};

struct NoLanes;

impl Lanes for NoLanes {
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
        i64::from(bar)
    }
}

fn same_f64(a: f64, b: f64) -> bool {
    a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan())
}

/// The other generic twins (every `*_arm_generic`, the ring, tie-block and
/// extremum helpers, and the `FloatOps` dictionary) against the shipped
/// engine.
mod arms;

/// xorshift64: a fixed, seedable input stream.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

const SPECIALS: [f64; 12] = [
    f64::NAN,
    f64::INFINITY,
    f64::NEG_INFINITY,
    0.0,
    -0.0,
    f64::MAX,
    f64::MIN,
    f64::MIN_POSITIVE,
    5e-324,
    1.0,
    -1.0,
    2.5,
];

/// One input by mode: 0 half-integers in [-500, 500], 1 specials, 2 raw
/// bit patterns, 4 flat values in {0, 1, 2, 3} without holes, 3 the same
/// with an na hole every fifth input.
fn sample(rng: &mut Rng, mode: u32, i: usize) -> f64 {
    let raw = rng.next();
    match mode {
        0 => (raw % 2001) as f64 * 0.5 - 500.0,
        1 => SPECIALS[(raw % SPECIALS.len() as u64) as usize],
        2 => f64::from_bits(raw),
        4 => (raw % 4) as f64,
        _ if i % 5 == 0 => f64::NAN,
        _ => (raw % 4) as f64,
    }
}

/// Per-bar market data; out-of-range bars read as na.
struct Bars {
    open: Vec<f64>,
    high: Vec<f64>,
    low: Vec<f64>,
    close: Vec<f64>,
    volume: Vec<f64>,
}

fn lane(v: &[f64], bar: u32) -> f64 {
    v.get(bar as usize).copied().unwrap_or(f64::NAN)
}

impl Lanes for Bars {
    fn open(&self, bar: u32) -> f64 {
        lane(&self.open, bar)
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
    fn volume(&self, bar: u32) -> f64 {
        lane(&self.volume, bar)
    }
    fn time_ms(&self, bar: u32) -> i64 {
        i64::from(bar)
    }
}

fn bars(rng: &mut Rng, mode: u32, n: usize) -> Bars {
    let mut b = Bars {
        open: Vec::new(),
        high: Vec::new(),
        low: Vec::new(),
        close: Vec::new(),
        volume: Vec::new(),
    };
    for i in 0..n {
        b.high.push(sample(rng, mode, i));
        b.low.push(sample(rng, mode, i + 1));
        b.close.push(sample(rng, mode, i + 2));
        b.volume.push(sample(rng, mode, i + 3));
    }
    for i in 0..n {
        b.open.push(sample(rng, mode, i + 4));
    }
    b
}

/// The shipped engine's value output for one site of `decl` over `xs`.
fn shipped(decl: Decl, xs: &[f64]) -> Vec<f64> {
    let decls = [decl];
    let layout = Layout::plan(&decls);
    let mut states = vec![State::Invalid; 1];
    let mut cells = vec![f64::NAN; layout.cells as usize];
    let mut scratch = vec![f64::NAN; layout.scratch as usize];
    let mut engine = Engine::init(&decls, &mut states, &mut cells, &mut scratch);
    xs.iter()
        .enumerate()
        .map(|(bar, &x)| {
            engine
                .advance(0, [x; 3], &NoLanes, bar as u32)
                .unwrap()
                .value
        })
        .collect()
}

/// The generic alphas are the shipped literals' bits: `1 / length` and
/// `2 / (length + 1)`.
#[test]
fn generic_alphas_match_the_shipped_alphas() {
    for length in [1u32, 2, 3, 5, 14, 100, 100_000, u32::MAX] {
        let r: f64 = rma_alpha_generic(length);
        let e: f64 = ema_alpha_generic(length);
        assert_eq!(r.to_bits(), (1.0 / f64::from(length)).to_bits(), "{length}");
        assert_eq!(
            e.to_bits(),
            (2.0 / (f64::from(length) + 1.0)).to_bits(),
            "{length}"
        );
    }
    assert_eq!(rma_alpha_generic::<f64>(4), 0.25);
    assert_eq!(ema_alpha_generic::<f64>(3), 0.5);
}

/// `ta.ema`, `ta.rma`, `ta.atr` and `ta.rsi` through the generic smoothing
/// twins (`smooth_arm_generic`, `Smoother::advance_generic`,
/// `rsi_arm_generic`) give the shipped engine's outputs bar by bar, bit for
/// bit, on finite, special, raw-bit and na-holed inputs (`ta.atr` reads the
/// high/low/close lanes, so its true-range path runs too). The params cover
/// the clamped ones (`i64::MIN`, `0`, `100_000`, `i64::MAX`) as well as
/// lengths that seed at once, later, and never within 600 bars. The extra
/// outputs of these single-output arms are na.
#[test]
#[allow(clippy::too_many_lines)]
fn generic_smoothing_twins_match_the_shipped_engine() {
    let funcs = [TaFunc::Ema, TaFunc::Rma, TaFunc::Atr, TaFunc::Rsi];
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut compared = 0usize;
    for param in [i64::MIN, 0, 1, 2, 3, 14, 100, 100_000, i64::MAX] {
        let length = length_of(&Decl::new(TaFunc::Ema, &[param]).unwrap());
        let decls: Vec<Decl> = funcs
            .iter()
            .map(|&f| Decl::new(f, &[param]).unwrap())
            .collect();
        let mut present = [0usize; 4];
        for mode in 0..4 {
            let n = 600;
            let lanes = bars(&mut rng, mode, n);
            let layout = Layout::plan(&decls);
            let mut states = vec![State::Invalid; decls.len()];
            let mut cells = vec![f64::NAN; layout.cells as usize];
            let mut scratch = vec![f64::NAN; layout.scratch as usize];
            let mut engine = Engine::init(&decls, &mut states, &mut cells, &mut scratch);
            let mut arm = [Smoother::<f64>::default(); 3];
            let mut direct = [Smoother::<f64>::default(); 3];
            let (mut prev, mut up, mut down) = (
                f64::NAN,
                Smoother::<f64>::default(),
                Smoother::<f64>::default(),
            );
            for bar in 0..n as u32 {
                let x = sample(&mut rng, mode, bar as usize);
                let pc = if bar == 0 {
                    f64::NAN
                } else {
                    lanes.close(bar - 1)
                };
                for (k, &func) in funcs.iter().enumerate() {
                    let out = engine
                        .advance(k as u32, [x, f64::NAN, f64::NAN], &lanes, bar)
                        .unwrap();
                    let ctx = || std::format!("{func:?} {param} mode {mode} bar {bar}");
                    assert!(
                        out.extra[0].is_nan() && out.extra[1].is_nan(),
                        "extras {}",
                        ctx()
                    );
                    let w = out.value;
                    present[k] += usize::from(!w.is_nan());
                    let twin = if func == TaFunc::Rsi {
                        rsi_arm_generic(&mut prev, &mut up, &mut down, x, length)
                    } else {
                        smooth_arm_generic(
                            &mut arm[k],
                            func,
                            length,
                            x,
                            lanes.high(bar),
                            lanes.low(bar),
                            bar == 0,
                            pc,
                        )
                    };
                    assert!(same_f64(twin, w), "twin {}: {twin} vs {w}", ctx());
                    if matches!(func, TaFunc::Ema | TaFunc::Rma) {
                        let alpha: f64 = if func == TaFunc::Rma {
                            rma_alpha_generic(length)
                        } else {
                            ema_alpha_generic(length)
                        };
                        let d = direct[k].advance_generic(x, length, alpha);
                        assert!(same_f64(d, w), "advance_generic {}: {d} vs {w}", ctx());
                    }
                    compared += 1;
                }
            }
        }
        // Non-vacuity: every function seeds whenever its length fits in
        // 600 bars, so the comparison is not only na against na.
        if length <= 100 {
            assert!(present.iter().all(|&c| c > 0), "{param}: {present:?}");
        } else {
            assert_eq!(present, [0; 4], "{param}");
        }
    }
    assert_eq!(compared, 9 * 4 * 600 * 4);
}

/// `ta.barssince` through `barssince_arm_generic`: na until the condition
/// first holds, then the bars since, as the shipped engine counts them.
#[test]
fn generic_barssince_twin_matches_the_shipped_engine() {
    let conds = [
        false, false, true, false, false, false, true, true, false, false,
    ];
    let xs: Vec<f64> = conds.iter().map(|&c| f64::from(u8::from(c))).collect();
    let want = shipped(Decl::new(TaFunc::BarsSince, &[]).unwrap(), &xs);
    let mut since = i64::MIN;
    let got: Vec<f64> = conds
        .iter()
        .map(|&c| barssince_arm_generic::<f64>(&mut since, c))
        .collect();
    assert_eq!(
        got.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
        want.iter().map(|v| v.to_bits()).collect::<Vec<_>>()
    );
    let nan = f64::NAN;
    let expected = [nan, nan, 0.0, 1.0, 2.0, 3.0, 0.0, 0.0, 1.0, 2.0];
    for (g, e) in got.iter().zip(expected) {
        assert!(same_f64(*g, e), "{got:?}");
    }
    // The count saturates rather than wrapping back to "never".
    let mut since = i64::MAX - 1;
    assert_eq!(
        barssince_arm_generic::<f64>(&mut since, false),
        i64::MAX as f64
    );
    assert_eq!(
        barssince_arm_generic::<f64>(&mut since, false),
        i64::MAX as f64
    );
}
