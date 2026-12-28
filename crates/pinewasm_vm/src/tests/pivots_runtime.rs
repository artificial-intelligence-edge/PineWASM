//! `ta.pivothigh` and `ta.pivotlow` whose `leftbars` or `rightbars` has no
//! value before the run (`WINDOW_PIVOTHIGH_DYNAMIC` / `WINDOW_PIVOTLOW_DYNAMIC`).
//! Each execution records a present source with its bar in the site's ring.
//! The window counts observations, but the confirmation distance counts bars.
use super::{compile, data_from_close, floats, run, tick};
use crate::{IncrementalSession, MarketData, RunOptions, RuntimeErrorKind, Vm};
use pinewasm_hir::InputValue;
use pinewasm_mir::Value;

/// Closes drawn from a small set, so that ties are common, with `na` and both
/// signs of zero among them.
fn closes(bars: usize) -> Vec<f64> {
    const VALUES: [f64; 7] = [-1.0, -0.0, 0.0, 1.0, 2.0, 3.0, f64::NAN];
    let mut state = 0x2545_f491_u64;
    (0..bars)
        .map(|_| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            VALUES[(state >> 33) as usize % VALUES.len()]
        })
        .collect()
}

/// The bits of each value of `plot`, `None` for `na`.
fn bits(values: &[Value]) -> Vec<Option<u64>> {
    values
        .iter()
        .map(|value| match value {
            Value::Float(value) => Some(value.to_bits()),
            Value::Na => None,
            other => panic!("unexpected plot value {other:?}"),
        })
        .collect()
}

/// A periodic source and guard from a `TradingView` comparison. Counting
/// executions instead of bars for the final offset would give 593 pivots
/// on the first plot. Evaluating the call on skipped bars would give 394.
#[test]
fn sparse_pivots_confirm_at_a_bar_distance() {
    let program = compile(
        "indicator(\"Sparse pivots\")\nn = bar_index < 0 ? 0 : 3\n\
         float x = na\nfloat y = na\nfloat z = na\nif bar_index % 3 != 1\n    \
         x := ta.pivothigh(close, 2 + bar_index % 3, 1)\n    \
         y := ta.pivothigh(close, n, 2)\n    z := ta.pivothigh(close, n - 1, 0)\n\
         plot(x)\nplot(y)\nplot(z)\n",
    );
    let values: Vec<f64> = (0..5_000)
        .map(|i| f64::from((i * 7919 + 13) % 101 % 5))
        .collect();
    let outcome = run(&program, &data_from_close(&values), &RunOptions::default());
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    for (plot, expected) in outcome.plots.iter().zip([197, 396, 2_144]) {
        assert_eq!(floats(&plot.values).into_iter().flatten().count(), expected);
    }
    let weighted: f64 = floats(&outcome.plots[0].values)
        .into_iter()
        .enumerate()
        .filter_map(|(i, v)| v.map(|x| (i % 97 + 1) as f64 * x))
        .sum();
    assert_eq!(weighted, 38_520.0);
}

#[test]
fn sparse_pivots_skip_holes_but_keep_the_original_bar_number() {
    let program = compile(
        "indicator(\"Holes\")\nn = bar_index < 0 ? 0 : 1\n\
         plot(ta.pivothigh(close, n, 1))\nplot(ta.pivotlow(-close, 1, n))\n\
         plot(ta.pivothigh(close, n, 2))\n",
    );
    let prices = [4.0, 6.0, f64::NAN, 2.0, 3.0, 1.0, 5.0, 5.0, 2.0];
    let outcome = run(&program, &data_from_close(&prices), &RunOptions::default());
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    let expected = [
        None,
        None,
        Some(6.0),
        None,
        None,
        Some(3.0),
        None,
        None,
        Some(5.0),
    ];
    assert_eq!(floats(&outcome.plots[0].values), expected);
    assert_eq!(
        floats(&outcome.plots[1].values),
        expected.map(|x| x.map(|v| -v))
    );
    assert_eq!(floats(&outcome.plots[2].values)[3], Some(6.0));
}

/// For every pair of lengths, a length worked out on every bar gives the
/// values of the same literal length bit for bit, also inside an `if` that
/// skips some bars.
#[test]
fn runtime_lengths_give_the_fixed_values_bit_for_bit() {
    let data = data_from_close(&closes(240));
    for left in [0, 1, 2, 5] {
        for right in [0, 1, 2, 5] {
            for name in ["ta.pivothigh", "ta.pivotlow"] {
                let source = format!(
                    "indicator(\"P\")\nl = bar_index < 0 ? 0 : {left}\nr = bar_index < 0 ? 0 : {right}\n\
                     plot({name}(close, {left}, {right}))\nplot({name}(close, l, r))\n\
                     float a = na\nfloat b = na\nif bar_index % 3 != 1\n    \
                     a := {name}(close, {left}, {right})\n    b := {name}(close, l, r)\n\
                     plot(a)\nplot(b)\nplot({name}(l, r))\n"
                );
                let outcome = run(&compile(&source), &data, &RunOptions::default());
                let case = format!("{name}({left}, {right})");
                assert!(outcome.errors.is_empty(), "{case}: {:?}", outcome.errors);
                let plot = |index: usize| bits(&outcome.plots[index].values);
                assert!(
                    plot(0).iter().any(Option::is_some),
                    "{case}: no pivot at all"
                );
                assert_eq!(plot(1), plot(0), "{case}");
                assert_eq!(plot(3), plot(2), "{case} under if");
                // The feed's high and low are its close, so the default
                // source gives the same values.
                assert_eq!(plot(4), plot(0), "{case} with the default source");
            }
        }
    }
}

/// A length fixed for the run by the chart, such as
/// `timeframe.isintraday ? 3 : 5`, gives the values of the literal it picks.
#[test]
fn a_length_fixed_by_the_chart_gives_the_literal_values() {
    for (timeframe, literal) in [("5", 3), ("1D", 5)] {
        let mut data = data_from_close(&closes(120));
        data.timeframe = timeframe.into();
        let worked = run(
            &compile(
                "indicator(\"P\")\nn = timeframe.isintraday ? 3 : 5\nplot(ta.pivothigh(close, n, n))\n",
            ),
            &data,
            &RunOptions::default(),
        );
        let fixed = run(
            &compile(&format!(
                "indicator(\"P\")\nplot(ta.pivothigh(close, {literal}, {literal}))\n"
            )),
            &data,
            &RunOptions::default(),
        );
        assert!(worked.errors.is_empty(), "{:?}", worked.errors);
        assert_eq!(
            bits(&worked.plots[0].values),
            bits(&fixed.plots[0].values),
            "{timeframe}"
        );
    }
}

/// An input length beside a run-time one follows the input selected for each
/// run, not its default.
#[test]
fn an_input_length_beside_a_runtime_length_follows_the_selected_input() {
    let program = compile(
        "indicator(\"P\")\nleft = input.int(2)\nr = bar_index < 0 ? 0 : 1\nplot(ta.pivotlow(close, left, r))\n",
    );
    let data = data_from_close(&closes(120));
    for selected in [2, 4] {
        let options = RunOptions {
            inputs: [(0, InputValue::Int(selected))].into_iter().collect(),
            ..RunOptions::default()
        };
        let worked = run(&program, &data, &options);
        let fixed = run(
            &compile(&format!(
                "indicator(\"P\")\nplot(ta.pivotlow(close, {selected}, 1))\n"
            )),
            &data,
            &RunOptions::default(),
        );
        assert!(worked.errors.is_empty(), "{:?}", worked.errors);
        assert_eq!(
            bits(&worked.plots[0].values),
            bits(&fixed.plots[0].values),
            "input {selected}"
        );
    }
}

/// Beside a run-time width, a width that inputs decide is read as it is
/// written: through an alias of a negated input, through a sign in the call,
/// and through a calculation whose defaults are out of range.
#[test]
fn a_calculated_width_beside_a_runtime_width_is_read_as_written() {
    let data = data_from_close(&closes(120));
    let options = |selected: i64| RunOptions {
        inputs: [(0, InputValue::Int(selected))].into_iter().collect(),
        ..RunOptions::default()
    };
    let values = |source: &str, selected: i64| {
        let outcome = run(&compile(source), &data, &options(selected));
        assert!(outcome.errors.is_empty(), "{source}: {:?}", outcome.errors);
        bits(&outcome.plots[0].values)
    };
    for (default, width, literal) in [
        (-2, "m", (|n| -n) as fn(i64) -> i64),
        (2, "m", |n| -n),
        (2, "-m", |n| n),
        (-2, "-m", |n| n),
        (2, "-n", |n| -n),
        (2, "-(-n)", |n| n),
        (-3, "k", |n| n),
        (-3, "nz(n)", |n| n),
        (-3, "-nz(n)", |n| -n),
        (-3, "n + 2", |n| n + 2),
        (2, "2 - n", |n| 2 - n),
        (-3, "math.max(m, 1)", |n| (-n).max(1)),
        // A float name holds the int of its input.
        (2, "f", |n| n),
        (2, "-(-f)", |n| n),
        (2, "f + 1", |n| n + 1),
        (2, "nz(f)", |n| n),
        (2, "math.max(f, 1)", |n| n.max(1)),
        (-2, "-f", |n| -n),
    ] {
        for selected in [-4, -1, 0, 1, 4] {
            let expected = literal(selected);
            if expected < 0 {
                continue;
            }
            for (pair, twin) in [
                (format!("{width}, r"), format!("{expected}, 1")),
                (format!("r, {width}"), format!("1, {expected}")),
            ] {
                let source = |widths: &str| {
                    format!(
                        "indicator(\"P\")\nn = input.int({default})\nm = -n\nk = -m\nfloat f = n\n\
                         r = bar_index < 0 ? 0 : 1\nplot(ta.pivothigh(close, {widths}))\n"
                    )
                };
                assert_eq!(
                    values(&source(&pair), selected),
                    values(&source(&twin), selected),
                    "{pair} with n = {selected}, default {default}"
                );
            }
        }
    }
}

/// Ticks that re-run a bar, then the tick that closes it, leave the values of
/// one run over the finished bars, while the session's buffers grow.
#[test]
fn live_ticks_give_the_values_of_one_run() {
    let program = compile(
        "indicator(\"P\")\nr = bar_index % 2 == 0 ? 1 : 2\nplot(ta.pivothigh(close, 1, r))\n\
         plot(ta.pivotlow(close, r, 1))\n",
    );
    let prices: Vec<f64> = closes(40)
        .into_iter()
        .map(|close| if close.is_nan() { 1.5 } else { close })
        .collect();
    let history = 3;
    let expected = run(&program, &data_from_close(&prices), &RunOptions::default());
    assert!(expected.errors.is_empty(), "{:?}", expected.errors);
    let mut session = IncrementalSession::new(
        &program,
        &data_from_close(&prices[..history]),
        &RunOptions::default(),
    )
    .expect("session");
    for (bar, close) in prices.iter().enumerate().skip(history) {
        let ticks = [(close + 3.0, false), (close - 2.0, false), (*close, true)];
        let outcome = session.advance(&ticks.map(|(price, done)| tick(bar, price, done)));
        assert!(outcome.errors.is_empty(), "bar {bar}: {:?}", outcome.errors);
    }
    let actual = session.result();
    for plot in 0..2 {
        assert_eq!(
            bits(&actual.plots[plot].values),
            bits(&expected.plots[plot].values),
            "plot {plot}"
        );
    }
}

/// A length outside 0 to 100,000, or `na`, stops the run on the bar the call
/// runs; 100,000 itself is accepted, and a call that a bar skips reads no
/// length on that bar.
#[test]
fn lengths_outside_the_range_stop_the_run() {
    let data = data_from_close(&closes(12));
    for (lengths, message) in [
        (
            "l = bar_index < 0 ? 0 : 100001\nplot(ta.pivothigh(close, l, 1))\n",
            "ta.pivothigh leftbars 100001 is outside 0..=100000",
        ),
        (
            "r = bar_index < 0 ? 0 : -1\nplot(ta.pivotlow(close, 1, r))\n",
            "ta.pivotlow rightbars -1 is outside 0..=100000",
        ),
        (
            "int r = bar_index >= 4 ? na : 1\nplot(ta.pivothigh(close, 1, r))\n",
            "ta.pivothigh rightbars must be an int from 0 to 100000",
        ),
        (
            "plot(ta.pivotlow(close, bar_index >= 4 ? na : 1.5, 1))\n",
            "ta.pivotlow leftbars must be an int from 0 to 100000",
        ),
        (
            "plot(ta.pivotlow(close, bar_index >= 4 ? -1.5 : 1, 1))\n",
            "ta.pivotlow leftbars -1 is outside 0..=100000",
        ),
        (
            "int n = na\nplot(bar_index >= 4 ? ta.pivothigh(close, n, 1) : 0.0)\n",
            "ta.pivothigh leftbars must be an int from 0 to 100000",
        ),
        // An input beside a run-time width is checked where the call runs.
        (
            "n = input.int(-1)\nr = bar_index < 0 ? 0 : 1\nplot(ta.pivothigh(close, n, r))\n",
            "ta.pivothigh leftbars -1 is outside 0..=100000",
        ),
    ] {
        let outcome = run(
            &compile(&format!("indicator(\"P\")\n{lengths}")),
            &data,
            &RunOptions::default(),
        );
        assert_eq!(outcome.errors.len(), 1, "{lengths}");
        assert_eq!(
            outcome.errors[0].kind,
            RuntimeErrorKind::InvalidTaLength,
            "{lengths}"
        );
        assert!(
            outcome.errors[0].message.contains(message),
            "{lengths}: {}",
            outcome.errors[0].message
        );
    }
    let accepted = run(
        &compile(
            "indicator(\"P\")\nl = bar_index < 0 ? 0 : 100000\nplot(ta.pivothigh(close, l, l))\n\
             int r = bar_index == 5 ? na : 1\nfloat p = na\nif bar_index != 5\n    p := ta.pivotlow(close, 1, r)\nplot(p)\n",
        ),
        &data,
        &RunOptions::default(),
    );
    assert!(accepted.errors.is_empty(), "{:?}", accepted.errors);
    assert_eq!(floats(&accepted.plots[0].values), vec![None; 12]);
}

/// A function that passes both lengths on gives the direct call's values, and
/// two identical calls keep their own rings.
#[test]
fn a_helper_and_identical_calls_keep_their_own_values() {
    let data = data_from_close(&closes(80));
    let outcome = run(
        &compile(
            "indicator(\"P\")\nf(l, r) => ta.pivothigh(close, l, r)\nn = bar_index < 0 ? 0 : 2\n\
             plot(f(n, n))\nplot(ta.pivothigh(close, n, n))\n\
             float a = na\nif bar_index % 2 == 0\n    a := ta.pivothigh(close, n, n)\nplot(a)\n",
        ),
        &data,
        &RunOptions::default(),
    );
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    let plot = |index: usize| bits(&outcome.plots[index].values);
    assert_eq!(plot(0), plot(1));
    // The call under `if` records only even bars, so it decides from other
    // values than the call that runs on every bar.
    assert_ne!(plot(2), plot(1));
}

/// The least per-bar budget `source` runs with on `data`.
fn least_budget(source: &str, data: &MarketData) -> u64 {
    let program = compile(source);
    let (mut low, mut high) = (1_u64, 100_000_u64);
    while low < high {
        let middle = low.midpoint(high);
        let options = RunOptions {
            max_instructions_per_bar: middle,
            ..RunOptions::default()
        };
        if run(&program, data, &options).errors.is_empty() {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    low
}

/// A run-time pivot costs what the fixed pivot state does,
/// `max(1, leftbars) + max(1, rightbars) + 1`, on every bar.
#[test]
fn a_runtime_pivot_costs_what_the_fixed_one_does() {
    let data = data_from_close(&[1.0, 5.0, 2.0, 3.0, 1.0, 0.0, 4.0, 2.0]);
    let source = |left: u32, right: u32| {
        format!(
            "indicator(\"P\")\nl = bar_index < 0 ? 0 : {left}\nr = bar_index < 0 ? 0 : {right}\n\
             plot(ta.pivothigh(close, l, r))\n"
        )
    };
    let wide = least_budget(&source(5, 7), &data);
    assert_eq!(wide - least_budget(&source(0, 0), &data), 10);
    assert_eq!(wide - least_budget(&source(1, 1), &data), 10);
}

/// Sixty-four call sites run within the default memory limit: each ring holds
/// no more cells than the run has bars.
#[test]
fn many_call_sites_fit_in_the_default_memory() {
    let calls: String = (0..64)
        .map(|site| format!("s += nz(ta.pivothigh(close, n, {}))\n", site % 4))
        .collect();
    let outcome = run(
        &compile(&format!(
            "indicator(\"P\")\nn = bar_index < 0 ? 0 : 2\nfloat s = 0\n{calls}plot(s)\n"
        )),
        &data_from_close(&closes(2_000)),
        &RunOptions::default(),
    );
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
}

/// Only the pivot needs an extra lane of bar indices. Both the working and
/// rollback copies are reserved before a session grows its rings.
#[test]
fn pivot_positions_and_extremum_values_are_in_the_growth_budget() {
    let program = compile(
        "indicator(\"Window budgets\")\nn = bar_index % 2 + 1\n\
         plot(ta.pivothigh(close, n, 1))\nplot(ta.highest(close, n))\n\
         plot(ta.lowest(close, n))\n",
    );
    let bytes = |capacity| {
        crate::sma::States::allocation_bytes(&program, &std::collections::HashMap::new(), capacity)
            .expect("bounded window")
    };
    let per_cell = 3 * size_of::<f64>() + size_of::<usize>();
    assert_eq!(bytes(8) - bytes(4), 2 * 4 * per_cell);
    let data = data_from_close(&[1., 2., 3., 4.]);
    let vm = Vm::new(&program, &data, &RunOptions::default()).expect("admitted");
    assert_eq!(vm.run_sized_growth_bytes(), Some(bytes(8) - bytes(4)));
}

/// The call site's ring holds the window, so the slot of its source keeps the
/// two-cell minimum ring beside an unrelated read 100 bars back, and that read
/// does not change the values.
#[test]
fn the_source_slot_of_a_runtime_pivot_keeps_no_history() {
    let body = "n = bar_index % 3 + 1\nplot(ta.pivothigh(close, n, 1))\n";
    let deep = compile(&format!(
        "indicator(\"P\")\ndeep = close * 2\nplot(deep[100])\n{body}"
    ));
    let shallow = compile(&format!(
        "indicator(\"P\")\ndeep = close * 2\nplot(deep)\n{body}"
    ));
    let data = data_from_close(&closes(300));
    let source_slot = deep
        .series_slots
        .iter()
        .position(|slot| slot.name.starts_with('%'))
        .expect("the call's own slot");
    let vm = Vm::new(&deep, &data, &RunOptions::default()).expect("vm");
    assert_eq!(vm.slot_mask + 1, 128);
    assert_eq!(vm.user_slots[source_slot].len(), 2);
    drop(vm);
    let with_deep = run(&deep, &data, &RunOptions::default());
    let without = run(&shallow, &data, &RunOptions::default());
    assert!(with_deep.errors.is_empty(), "{:?}", with_deep.errors);
    assert!(without.errors.is_empty(), "{:?}", without.errors);
    let pivots = bits(&with_deep.plots[1].values);
    assert!(pivots.iter().any(Option::is_some));
    assert_eq!(pivots, bits(&without.plots[1].values));
}

/// A width written as a division keeps the whole part of a fraction, as
/// `int(...)` does.
#[test]
fn a_width_with_a_fraction_reads_its_whole_part() {
    let outcome = run(
        &compile(
            "indicator(\"P\")\nn = bar_index % 4 + 3\nplot(ta.pivothigh(close, n / 2, 1))\n\
             plot(ta.pivothigh(close, int(n / 2), 1))\nplot(ta.pivotlow(close, 1, n / 2))\n\
             plot(ta.pivotlow(close, 1, int(n / 2)))\n",
        ),
        &data_from_close(&closes(200)),
        &RunOptions::default(),
    );
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    let plot = |index: usize| bits(&outcome.plots[index].values);
    assert!(plot(0).iter().any(Option::is_some));
    assert_eq!(plot(0), plot(1));
    assert_eq!(plot(2), plot(3));
}

/// An input on either width of the fixed form follows the selected input.
#[test]
fn a_selected_input_on_either_width_of_the_fixed_form() {
    let data = data_from_close(&closes(160));
    for (source, literal) in [
        (
            "plot(ta.pivothigh(close, 2, input.int(3)))",
            "plot(ta.pivothigh(close, 2, 5))",
        ),
        (
            "plot(ta.pivotlow(close, input.int(3), 1))",
            "plot(ta.pivotlow(close, 5, 1))",
        ),
    ] {
        let program = compile(&format!("indicator(\"P\")\n{source}\n"));
        let options = RunOptions {
            inputs: [(0, InputValue::Int(5))].into_iter().collect(),
            ..RunOptions::default()
        };
        let selected = run(&program, &data, &options);
        let fixed = run(
            &compile(&format!("indicator(\"P\")\n{literal}\n")),
            &data,
            &RunOptions::default(),
        );
        assert!(selected.errors.is_empty(), "{:?}", selected.errors);
        assert_eq!(
            bits(&selected.plots[0].values),
            bits(&fixed.plots[0].values),
            "{source}"
        );
    }
}

/// A float width whose compile-time value is an int is that int, alone and
/// beside a run-time width, also through a float parameter.
#[test]
fn a_float_name_that_holds_an_int_is_a_width() {
    let data = data_from_close(&closes(160));
    let values = |body: &str| {
        let source = format!("indicator(\"P\")\nr = bar_index < 0 ? 0 : 1\n{body}\n");
        let outcome = run(&compile(&source), &data, &RunOptions::default());
        assert!(outcome.errors.is_empty(), "{source}: {:?}", outcome.errors);
        bits(&outcome.plots[0].values)
    };
    for (declaration, width, literal) in [
        ("float len = 2", "len", 2),
        ("float len = 2", "len + 1", 3),
        ("float len = 2", "len * 2", 4),
        ("float len = 2", "nz(len)", 2),
        ("float len = 2", "math.max(len, 3)", 3),
        ("float len = 2", "-(-len)", 2),
        ("float len = -2", "-len", 2),
        ("var float len = 2", "len", 2),
        ("const float len = 2", "len", 2),
        ("simple float len = 2", "len", 2),
    ] {
        for (pair, twin) in [
            (format!("{width}, 1"), format!("{literal}, 1")),
            (format!("{width}, r"), format!("{literal}, 1")),
            (format!("r, {width}"), format!("1, {literal}")),
        ] {
            let pivot = values(&format!("{declaration}\nplot(ta.pivothigh(close, {pair}))"));
            assert!(pivot.iter().any(Option::is_some), "{declaration}: {pair}");
            assert_eq!(
                pivot,
                values(&format!("plot(ta.pivothigh(close, {twin}))")),
                "{declaration}: {pair}"
            );
        }
    }
    for parameter in ["float", "simple float", "series float"] {
        let helper = values(&format!(
            "f({parameter} left, int right) => ta.pivotlow(close, left, right)\nplot(f(3, r))"
        ));
        assert_eq!(
            helper,
            values("plot(ta.pivotlow(close, 3, 1))"),
            "{parameter}"
        );
    }
}

/// A float width gives the pivots of its whole part, whether the compiler
/// folds it or each execution works it out.
#[test]
fn a_float_width_drops_its_fraction() {
    let data = data_from_close(&closes(160));
    let values = |body: &str| {
        let source = format!("indicator(\"P\")\nr = bar_index < 0 ? 0 : 1\n{body}\n");
        let outcome = run(&compile(&source), &data, &RunOptions::default());
        assert!(outcome.errors.is_empty(), "{source}: {:?}", outcome.errors);
        bits(&outcome.plots[0].values)
    };
    let pivots = |left: &str, right: &str| {
        let pivots = values(&format!("plot(ta.pivothigh(close, {left}, {right}))"));
        assert!(pivots.iter().any(Option::is_some), "{left}, {right}");
        pivots
    };
    // The fraction is not rounded: 3 bars give other pivots than 2.
    let (left, right) = (pivots("2", "1"), pivots("1", "2"));
    assert_ne!(left, pivots("3", "1"));
    assert_ne!(right, pivots("1", "3"));
    for (declaration, width) in [
        ("", "2.7"),
        ("", "-(-2.7)"),
        ("len = 2.7", "len"),
        ("var len = 2.7", "len"),
        ("float len = 5", "len / 2"),
        ("len = input.float(2.7)", "len"),
        ("", "input.float(2.7)"),
        ("", "bar_index < 0 ? 0 : 2.7"),
        ("", "math.sqrt(7 + 0 * bar_index)"),
        ("var len = 0.0\nlen := 2.7", "len"),
        ("f(float len) => len + 0.7", "f(2)"),
    ] {
        for right_width in ["1", "1.9", "r"] {
            assert_eq!(
                values(&format!(
                    "{declaration}\nplot(ta.pivothigh(close, {width}, {right_width}))"
                )),
                left,
                "{declaration}: {width}, {right_width}"
            );
        }
        assert_eq!(
            values(&format!(
                "{declaration}\nplot(ta.pivothigh(close, 1, {width}))"
            )),
            right,
            "{declaration}: 1, {width}"
        );
    }
    // Each bar drops the fraction of its own width.
    assert_eq!(
        values("plot(ta.pivotlow(close, bar_index % 4 * 0.9, 1))"),
        values("plot(ta.pivotlow(close, int(bar_index % 4 * 0.9), 1))"),
    );
}

/// A pivot is a float. One over an `int / int` source keeps its fraction in
/// everything that stores it, as with fixed lengths.
#[test]
fn a_stored_pivot_keeps_the_fraction_of_its_source() {
    let data = data_from_close(&[1.0; 40]);
    for store in [
        "plot(CALL)",
        "x = CALL\na = array.new_float()\na.push(x)\nplot(a.get(0))",
        "a = array.new_float()\na.push(CALL)\nplot(a.get(0))",
        "a = array.new_float()\na.push(nz(CALL))\nplot(a.get(0))",
        "a = array.new_float()\na.unshift(CALL)\nplot(a.get(0))",
        "a = array.new_float()\na.insert(0, CALL)\nplot(a.get(0))",
        "a = array.new_float(1)\na.set(0, CALL)\nplot(a.get(0))",
        "a = array.new_float(1)\na.fill(CALL)\nplot(a.get(0))",
        "a = array.new_float(1, CALL)\nplot(a.get(0))",
        "a = array.from(CALL)\nplot(a.get(0))",
        "a = map.new<string, float>()\na.put(\"k\", CALL)\nplot(a.get(\"k\"))",
        "a = matrix.new<float>(1, 1)\na.set(0, 0, CALL)\nplot(a.get(0, 0))",
        "a = matrix.new<float>(1, 1, CALL)\nplot(a.get(0, 0))",
        "p = T.new(CALL)\nplot(p.price)",
        "p = T.new(nz(CALL))\nplot(p.price)",
        "p = T.new(0.0)\np.price := CALL\nplot(p.price)",
        "d = line.new(bar_index, CALL, bar_index + 1, 0.0)\nplot(line.get_y1(d))",
        "d = line.new(bar_index, 0.0, bar_index + 1, 0.0)\nline.set_y1(d, CALL)\nplot(line.get_y1(d))",
        "d = label.new(bar_index, CALL)\nplot(label.get_y(d))",
        "d = box.new(bar_index, CALL, bar_index + 1, 0.0)\nplot(box.get_top(d))",
    ] {
        let stored = |call: &str| {
            let source = format!(
                "indicator(\"P\")\ntype T\n    float price\nsource = (bar_index * 7 % 11) / 2\n\
                 r = bar_index < 0 ? 0 : 1\n{}\n",
                store.replace("CALL", call)
            );
            let outcome = run(&compile(&source), &data, &RunOptions::default());
            assert!(outcome.errors.is_empty(), "{source}: {:?}", outcome.errors);
            bits(&outcome.plots[0].values)
        };
        for name in ["ta.pivothigh", "ta.pivotlow"] {
            let fixed = stored(&format!("{name}(source, 1, 1)"));
            assert!(
                fixed
                    .iter()
                    .flatten()
                    .any(|bits| f64::from_bits(*bits).fract() != 0.0),
                "{store}: no fraction to keep"
            );
            assert_eq!(stored(&format!("{name}(source, 1, r)")), fixed, "{store}");
            assert_eq!(stored(&format!("{name}(source, r, 1)")), fixed, "{store}");
        }
    }
}

/// A run-time pivot in a `while` condition keeps one value per bar, so every
/// check of a bar sees the pivot of the chart.
#[test]
fn every_check_of_a_while_condition_sees_the_same_pivot() {
    let outcome = run(
        &compile(
            "indicator(\"P\")\nn = bar_index < 0 ? 0 : 2\npivot = ta.pivothigh(close, 2, 1)\ns = 0\n\
             while s < 3 and not na(ta.pivothigh(close, n, 1))\n    s += 1\n\
             plot(na(pivot) ? 0 : 3)\nplot(s)\n",
        ),
        &data_from_close(&closes(240)),
        &RunOptions::default(),
    );
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    let chart = floats(&outcome.plots[0].values);
    assert!(chart.contains(&Some(3.0)) && chart.contains(&Some(0.0)));
    assert_eq!(floats(&outcome.plots[1].values), chart);
}

/// The chart's own history is bounded separately from a site's dense
/// observations. A gap can span many more bars than the current length.
#[test]
fn runtime_extrema_keep_present_values_across_gaps_and_skipped_calls() {
    let program = compile(
        "indicator(\"Sparse extrema\")\nn = bar_index % 2 + 2\n\
         x = bar_index > 1 and bar_index < 100 ? na : close\n\
         plot(ta.highest(x, n))\nplot(ta.lowest(x, n))\n\
         float h = na\nfloat l = na\nif not na(x)\n    \
         h := ta.highest(close, n)\n    l := ta.lowest(close, n)\nplot(h)\nplot(l)\n",
    );
    let mut prices = vec![500.0; 103];
    prices[..2].copy_from_slice(&[50.0, 20.0]);
    prices[100..].copy_from_slice(&[5.0, 4.0, 3.0]);
    let data = data_from_close(&prices);
    let vm = Vm::new(&program, &data, &RunOptions::default()).expect("admitted");
    assert_eq!(program.history_depth(), pinewasm_csil::MIN_HISTORY_DEPTH);
    assert_eq!(vm.sma.ring_cells().iter().sum::<usize>(), 4 * 128);
    let outcome = run(&program, &data, &RunOptions::default());
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    let plot = |i: usize| floats(&outcome.plots[i].values);
    assert_eq!(plot(0)[98], Some(50.0));
    assert_eq!(plot(1)[98], Some(20.0));
    for i in [0, 2] {
        assert_eq!(&plot(i)[100..], &[Some(20.0), Some(20.0), Some(4.0)]);
        assert_eq!(&plot(i + 1)[100..], &[Some(5.0), Some(4.0), Some(3.0)]);
    }
}
