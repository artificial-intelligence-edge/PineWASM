//! The extracted generic twins at `F = f64` against the shipped engine.
//!
//! The twins are what the Aeneas extraction translates, so they are only
//! compiled with `--features aeneas`. At `f64` every twin must return, bit
//! for bit, what the shipped `f64_op` expansion returns through
//! [`Engine::advance`] (any two NaNs agree: Rust leaves the NaN payload of
//! arithmetic unspecified).

extern crate std;

use super::{barssince_arm_generic, rsi_arm_generic, smooth_arm_generic, Engine, Lanes};
use crate::state::{ema_alpha_generic, rma_alpha_generic, Layout, Smoother, State};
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

fn inputs(seed: u64) -> Vec<Vec<f64>> {
    let specials = [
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
    ];
    let mut seed = seed;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    (0..4)
        .map(|mode| {
            (0..200)
                .map(|i| {
                    let raw = next();
                    match mode {
                        0 => (raw % 2001) as f64 - 1000.0,
                        1 => specials[(raw % specials.len() as u64) as usize],
                        2 => f64::from_bits(raw),
                        _ if i % 3 == 0 => f64::NAN,
                        _ => (raw % 97) as f64 * 0.25,
                    }
                })
                .collect()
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

/// `ta.ema`, `ta.rma` and `ta.rsi` through the generic smoothing twins
/// (`smooth_arm_generic`, `Smoother::advance_generic`, `rsi_arm_generic`)
/// give the shipped engine's outputs on finite, special, raw-bit and
/// na-holed inputs, for lengths that seed at once, later, and never.
#[test]
fn generic_smoothing_twins_match_the_shipped_engine() {
    let mut compared = 0usize;
    for (k, xs) in inputs(0x9e37_79b9_7f4a_7c15).iter().enumerate() {
        for length in [1u32, 2, 3, 14, 1_000] {
            for func in [TaFunc::Ema, TaFunc::Rma] {
                let want = shipped(Decl::new(func, &[i64::from(length)]).unwrap(), xs);
                let alpha: f64 = if func == TaFunc::Rma {
                    rma_alpha_generic(length)
                } else {
                    ema_alpha_generic(length)
                };
                let mut arm = Smoother::<f64>::default();
                let mut direct = Smoother::<f64>::default();
                for (bar, (&x, &w)) in xs.iter().zip(&want).enumerate() {
                    let nan = f64::NAN;
                    let a = smooth_arm_generic(&mut arm, func, length, x, nan, nan, true, nan);
                    let d = direct.advance_generic(x, length, alpha);
                    assert!(
                        same_f64(a, w),
                        "{func:?} {length} mode {k} bar {bar}: {a} {w}"
                    );
                    assert!(
                        same_f64(d, w),
                        "{func:?} {length} mode {k} bar {bar}: {d} {w}"
                    );
                    compared += 1;
                }
            }
            let want = shipped(Decl::new(TaFunc::Rsi, &[i64::from(length)]).unwrap(), xs);
            let (mut prev, mut up, mut down) = (f64::NAN, Smoother::default(), Smoother::default());
            for (bar, (&x, &w)) in xs.iter().zip(&want).enumerate() {
                let g = rsi_arm_generic(&mut prev, &mut up, &mut down, x, length);
                assert!(same_f64(g, w), "rsi {length} mode {k} bar {bar}: {g} {w}");
                compared += 1;
            }
        }
    }
    assert_eq!(compared, 4 * 5 * 3 * 200);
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
