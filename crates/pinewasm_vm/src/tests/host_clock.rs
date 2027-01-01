//! `timenow` with a clock from the app: `RunOptions::time_now` for the run and
//! `Tick::time_now` for one live tick.
//!
//! The bars are daily from 2020-01-01 UTC, so bar `i` closes at
//! `T0 + (i + 1) * DAY`. Expected values are worked out from that.
use super::{compile, data_from_close};
use crate::{
    run, IncrementalSession, PlotTickSample, RealtimeSim, RunOptions, RunOutcome, RuntimeErrorKind,
    Tick, Value,
};

const T0: i64 = 1_577_836_800_000;
const DAY: i64 = 86_400_000;
/// The close of a history of three bars.
const H: i64 = T0 + 3 * DAY;

fn tick(bar_index: usize, time_now: Option<i64>, is_bar_close: bool) -> Tick {
    Tick {
        bar_index,
        open: 1.0,
        high: 1.0,
        low: 1.0,
        close: 1.0,
        volume: 1.0,
        time: T0 + bar_index as i64 * DAY,
        trading_day: None,
        time_now,
        is_bar_close,
        standard_ohlc: None,
    }
}

/// The plotted numbers of each tick, or of each plot.
type Rows = Vec<Vec<Option<i64>>>;

fn number(value: &Value) -> Option<i64> {
    match value {
        Value::Na => None,
        Value::Int(value) => Some(*value),
        Value::Float(value) => {
            assert_eq!(value.fract(), 0.0);
            Some(*value as i64)
        }
        other => panic!("expected a number, got {other:?}"),
    }
}

fn numbers(values: &[Value]) -> Vec<Option<i64>> {
    values.iter().map(number).collect()
}

fn samples(trace: &[PlotTickSample]) -> Rows {
    trace.iter().map(|tick| numbers(&tick.values)).collect()
}

/// The plots after each tick, and the plot lanes at the end. One run with all ticks, a
/// session that gets them one by one, and a session that returns samples agree.
fn live(source: &str, history: usize, time_now: Option<i64>, ticks: &[Tick]) -> (Rows, Rows) {
    let program = compile(source);
    let data = data_from_close(&vec![1.0; history]);
    let options = RunOptions {
        time_now,
        realtime_trace: true,
        ..RunOptions::default()
    };
    let whole = run(
        &program,
        &data,
        &RunOptions {
            realtime: Some(RealtimeSim {
                ticks: ticks.to_vec(),
            }),
            ..options.clone()
        },
    );
    assert!(whole.errors.is_empty(), "{:?}", whole.errors);
    let trace = samples(whole.realtime_trace.as_deref().expect("a trace"));

    let mut session = IncrementalSession::new(&program, &data, &options).expect("a session");
    let mut sampled = IncrementalSession::new(&program, &data, &options).expect("a session");
    for (at, tick) in ticks.iter().enumerate() {
        let one = std::slice::from_ref(tick);
        let outcome = session.advance(one);
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        let expected = &trace[at..=at];
        let of_session = samples(outcome.realtime_trace.as_deref().expect("a trace"));
        assert_eq!(of_session, expected, "tick {at}");
        let of_samples = sampled.advance_samples(one).expect("samples");
        assert_eq!(samples(&of_samples), expected, "tick {at}");
    }
    let lanes = |outcome: &RunOutcome| -> Rows {
        let plots = outcome.plots.iter();
        plots.map(|plot| numbers(&plot.values)).collect()
    };
    let lanes_live = lanes(&session.result());
    assert_eq!(lanes(&sampled.result()), lanes_live);
    // A finished run leaves out a bar that is still open.
    for (live, whole) in lanes_live.iter().zip(lanes(&whole)) {
        assert_eq!(live[..whole.len()], whole);
    }
    (trace, lanes_live)
}

fn column(samples: &[Vec<Option<i64>>], plot: usize) -> Vec<Option<i64>> {
    samples.iter().map(|values| values[plot]).collect()
}

#[test]
fn run_clock_sets_timenow_on_every_bar() {
    let program = compile(
        "//@version=6\nindicator(\"T\")\nplot(timenow)\nplot(timenow[1])\nplot(time_close - timenow)\nplot(timenow[bar_index % 3])\n",
    );
    let data = data_from_close(&[1.0; 5]);
    let close = 1_578_268_800_000;
    for (time_now, value, left) in [
        (
            Some(1_700_000_000_123),
            1_700_000_000_123,
            -121_731_200_123_i64,
        ),
        (Some(1_578_268_795_000), 1_578_268_795_000, 5_000),
        (Some(-5), -5, 1_578_268_800_005),
        (None, close, 0),
    ] {
        let options = RunOptions {
            time_now,
            ..RunOptions::default()
        };
        let outcome = run(&program, &data, &options);
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        let lanes: Vec<_> = outcome.plots.iter().map(|p| numbers(&p.values)).collect();
        assert_eq!(lanes[0], [Some(value); 5]);
        assert_eq!(lanes[1][0], None);
        assert_eq!(lanes[1][1..], [Some(value); 4]);
        assert_eq!(lanes[2][4], Some(left));
        assert_eq!(lanes[2][0], Some(left - 4 * DAY));
        assert_eq!(lanes[3], [Some(value); 5]);
    }
}

#[test]
fn run_clock_changes_nothing_else() {
    let program = compile(
        "//@version=6\nstrategy(\"T\", process_orders_on_close = true)\nif bar_index == 1\n    strategy.entry(\"L\", strategy.long)\nplot(last_bar_time)\nplot(last_bar_index)\nplot(time_close)\nplot(time)\nplot(barstate.islast ? 1 : 0)\nplot(hour)\nplot(time(\"1W\"))\nplot(strategy.position_size)\n",
    );
    let data = data_from_close(&[1.0, 2.0, 3.0, 4.0, 5.0]);
    let with = |time_now| {
        let options = RunOptions {
            time_now,
            ..RunOptions::default()
        };
        run(&program, &data, &options)
    };
    let plain = with(None);
    assert!(plain.errors.is_empty(), "{:?}", plain.errors);
    let clocked = with(Some(1_700_000_000_123));
    assert_eq!(clocked.plots, plain.plots);
    assert_eq!(clocked.strategy, plain.strategy);
}

/// Three history bars, then two ticks per live bar, some without a clock.
const CLOCKS: &str = "//@version=6\nindicator(\"T\")\nx = timenow\nplot(timenow)\nplot(timenow[1])\nplot(timenow[2])\nplot(x[1])\nplot(timenow[bar_index - bar_index + 1])\nplot(ta.change(timenow))\n";

#[test]
fn tick_clocks_move_timenow_and_closed_bars_keep_theirs() {
    let (a, b) = (1_578_096_001_000, 1_578_182_500_000);
    let own = 1_578_182_400_000;
    let ticks = [
        tick(3, None, false),
        tick(3, Some(a), false),
        tick(3, None, true),
        tick(4, None, false),
        tick(4, Some(b), false),
    ];
    let (trace, lanes) = live(CLOCKS, 3, None, &ticks);
    assert_eq!(column(&trace, 0), [own, a, a, a, b].map(Some));
    // Without a clock the offset does not count yet.
    assert_eq!(column(&trace, 1), [own, H, H, a, a].map(Some));
    assert_eq!(column(&trace, 2), [own, H, H, H, H].map(Some));
    assert_eq!(column(&trace, 3), [H, H, H, a, a].map(Some));
    assert_eq!(column(&trace, 4), column(&trace, 1));
    assert_eq!(
        column(&trace, 5),
        [own - H, a - H, a - H, 0, b - a].map(Some)
    );
    assert_eq!(lanes[0], [H, H, H, a, b].map(Some));
}

/// Live bars that were over before a tick supplied a clock keep the close they had.
#[test]
fn live_bars_before_the_first_clock_keep_their_close() {
    let a = T0 + 5 * DAY + 77;
    let ticks = [
        tick(3, None, true),
        tick(4, None, true),
        tick(5, Some(a), false),
    ];
    let source = "//@version=6\nindicator(\"T\")\nx = timenow\nplot(timenow)\nplot(timenow[1])\nplot(timenow[2])\nplot(timenow[3])\nplot(x[1])\nplot(x[2])\nplot(x[3])\n";
    let (trace, _) = live(source, 3, None, &ticks);
    let closes = [a, H + 2 * DAY, H + DAY, H].map(Some);
    assert_eq!(trace[2][..4], closes);
    assert_eq!(trace[2][4..], closes[1..]);
}

#[test]
fn tick_clock_follows_the_run_clock() {
    let (r, a) = (1_578_096_000_500, 1_578_096_001_000);
    let ticks = [
        tick(3, None, true),
        tick(4, Some(a), true),
        tick(5, None, false),
    ];
    let (trace, lanes) = live(CLOCKS, 3, Some(r), &ticks);
    assert_eq!(column(&trace, 0), [r, a, a].map(Some));
    assert_eq!(column(&trace, 1), [r, r, a].map(Some));
    assert_eq!(column(&trace, 2), [r, r, r].map(Some));
    assert_eq!(column(&trace, 3), column(&trace, 1));
    assert_eq!(lanes[0], [r, r, r, r, a, a].map(Some));
}

#[test]
fn a_tick_clock_may_go_back() {
    let ticks = [i64::MAX, 1_000, 0, -1_000, i64::MIN].map(|now| tick(3, Some(now), false));
    let program = compile("//@version=6\nindicator(\"T\")\nplot(timenow % 10000)\n");
    let options = RunOptions {
        realtime_trace: true,
        ..RunOptions::default()
    };
    let data = data_from_close(&[1.0; 3]);
    let mut session = IncrementalSession::new(&program, &data, &options).expect("a session");
    let trace = session.advance_samples(&ticks).expect("samples");
    let expected = [5_807, 1_000, 0, -1_000, -5_808].map(Some);
    assert_eq!(column(&samples(&trace), 0), expected);
}

#[test]
fn a_rerun_of_the_last_history_bar_uses_the_tick_clock() {
    let (a, b) = (H - 500, H + 500);
    let ticks = [
        tick(2, Some(a), false),
        tick(2, None, true),
        tick(3, Some(b), false),
    ];
    let (trace, lanes) = live(CLOCKS, 3, None, &ticks);
    assert_eq!(column(&trace, 0), [a, a, b].map(Some));
    assert_eq!(column(&trace, 1), [H, H, a].map(Some));
    assert_eq!(column(&trace, 2), [H, H, H].map(Some));
    assert_eq!(column(&trace, 3), column(&trace, 1));
    assert_eq!(lanes[0], [H, H, a, b].map(Some));
    // A bar that runs again after it was over gets the later clock.
    let ticks = [
        tick(3, Some(a), true),
        tick(3, Some(b), true),
        tick(4, None, false),
    ];
    let (trace, _) = live(CLOCKS, 3, None, &ticks);
    assert_eq!(column(&trace, 0), [a, b, b].map(Some));
    assert_eq!(column(&trace, 1), [H, H, b].map(Some));
}

#[test]
fn clock_survives_rollback_and_order_fills() {
    // Every execution on a live tick adds its clock. An entry fills on each tick,
    // and its immediate close runs the script again.
    let source = "//@version=6\nstrategy(\"T\", calc_on_every_tick = true, calc_on_order_fills = true, pyramiding = 100)\nvarip runs = 0\nvarip sum = 0\nif barstate.isrealtime\n    runs += 1\n    sum += timenow\nif strategy.opentrades == 0\n    strategy.entry(\"L\", strategy.long)\nelse\n    strategy.close_all(immediately = true)\nplot(runs)\nplot(sum)\n";
    let (a, b) = (H + 1_000, H + 2_000);
    let ticks = [tick(3, Some(a), false), tick(3, Some(b), false)];
    let (trace, _) = live(source, 3, None, &ticks);
    let runs: Vec<i64> = column(&trace, 0).into_iter().flatten().collect();
    assert!(runs[0] > 1, "a fill runs the script again: {runs:?}");
    assert!(runs[1] > runs[0], "{runs:?}");
    let sums = [runs[0] * a, runs[0] * a + (runs[1] - runs[0]) * b];
    assert_eq!(column(&trace, 1), sums.map(Some));
}

/// A strategy that waits for the end of the bar runs with the closing tick's clock.
#[test]
fn a_strategy_that_runs_on_the_close_reads_the_closing_clock() {
    let source = "//@version=6\nstrategy(\"T\", calc_on_every_tick = false)\nx = timenow\nplot(timenow)\nplot(timenow[1])\nplot(x[1])\n";
    let clocks = [H + 1, H + 2, H + 3, H + 4];
    let ticks = [
        tick(3, Some(clocks[0]), false),
        tick(3, Some(clocks[1]), true),
        tick(4, Some(clocks[2]), false),
        tick(4, Some(clocks[3]), true),
    ];
    let (trace, lanes) = live(source, 3, None, &ticks);
    assert_eq!(trace[3], [clocks[3], clocks[1], clocks[1]].map(Some));
    assert_eq!(lanes[0], [H, H, H, clocks[1], clocks[3]].map(Some));
}

/// The replay of a history bar's ticks is history, so it reads the run's clock, also
/// inside a request. Without one the request reads the close of the bar that is replayed.
#[test]
fn a_replayed_history_bar_reads_the_run_clock() {
    let program = compile("//@version=6\nstrategy(\"T\")\nf() =>\n    var kept = 0\n    kept := timenow\n    kept\nvarip runs = 0\nvarip own = 0\nvarip requested = 0\nr = request.security(syminfo.tickerid, \"2D\", f(), lookahead = barmerge.lookahead_on)\nruns += 1\nown += timenow\nrequested += r\nplot(runs)\nplot(own)\nplot(requested)\n");
    let mut data = data_from_close(&[2.0; 4]);
    data.high.fill(3.0);
    data.low.fill(1.0);
    let lanes = |time_now| {
        let mut options = RunOptions {
            time_now,
            ..RunOptions::default()
        };
        options.strategy.calc_on_every_history_tick = Some(true);
        let outcome = run(&program, &data, &options);
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        let lanes: Vec<Vec<i64>> = outcome
            .plots
            .iter()
            .map(|plot| numbers(&plot.values).into_iter().flatten().collect())
            .collect();
        assert!(lanes[0][0] > 1, "one run for each tick: {:?}", lanes[0]);
        lanes
    };
    let clock = 1_700_000_000_123;
    let with = lanes(Some(clock));
    let expected: Vec<i64> = with[0].iter().map(|runs| runs * clock).collect();
    assert_eq!(with[1..], [expected.clone(), expected]);

    let without = lanes(None);
    let own: Vec<i64> = without[0].iter().map(|r| r * (T0 + 4 * DAY)).collect();
    assert_eq!(without[1], own);
    let mut sum = 0;
    let mut before = 0;
    for (bar, &runs) in without[0].iter().enumerate() {
        sum += (runs - before) * (T0 + (bar as i64 + 1) * DAY);
        before = runs;
        assert_eq!(without[2][bar], sum, "bar {bar}");
    }
}

#[test]
fn tick_clock_memory_is_reserved_before_the_append() {
    let program = compile("//@version=6\nindicator(\"T\")\nplot(timenow)\n");
    let data = data_from_close(&[1.0; 3]);
    let start = |limit: usize| {
        let options = RunOptions {
            max_vm_bytes_per_run: limit,
            ..RunOptions::default()
        };
        IncrementalSession::new(&program, &data, &options).expect("a session")
    };
    let default = RunOptions::default().max_vm_bytes_per_run;
    let reserved = |ticks: &[Tick]| {
        let mut session = start(default);
        for tick in ticks {
            let outcome = session.advance(std::slice::from_ref(tick));
            assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        }
        session.vm.bytes_reserved
    };
    // 16 bytes for each live bar, also where a tick keeps the last clock.
    let ticks = |clocks: [Option<i64>; 6]| {
        let of = |(at, clock)| tick(3 + at / 2, clock, at % 2 == 1);
        clocks.into_iter().enumerate().map(of).collect::<Vec<_>>()
    };
    let plain = reserved(&ticks([None; 6]));
    let clock = Some(H);
    assert_eq!(reserved(&ticks([clock; 6])), plain + 3 * 16);
    assert_eq!(
        reserved(&ticks([clock, None, None, None, None, None])),
        plain + 3 * 16
    );
    // The first clock takes the cells of the bars before it too.
    assert_eq!(
        reserved(&ticks([None, None, None, None, None, clock])),
        plain + 3 * 16
    );

    let first = [tick(3, clock, false)];
    let transient = start(default)
        .vm
        .incremental_advance_transient_bytes(1, false)
        .expect("a size");
    let exact = reserved(&first) + transient;
    let mut allowed = start(exact);
    let outcome = allowed.advance(&first);
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    let mut refused = start(exact - 1);
    let outcome = refused.advance(&first);
    assert_eq!(
        outcome.errors[0].kind,
        RuntimeErrorKind::VmMemoryLimitExceeded
    );
    assert_eq!(refused.resident_bars(), 3);

    // One run with all ticks reserves them before it starts.
    let preflight = |ticks: Vec<Tick>, time_now| {
        let options = RunOptions {
            time_now,
            realtime: Some(RealtimeSim { ticks }),
            ..RunOptions::default()
        };
        let ring = program.history_ring() as usize;
        crate::vm_preallocation_bytes(&program, &data, &options, 3, ring).expect("a size")
    };
    let plain = preflight(ticks([None; 6]), None);
    assert_eq!(preflight(ticks([None; 6]), clock), plain);
    let one = ticks([None, None, None, clock, None, None]);
    assert_eq!(preflight(one.clone(), None), plain + 6 * 16);
    for (limit, kind) in [
        (plain + 96, None),
        (plain + 95, Some(RuntimeErrorKind::VmMemoryLimitExceeded)),
    ] {
        let options = RunOptions {
            max_vm_bytes_per_run: limit,
            realtime: Some(RealtimeSim { ticks: one.clone() }),
            ..RunOptions::default()
        };
        let outcome = run(&program, &data, &options);
        assert_eq!(outcome.errors.first().map(|error| error.kind), kind);
    }
}

#[test]
fn a_run_without_a_tick_clock_keeps_no_clocks() {
    let program = compile("//@version=6\nindicator(\"T\")\nplot(timenow)\n");
    let data = data_from_close(&[1.0; 3]);
    let reserved = [None, Some(H)].map(|time_now| {
        let options = RunOptions {
            time_now,
            ..RunOptions::default()
        };
        let mut session = IncrementalSession::new(&program, &data, &options).expect("a session");
        let outcome = session.advance(&[tick(3, None, true), tick(4, None, false)]);
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        assert!(!session.vm.live_bars.as_ref().expect("live").has_clock());
        session.vm.bytes_reserved
    });
    assert_eq!(reserved[0], reserved[1]);
}

/// A tick that moves only the clock runs an open requested bar again for a program
/// that reads `timenow`, and for no other.
#[test]
fn a_clock_only_tick_runs_only_a_program_that_reads_the_clock() {
    for (value, runs_again) in [("close", false), ("timenow", true)] {
        // 500 rounds a run.
        let program = compile(&format!(
            "//@version=6\nindicator(\"Clock\")\nf() =>\n    float sum = 0\n    for i = 1 to 500\n        sum += i\n    sum + {value}\nplot(request.security(syminfo.tickerid, \"20D\", f(), lookahead = barmerge.lookahead_on))\n"
        ));
        let data = data_from_close(&[1.0; 40]);
        let mut session =
            IncrementalSession::new(&program, &data, &RunOptions::default()).expect("a session");
        let mut used = Vec::new();
        for at in 0..6_i64 {
            let before = session.vm.instructions_remaining;
            let now = T0 + 40 * DAY + 1_000 * at;
            let trace = session
                .advance_samples(&[tick(40, Some(now), false)])
                .expect("samples");
            let sum = 125_250 + if runs_again { now } else { 1 };
            assert_eq!(samples(&trace), [[Some(sum)]]);
            used.push(before - session.vm.instructions_remaining);
        }
        // The bar is new on the first tick only.
        assert!(
            used[..2].iter().all(|&used| used > 500),
            "{value}: {used:?}"
        );
        for &used in &used[2..] {
            assert_eq!(used > 500, runs_again, "{value}: {used}");
            assert_eq!(used < 200, !runs_again, "{value}: {used}");
        }
    }
}
