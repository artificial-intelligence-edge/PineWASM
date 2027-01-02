//! The history buffers hold no more cells than the run has bars. A window
//! whose length is known only at run time can reach 100,000 bars back, but
//! never past bar 0, so a cell for every bar is always enough. An incremental
//! session does not know its bars in advance and doubles the buffers as they
//! arrive.
use super::{compile, data_from_close, floats, run, tick};
use crate::{
    IncrementalSession, MarketData, RealtimeSim, RunOptions, RunOutcome, RuntimeErrorKind, Tick, Vm,
};
use pinewasm_mir::Value;

/// `bars` bars that close at 1, 2, 3, ...
fn rising(bars: usize) -> MarketData {
    let closes: Vec<f64> = (1..=bars).map(|close| close as f64).collect();
    data_from_close(&closes)
}

/// Every run-time window over the whole history so far, and a run-time offset
/// back to bar 0.
const FULL_HISTORY: &str = "//@version=6\nindicator(\"Full history\")\n\
    len = bar_index + 1\nx = close * 2\n\
    plot(ta.highest(close, len))\nplot(ta.lowest(close, len))\n\
    plot(ta.sma(close, len))\nplot(ta.vwma(close, len))\nplot(ta.median(close, len))\n\
    plot(ta.range(close, len))\nplot(ta.mode(close, len))\nplot(ta.wma(close, len))\n\
    plot(x[bar_index])\n";

/// The plots of [`FULL_HISTORY`] on `bar`, worked out by hand for the closes
/// 1..=bar + 1. Every value occurs once, so the mode is the smallest. The
/// weights of `ta.wma` are the closes themselves: the sum of n squares over
/// the sum of n numbers is (2n + 1) / 3.
fn full_history_on(bar: usize) -> [Option<f64>; 9] {
    let n = bar as f64 + 1.0;
    let middle = f64::midpoint(n, 1.0);
    [
        n,
        1.0,
        middle,
        middle,
        middle,
        n - 1.0,
        1.0,
        (2.0 * n + 1.0) / 3.0,
        2.0,
    ]
    .map(Some)
}

fn assert_full_history(outcome: &RunOutcome, bars: usize, what: &str) {
    assert!(outcome.errors.is_empty(), "{what}: {:?}", outcome.errors);
    let plots: Vec<Vec<Option<f64>>> = outcome.plots.iter().map(|p| floats(&p.values)).collect();
    for bar in 0..bars {
        let on_bar: Vec<Option<f64>> = plots.iter().map(|plot| plot[bar]).collect();
        assert_eq!(on_bar, full_history_on(bar), "{what}: bar {bar} of {bars}");
    }
}

/// The bytes of the buffers that grow with a session, as allocated. The SMA
/// and WMA rings count twice: a realtime bar keeps a rollback copy.
fn run_sized_footprint(vm: &Vm) -> usize {
    let slots: usize = vm.user_slots.iter().map(Vec::len).sum();
    let observations: usize = vm.sma.ring_cells().iter().sum();
    slots * size_of::<Value>()
        + (2 * observations + vm.window_scratch.capacity()) * size_of::<f64>()
}

/// Sixty-four calls (128 for `ta.wma`) whose length changes from bar to bar,
/// over 5,000 bars. Reserving the longest legal window for each of them took
/// more than the default 256 MiB, so the run was refused before bar 0.
#[test]
fn many_run_time_windows_fit_the_default_memory_limit() {
    let bars = 5_000;
    let closes: Vec<f64> = (0..bars).map(|bar| 100.0 + (bar % 7) as f64).collect();
    let data = data_from_close(&closes);
    for (call, calls) in [
        ("highest", 64),
        ("lowest", 64),
        ("sma", 64),
        ("vwma", 64),
        ("median", 64),
        ("range", 64),
        ("mode", 64),
        ("wma", 128),
    ] {
        let mut source = String::from(
            "//@version=6\nindicator(\"Windows\")\nlen = 5 + bar_index % 3\nfloat total = 0.0\n",
        );
        for shift in 0..calls {
            source.push_str(&format!("total += nz(ta.{call}(close + {shift}, len))\n"));
        }
        source.push_str("plot(total)\n");
        let outcome = crate::run(&compile(&source), &data, &RunOptions::default());
        assert!(outcome.errors.is_empty(), "{call}: {:?}", outcome.errors);
        assert_eq!(outcome.bars_executed as usize, bars, "{call}");
    }
}

/// Run lengths around the powers of two, where the buffers have just enough
/// cells, one cell to spare, or half of them unused.
#[test]
fn a_window_over_the_whole_history_is_right_on_every_bar() {
    let program = compile(FULL_HISTORY);
    for bars in [1, 2, 3, 4, 5, 8, 9, 63, 64, 65, 70] {
        let outcome = run(&program, &rising(bars), &RunOptions::default());
        assert_full_history(&outcome, bars, "one run");
    }
}

/// A window one bar longer than the history is `na` on every bar, also when
/// it is longer than the buffer.
#[test]
fn a_window_longer_than_the_history_is_na() {
    let mut source = String::from("//@version=6\nindicator(\"Long\")\nlen = bar_index + 2\n");
    for call in [
        "highest", "lowest", "sma", "vwma", "median", "range", "mode", "wma",
    ] {
        source.push_str(&format!(
            "plot(ta.{call}(close, len))\nplot(ta.{call}(close, 100000 - bar_index))\n"
        ));
    }
    let program = compile(&source);
    for bars in [1, 2, 3, 4, 5, 64, 65] {
        let outcome = run(&program, &rising(bars), &RunOptions::default());
        assert!(
            outcome.errors.is_empty(),
            "{bars} bars: {:?}",
            outcome.errors
        );
        for plot in &outcome.plots {
            assert_eq!(floats(&plot.values), vec![None; bars], "{bars} bars");
        }
    }
}

/// One run plans room for the bars its ticks append, so nothing grows.
#[test]
fn one_run_plans_room_for_the_bars_its_ticks_append() {
    let program = compile(FULL_HISTORY);
    let ticks: Vec<Tick> = (2..9)
        .map(|bar| tick(bar, bar as f64 + 1.0, true))
        .collect();
    let options = RunOptions {
        realtime: Some(RealtimeSim { ticks }),
        ..RunOptions::default()
    };
    let vm = Vm::new(&program, &rising(2), &options).expect("admitted");
    assert_eq!(vm.run_cells, 16, "two bars and seven ticks");
    assert_full_history(
        &run(&program, &rising(2), &options),
        9,
        "one run with ticks",
    );
}

/// A session that starts with one bar and appends 69 more, each with two
/// forming ticks away from its close. The buffers double whenever the next bar
/// does not fit, every value is what one run over all bars gives, and each
/// append charges exactly the bytes the buffers grew by on top of what every
/// append charges.
#[test]
fn a_session_doubles_its_buffers_as_bars_arrive() {
    let program = compile(FULL_HISTORY);
    let mut session =
        IncrementalSession::new(&program, &rising(1), &RunOptions::default()).expect("session");
    assert_eq!(session.vm.run_cells, 2);
    let mut charged_per_append = Vec::new();
    for bar in 1..70 {
        let close = bar as f64 + 1.0;
        let reserved = session.vm.bytes_reserved;
        let footprint = run_sized_footprint(&session.vm);
        for (price, is_bar_close) in [(close + 7.0, false), (close - 0.5, false), (close, true)] {
            let outcome = session.advance(&[tick(bar, price, is_bar_close)]);
            assert!(outcome.errors.is_empty(), "bar {bar}: {:?}", outcome.errors);
        }
        let cells = (bar + 1).next_power_of_two();
        assert_eq!(session.vm.run_cells, cells, "bar {bar}");
        let longest_slot = session.vm.user_slots.iter().map(Vec::len).max();
        assert_eq!(longest_slot, Some(cells), "bar {bar}");
        assert_eq!(
            session.vm.sma.ring_cells().into_iter().max(),
            Some(cells),
            "bar {bar}"
        );
        // So does the buffer that median, mode and range gather their windows in.
        let scratch = session.vm.window_scratch.capacity();
        assert!(
            (cells..2 * cells).contains(&scratch),
            "bar {bar}: {scratch}"
        );
        let grown = run_sized_footprint(&session.vm) - footprint;
        assert_eq!(grown > 0, bar.is_power_of_two() && bar > 1, "bar {bar}");
        charged_per_append.push(session.vm.bytes_reserved - reserved - grown);
    }
    // The first append also materializes the time axis of the history.
    let per_append = charged_per_append[1];
    assert!(charged_per_append[1..]
        .iter()
        .all(|bytes| *bytes == per_append));
    assert_full_history(&session.result(), 70, "session");
}

/// The append that needs longer buffers is admitted before any of them
/// changes: one byte less than it needs refuses it and leaves the session's
/// bars and buffers as they were.
#[test]
fn an_append_whose_buffers_do_not_fit_changes_nothing() {
    let program = compile(FULL_HISTORY);
    let data = rising(2);
    let probe = IncrementalSession::new(&program, &data, &RunOptions::default()).expect("session");
    assert!(probe.vm.run_sized_growth_bytes().expect("bounded growth") > 0);
    let append = probe
        .vm
        .realtime_append_reservation_bytes(false)
        .expect("bounded append");
    let transient = probe
        .vm
        .incremental_advance_transient_bytes(1, false)
        .expect("bounded tick");
    let needed = probe.vm.bytes_reserved + append + transient;
    for (limit, fits) in [(needed, true), (needed - 1, false)] {
        let options = RunOptions {
            max_vm_bytes_per_run: limit,
            ..RunOptions::default()
        };
        let mut session = IncrementalSession::new(&program, &data, &options).expect("history fits");
        let footprint = run_sized_footprint(&session.vm);
        let outcome = session.advance(&[tick(2, 3.0, true)]);
        if fits {
            assert_full_history(&outcome, 3, "at the limit");
        } else {
            assert_eq!(outcome.errors.len(), 1, "{:?}", outcome.errors);
            assert_eq!(
                outcome.errors[0].kind,
                RuntimeErrorKind::VmMemoryLimitExceeded
            );
            assert!(
                outcome.errors[0]
                    .message
                    .contains("realtime VM state requires"),
                "{:?}",
                outcome.errors
            );
            assert!(session.is_failed());
            assert_eq!(session.resident_bars(), 2);
            assert_eq!(session.vm.run_cells, 2);
            assert_eq!(run_sized_footprint(&session.vm), footprint);
        }
    }
}

/// A prepared program keeps no buffer size from an earlier run.
#[test]
fn a_prepared_program_sizes_its_buffers_for_each_run() {
    let prepared = crate::PreparedProgram::new(compile(FULL_HISTORY)).expect("prepared");
    for bars in [10, 300, 10] {
        let outcome = prepared.run(&rising(bars), &RunOptions::default());
        assert_full_history(&outcome, bars, "prepared run");
    }
}

/// State that must survive a growth step: the observations of `ta.sma`, which
/// skip `na`, as does `ta.wma`; a `var` total and its history; and
/// a `varip` count. The session re-runs its last history bar first, so it holds
/// a kept bar start when the next bar doubles the buffers.
#[test]
fn growth_after_a_rerun_keeps_every_value() {
    let program = compile(
        "//@version=6\nindicator(\"Mixed\")\nlen = 1 + bar_index % 5\n\
         gaps = bar_index % 3 == 0 ? close : na\nvar float total = 0.0\ntotal += close\n\
         varip int runs = 0\nruns += 1\n\
         plot(ta.sma(gaps, len))\nplot(ta.wma(gaps, len))\nplot(ta.median(close, len))\n\
         plot(total)\nplot(total[bar_index > 3 ? 3 : 0])\nplot(runs)\n",
    );
    let (history, total) = (4, 40);
    let expected = run(&program, &rising(total), &RunOptions::default());
    assert!(expected.errors.is_empty(), "{:?}", expected.errors);
    let mut session = IncrementalSession::new(&program, &rising(history), &RunOptions::default())
        .expect("session");
    assert_eq!(session.vm.run_cells, history);
    for bar in history - 1..total {
        let close = bar as f64 + 1.0;
        let ticks = [(close + 3.0, false), (close - 2.0, false), (close, true)];
        let outcome = session.advance(&ticks.map(|(price, done)| tick(bar, price, done)));
        assert!(outcome.errors.is_empty(), "bar {bar}: {:?}", outcome.errors);
    }
    let actual = session.result();
    let runs = actual.plots.len() - 1;
    for plot in 0..runs {
        assert_eq!(
            actual.plots[plot].values, expected.plots[plot].values,
            "plot {plot}"
        );
    }
    // One execution per history bar, then three per bar from bar 3 on.
    let counted = floats(&actual.plots[runs].values);
    assert_eq!(counted[..3], [Some(1.0), Some(2.0), Some(3.0)]);
    for (bar, count) in counted.iter().enumerate().skip(3) {
        let executions = history + 3 * (bar + 2 - history);
        assert_eq!(*count, Some(executions as f64), "bar {bar}");
    }
}

/// Legacy `calc_bars_count` skips bars but not bar numbers, so the buffers are sized
/// by the bars of the feed. Here only bars 7 to 9 run, with windows over the
/// bars that did.
#[test]
fn skipped_bars_still_count_toward_the_buffers() {
    let mut program = compile(
        "//@version=6\nstrategy(\"Skipped\", calc_bars_count = 3)\nplot(ta.lowest(close, bar_index - 6))\nplot(ta.mode(close, bar_index + 1))\nplot(ta.mode(close, bar_index - 6))\n",
    );
    // Reconstruct the old artifact and keep exercising absolute offsets.
    program.metadata.rebase_calculated_bars = false;
    program.header.runtime_abi_version = pinewasm_csil::RUNTIME_ABI_VERSION;
    pinewasm_csil::validate(&program).unwrap();
    let data = rising(10);
    let vm = Vm::new(&program, &data, &RunOptions::default()).expect("admitted");
    assert_eq!(vm.run_cells, 16);
    let outcome = run(&program, &data, &RunOptions::default());
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(floats(&outcome.plots[0].values)[7..], [Some(8.0); 3]);
    // The buffer holds all ten positions. Only the last three can supply
    // observations. An absolute length of 8, 9, or 10 cannot be warm yet.
    assert_eq!(
        vm.sma.ring_cells().into_iter().filter(|&n| n == 16).count(),
        3
    );
    assert_eq!(floats(&outcome.plots[1].values)[7..], [None; 3]);
    // A window of 1, 2, or 3 sees each executed bar once. Ties pick 8.
    assert_eq!(floats(&outcome.plots[2].values)[7..], [Some(8.0); 3]);
}

/// A run with many ticks for each bar plans for the bars they append, not for
/// the ticks.
#[test]
fn many_ticks_on_a_bar_plan_for_its_bars() {
    let program = compile(FULL_HISTORY);
    let ticks: Vec<Tick> = (2..4)
        .flat_map(|bar| (0..50).map(move |n| tick(bar, bar as f64 + 1.0, n == 49)))
        .collect();
    let options = RunOptions {
        realtime: Some(RealtimeSim { ticks }),
        ..RunOptions::default()
    };
    let vm = Vm::new(&program, &rising(2), &options).expect("admitted");
    assert_eq!(
        vm.run_cells, 4,
        "two bars and two appended, a hundred ticks"
    );
    assert_full_history(&run(&program, &rising(2), &options), 4, "many ticks");
}

/// A session that starts without bars grows from the smallest buffers.
#[test]
fn a_session_without_bars_grows_from_the_smallest_buffers() {
    let program = compile(FULL_HISTORY);
    let mut session =
        IncrementalSession::new(&program, &rising(0), &RunOptions::default()).expect("session");
    assert_eq!(session.vm.run_cells, 2);
    for bar in 0..9 {
        let outcome = session.advance(&[tick(bar, bar as f64 + 1.0, true)]);
        assert!(outcome.errors.is_empty(), "bar {bar}: {:?}", outcome.errors);
    }
    assert_eq!(session.vm.run_cells, 16);
    assert_full_history(&session.result(), 9, "a session from no bars");
}

/// A length out of range stops the run on its bar, as before, also on a run
/// shorter than the length.
#[test]
fn an_invalid_length_still_stops_a_short_run() {
    for length in ["0", "100001"] {
        let program = compile(&format!(
            "//@version=6\nindicator(\"Invalid\")\nlen = bar_index == 2 ? {length} : 3\nplot(ta.highest(close, len))\n"
        ));
        let outcome = run(&program, &rising(4), &RunOptions::default());
        assert_eq!(outcome.errors.len(), 1, "{length}: {:?}", outcome.errors);
        assert_eq!(
            outcome.errors[0].kind,
            RuntimeErrorKind::InvalidTaLength,
            "{length}"
        );
        assert_eq!(outcome.errors[0].bar_index, Some(2), "{length}");
    }
}

/// The selected length of an input decides what a window reserves, not the
/// default: over a long feed the ring of 100,000 bars does not fit where the
/// ring of 2 does. `ta.change` reads its source's own ring and `ta.sma` an
/// observation ring.
#[test]
fn a_selected_length_decides_what_its_window_reserves() {
    let data = rising(100_000);
    for (call, cell) in [
        ("ta.change", size_of::<Value>()),
        ("ta.sma", size_of::<f64>()),
    ] {
        for default in [2, 100_000] {
            let program = compile(&format!(
                "//@version=6\nindicator(\"Selected\")\nn = input.int({default})\nplot({call}(close, n))\n"
            ));
            let options = |length: i64, limit: usize| RunOptions {
                inputs: std::collections::HashMap::from([(0, crate::InputValue::Int(length))]),
                max_vm_bytes_per_run: limit,
                ..RunOptions::default()
            };
            let reserved = |length: i64| {
                let options = options(length, RunOptions::default().max_vm_bytes_per_run);
                let vm = Vm::new(&program, &data, &options).expect("admitted");
                vm.bytes_reserved
            };
            let (small, large) = (reserved(2), reserved(100_000));
            let ring = 131_072 * cell;
            assert!(large >= small + ring / 2, "{call}, default {default}");
            let limit = small + ring / 4;
            for (length, fits) in [(2, true), (100_000, false)] {
                let admitted = Vm::new(&program, &data, &options(length, limit)).is_ok();
                assert_eq!(
                    admitted, fits,
                    "{call}, default {default}, selected {length}"
                );
            }
        }
    }
}

/// A tick that names an impossible bar is reported as a bad tick once the
/// history has run. It reserves nothing, so it is no memory error.
#[test]
fn a_tick_with_an_impossible_bar_number_reserves_nothing() {
    let program =
        compile("//@version=6\nindicator(\"T\")\nplot(ta.highest(close, bar_index + 1))\n");
    for bar_index in [1 << 31, usize::MAX - 1, usize::MAX] {
        let bad = Tick {
            bar_index,
            ..tick(3, 4.0, true)
        };
        let options = RunOptions {
            realtime: Some(RealtimeSim { ticks: vec![bad] }),
            ..RunOptions::default()
        };
        let vm = Vm::new(&program, &rising(3), &options).expect("admitted");
        assert_eq!(vm.run_cells, 4, "three bars and one tick");
        let outcome = run(&program, &rising(3), &options);
        assert_eq!(outcome.bars_executed, 3, "{bar_index}");
        assert_eq!(outcome.errors.len(), 1, "{:?}", outcome.errors);
        assert_eq!(outcome.errors[0].kind, RuntimeErrorKind::InvalidProgram);
    }
}

#[test]
fn calculated_bars_charge_the_original_feed_and_materialized_clock() {
    let data = rising(10);
    for kind in ["indicator", "strategy"] {
        let mut program = compile(&format!(
            "//@version=6\n{kind}('Small',calc_bars_count=3)\nplot(time)\nplot(close[2])\n"
        ));
        let options = RunOptions::default();
        let expected = crate::vm_preallocation_bytes(
            &program,
            &data,
            &options,
            data.bars(),
            program.history_ring() as usize,
        )
        .unwrap();
        let mut options = RunOptions {
            max_vm_bytes_per_run: expected,
            ..options
        };
        let vm = Vm::new(&program, &data, &options).unwrap();
        assert_eq!(
            vm.data.time,
            (7..10).map(|i| data.time_at(i)).collect::<Vec<_>>()
        );
        assert_eq!(vm.run_cells, 16);
        assert_eq!(vm.bars, 3);
        assert_eq!(vm.bytes_reserved, expected);
        // The script holds only its own bars. The full chart is held once.
        assert_eq!([vm.data.close.capacity(), vm.data.time.capacity()], [3, 3]);
        let whole = crate::calculation_window::feed_bytes(&data, 3);
        assert_eq!(whole, Some((3 * 6 + data.bars()) * 8));
        options.max_vm_bytes_per_run -= 1;
        assert!(
            matches!(Vm::new(&program,&data,&options),Err(e) if e.kind==RuntimeErrorKind::VmMemoryLimitExceeded)
        );
        program.header.runtime_abi_version = 0;
        assert!(
            matches!(Vm::new(&program,&data,&RunOptions::default()),Err(e) if e.kind==RuntimeErrorKind::InvalidProgram)
        );
    }
}
