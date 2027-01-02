//! The contracts the two sides of the engine depend on.
//!
//! `pinewasm_vm` and an emitted artifact run the same code, but they reach
//! it differently: the interpreter passes `Decl` values directly, while an
//! artifact writes them into a data segment and the linked engine reads them
//! back. Everything that has to survive that round trip is pinned here.

use pinewasm_ta::{Decl, Engine, Lanes, Layout, State, TaFunc, MAX_PARAMS, STATE_BYTES};

mod ta_rules_contract;

/// Expected operand table for each `TaFunc`, pinned by this test.
fn expected_engine_operands(func: TaFunc) -> &'static [pinewasm_ta::TaOperand] {
    use pinewasm_ta::TaOperand::{Bool, Color, Cond, Num};
    match func {
        TaFunc::Atr
        | TaFunc::Tr
        | TaFunc::Wpr
        | TaFunc::Sar
        | TaFunc::Dmi
        | TaFunc::Supertrend
        | TaFunc::Obv
        | TaFunc::AccDist
        | TaFunc::Nvi
        | TaFunc::Pvi
        | TaFunc::Pvt
        | TaFunc::Wad
        | TaFunc::Wvad
        | TaFunc::Iii
        | TaFunc::TimeframeChange
        | TaFunc::Vwap => &[],
        TaFunc::VwapSource => &[Num],
        TaFunc::VwapAnchored => &[Num, Cond],
        TaFunc::VwapBands => &[Num, Cond, Num],
        TaFunc::Crossover | TaFunc::Crossunder | TaFunc::Cross | TaFunc::Correlation => &[Num, Num],
        TaFunc::Stoch => &[Num, Num, Num],
        TaFunc::BarsSince => &[Cond],
        TaFunc::ValueWhen | TaFunc::ValueWhenInt => &[Cond, Num],
        TaFunc::ValueWhenBool => &[Cond, Bool],
        TaFunc::ValueWhenColor => &[Cond, Color],
        _ => &[Num],
    }
}

#[test]
fn operand_shape_and_count_match_pre_refactor_table_for_every_ta_function() {
    for func in TaFunc::ALL {
        let expected = expected_engine_operands(func);
        assert_eq!(func.engine_operands(), expected, "{func:?}");
        assert_eq!(func.engine_operand_count(), expected.len(), "{func:?}");
    }
}

/// Flat market data: constant per lane, so a test asserts on the formula
/// rather than on a fixture.
struct Flat {
    open: f64,
    high: f64,
    low: f64,
    close: f64,
    volume: f64,
}

impl Lanes for Flat {
    fn open(&self, _bar: u32) -> f64 {
        self.open
    }
    fn high(&self, _bar: u32) -> f64 {
        self.high
    }
    fn low(&self, _bar: u32) -> f64 {
        self.low
    }
    fn close(&self, _bar: u32) -> f64 {
        self.close
    }
    fn volume(&self, _bar: u32) -> f64 {
        self.volume
    }
    fn time_ms(&self, bar: u32) -> i64 {
        1_577_836_800_000 + i64::from(bar) * 86_400_000
    }
}

const FLAT: Flat = Flat {
    open: 1.0,
    high: 2.0,
    low: 0.5,
    close: 1.5,
    volume: 100.0,
};

/// Drive one declaration over `inputs`, returning each bar's scalar result.
fn run(func: TaFunc, params: &[i64], inputs: &[f64]) -> Vec<f64> {
    let decls = [Decl::new(func, params).expect("declaration fits")];
    let layout = Layout::plan(&decls);
    let mut states = vec![State::Invalid; 1];
    let mut cells = vec![f64::NAN; layout.cells as usize];
    let mut scratch = vec![f64::NAN; layout.scratch as usize];
    let mut engine = Engine::init(&decls, &mut states, &mut cells, &mut scratch);
    inputs
        .iter()
        .enumerate()
        .map(|(bar, &x)| {
            engine
                .advance(0, [x, f64::NAN, f64::NAN], &FLAT, bar as u32)
                .expect("advanceable")
                .value
        })
        .collect()
}

#[test]
fn tags_round_trip_in_declaration_order() {
    for (index, func) in TaFunc::ALL.iter().enumerate() {
        assert_eq!(
            func.tag(),
            index as u16,
            "{func:?} is not at its declaration index; TaFunc::ALL is out of order"
        );
        assert_eq!(TaFunc::from_tag(func.tag()), Some(*func));
    }
    // A tag past the last variant is refused rather than mis-decoded: that is
    // what makes reading the table back out of linear memory safe.
    assert_eq!(TaFunc::from_tag(TaFunc::COUNT), None);
    assert_eq!(TaFunc::from_tag(u16::MAX), None);
}

#[test]
fn every_engine_signature_fits_the_decl_table() {
    // `Decl` carries a fixed `[i64; MAX_PARAMS]`, so a signature wider than
    // that could not be represented at all. Four is the current maximum
    // (`ta.alma`: length, offset, sigma, floor); this fails the moment a
    // wider one is added, rather than at emit time on one unlucky script.
    for func in TaFunc::ALL {
        let rules = func.engine_param_rules();
        assert!(
            rules.len() <= MAX_PARAMS,
            "{func:?} declares {} const params, over the {MAX_PARAMS} a Decl holds",
            rules.len()
        );
    }
}

#[test]
fn a_declaration_survives_the_data_segment_round_trip() {
    for func in TaFunc::ALL {
        let params: Vec<i64> = (0..func.engine_param_rules().len())
            .map(|i| (i as i64 + 1) * -7_000_000_003)
            .collect();
        let decl = Decl::new(func, &params).expect("declaration fits");
        let bytes = decl.to_le_bytes();
        assert_eq!(bytes.len(), Decl::SIZE);
        let back = Decl::from_le_bytes(&bytes).expect("round trip");
        assert_eq!(back, decl, "{func:?} did not survive the round trip");
        assert_eq!(back.func(), Some(func));
        for (i, expected) in params.iter().enumerate() {
            assert_eq!(back.param(i), Some(*expected));
        }
        assert_eq!(back.param(params.len()), None);
    }
}

#[test]
fn a_corrupt_table_entry_is_refused_rather_than_decoded() {
    let decl = Decl::new(TaFunc::Ema, &[9]).expect("fits");
    let mut bytes = decl.to_le_bytes();
    // A tag no variant claims.
    bytes[0..2].copy_from_slice(&TaFunc::COUNT.to_le_bytes());
    assert_eq!(Decl::from_le_bytes(&bytes), None);
    // A param count wider than the array.
    let mut bytes = decl.to_le_bytes();
    bytes[2..4].copy_from_slice(&(MAX_PARAMS as u16 + 1).to_le_bytes());
    assert_eq!(Decl::from_le_bytes(&bytes), None);
    // A short slice.
    assert_eq!(
        Decl::from_le_bytes(&decl.to_le_bytes()[..Decl::SIZE - 1]),
        None
    );
}

#[test]
fn the_region_plan_covers_every_ring() {
    // The emitter reserves `region_bytes()` and the artifact's engine lays the
    // states and cells out inside it. If the plan under-counted, a ring would
    // index past the region — so the arithmetic is asserted directly.
    let decls = [
        Decl::new(TaFunc::Ema, &[9]).unwrap(),
        Decl::new(TaFunc::MathSum, &[50]).unwrap(),
        Decl::new(TaFunc::Vwma, &[20]).unwrap(),
        Decl::new(TaFunc::Median, &[33]).unwrap(),
        Decl::new(TaFunc::Hma, &[14]).unwrap(),
        Decl::new(TaFunc::PivotHigh, &[3, 4]).unwrap(),
    ];
    let layout = Layout::plan(&decls);
    assert_eq!(layout.states, decls.len() as u32);
    // sum (50) + vwma pairs (40) + median (33) + hma (14 + floor(sqrt 14) = 3)
    // + (3 + 4 + 1) pivot value/index pairs. Scratch is the widest sorted window.
    assert_eq!(layout.cells, 50 + 40 + 33 + 17 + 2 * 8);
    assert_eq!(layout.scratch, 33);
    let (states, cells, scratch) = layout.offsets();
    assert_eq!(states, decls.len() as u32 * Decl::SIZE as u32);
    assert_eq!(cells, states + decls.len() as u32 * STATE_BYTES);
    assert_eq!(scratch, cells + layout.cells * 8);
    assert_eq!(layout.region_bytes(), scratch + layout.scratch * 8);
}

#[test]
fn a_second_init_is_a_fresh_run() {
    // The artifact calls `pinewasm_rt_ta_init` at the top of every `run`, which is what
    // makes a resident instance produce identical output twice (standalone WebAssembly §6).
    let decls = [Decl::new(TaFunc::Cum, &[]).unwrap()];
    let layout = Layout::plan(&decls);
    let mut states = vec![State::Invalid; 1];
    let mut cells = vec![f64::NAN; layout.cells as usize];
    let mut scratch = vec![f64::NAN; layout.scratch as usize];

    let mut first = Vec::new();
    let mut engine = Engine::init(&decls, &mut states, &mut cells, &mut scratch);
    for bar in 0..5u32 {
        first.push(
            engine
                .advance(0, [f64::from(bar), f64::NAN, f64::NAN], &FLAT, bar)
                .unwrap()
                .value,
        );
    }
    assert_eq!(first, vec![0.0, 1.0, 3.0, 6.0, 10.0]);

    engine.reset();
    let mut second = Vec::new();
    for bar in 0..5u32 {
        second.push(
            engine
                .advance(0, [f64::from(bar), f64::NAN, f64::NAN], &FLAT, bar)
                .unwrap()
                .value,
        );
    }
    assert_eq!(
        first, second,
        "a reset run must reproduce the first exactly"
    );
}

#[test]
fn percent_rank_counts_only_the_previous_values_in_its_own_window() {
    let lengths: &[u32] = if cfg!(miri) {
        &[1, 2, 3, 17]
    } else {
        &[1, 2, 3, 17, 256, 2_190]
    };
    for &length in lengths {
        let decls = [
            Decl::new(TaFunc::PercentRank, &[2]).unwrap(),
            Decl::new(TaFunc::PercentRank, &[i64::from(length)]).unwrap(),
        ];
        let layout = Layout::plan(&decls);
        let mut states = [State::Invalid; 2];
        let mut cells = vec![f64::NAN; layout.cells as usize];
        let mut engine = Engine::init(&decls, &mut states, &mut cells, &mut []);
        let mut inputs = Vec::<f64>::new();
        for bar in 0..4 * length + 64 {
            // Repeated ties, both signs of zero, a hole and enough good
            // values to evict the hole and cross the physical end again.
            let x = if bar == 2 * length + 7 {
                f64::NAN
            } else {
                [1.0, -0.0, -2.0, 1.0, 2.0, 0.0, 1.0][bar as usize % 7]
            };
            engine.advance(0, [f64::MAX; 3], &FLAT, bar).unwrap();
            let actual = engine.advance(1, [x; 3], &FLAT, bar).unwrap().value;
            let previous = &inputs[inputs.len().saturating_sub(length as usize)..];
            if bar < length || x.is_nan() || previous.iter().any(|v| v.is_nan()) {
                assert!(actual.is_nan(), "length {length}, bar {bar}");
            } else {
                let hits = previous.iter().filter(|&&v| v <= x).count();
                let expected = 100.0 * hits as f64 / f64::from(length);
                assert_eq!(
                    actual.to_bits(),
                    expected.to_bits(),
                    "length {length}, bar {bar}"
                );
            }
            inputs.push(x);
        }
    }
}

#[test]
fn the_sorting_family_agrees_with_a_sorted_copy() {
    // `ta.median` and the percentiles run through the crate's own heapsort
    // (`slice::sort_unstable_by` can panic, and a reachable panic in the
    // artifact build pulls in machinery the runtime splice rejects). The
    // answer must be the one a plain sorted copy gives.
    let window: Vec<f64> = vec![
        3.5, -1.0, 0.0, -0.0, 12.25, 7.0, 7.0, -8.5, 1e300, -1e300, 0.125, 99.0, 4.0,
    ];
    let out = run(TaFunc::Median, &[window.len() as i64], &window);
    let mut sorted = window.clone();
    sorted.sort_by(f64::total_cmp);
    let expected = sorted[sorted.len() / 2];
    assert_eq!(
        *out.last().unwrap(),
        expected,
        "median disagreed with a sorted copy"
    );

    // Every warm-up bar before the window fills is na.
    assert!(out[..window.len() - 1].iter().all(|v| v.is_nan()));
}

#[test]
fn a_sum_keeps_the_last_present_observations_across_a_gap() {
    let out = run(TaFunc::MathSum, &[3], &[1.0, 2.0, f64::NAN, 4.0, 5.0, 6.0]);
    assert!(
        out[..3].iter().all(|v| v.is_nan()),
        "two observations do not fill the window"
    );
    assert_eq!(&out[3..], [7.0, 11.0, 15.0]);
    // Once the window is full, a missing source leaves it as it was.
    let out = run(TaFunc::MathSum, &[2], &[1.0, 2.0, f64::NAN, 4.0]);
    assert_eq!(&out[1..], [3.0, 3.0, 6.0]);
}

#[test]
fn a_window_is_poisoned_by_one_na_and_recovers() {
    // The interpolated percentile of a window with a missing cell is na.
    let median = [2, 50.0f64.to_bits() as i64];
    let out = run(
        TaFunc::PercentileLinearInterpolation,
        &median,
        &[1.0, 3.0, f64::NAN, 4.0, 6.0],
    );
    assert!(out[0].is_nan(), "warm-up is na");
    assert_eq!(out[1], 2.0);
    // Bars 2 and 3 each hold the na cell.
    assert!(out[2].is_nan() && out[3].is_nan());
    assert_eq!(out[4], 5.0, "the window recovers once the na scrolls out");
}

#[test]
fn deviations_keep_the_last_present_observations_across_a_gap() {
    let out = run(TaFunc::Stdev, &[2], &[1.0, 3.0, f64::NAN, 4.0, 6.0]);
    assert!(out[0].is_nan(), "warm-up is na");
    assert_eq!(&out[1..], [1.0, 1.0, 0.5, 1.0]);
}

/// Each bar of a source with gaps gives the last result of the same source
/// without the missing bars.
#[test]
fn gapped_statistics_equal_the_statistics_of_the_present_values() {
    let source: Vec<f64> = (0..90u32)
        .map(|bar| {
            if bar % 5 == 1 || bar % 17 < 4 || (40..60).contains(&bar) {
                f64::NAN
            } else {
                f64::from((bar * bar * 13) % 37)
            }
        })
        .collect();
    let present: Vec<f64> = source.iter().copied().filter(|x| !x.is_nan()).collect();
    for length in [1i64, 2, 3, 14] {
        for (func, params) in [
            (TaFunc::Stdev, vec![length, 1]),
            (TaFunc::Stdev, vec![length, 0]),
            (TaFunc::Variance, vec![length, 1]),
            (TaFunc::Variance, vec![length, 0]),
        ] {
            let dense = run(func, &params, &present);
            let mut seen = 0;
            for (bar, (&x, actual)) in source.iter().zip(run(func, &params, &source)).enumerate() {
                seen += usize::from(!x.is_nan());
                let expected = seen.checked_sub(1).map_or(f64::NAN, |last| dense[last]);
                assert!(
                    actual.to_bits() == expected.to_bits()
                        || (actual.is_nan() && expected.is_nan()),
                    "{func:?} {params:?} bar {bar}: {actual} != {expected}"
                );
            }
        }
    }
}

/// `ta.cmo` against a direct scan of its two series: a missing change is a
/// zero gain and no loss.
#[test]
fn momentum_sums_count_gains_on_every_bar_and_only_known_losses() {
    let dense: Vec<f64> = (0..90u32)
        .map(|bar| f64::from((bar * bar * 13) % 37) * 0.1)
        .collect();
    let gapped: Vec<f64> = (0..90)
        .map(|bar| {
            if bar < 2 || bar % 5 == 1 || bar % 17 == 4 || (40..60).contains(&bar) {
                f64::NAN
            } else {
                dense[bar]
            }
        })
        .collect();
    for source in [&dense, &gapped] {
        for length in [1usize, 2, 3, 14] {
            let out = run(TaFunc::Cmo, &[length as i64], source);
            let (mut gains, mut losses) = (Vec::new(), Vec::new());
            let (mut previous, mut values) = (f64::NAN, 0);
            for (bar, &x) in source.iter().enumerate() {
                let change = x - previous;
                previous = x;
                gains.push(if change >= 0.0 { change } else { 0.0 });
                losses.extend(
                    Some(if change >= 0.0 { 0.0 } else { -change }).filter(|loss| !loss.is_nan()),
                );
                let expected = if gains.len() < length || losses.len() < length {
                    f64::NAN
                } else {
                    let up: f64 = gains[gains.len() - length..].iter().sum();
                    let down: f64 = losses[losses.len() - length..].iter().sum();
                    100.0 * (up - down) / (up + down)
                };
                assert!(
                    out[bar].to_bits() == expected.to_bits()
                        || (out[bar].is_nan() && expected.is_nan()),
                    "length {length} bar {bar}: {} != {expected}",
                    out[bar]
                );
                values += usize::from(!expected.is_nan());
            }
            assert!(values > 40, "length {length}: {values}");
        }
    }
    // Without gaps, the first result needs `length + 1` values.
    let first = run(TaFunc::Cmo, &[14], &dense);
    assert_eq!(first.iter().position(|v| !v.is_nan()), Some(14));
}

/// A missing source of `ta.stoch` repeats the last present result. The na of
/// a flat window is not a result to repeat.
#[test]
fn a_missing_stoch_source_holds_the_last_present_result() {
    let na = f64::NAN;
    let bars = [
        // (source, high, low)
        [na, 4.0, 0.0],
        [1.0, 4.0, 0.0],
        [na, 9.0, -9.0],
        [5.0, 5.0, 5.0],
        [5.0, 5.0, 5.0],
        [na, 5.0, 5.0],
        [3.0, 7.0, 3.0],
    ];
    let decls = [Decl::new(TaFunc::Stoch, &[2]).unwrap()];
    let layout = Layout::plan(&decls);
    let mut states = vec![State::Invalid; 1];
    let mut cells = vec![na; layout.cells as usize];
    let mut engine = Engine::init(&decls, &mut states, &mut cells, &mut []);
    let lanes = Flat {
        open: na,
        high: na,
        low: na,
        close: na,
        volume: na,
    };
    for _ in 0..2 {
        let out: Vec<Option<f64>> = (0u32..)
            .zip(bars)
            .map(|(bar, args)| engine.advance(0, args, &lanes, bar).unwrap().value)
            .map(|value| (!value.is_nan()).then_some(value))
            .collect();
        let wide = Some(100.0 * 14.0 / 18.0);
        assert_eq!(
            out,
            [None, Some(25.0), Some(25.0), wide, None, wide, Some(0.0)]
        );
        // The held result belongs to one run.
        engine.reset();
    }
}

/// `ta.cmo`, `ta.stoch` and `ta.wpr` have two windows each. They must stay inside
/// their own cells, and a reset must clear both.
#[test]
fn paired_windows_stay_inside_their_site() {
    let bar_at = |bar: u32| {
        let price = f64::from((bar * bar * 7) % 31);
        let high = if bar % 3 == 1 { f64::NAN } else { price + 2.0 };
        let low = if bar % 4 == 2 { f64::NAN } else { price - 2.0 };
        (price, high, low)
    };
    let drive = |engine: &mut Engine<'_>, sites: u32| -> Vec<Vec<u64>> {
        (0..40)
            .map(|bar| {
                let (price, high, low) = bar_at(bar);
                let lanes = Flat {
                    open: price,
                    high,
                    low,
                    close: price,
                    volume: 1.0,
                };
                (0..sites)
                    .map(|site| {
                        let out = engine.advance(site, [price, high, low], &lanes, bar);
                        out.expect("advanceable").value.to_bits()
                    })
                    .collect()
            })
            .collect()
    };
    let decls = [
        Decl::new(TaFunc::MathSum, &[4]).unwrap(),
        Decl::new(TaFunc::Stoch, &[5]).unwrap(),
        Decl::new(TaFunc::MathSum, &[4]).unwrap(),
        Decl::new(TaFunc::Wpr, &[5]).unwrap(),
        Decl::new(TaFunc::MathSum, &[4]).unwrap(),
        Decl::new(TaFunc::Cmo, &[5]).unwrap(),
        Decl::new(TaFunc::MathSum, &[4]).unwrap(),
    ];
    let layout = Layout::plan(&decls);
    assert_eq!(layout.cells, 4 * 4 + 3 * 10);
    let mut states = vec![State::Invalid; decls.len()];
    let mut cells = vec![f64::NAN; layout.cells as usize];
    let mut scratch = vec![f64::NAN; layout.scratch as usize];
    let mut engine = Engine::init(&decls, &mut states, &mut cells, &mut scratch);
    let first = drive(&mut engine, 7);
    engine.reset();
    assert_eq!(
        first,
        drive(&mut engine, 7),
        "a reset run repeats the first"
    );

    // Scan the last five present highs and lows independently.
    let (mut highs, mut lows, mut prices) = (Vec::new(), Vec::new(), Vec::new());
    let mut values = 0;
    for (bar, row) in first.iter().enumerate() {
        let (price, high, low) = bar_at(bar as u32);
        prices.push(price);
        highs.extend(Some(high).filter(|x| !x.is_nan()));
        lows.extend(Some(low).filter(|x| !x.is_nan()));
        if prices.len() >= 4 {
            let sum: f64 = prices[prices.len() - 4..].iter().sum();
            let sums = [row[0], row[2], row[4], row[6]];
            assert_eq!(sums, [sum.to_bits(); 4], "bar {bar}");
        }
        let (stoch, wpr) = (f64::from_bits(row[1]), f64::from_bits(row[3]));
        if highs.len() < 5 || lows.len() < 5 {
            assert!(stoch.is_nan() && wpr.is_nan(), "bar {bar}");
            continue;
        }
        let top = highs[highs.len() - 5..]
            .iter()
            .fold(f64::MIN, |a, &b| a.max(b));
        let bottom = lows[lows.len() - 5..]
            .iter()
            .fold(f64::MAX, |a, &b| a.min(b));
        assert_eq!(
            stoch,
            100.0 * (price - bottom) / (top - bottom),
            "bar {bar}"
        );
        assert_eq!(wpr, 100.0 * (price - top) / (top - bottom), "bar {bar}");
        values += 1;
    }
    assert!(values > 30);
}

#[test]
fn a_recursive_function_freezes_on_na_rather_than_reseeding() {
    // `ta.ema`: seed with the mean of the first `length` non-na inputs, then
    // recurse. An na input yields na that bar and leaves the state alone.
    let out = run(TaFunc::Ema, &[2], &[10.0, 20.0, f64::NAN, 30.0]);
    assert!(out[0].is_nan());
    assert_eq!(out[1], 15.0, "seeded with the mean of the first two");
    assert!(out[2].is_nan(), "an na input reports na");
    let alpha = 2.0 / 3.0;
    assert_eq!(
        out[3],
        alpha * 30.0 + (1.0 - alpha) * 15.0,
        "the recursion continued from the frozen value"
    );
}

#[test]
fn an_unknown_declaration_is_not_advanceable() {
    // `ta.change`/`ta.sma` are slot-based, never engine states. The CSIL
    // validator rejects them in this table; reaching one anyway is a
    // structured refusal, not a wrong number.
    let decls = [Decl::new(TaFunc::Sma, &[9]).unwrap()];
    let layout = Layout::plan(&decls);
    let mut states = vec![State::Invalid; 1];
    let mut cells = vec![f64::NAN; layout.cells as usize];
    let mut scratch = vec![f64::NAN; layout.scratch as usize];
    let mut engine = Engine::init(&decls, &mut states, &mut cells, &mut scratch);
    assert!(engine.advance(0, [1.0; 3], &FLAT, 0).is_none());
    // So is a site index past the table.
    assert!(engine.advance(7, [1.0; 3], &FLAT, 0).is_none());
}

// Independent scan from newest to oldest. A gap increases the distance
// without spending one of the window's observations. Keep the first tie.
fn scan_extremum(func: TaFunc, length: usize, inputs: &[f64]) -> f64 {
    if inputs.len() < length {
        return f64::NAN;
    }
    let highest = matches!(func, TaFunc::Highest | TaFunc::HighestBars);
    let Some((distance, value)) = inputs
        .iter()
        .rev()
        .copied()
        .enumerate()
        .filter(|(_, x)| !x.is_nan())
        .take(length)
        .reduce(|best, x| {
            let better = if highest { x.1 > best.1 } else { x.1 < best.1 };
            if better {
                x
            } else {
                best
            }
        })
    else {
        return f64::NAN;
    };
    if matches!(func, TaFunc::HighestBars | TaFunc::LowestBars) {
        -(distance as f64)
    } else if value.is_finite() {
        value + 0.0
    } else {
        f64::NAN
    }
}

fn assert_extremum(actual: f64, expected: f64, context: impl std::fmt::Debug) {
    if expected.is_nan() {
        assert!(actual.is_nan(), "{context:?}: expected na, got {actual}");
    } else {
        // Strict on every target, Miri included: a zero extremum is
        // canonicalized by both the engine and the scan.
        assert_eq!(actual.to_bits(), expected.to_bits(), "{context:?}");
    }
}

#[test]
fn extrema_match_ordered_scan_through_ties_holes_wraps_and_extreme_values() {
    let mut seed = 42u64;
    // Miri still crosses the scan/queue cutoff and wraps every tested queue;
    // native tests also run the larger randomized and long-window coverage.
    let bars = if cfg!(miri) { 192 } else { 4096 };
    let lengths: &[usize] = if cfg!(miri) {
        &[1, 2, 31, 32, 33, 64]
    } else {
        &[1, 2, 3, 10, 31, 32, 33, 100, 301, 1000]
    };
    let inputs: Vec<_> = (0..bars)
        .map(|i| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            match i % 503 {
                0 | 12 | 13 => f64::NAN,
                14 | 16 => -0.0,
                15 | 17 => 0.0,
                18 => f64::MIN,
                19 => f64::MAX,
                20 => f64::INFINITY,
                21 => f64::NEG_INFINITY,
                _ => ((seed >> 32) % 41) as f64 - 20.0,
            }
        })
        .collect();
    for func in [
        TaFunc::Highest,
        TaFunc::Lowest,
        TaFunc::HighestBars,
        TaFunc::LowestBars,
    ] {
        for &length in lengths {
            for (bar, actual) in run(func, &[length as i64], &inputs).into_iter().enumerate() {
                assert_extremum(
                    actual,
                    scan_extremum(func, length, &inputs[..=bar]),
                    (func, length, bar),
                );
            }
        }
        for inputs in [
            [-0.0, 0.0, -0.0, 0.0].repeat(32),
            [0.0, -0.0, 0.0, -0.0].repeat(32),
            vec![f64::INFINITY; 128],
            vec![f64::NEG_INFINITY; 128],
            (0..200).map(f64::from).collect(),
            (0..200).rev().map(f64::from).collect(),
        ] {
            for length in [3, 32, 37] {
                for (bar, actual) in run(func, &[length as i64], &inputs).into_iter().enumerate() {
                    assert_extremum(
                        actual,
                        scan_extremum(func, length, &inputs[..=bar]),
                        (func, length, bar),
                    );
                }
            }
        }
    }
}

#[test]
fn extrema_restore_and_reset_keep_site_local_call_history() {
    let funcs = [
        TaFunc::Highest,
        TaFunc::Lowest,
        TaFunc::HighestBars,
        TaFunc::LowestBars,
    ];
    let lengths: &[i64] = if cfg!(miri) {
        &[3, 31, 32, 37]
    } else {
        &[1, 3, 17, 31, 32, 37]
    };
    for &length in lengths {
        let decls = funcs.map(|func| Decl::new(func, &[length]).unwrap());
        let layout = Layout::plan(&decls);
        assert_eq!(layout.cells, 6 * length as u32);
        let mut states = [State::Invalid; 4];
        let mut cells = vec![f64::NAN; layout.cells as usize];
        let mut scratch = [];
        Engine::init(&decls, &mut states, &mut cells, &mut scratch);
        let mut history: [Vec<f64>; 4] = std::array::from_fn(|_| Vec::new());
        let mut snapshot = (states, cells.clone(), history.clone());
        for replay in 0..3 {
            let start = if replay == 1 {
                (states, cells, history) = snapshot.clone();
                100
            } else {
                if replay == 2 {
                    Engine::init(&decls, &mut states, &mut cells, &mut scratch);
                    history = std::array::from_fn(|_| Vec::new());
                }
                0
            };
            for bar in start..200 {
                if bar == 100 && replay == 0 {
                    snapshot = (states, cells.clone(), history.clone());
                }
                for (site, func) in funcs.iter().enumerate() {
                    if bar % (site + 2) == 0 {
                        continue;
                    }
                    let x = if bar % 113 == 0 {
                        f64::NAN
                    } else if bar < 150 {
                        // Fill and truncate both directions' candidate
                        // caches, including at the snapshot boundary.
                        if site % 2 == 0 {
                            -(bar as f64)
                        } else {
                            bar as f64
                        }
                    } else {
                        ((bar * 13) % 23) as f64
                    };
                    history[site].resize(bar, f64::NAN);
                    history[site].push(x);
                    let actual = Engine::bind(&decls, &mut states, &mut cells, &mut scratch)
                        .advance(site as u32, [x, f64::NAN, f64::NAN], &FLAT, bar as u32)
                        .unwrap()
                        .value;
                    assert_extremum(
                        actual,
                        scan_extremum(*func, length as usize, &history[site]),
                        (length, replay, site, bar),
                    );
                }
            }
        }
    }
}

#[test]
fn extrema_refuse_truncated_window_storage() {
    let decls = [Decl::new(TaFunc::Highest, &[37]).unwrap()];
    let mut states = [State::Invalid];
    for size in 0..37 {
        let mut cells = vec![f64::NAN; size];
        let mut scratch = [];
        let mut engine = Engine::init(&decls, &mut states, &mut cells, &mut scratch);
        for bar in 0..100 {
            assert!(engine
                .advance(0, [1.0, 0.0, 0.0], &FLAT, bar)
                .unwrap()
                .value
                .is_nan());
        }
    }
}

#[test]
fn extrema_cache_overflow_keeps_omitted_candidates_until_refill_or_domination() {
    let bars = if cfg!(miri) { 256 } else { 4096 };
    let lengths: &[usize] = if cfg!(miri) {
        &[32, 37, 65]
    } else {
        &[32, 37, 65, 1000]
    };
    for direction in [-1.0, 1.0] {
        // Long monotone stretches overflow the cache. Interspersed jumps
        // replace omitted candidates, then retained tails, including ties.
        let mut inputs: Vec<_> = (0..bars).map(|i| direction * f64::from(i)).collect();
        for (i, value) in [(72, 41.0), (73, 41.0), (87, 3.0), (151, 100.0)] {
            inputs[i] = direction * value;
        }
        inputs[169] = f64::NAN;
        for func in [
            TaFunc::Highest,
            TaFunc::Lowest,
            TaFunc::HighestBars,
            TaFunc::LowestBars,
        ] {
            for &length in lengths {
                for (bar, actual) in run(func, &[length as i64], &inputs).into_iter().enumerate() {
                    assert_extremum(
                        actual,
                        scan_extremum(func, length, &inputs[..=bar]),
                        (direction, func, length, bar),
                    );
                }
            }
        }
    }
}

#[test]
fn only_offset_extrema_reserve_a_lane_for_bar_indices() {
    assert_eq!(pinewasm_ta::STATE_BYTES, 128);
    assert!(std::mem::size_of::<State>() <= 128);
    for func in [
        TaFunc::Highest,
        TaFunc::Lowest,
        TaFunc::HighestBars,
        TaFunc::LowestBars,
    ] {
        for length in [1, 31, 32, 33, 1000, 100_000] {
            let layout = Layout::plan(&[Decl::new(func, &[length]).unwrap()]);
            let lanes = if matches!(func, TaFunc::HighestBars | TaFunc::LowestBars) {
                2
            } else {
                1
            };
            assert_eq!(layout.cells, lanes * length as u32);
            assert_eq!(layout.scratch, 0);
            assert_eq!(layout.states, 1);
        }
    }
}
