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
