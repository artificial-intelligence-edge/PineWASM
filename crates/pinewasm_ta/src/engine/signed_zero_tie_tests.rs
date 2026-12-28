//! The engine's outputs do not depend on how the target's
//! `f64::max`/`f64::min` break the `+0.0`/`-0.0` tie.
//!
//! Native arm64 and the browser wasm runtime break that tie differently, so
//! any output that depended on it would make native and browser results
//! differ. These checks drive the shipped engine under every modelled
//! tie-break (`state::tie_policy`) and under IEEE `maximum`/`minimum` at
//! every site, and require the same bits on every output.

extern crate std;

use super::{Engine, Lanes};
use crate::state::tie_policy::{self, Policy};
use crate::state::{Layout, State};
use crate::{Decl, TaFunc, TaParamRule};
use std::collections::BTreeSet;
use std::{format, vec, vec::Vec};

/// Per-bar market data; out-of-range bars read as na.
struct Bars {
    high: Vec<f64>,
    low: Vec<f64>,
    close: Vec<f64>,
    volume: Vec<f64>,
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
    fn volume(&self, bar: u32) -> f64 {
        lane(&self.volume, bar)
    }
    fn time_ms(&self, bar: u32) -> i64 {
        i64::from(bar)
    }
}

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

/// The input classes of the extremum differential: random, specials, raw bit
/// patterns, flat with na holes, and flat without holes.
fn sample(rng: &mut Rng, mode: u32, i: usize) -> f64 {
    let raw = rng.next();
    match mode {
        0 => (raw % 2001) as f64 * 0.5 - 500.0,
        1 => SPECIALS[(raw % SPECIALS.len() as u64) as usize],
        2 => f64::from_bits(raw),
        // Flat stretches without holes (zero-variance windows).
        4 => (raw % 4) as f64,
        // Flat stretches (zero changes, `-0.0` losses) and na holes.
        _ if i % 5 == 0 => f64::NAN,
        _ => (raw % 4) as f64,
    }
}

/// Const params for `func` with the caller's window lengths (`first`
/// for the first const param, `rest` for later lengths).
fn zero_tie_params(func: TaFunc, first: i64, rest: i64) -> Vec<i64> {
    func.engine_param_rules()
        .iter()
        .enumerate()
        .map(|(i, rule)| match rule {
            TaParamRule::Length { min } => (*min).max(if i == 0 { first } else { rest }),
            TaParamRule::IntRange { min, max } => (*min).max(1).min(*max),
            TaParamRule::FloatBits { positive } => {
                (if *positive { 6.0f64 } else { 2.0f64 }).to_bits() as i64
            }
            TaParamRule::Percent => 85.0f64.to_bits() as i64,
            TaParamRule::Bool01 => i64::from(i % 2 == 0),
        })
        .collect()
}

/// How a zero-tie run treats `max`/`min`: the model of the target's
/// `f64::max`/`f64::min`, and whether every site uses IEEE
/// `maximum`/`minimum` instead (`ieee`).
#[derive(Clone, Copy)]
struct TieMode {
    platform: Policy,
    ieee: bool,
}

impl TieMode {
    fn shipped(platform: Policy) -> TieMode {
        TieMode {
            platform,
            ieee: false,
        }
    }
}

/// One engine run of `decls` under `mode`. Per output: the three result
/// elements, and how many mixed-zero `max`/`min` ties that site had met
/// by then.
fn zero_tie_run(
    mode: TieMode,
    decls: &[Decl],
    operands: &[[f64; 3]],
    lanes: &Bars,
) -> Vec<([f64; 3], u64)> {
    let layout = Layout::plan(decls);
    let mut states = vec![State::Invalid; decls.len()];
    let mut cells = vec![f64::NAN; layout.cells as usize];
    let mut scratch = vec![f64::NAN; layout.scratch as usize];
    let mut engine = Engine::init(decls, &mut states, &mut cells, &mut scratch);
    let mut ties = vec![0u64; decls.len()];
    let mut out = Vec::new();
    let platform_before = tie_policy::set_platform(mode.platform);
    let ieee_before = tie_policy::set_ieee(mode.ieee);
    for (bar, row) in operands.iter().enumerate() {
        for (site, tie_count) in ties.iter_mut().enumerate() {
            let args = [row[site % 3], row[(site + 1) % 3], row[(site + 2) % 3]];
            let seen = tie_policy::mixed_ties();
            let o = engine
                .advance(site as u32, args, lanes, bar as u32)
                .unwrap();
            *tie_count += tie_policy::mixed_ties() - seen;
            out.push(([o.value, o.extra[0], o.extra[1]], *tie_count));
        }
    }
    tie_policy::set_platform(platform_before);
    tie_policy::set_ieee(ieee_before);
    out
}

const TIE_POLICIES: [Policy; 4] = [
    Policy::HostF64,
    Policy::LeftWins,
    Policy::RightWins,
    Policy::Scrambled,
];

/// What the parity checks saw.
#[derive(Default)]
struct ZeroTieTally {
    /// Functions whose `max`/`min` met a mixed-zero tie at all.
    tied: BTreeSet<&'static str>,
    parity: usize,
}

/// One feed through the parity claim of
/// `engine_outputs_are_independent_of_the_signed_zero_tie_break`.
fn zero_tie_check(
    funcs: &[TaFunc],
    decls: &[Decl],
    operands: &[[f64; 3]],
    lanes: &Bars,
    label: &str,
    tally: &mut ZeroTieTally,
) {
    let host = zero_tie_run(TieMode::shipped(Policy::HostF64), decls, operands, lanes);
    for (i, (out, ties)) in host.iter().enumerate() {
        let func = funcs[i % funcs.len()];
        if *ties > 0 {
            tally.tied.insert(func.name());
        }
        if matches!(func, TaFunc::Highest | TaFunc::Lowest) {
            // Window extrema never return `-0.0`, in any output element.
            assert!(
                !out.iter().any(|v| *v == 0.0 && v.is_sign_negative()),
                "{func:?} {label} bar {}: {out:?}",
                i / funcs.len()
            );
        }
    }
    let same = |what: &str, policy: Policy, other: &[([f64; 3], u64)]| {
        assert_eq!(host.len(), other.len());
        for (i, ((h_out, _), (o_out, _))) in host.iter().zip(other).enumerate() {
            for e in 0..3 {
                assert!(
                    h_out[e].to_bits() == o_out[e].to_bits(),
                    "{what} {:?} {label} bar {} {policy:?}: host {h_out:?} other {o_out:?}",
                    funcs[i % funcs.len()],
                    i / funcs.len()
                );
            }
        }
        3 * host.len()
    };
    for policy in TIE_POLICIES {
        // The shipped engine on another target, and the engine with IEEE
        // `maximum`/`minimum` at every site.
        if policy != Policy::HostF64 {
            let other = zero_tie_run(TieMode::shipped(policy), decls, operands, lanes);
            tally.parity += same("parity", policy, &other);
        }
        let ieee = TieMode {
            platform: policy,
            ieee: true,
        };
        tally.parity += same("ieee", policy, &zero_tie_run(ieee, decls, operands, lanes));
    }
}

/// The shipped engine's outputs do not depend on how the target's
/// `f64::max`/`f64::min` break the `+0.0`/`-0.0` tie. For every engine
/// function, window lengths on both sides of 32, and the input classes of
/// the extremum differential (random, specials, raw bit patterns, flat with
/// and without holes, signed zeros, two-value ties, infinities with a
/// payload NaN, rising and falling runs) plus dense signed zeros, on the
/// operands and on every market lane, and a `ta.vwap` feed whose variance
/// underflows to `-0.0`: this host's tie-break, left operand wins (`libm`'s
/// `fmax`), right operand wins, and a pseudo-random choice per call (a
/// compiler may swap the operands per call site) all give the same bits on
/// every output of every function. They are also the bits of the engine
/// with IEEE `maximum`/`minimum` at every site, so the places that use plain
/// `f64::max`/`f64::min` (the first fold of the window functions, the folds
/// whose zero sign is left undecided, and `ta.rsi`, `ta.cmo`, `ta.wad`) lose
/// nothing. The set of functions that ever meet a mixed-zero tie is pinned,
/// so the check cannot pass vacuously.
#[test]
#[allow(clippy::too_many_lines)]
fn engine_outputs_are_independent_of_the_signed_zero_tie_break() {
    const ZEROS: [f64; 5] = [0.0, -0.0, 0.0, -0.0, f64::NAN];
    const DENSE: [f64; 6] = [0.0, -0.0, -0.0, 0.0, 1.0, -1.0];
    const INFS: [f64; 6] = [
        f64::INFINITY,
        f64::NEG_INFINITY,
        0.0,
        -0.0,
        1.0,
        f64::from_bits(0xfff8_0000_0000_1234),
    ];
    fn series(rng: &mut Rng, mode: u32, n: usize, salt: usize) -> Vec<f64> {
        (0..n)
            .map(|i| match mode {
                0..=4 => sample(rng, mode, i + salt),
                5 => ZEROS[(rng.next() % 5) as usize],
                6 => (rng.next() % 2) as f64 + 1.0,
                7 => INFS[(rng.next() % 6) as usize],
                8 => i as f64,
                9 => -(i as f64),
                10 => DENSE[(rng.next() % 4) as usize],
                _ => DENSE[(rng.next() % 6) as usize],
            })
            .collect()
    }
    let funcs: Vec<TaFunc> = TaFunc::ALL
        .iter()
        .copied()
        .filter(|f| f.is_engine())
        .collect();
    assert!(funcs.len() > 60);
    let mut rng = Rng(0x1f83_d9ab_fb41_bd6b);
    let mut tally = ZeroTieTally::default();
    for (first, rest) in [
        (1i64, 1i64),
        (2, 2),
        (3, 2),
        (5, 3),
        (9, 4),
        (31, 5),
        (32, 7),
        (40, 33),
    ] {
        let decls: Vec<Decl> = funcs
            .iter()
            .map(|f| Decl::new(*f, &zero_tie_params(*f, first, rest)).unwrap())
            .collect();
        for mode in 0..12u32 {
            let n = 160;
            let columns = [
                series(&mut rng, mode, n, 0),
                series(&mut rng, mode, n, 1),
                series(&mut rng, mode, n, 2),
            ];
            let operands: Vec<[f64; 3]> = (0..n)
                .map(|i| [columns[0][i], columns[1][i], columns[2][i]])
                .collect();
            let lanes = Bars {
                high: series(&mut rng, mode, n, 0),
                low: series(&mut rng, mode, n, 1),
                close: series(&mut rng, mode, n, 2),
                volume: series(&mut rng, mode, n, 3),
            };
            let label = format!("({first}, {rest}) mode {mode}");
            zero_tie_check(&funcs, &decls, &operands, &lanes, &label, &mut tally);
        }
    }
    assert!(!tally.tied.contains("ta.vwap"));
    // The `ta.vwap` bands meet the tie only when `p2v / vol` is `-0.0`:
    // a negative volume sum and a `source² · volume` that underflows.
    // (source, anchor, mult) per bar, with the volume lane beside it:
    // the sign of the zero variance reaches the bands.
    let vwap = [TaFunc::VwapBands];
    let vwap_decls =
        [Decl::new(TaFunc::VwapBands, &zero_tie_params(TaFunc::VwapBands, 1, 1)).unwrap()];
    let vwap_lanes = Bars {
        high: Vec::new(),
        low: Vec::new(),
        close: Vec::new(),
        volume: vec![1e300, -1.0, -1.0, 1e300, -1.0],
    };
    let vwap_operands = [
        [0.0, 1.0, 1.0],
        [1e-161, 0.0, 1.0],
        [-1e-161, 0.0, -1.0],
        [0.0, 1.0, 2.0],
        [1e-162, 0.0, 2.0],
    ];
    zero_tie_check(
        &vwap,
        &vwap_decls,
        &vwap_operands,
        &vwap_lanes,
        "vwap underflow",
        &mut tally,
    );
    assert!(tally.tied.contains("ta.vwap"));
    assert!(tally.parity > 1_000_000, "{}", tally.parity);
    // Pinned: these are the only engine functions whose `max`/`min` ever
    // sees `+0.0` against `-0.0`, and each of them was compared above under
    // every tie-break. Highest and lowest compare observations directly
    // to select an index. They never call floating-point max or min and
    // the per-output assertion above still requires positive zero.
    assert_eq!(
        tally.tied.iter().copied().collect::<Vec<_>>(),
        [
            "ta.atr",
            "ta.cmo",
            "ta.dmi",
            "ta.kc",
            "ta.kcw",
            "ta.max",
            "ta.min",
            "ta.range",
            "ta.rsi",
            "ta.sar",
            "ta.stoch",
            "ta.supertrend",
            "ta.tr",
            "ta.vwap",
            "ta.wad",
            "ta.wpr",
        ]
    );
}

/// `ta.rsi`, `ta.cmo` and `ta.wad` keep plain `f64::max`/`f64::min`.
/// They meet the mixed-zero tie constantly (`max(-change, 0.0)` on every
/// flat bar), so the claim that the tie never reaches an output is
/// checked exhaustively on small cases rather than on feeds that happen
/// to tie: every input sequence over signed zeros, subnormals of both
/// signs, `±1e300`, `+∞` and na, for lengths 1 to 4 (`ta.rsi`,
/// `ta.cmo`: `length + 2` bars) and for three bars of high/low/close
/// (`ta.wad`). Under all four tie-break models the outputs are the same
/// bits, and they are the bits of the engine with IEEE
/// `maximum`/`minimum` at every site.
#[test]
fn raw_max_min_sites_are_exhaustively_independent_of_the_tie_break() {
    const ALPHABET: [f64; 8] = [
        0.0,
        -0.0,
        5e-324,
        -5e-324,
        1e300,
        -1e300,
        f64::INFINITY,
        f64::NAN,
    ];
    fn check(
        decls: &[Decl],
        operands: &[[f64; 3]],
        lanes: &Bars,
        ties: &mut [u64],
        outputs: &mut usize,
    ) {
        let host = zero_tie_run(TieMode::shipped(Policy::HostF64), decls, operands, lanes);
        let last = host.len() - decls.len();
        for (site, tie_count) in ties.iter_mut().enumerate() {
            *tie_count += host[last + site].1;
        }
        let modes = [
            TieMode::shipped(Policy::LeftWins),
            TieMode::shipped(Policy::RightWins),
            TieMode::shipped(Policy::Scrambled),
            TieMode {
                platform: Policy::HostF64,
                ieee: true,
            },
        ];
        for mode in modes {
            let other = zero_tie_run(mode, decls, operands, lanes);
            for (i, ((h, _), (o, _))) in host.iter().zip(&other).enumerate() {
                for e in 0..3 {
                    assert!(
                        h[e].to_bits() == o[e].to_bits(),
                        "site {} bar {} {:?} ieee {}: {h:?} vs {o:?}, operands {operands:?}, \
                         high {:?} low {:?} close {:?}",
                        i % decls.len(),
                        i / decls.len(),
                        mode.platform,
                        mode.ieee,
                        lanes.high,
                        lanes.low,
                        lanes.close
                    );
                    *outputs += 1;
                }
            }
        }
    }
    let no_lanes = Bars {
        high: Vec::new(),
        low: Vec::new(),
        close: Vec::new(),
        volume: Vec::new(),
    };
    let mut ties = [0u64; 2];
    let mut outputs = 0usize;
    for length in 1..=4usize {
        let decls = [
            Decl::new(TaFunc::Rsi, &[length as i64]).unwrap(),
            Decl::new(TaFunc::Cmo, &[length as i64]).unwrap(),
        ];
        let n = length + 2;
        let mut digits = vec![0usize; n];
        loop {
            let operands: Vec<[f64; 3]> = digits.iter().map(|&d| [ALPHABET[d]; 3]).collect();
            check(&decls, &operands, &no_lanes, &mut ties, &mut outputs);
            let mut pos = 0;
            while pos < n && digits[pos] == ALPHABET.len() - 1 {
                digits[pos] = 0;
                pos += 1;
            }
            if pos == n {
                break;
            }
            digits[pos] += 1;
        }
    }
    assert!(ties.iter().all(|&t| t > 10_000), "{ties:?}");
    // `ta.wad`: bar 0 only contributes its close; bar 1 is every
    // (high, low, close); bar 2 every (high, low, close) over the
    // finite half of the alphabet.
    let wad = [Decl::new(TaFunc::Wad, &[]).unwrap()];
    let mut wad_ties = [0u64; 1];
    let operands = [[f64::NAN; 3]; 3];
    for code in 0..8usize.pow(4) * 5usize.pow(3) {
        let pick = |shift: usize, base: usize| ALPHABET[(code / shift) % base];
        let lanes = Bars {
            high: vec![1.0, pick(8, 8), pick(4096, 5)],
            low: vec![-1.0, pick(64, 8), pick(4096 * 5, 5)],
            close: vec![pick(1, 8), pick(512, 8), pick(4096 * 25, 5)],
            volume: Vec::new(),
        };
        check(&wad, &operands, &lanes, &mut wad_ties, &mut outputs);
    }
    assert!(wad_ties[0] > 10_000, "{wad_ties:?}");
    assert!(outputs > 10_000_000, "{outputs}");
}
