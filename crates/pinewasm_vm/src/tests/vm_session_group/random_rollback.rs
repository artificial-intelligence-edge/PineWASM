//! `math.random` on realtime ticks. Each call takes the next draw of the
//! seeded stream, and a tick rollback puts the draw counter back with the
//! rest of the bar's state. So every tick of a bar reads the draw a batch run
//! reads on that bar, and a streamed bar commits what a run over the same
//! bars as history commits. A counter left advanced by the forming ticks
//! would move every later draw.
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
        is_bar_close,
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
/// Today the snapshot is taken after the history pass has spent bar 11's
/// draw, so the re-run reads the next draw. With this exact feed the batch
/// gives 95.98740765730915 at bar 11, and the one-shot and incremental
/// re-runs give 91.80195851461323, the batch draw of bar 12. Every later
/// draw moves by one too. The re-run branch carries ring cells forward
/// (lib.rs, "Re-running the last committed bar") but not the draw counter.
#[test]
#[ignore = "known bug: a realtime re-run of the last history bar reads the next math.random draw"]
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
/// adds bar 11's close a second time. The closes are 100..=111, so the sum
/// over the 12 bars is 1266; today the re-run commits 1377 (1266 + 111).
#[test]
#[ignore = "known bug: a realtime re-run of the last history bar adds its sample to ta.cum twice"]
fn a_rerun_of_the_last_history_bar_does_not_add_to_ta_cum_twice() {
    let source = "//@version=6\nindicator(\"C\")\nplot(ta.cum(close))\n";
    let outcome = run(&compile(source), &hourly(HISTORY), &realtime(rerun_ticks()));
    let sum: f64 = (0..HISTORY).map(close_of).sum();
    assert_eq!(sum, 1266.0);
    assert_eq!(plots_of(&outcome)[0][HISTORY - 1], Some(sum));
}
