//! `math.random` on realtime ticks. Each call takes the next draw of the
//! seeded stream, and a tick rollback puts the draw counter back with the
//! rest of the bar's state. So every tick of a bar reads the draw a batch run
//! reads on that bar, and a streamed bar commits what a run over the same
//! bars as history commits. A counter left advanced by the forming ticks
//! would move every later draw.
//!
//! A tick that re-runs the last committed bar starts from that bar's start
//! too, so the same holds for the draw counter, TA engines, drawings and
//! alerts the committed run of the bar already changed.
use super::super::{compile, data_from_close, floats};
use crate::{run, IncrementalSession, MarketData, RealtimeSim, RunOptions, Tick};

const HOUR: i64 = 3_600_000;
const T0: i64 = 18_518 * 24 * HOUR;
const HISTORY: usize = 12;
const TOTAL: usize = 16;
/// Forming ticks sent before each bar's closing tick.
const FORMING: [f64; 3] = [0.5, 250.0, 42.0];

const SOURCE: &str = "//@version=6\n\
    indicator(\"R\")\n\
    plot(math.random(0, 100, 7))\n\
    plot(ta.sma(close, 3))\n";

fn close_of(bar: usize) -> f64 {
    100.0 + bar as f64
}

fn hourly(bars: usize) -> MarketData {
    let closes: Vec<f64> = (0..bars).map(close_of).collect();
    let mut data = data_from_close(&closes);
    data.timeframe = "60".to_string();
    data.time = (0..bars as i64).map(|bar| T0 + bar * HOUR).collect();
    data
}

fn tick(bar_index: usize, price: f64, is_bar_close: bool) -> Tick {
    Tick {
        bar_index,
        open: price,
        high: price,
        low: price,
        close: price,
        volume: 1.0,
        time: T0 + bar_index as i64 * HOUR,
        trading_day: None,
        time_now: None,
        is_bar_close,
        standard_ohlc: None,
    }
}

/// The forming ticks of appended bar `bar`, then its closing tick at the
/// batch close.
fn ticks_of(bar: usize) -> Vec<Tick> {
    FORMING
        .iter()
        .map(|&price| tick(bar, price, false))
        .chain([tick(bar, close_of(bar), true)])
        .collect()
}

fn plots_of(outcome: &crate::RunOutcome) -> Vec<Vec<Option<f64>>> {
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    outcome
        .plots
        .iter()
        .map(|plot| floats(&plot.values))
        .collect()
}

fn batch_plots(bars: usize) -> Vec<Vec<Option<f64>>> {
    plots_of(&run(
        &compile(SOURCE),
        &hourly(bars),
        &RunOptions::default(),
    ))
}

fn realtime(ticks: Vec<Tick>) -> RunOptions {
    RunOptions {
        realtime: Some(RealtimeSim { ticks }),
        ..RunOptions::default()
    }
}

/// The batch draws are distinct and in range, so a draw read from any other
/// position of the stream shows up as a different value.
#[test]
fn batch_draws_are_distinct_values_in_range() {
    let plots = batch_plots(TOTAL);
    let draws: Vec<f64> = plots[0].iter().map(|v| v.expect("draw")).collect();
    assert_eq!(draws.len(), TOTAL);
    for (bar, draw) in draws.iter().enumerate() {
        assert!((0.0..100.0).contains(draw), "bar {bar}: {draw}");
        for later in &draws[bar + 1..] {
            assert_ne!(draw.to_bits(), later.to_bits(), "bar {bar}");
        }
    }
}

#[test]
fn one_shot_streamed_bars_commit_the_batch_draws() {
    let ticks: Vec<Tick> = (HISTORY..TOTAL).flat_map(ticks_of).collect();
    let outcome = run(&compile(SOURCE), &hourly(HISTORY), &realtime(ticks));
    assert_eq!(plots_of(&outcome), batch_plots(TOTAL));
}

#[test]
fn incremental_ticks_read_the_batch_draw_on_every_tick() {
    let program = compile(SOURCE);
    let expected = batch_plots(TOTAL);
    let mut session = IncrementalSession::new(&program, &hourly(HISTORY), &RunOptions::default())
        .expect("session");
    // Four appended bars, one request per tick.
    for tick in (HISTORY..TOTAL).flat_map(ticks_of) {
        let bar = tick.bar_index;
        let plots = plots_of(&session.advance(std::slice::from_ref(&tick)));
        // The draw does not depend on price, so even a forming tick reads the
        // batch draw of its bar.
        assert_eq!(
            plots[0],
            expected[0][..=bar],
            "bar {bar}, close {}",
            tick.is_bar_close
        );
        if tick.is_bar_close {
            assert_eq!(plots[1], expected[1][..=bar], "bar {bar}");
        }
    }
}

#[test]
fn incremental_batched_ticks_commit_the_batch_draws() {
    let program = compile(SOURCE);
    let mut session = IncrementalSession::new(&program, &hourly(HISTORY), &RunOptions::default())
        .expect("session");
    let ticks: Vec<Tick> = (HISTORY..TOTAL).flat_map(ticks_of).collect();
    let outcome = session.advance(&ticks);
    assert_eq!(plots_of(&outcome), batch_plots(TOTAL));
}

/// Realtime ticks that re-run the last history bar, bar `HISTORY - 1`: three
/// forming ticks, then a closing tick at the bar's own close.
fn rerun_ticks() -> Vec<Tick> {
    let last = HISTORY - 1;
    FORMING
        .iter()
        .map(|&price| tick(last, price, false))
        .chain([tick(last, close_of(last), true)])
        .collect()
}

/// A re-run starts from the bar's start state (docs/runtime.md, "Realtime
/// tick execution": the first tick "takes a `StateSnapshot` of the bar's
/// start", and the snapshot holds the `math.random` draw counter). A re-run
/// closing at the bar's own close therefore commits the batch draw.
///
/// Before this fix the snapshot was taken after the history pass had spent
/// bar 11's draw, so the re-run read the next draw. With this exact feed the
/// batch gives 95.98740765730915 at bar 11, and the one-shot and incremental
/// re-runs gave 91.80195851461323, the batch draw of bar 12.
#[test]
fn a_rerun_of_the_last_history_bar_commits_its_batch_draw() {
    let expected = batch_plots(HISTORY);
    let one_shot = run(&compile(SOURCE), &hourly(HISTORY), &realtime(rerun_ticks()));
    assert_eq!(plots_of(&one_shot), expected, "one-shot");
    let program = compile(SOURCE);
    let mut session = IncrementalSession::new(&program, &hourly(HISTORY), &RunOptions::default())
        .expect("session");
    assert_eq!(
        plots_of(&session.advance(&rerun_ticks())),
        expected,
        "incremental"
    );
}

/// The same root cause in a TA accumulator: `ta.cum(close)` on the re-run
/// added bar 11's close a second time before this fix. The closes are
/// 100..=111, so the sum over the 12 bars is 1266; the re-run committed 1377
/// (1266 + 111).
#[test]
fn a_rerun_of_the_last_history_bar_does_not_add_to_ta_cum_twice() {
    let source = "//@version=6\nindicator(\"C\")\nplot(ta.cum(close))\n";
    let outcome = run(&compile(source), &hourly(HISTORY), &realtime(rerun_ticks()));
    let sum: f64 = (0..HISTORY).map(close_of).sum();
    assert_eq!(sum, 1266.0);
    assert_eq!(plots_of(&outcome)[0][HISTORY - 1], Some(sum));
}

/// Every bar-start state the committed run of the last history bar changes:
/// the draw counter, TA engines, a `var` counter, drawings and the alert
/// stream. A re-run closing at the bar's own close commits the batch outcome.
const STATEFUL_SOURCE: &str = "//@version=6\n\
    indicator(\"S\", max_labels_count = 100)\n\
    var int bars = 0\n\
    bars += 1\n\
    plot(bars)\n\
    plot(math.random(0, 100, 7))\n\
    plot(ta.cum(close))\n\
    plot(ta.ema(close, 3))\n\
    plot(ta.sma(close, 3))\n\
    label.new(bar_index, close, str.tostring(bars))\n\
    alert(\"a\")\n";

fn assert_same_outcome(actual: &crate::RunOutcome, expected: &crate::RunOutcome, what: &str) {
    assert_eq!(plots_of(actual), plots_of(expected), "{what}: plots");
    assert_eq!(actual.drawings, expected.drawings, "{what}: drawings");
    assert_eq!(actual.alerts, expected.alerts, "{what}: alerts");
}

#[test]
fn a_rerun_of_the_last_history_bar_commits_the_batch_outcome() {
    let program = compile(STATEFUL_SOURCE);
    let expected = run(&program, &hourly(HISTORY), &RunOptions::default());
    assert_eq!(expected.alerts.len(), HISTORY);
    let options = RunOptions {
        realtime_trace: true,
        ..realtime(rerun_ticks())
    };
    let one_shot = run(&program, &hourly(HISTORY), &options);
    assert_same_outcome(&one_shot, &expected, "one-shot");
    // Every tick, not only the closing one, starts from the bar start: the
    // `var` counter and the draw do not depend on price, so each tick reads
    // the batch values of the bar.
    let last = HISTORY - 1;
    let batch = plots_of(&expected);
    let trace = one_shot.realtime_trace.as_ref().expect("trace");
    assert_eq!(trace.len(), rerun_ticks().len());
    for sample in trace {
        assert_eq!(sample.bar_index as usize, last);
        let values = floats(&sample.values);
        assert_eq!(values[..2], [batch[0][last], batch[1][last]], "{sample:?}");
    }
    let mut session = IncrementalSession::new(&program, &hourly(HISTORY), &RunOptions::default())
        .expect("session");
    // One request per tick, so every tick crosses the request boundary.
    let mut outcome = session.result();
    for tick in rerun_ticks() {
        outcome = session.advance(std::slice::from_ref(&tick));
    }
    assert_same_outcome(&outcome, &expected, "incremental");
}

/// A re-run of the last history bar, then appended bars: every later bar
/// commits its batch values, so the re-run left no state advanced.
#[test]
fn bars_appended_after_a_rerun_commit_the_batch_outcome() {
    let program = compile(STATEFUL_SOURCE);
    let expected = run(&program, &hourly(TOTAL), &RunOptions::default());
    let ticks: Vec<Tick> = rerun_ticks()
        .into_iter()
        .chain((HISTORY..TOTAL).flat_map(ticks_of))
        .collect();
    let one_shot = run(&program, &hourly(HISTORY), &realtime(ticks.clone()));
    assert_same_outcome(&one_shot, &expected, "one-shot");
    let mut session = IncrementalSession::new(&program, &hourly(HISTORY), &RunOptions::default())
        .expect("session");
    assert_same_outcome(&session.advance(&ticks), &expected, "incremental");
}

/// A committed realtime bar is the last committed bar too: a later tick that
/// re-runs it starts from its start, not from its committed state. This
/// holds within one request and across requests of a session.
#[test]
fn a_rerun_of_a_committed_realtime_bar_commits_the_batch_outcome() {
    let program = compile(STATEFUL_SOURCE);
    let expected = run(&program, &hourly(HISTORY + 1), &RunOptions::default());
    let appended = ticks_of(HISTORY);
    let ticks: Vec<Tick> = appended.iter().cloned().chain(ticks_of(HISTORY)).collect();
    let one_shot = run(&program, &hourly(HISTORY), &realtime(ticks));
    assert_same_outcome(&one_shot, &expected, "one-shot");
    let mut session = IncrementalSession::new(&program, &hourly(HISTORY), &RunOptions::default())
        .expect("session");
    assert_same_outcome(&session.advance(&appended), &expected, "append");
    assert_same_outcome(&session.advance(&ticks_of(HISTORY)), &expected, "re-run");
}

/// `varip` keeps its realtime meaning on a re-run: the restore of the bar
/// start leaves `varip` cells alone, so a `varip` counter counts the history
/// executions and then every re-run tick, while a `var` counter counts bars.
#[test]
fn a_rerun_of_the_last_history_bar_keeps_varip_counting_executions() {
    let source = "//@version=6\n\
        indicator(\"V\")\n\
        varip int runs = 0\n\
        runs += 1\n\
        var int bars = 0\n\
        bars += 1\n\
        plot(runs)\n\
        plot(bars)\n";
    let program = compile(source);
    let ticks = rerun_ticks();
    let one_shot = plots_of(&run(&program, &hourly(HISTORY), &realtime(ticks.clone())));
    let last = HISTORY - 1;
    let executions = (HISTORY + ticks.len()) as f64;
    assert_eq!(one_shot[0][last], Some(executions));
    assert_eq!(one_shot[1][last], Some(HISTORY as f64));
    let mut session = IncrementalSession::new(&program, &hourly(HISTORY), &RunOptions::default())
        .expect("session");
    for tick in &ticks {
        session.advance(std::slice::from_ref(tick));
    }
    let incremental = plots_of(&session.result());
    assert_eq!(incremental, one_shot);
}

/// A `varip` collection keeps its realtime meaning on a re-run too: the
/// restore of the bar start keeps the heap graph a `varip` cell names, so the
/// `varip` array grows on every execution while the `var` array grows once
/// per bar.
#[test]
fn a_rerun_of_the_last_history_bar_keeps_a_varip_array_growing() {
    let source = "//@version=6\n\
        indicator(\"VA\")\n\
        varip a = array.new<float>()\n\
        array.push(a, close)\n\
        var b = array.new<float>()\n\
        array.push(b, close)\n\
        plot(array.size(a))\n\
        plot(array.size(b))\n";
    let program = compile(source);
    let ticks = rerun_ticks();
    let plots = plots_of(&run(&program, &hourly(HISTORY), &realtime(ticks.clone())));
    let last = HISTORY - 1;
    assert_eq!(plots[0][last], Some((HISTORY + ticks.len()) as f64));
    assert_eq!(plots[1][last], Some(HISTORY as f64));
}

/// `table.delete` through a history reference rewrites that prior-bar cell
/// (`t[1]`) to `na`, outside the bar-start snapshot. A re-run of the bar
/// restores that cell with the start, so it deletes the table again and
/// commits the batch outcome: no table and `p == 0`. Without the journal the
/// re-run read `t[1]` as `na`, skipped the delete and kept the table.
const TABLE_DELETE_SOURCE: &str = "//@version=6\n\
    indicator(\"TD\")\n\
    t = bar_index == 10 ? table.new(position.top_right, 1, 1) : table(na)\n\
    p = na(t[1]) ? 1 : 0\n\
    if bar_index == 11 and not na(t[1])\n    \
        table.delete(t[1])\n\
    plot(p)\n";

#[test]
fn a_rerun_of_the_last_history_bar_deletes_a_table_through_its_history_reference() {
    let program = compile(TABLE_DELETE_SOURCE);
    let expected = run(&program, &hourly(HISTORY), &RunOptions::default());
    assert!(expected.drawings.tables.is_empty());
    assert_eq!(plots_of(&expected)[0][HISTORY - 1], Some(0.0));
    let one_shot = run(&program, &hourly(HISTORY), &realtime(rerun_ticks()));
    assert_same_outcome(&one_shot, &expected, "one-shot");
    let mut session = IncrementalSession::new(&program, &hourly(HISTORY), &RunOptions::default())
        .expect("session");
    let mut outcome = session.result();
    for tick in rerun_ticks() {
        outcome = session.advance(std::slice::from_ref(&tick));
    }
    assert_same_outcome(&outcome, &expected, "incremental");
}

/// The same for a committed realtime bar: its closing tick keeps the alias
/// journal with its start snapshot, so a later re-run restores `t[1]`.
#[test]
fn a_rerun_of_a_committed_realtime_bar_deletes_a_table_through_its_history_reference() {
    let program = compile(TABLE_DELETE_SOURCE);
    let expected = run(&program, &hourly(HISTORY), &RunOptions::default());
    let last = HISTORY - 1;
    let appended = ticks_of(last);
    let ticks: Vec<Tick> = appended.iter().cloned().chain(ticks_of(last)).collect();
    let one_shot = run(&program, &hourly(last), &realtime(ticks));
    assert_same_outcome(&one_shot, &expected, "one-shot");
    let mut session =
        IncrementalSession::new(&program, &hourly(last), &RunOptions::default()).expect("session");
    assert_same_outcome(&session.advance(&appended), &expected, "append");
    assert_same_outcome(&session.advance(&ticks_of(last)), &expected, "re-run");
}

#[test]
fn dynamic_seed_replay_matches_only_the_committed_prices() {
    let source = r#"//@version=6
indicator("Replay")
seed = int(close) % 7 - 3
plot(math.random(0, 1, seed))
plot(math.random())
plot(math.random(0, 1, -1))
plot(math.random(0, 1, seed))
"#;
    let program = compile(source);
    let mut session =
        IncrementalSession::new(&program, &hourly(HISTORY), &RunOptions::default()).unwrap();
    for bar in HISTORY - 1..HISTORY + 12 {
        for close in [201.0, 37.0, close_of(bar)] {
            let mut expected = hourly(bar + 1);
            expected.close[bar] = close;
            let wanted = plots_of(&run(&program, &expected, &RunOptions::default()));
            for provisional in [210.0, 43.0, 187.0, 10.0] {
                let result = session.advance(&[tick(bar, provisional, false)]);
                assert!(result.errors.is_empty(), "{:?}", result.errors);
            }
            assert_eq!(
                plots_of(&session.advance(&[tick(bar, close, true)])),
                wanted
            );
        }
    }
}

/// The run seed is one for the whole session. Forming ticks, closing ticks
/// and re-runs of the last committed bar read its stream from the position at
/// the start of the bar, also when the price decides how many numbers a tick
/// draws. The literals are the numbers of seed -7, calculated outside of the
/// VM.
#[test]
fn a_run_seed_survives_live_ticks_and_reruns() {
    const DRAWS: [f64; 14] = [
        0.4223342175278125,
        0.4786370309856862,
        0.9070014883393078,
        0.15940421119544657,
        0.5659100917825678,
        0.8078917995693092,
        0.5506260133517186,
        0.006663371782152483,
        0.02814483429198633,
        0.4009632409687033,
        0.6201821640013179,
        0.49000776348299113,
        0.8136105462340494,
        0.19768407846135205,
    ];
    let options = RunOptions {
        random_seed: Some(-7),
        ..RunOptions::default()
    };
    // One unseeded draw a bar: every execution of bar `n` reads draw `n`.
    let fixed = compile("//@version=6\nindicator(\"F\")\nplot(math.random())\n");
    let mut session = IncrementalSession::new(&fixed, &hourly(HISTORY), &options).unwrap();
    for sent in rerun_ticks()
        .into_iter()
        .chain((HISTORY..DRAWS.len()).flat_map(|bar| [ticks_of(bar), ticks_of(bar)].concat()))
    {
        let plots = plots_of(&session.advance(std::slice::from_ref(&sent)));
        let expected: Vec<_> = DRAWS[..=sent.bar_index].iter().copied().map(Some).collect();
        assert_eq!(plots, [expected], "{sent:?}");
    }

    let varying = compile(
        r#"//@version=6
indicator("V")
plot(math.random())
plot(math.random(0, 1, 7))
sum = 0.0
for i = 0 to int(close) % 3
    sum += math.random()
plot(sum)
"#,
    );
    let mut session = IncrementalSession::new(&varying, &hourly(HISTORY), &options).unwrap();
    for bar in HISTORY - 1..TOTAL {
        for close in [201.0, 37.0, close_of(bar)] {
            for provisional in FORMING {
                let result = session.advance(&[tick(bar, provisional, false)]);
                assert!(result.errors.is_empty(), "{:?}", result.errors);
            }
            let mut committed = hourly(bar + 1);
            committed.close[bar] = close;
            assert_eq!(
                plots_of(&session.advance(&[tick(bar, close, true)])),
                plots_of(&run(&varying, &committed, &options)),
                "bar {bar}, close {close}"
            );
        }
    }
}

#[test]
fn a_realtime_segment_uses_the_run_seed() {
    let program = compile("//@version=6\nindicator(\"S\")\nplot(math.random())\n");
    let options = RunOptions {
        random_seed: Some(-7),
        realtime_trace: true,
        ..realtime((1..4).flat_map(ticks_of).collect())
    };
    let outcome = run(&program, &hourly(1), &options);
    // Draws 0 to 3 of seed -7.
    let draws = [
        0.4223342175278125,
        0.4786370309856862,
        0.9070014883393078,
        0.15940421119544657,
    ];
    assert_eq!(plots_of(&outcome), [draws.map(Some).to_vec()]);
    let trace = outcome.realtime_trace.expect("trace");
    assert_eq!(trace.len(), 3 * (FORMING.len() + 1));
    for sample in trace {
        assert_eq!(
            floats(&sample.values),
            [Some(draws[sample.bar_index as usize])],
            "{sample:?}"
        );
    }
}
