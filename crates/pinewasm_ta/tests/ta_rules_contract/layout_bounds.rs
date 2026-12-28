//! Defensive bounds on baked lengths and on the region plan.
//!
//! The validator rejects an out-of-range window length, but the engine and the
//! layout clamp it anyway (`1 ..= 100000` for a length), so a corrupt table
//! entry can never size a ring past the region the emitter reserved. The plan
//! itself saturates rather than wraps, so a huge program cannot fold to a
//! small region that passes the emitter's size guard.

use pinewasm_ta::{cells_for, scratch_for, Decl, Engine, Lanes, Layout, State, TaFunc};

/// The largest window length the engine sizes a ring for (the upper bound of
/// `TaParamRule::Length`).
const MAX_LENGTH: i64 = 100_000;

/// Bar-varying market data, so window and smoothing results differ per bar.
struct Varied;

impl Lanes for Varied {
    fn open(&self, bar: u32) -> f64 {
        f64::from(bar % 7) + 1.0
    }
    fn high(&self, bar: u32) -> f64 {
        f64::from(bar % 7) + 3.0
    }
    fn low(&self, bar: u32) -> f64 {
        f64::from(bar % 5) * 0.25
    }
    fn close(&self, bar: u32) -> f64 {
        f64::from(bar % 9) * 0.5 + 1.0
    }
    fn volume(&self, bar: u32) -> f64 {
        f64::from(bar % 4) * 10.0 + 5.0
    }
    fn time_ms(&self, bar: u32) -> i64 {
        1_577_836_800_000 + i64::from(bar) * 60_000
    }
}

fn source(bar: u32) -> f64 {
    if bar % 13 == 6 {
        f64::NAN
    } else {
        f64::from((bar * 37) % 11) - 5.0
    }
}

/// Every output bit pattern of one declaration over `bars` bars, or `None`
/// per bar when the declaration is not advanceable.
fn run(decl: Decl, bars: u32) -> Vec<Option<[u64; 3]>> {
    let decls = [decl];
    let layout = Layout::plan(&decls);
    let mut states = vec![State::Invalid; 1];
    let mut cells = vec![f64::NAN; layout.cells as usize];
    let mut scratch = vec![f64::NAN; layout.scratch as usize];
    let mut engine = Engine::init(&decls, &mut states, &mut cells, &mut scratch);
    (0..bars)
        .map(|bar| {
            engine
                .advance(0, [source(bar), source(bar + 3), 1.0], &Varied, bar)
                .map(|out| {
                    [
                        out.value.to_bits(),
                        out.extra[0].to_bits(),
                        out.extra[1].to_bits(),
                    ]
                })
        })
        .collect()
}

fn decl(func: TaFunc, length: i64) -> Decl {
    Decl::new(func, &[length]).expect("one param fits")
}

#[test]
fn nonpositive_lengths_behave_as_length_one() {
    let funcs = [
        TaFunc::Sma,
        TaFunc::Highest,
        TaFunc::Lowest,
        TaFunc::HighestBars,
        TaFunc::MathSum,
        TaFunc::Ema,
        TaFunc::Mom,
        TaFunc::Median,
    ];
    for func in funcs {
        let one = decl(func, 1);
        let one_run = run(one, 120);
        for raw in [0, -1, i64::MIN] {
            let clamped = decl(func, raw);
            assert_eq!(cells_for(&clamped), cells_for(&one), "{func:?} {raw}");
            assert_eq!(scratch_for(&clamped), scratch_for(&one), "{func:?} {raw}");
            assert_eq!(run(clamped, 120), one_run, "{func:?} {raw}");
        }
        // A declaration with no param at all also reads length 1.
        let bare = Decl::new(func, &[]).expect("no params fit");
        assert_eq!(cells_for(&bare), cells_for(&one), "{func:?} bare");
    }
    // Absolute sizes at the floor: one cell for a length-1 window, two for a
    // momentum ring (length + 1), none for Sma (never an engine state).
    assert_eq!(cells_for(&decl(TaFunc::Highest, i64::MIN)), 1);
    assert_eq!(cells_for(&decl(TaFunc::MathSum, 0)), 1);
    assert_eq!(cells_for(&decl(TaFunc::Mom, -1)), 2);
    assert_eq!(scratch_for(&decl(TaFunc::Median, i64::MIN)), 1);
    assert_eq!(cells_for(&decl(TaFunc::Sma, 0)), 0);
    assert!(run(decl(TaFunc::Sma, i64::MIN), 3)
        .iter()
        .all(Option::is_none));
    // The length-1 highest is the most recent present value.
    let highest = run(decl(TaFunc::Highest, -1), 20);
    for (bar, out) in highest.iter().enumerate() {
        let want = (0..=bar as u32)
            .rev()
            .map(source)
            .find(|x| !x.is_nan())
            .unwrap_or(f64::NAN);
        let got = f64::from_bits(out.expect("advanceable")[0]);
        assert!(
            got.to_bits() == want.to_bits() || (got.is_nan() && want.is_nan()),
            "bar {bar}: {got} vs {want}"
        );
    }
}

#[test]
fn oversized_lengths_behave_as_the_maximum_length() {
    let funcs = [TaFunc::Highest, TaFunc::MathSum, TaFunc::Ema, TaFunc::Mom];
    // Enough bars that the maximal window fills and then slides.
    let bars = MAX_LENGTH as u32 + 40;
    for func in funcs {
        let max = decl(func, MAX_LENGTH);
        let max_run = run(max, bars);
        for raw in [MAX_LENGTH + 1, i64::MAX] {
            let clamped = decl(func, raw);
            assert_eq!(cells_for(&clamped), cells_for(&max), "{func:?} {raw}");
            assert_eq!(scratch_for(&clamped), scratch_for(&max), "{func:?} {raw}");
            assert_eq!(run(clamped, bars), max_run, "{func:?} {raw}");
        }
    }
    assert_eq!(cells_for(&decl(TaFunc::Highest, i64::MAX)), 100_000);
    assert_eq!(cells_for(&decl(TaFunc::Mom, i64::MAX)), 100_001);
    assert_eq!(cells_for(&decl(TaFunc::Vwma, i64::MAX)), 200_000);
    assert_eq!(scratch_for(&decl(TaFunc::Median, i64::MAX)), 100_000);
    assert_eq!(scratch_for(&decl(TaFunc::Median, MAX_LENGTH + 1)), 100_000);
}

#[test]
fn a_plan_past_the_u32_range_saturates_every_size() {
    // 25000 maximal vwma windows need 25000 * 2 * 100000 = 5e9 cells, past
    // u32::MAX; the fold, the total and the byte size must all pin there.
    let big = decl(TaFunc::Vwma, MAX_LENGTH);
    let layout = Layout::plan(&vec![big; 25_000]);
    assert_eq!(layout.states, 25_000);
    assert_eq!(layout.cells, u32::MAX);
    assert_eq!(layout.scratch, 0);
    assert_eq!(layout.total_cells(), u32::MAX);
    assert_eq!(layout.region_bytes(), u32::MAX);
}

#[test]
fn a_saturated_plan_still_takes_the_largest_scratch_and_saturates_the_total() {
    // The same saturated ring sum, plus two median windows: scratch is the
    // shared maximum (100000), not the sum (100007), and adding it to the
    // pinned cell count must saturate rather than wrap to 99999.
    let mut decls = vec![decl(TaFunc::Vwma, MAX_LENGTH); 25_000];
    decls.push(decl(TaFunc::Median, MAX_LENGTH));
    decls.push(decl(TaFunc::Median, 7));
    let layout = Layout::plan(&decls);
    assert_eq!(layout.states, 25_002);
    assert_eq!(layout.cells, u32::MAX);
    assert_eq!(layout.scratch, 100_000);
    assert_eq!(layout.total_cells(), u32::MAX);
    assert_eq!(layout.region_bytes(), u32::MAX);
}
