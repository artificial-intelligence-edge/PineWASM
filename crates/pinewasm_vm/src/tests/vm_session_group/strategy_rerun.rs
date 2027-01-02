//! A realtime tick that re-runs the last committed bar of a strategy. The
//! broker's orders, fills and position persist across the ticks of one bar,
//! but the committed run of the bar has already filled its orders, placed new
//! ones, counted its fills against the risk rules and sampled its equity. A
//! re-run therefore starts the broker from the bar's start too, so the bar is
//! applied once: a re-run with any ticks commits what appending the bar with
//! the same ticks commits, and a re-run whose ticks are at the bar's own
//! prices (the first at its open) commits the batch outcome.
use super::super::{compile, floats};
use crate::{run, IncrementalSession, MarketData, RealtimeSim, RunOptions, RunOutcome, Tick};

const HOUR: i64 = 3_600_000;
const T0: i64 = 18_518 * 24 * HOUR;
const HISTORY: usize = 12;

fn close_of(bar: usize) -> f64 {
    100.0 + bar as f64
}

/// `bars` hourly bars. A flat bar has open, high and low at its close, so a
/// realtime tick at the close sees the prices the batch path sees.
fn hourly(bars: usize, flat: bool) -> MarketData {
    let close: Vec<f64> = (0..bars).map(close_of).collect();
    let spread = if flat { 0.0 } else { 1.0 };
    MarketData {
        open: close.iter().map(|c| c - spread / 2.0).collect(),
        high: close.iter().map(|c| c + spread).collect(),
        low: close.iter().map(|c| c - spread).collect(),
        close: close.clone(),
        volume: vec![1.0; bars],
        timeframe: "60".to_string(),
        time: (0..bars as i64).map(|bar| T0 + bar * HOUR).collect(),
        ..MarketData::default()
    }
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

/// Three forming ticks and a closing tick on `bar`, all at its close.
fn flat_ticks(bar: usize) -> Vec<Tick> {
    let price = close_of(bar);
    vec![
        tick(bar, price, false),
        tick(bar, price, false),
        tick(bar, price, false),
        tick(bar, price, true),
    ]
}

/// Ticks on `bar` that move away from its history prices: a dip, a spike, and
/// a close below the history close.
fn moving_ticks(bar: usize) -> Vec<Tick> {
    let close = close_of(bar);
    vec![
        tick(bar, close - 4.0, false),
        tick(bar, close + 6.0, false),
        tick(bar, close - 2.0, true),
    ]
}

fn realtime(ticks: Vec<Tick>) -> RunOptions {
    RunOptions {
        realtime: Some(RealtimeSim { ticks }),
        ..RunOptions::default()
    }
}

/// Everything a strategy run commits: plots, the whole strategy section
/// (trades, open position, equity curve, margin lane, report metrics) and
/// the alert stream, which holds the order-fill alerts.
fn assert_same_outcome(actual: &RunOutcome, expected: &RunOutcome, what: &str) {
    assert!(actual.errors.is_empty(), "{what}: {:?}", actual.errors);
    assert!(expected.errors.is_empty(), "{what}: {:?}", expected.errors);
    let plots = |outcome: &RunOutcome| -> Vec<Vec<Option<f64>>> {
        outcome.plots.iter().map(|p| floats(&p.values)).collect()
    };
    assert_eq!(plots(actual), plots(expected), "{what}: plots");
    assert_eq!(actual.strategy, expected.strategy, "{what}: strategy");
    assert_eq!(actual.alerts, expected.alerts, "{what}: alerts");
}

/// A one-shot run, then an incremental session fed one tick per request.
fn rerun_outcomes(source: &str, data: &MarketData, ticks: &[Tick]) -> [RunOutcome; 2] {
    let program = compile(source);
    let one_shot = run(&program, data, &realtime(ticks.to_vec()));
    let mut session =
        IncrementalSession::new(&program, data, &RunOptions::default()).expect("session");
    let mut incremental = session.result();
    for tick in ticks {
        incremental = session.advance(std::slice::from_ref(tick));
    }
    [one_shot, incremental]
}

/// The reported case: an entry on the last history bar. The batch run leaves
/// it pending (`strategy.position_size` is 0 after the bar). Before the fix a
/// re-run of the bar filled the order the committed run had placed, and
/// committed a position of 1.
#[test]
fn a_rerun_of_the_last_history_bar_does_not_fill_the_order_that_bar_placed() {
    let source = "//@version=6\n\
        strategy(\"E\", default_qty_value = 1)\n\
        if bar_index == 11\n    \
            strategy.entry(\"L\", strategy.long)\n\
        plot(strategy.position_size)\n";
    let data = hourly(HISTORY, true);
    let expected = run(&compile(source), &data, &RunOptions::default());
    let strategy = expected.strategy.as_ref().expect("strategy");
    assert_eq!(strategy.position.size, 0.0);
    for (outcome, what) in rerun_outcomes(source, &data, &flat_ticks(HISTORY - 1))
        .iter()
        .zip(["one-shot", "incremental"])
    {
        assert_same_outcome(outcome, &expected, what);
        assert_eq!(outcome.strategy.as_ref().unwrap().position.size, 0.0);
    }
}

/// A strategy that trades through the history: an entry that fills, a close,
/// a short reversal with a fill alert, an order placed on bar 10 that fills on
/// the last bar, commission, slippage, margin and a risk counter. `{props}`
/// adds `strategy()` properties.
fn trading_source(props: &str) -> String {
    format!(
        "//@version=6\n\
        strategy(\"T\", initial_capital = 10000, default_qty_value = 1, \
            commission_type = strategy.commission.cash_per_order, commission_value = 1.5, \
            slippage = 2, margin_long = 50, margin_short = 50{props})\n\
        strategy.risk.max_intraday_filled_orders(40)\n\
        if bar_index == 2\n    \
            strategy.entry(\"L\", strategy.long, alert_message = \"long\")\n\
        if bar_index == 5\n    \
            strategy.close(\"L\")\n\
        if bar_index == 7\n    \
            strategy.entry(\"S\", strategy.short, alert_message = \"short\")\n\
        if bar_index == 10\n    \
            strategy.entry(\"L\", strategy.long, qty = 2, alert_message = \"flip\")\n\
        if bar_index == 11\n    \
            strategy.exit(\"X\", \"L\", profit = 50, loss = 50)\n    \
            strategy.order(\"O\", strategy.short, 1, limit = close + 1)\n\
        plot(strategy.position_size)\n\
        plot(strategy.position_avg_price)\n\
        plot(strategy.equity)\n\
        plot(strategy.netprofit)\n\
        plot(strategy.openprofit)\n\
        plot(strategy.closedtrades)\n\
        plot(strategy.opentrades)\n\
        plot(strategy.max_drawdown)\n"
    )
}

/// The `strategy()` properties that change how the broker and the script
/// run on a bar.
const PROPS: [&str; 6] = [
    "",
    ", process_orders_on_close = true",
    ", calc_on_order_fills = true",
    ", calc_on_every_tick = true",
    ", calc_on_every_tick = true, calc_on_order_fills = true, process_orders_on_close = true",
    ", calc_on_every_history_tick = true",
];

/// A re-run of the last history bar at its own prices commits the batch
/// outcome. `calc_on_every_tick` is left out: it runs the script on every
/// forming tick, where the batch runs it once per bar, so its orders fill
/// earlier than the batch's by design.
#[test]
fn a_rerun_of_the_last_history_bar_commits_the_batch_strategy_outcome() {
    let data = hourly(HISTORY, true);
    for props in &PROPS[..3] {
        let source = trading_source(props);
        let expected = run(&compile(&source), &data, &RunOptions::default());
        // The history trades, so the comparison is not between empty books.
        let strategy = expected.strategy.as_ref().expect("strategy");
        assert!(strategy.trades.len() >= 2, "{props}: {:?}", strategy.trades);
        assert!(!expected.alerts.is_empty(), "{props}");
        let [one_shot, incremental] = rerun_outcomes(&source, &data, &flat_ticks(HISTORY - 1));
        assert_same_outcome(&one_shot, &expected, &format!("one-shot{props}"));
        assert_same_outcome(&incremental, &expected, &format!("incremental{props}"));
    }
}

/// A re-run whose ticks move away from the history prices replaces the
/// committed run of the bar. Appending the same bar with the same ticks to
/// one bar less of history is the reference: both start the bar from the same
/// state, so every property, a closing tick at a new close, and bars appended
/// after the re-run commit the same outcome.
#[test]
fn a_rerun_of_the_last_history_bar_matches_appending_it_with_the_same_ticks() {
    let last = HISTORY - 1;
    let later: Vec<Tick> = moving_ticks(HISTORY)
        .into_iter()
        .chain(moving_ticks(HISTORY + 1))
        .collect();
    for props in PROPS {
        let source = trading_source(props);
        for with_later in [false, true] {
            let mut ticks = moving_ticks(last);
            if with_later {
                ticks.extend(later.iter().cloned());
            }
            let what = format!("{props}, later bars {with_later}");
            let [expected, expected_incremental] =
                rerun_outcomes(&source, &hourly(last, false), &ticks);
            assert_same_outcome(&expected_incremental, &expected, &format!("append {what}"));
            let [one_shot, incremental] = rerun_outcomes(&source, &hourly(HISTORY, false), &ticks);
            assert_same_outcome(&one_shot, &expected, &format!("one-shot {what}"));
            assert_same_outcome(&incremental, &expected, &format!("incremental {what}"));
        }
    }
}

/// A committed realtime bar is the last committed bar too. A re-run of it
/// starts the broker from that bar's start, within one request and across
/// requests, and commits what appending it with the re-run's ticks commits.
#[test]
fn a_rerun_of_a_committed_realtime_bar_matches_appending_it_with_the_same_ticks() {
    let last = HISTORY - 1;
    let data = hourly(last, false);
    for props in PROPS {
        let source = trading_source(props);
        let program = compile(&source);
        let expected = run(&program, &data, &realtime(moving_ticks(last)));
        let ticks: Vec<Tick> = flat_ticks(last)
            .into_iter()
            .chain(moving_ticks(last))
            .collect();
        let one_shot = run(&program, &data, &realtime(ticks));
        assert_same_outcome(&one_shot, &expected, &format!("one-shot{props}"));
        let mut session =
            IncrementalSession::new(&program, &data, &RunOptions::default()).expect("session");
        let first_run = session.advance(&flat_ticks(last));
        assert!(
            first_run.errors.is_empty(),
            "{props}: {:?}",
            first_run.errors
        );
        let incremental = session.advance(&moving_ticks(last));
        assert_same_outcome(&incremental, &expected, &format!("incremental{props}"));
    }
}

/// A history of one bar: the re-run is of bar 0, whose start is the broker's
/// initial state. The entry it places stays pending, as in the batch run.
#[test]
fn a_rerun_of_a_one_bar_history_commits_the_batch_strategy_outcome() {
    let source = "//@version=6\n\
        strategy(\"Z\", default_qty_value = 1)\n\
        strategy.risk.max_intraday_filled_orders(5)\n\
        if bar_index == 0\n    \
            strategy.entry(\"L\", strategy.long)\n\
        plot(strategy.position_size)\n";
    let data = hourly(1, true);
    let expected = run(&compile(source), &data, &RunOptions::default());
    assert_eq!(expected.strategy.as_ref().unwrap().position.size, 0.0);
    for (outcome, what) in rerun_outcomes(source, &data, &flat_ticks(0))
        .iter()
        .zip(["one-shot", "incremental"])
    {
        assert_same_outcome(outcome, &expected, what);
    }
}

/// A session with no re-run is unchanged: bars appended at their batch
/// prices commit the batch outcome of the whole feed.
#[test]
fn appended_bars_without_a_rerun_commit_the_batch_strategy_outcome() {
    let total = HISTORY + 2;
    for props in &PROPS[..3] {
        let source = trading_source(props);
        let expected = run(
            &compile(&source),
            &hourly(total, true),
            &RunOptions::default(),
        );
        let ticks: Vec<Tick> = (HISTORY..total).flat_map(flat_ticks).collect();
        let [one_shot, incremental] = rerun_outcomes(&source, &hourly(HISTORY, true), &ticks);
        assert_same_outcome(&one_shot, &expected, &format!("one-shot{props}"));
        assert_same_outcome(&incremental, &expected, &format!("incremental{props}"));
    }
}

const DAY: i64 = 24 * HOUR;

/// `bars` daily bars whose open is below the close, so every bar starts a new
/// risk session and a tick at another price opens the bar elsewhere.
fn daily(bars: usize) -> MarketData {
    MarketData {
        timeframe: "D".to_string(),
        time: (0..bars as i64).map(|bar| T0 + bar * DAY).collect(),
        ..hourly(bars, false)
    }
}

fn daily_tick(bar_index: usize, price: f64, is_bar_close: bool) -> Tick {
    Tick {
        time: T0 + bar_index as i64 * DAY,
        ..tick(bar_index, price, is_bar_close)
    }
}

/// The re-run bar opens a new risk session. The broker start of the bar is
/// taken before that session begins, so the re-run begins it again at its own
/// open and measures the intraday loss from there, as appending the bar does.
/// A start taken after the history pass began the session would keep the
/// history open (110.5) as the session's peak, and the drop to 107 would trip
/// `max_intraday_loss` and close the position.
#[test]
fn a_rerun_that_opens_a_new_risk_session_starts_it_at_the_rerun_open() {
    let source = "//@version=6\n\
        strategy(\"R\", initial_capital = 10000, default_qty_value = 1)\n\
        strategy.risk.max_intraday_loss(2, strategy.cash)\n\
        if bar_index == 2\n    \
            strategy.entry(\"L\", strategy.long)\n\
        plot(strategy.position_size)\n\
        plot(strategy.equity)\n";
    let last = HISTORY - 1;
    let ticks = vec![
        daily_tick(last, 107.0, false),
        daily_tick(last, 108.0, true),
    ];
    let [expected, expected_incremental] = rerun_outcomes(source, &daily(last), &ticks);
    assert_same_outcome(&expected_incremental, &expected, "append");
    assert_eq!(expected.strategy.as_ref().unwrap().position.size, 1.0);
    let [one_shot, incremental] = rerun_outcomes(source, &daily(HISTORY), &ticks);
    assert_same_outcome(&one_shot, &expected, "one-shot");
    assert_same_outcome(&incremental, &expected, "incremental");
}

/// A strategy that builds a closed-trade ledger on bars 0 to 9 and is flat
/// with nothing pending from bar 11 on, so a run of bar 11 or later places,
/// fills and reserves nothing.
const LEDGER_SOURCE: &str = "//@version=6\n\
    strategy(\"M\", initial_capital = 10000, default_qty_value = 1)\n\
    if bar_index < 10\n    \
        if bar_index % 2 == 0\n        \
            strategy.entry(\"L\", strategy.long)\n    \
        else\n        \
            strategy.close(\"L\")\n\
    plot(strategy.position_size)\n";

/// The retained starts of the last committed bar (its script snapshot and the
/// broker checkpoint) are realtime rollback snapshots, outside the
/// `max_vm_bytes_per_run` counter like the open-bar snapshot of every
/// realtime bar (docs/runtime.md, "`StateSnapshot` and cost"). Each figure
/// here comes from a path that takes no checkpoint:
/// - after the history, the session has reserved what the same history run
///   without a realtime segment (no kept start) reserves;
/// - a re-run reserves nothing more, and an append reserves its feed and
///   output growth only;
/// - a session whose limit is that history figure plus the request's
///   transient bytes runs the re-run and commits the batch outcome, and one
///   byte less is refused.
#[test]
fn the_kept_rerun_start_is_outside_the_vm_byte_counter() {
    let program = compile(LEDGER_SOURCE);
    let data = hourly(HISTORY, true);
    let last = HISTORY - 1;
    let expected = run(&program, &data, &RunOptions::default());
    assert!(expected.strategy.as_ref().unwrap().trades.len() >= 5);

    let mut reference = crate::Vm::new(&program, &data, &RunOptions::default()).unwrap();
    assert!(reference.run_history().1.is_empty());
    assert!(reference.committed_bar_start.is_none());
    let history_bytes = reference.bytes_reserved;

    let mut session =
        IncrementalSession::new(&program, &data, &RunOptions::default()).expect("session");
    let kept = session.vm.committed_bar_start.as_ref().expect("kept start");
    assert_eq!(kept.bar, last);
    assert!(kept.broker.is_some(), "the start holds a broker checkpoint");
    assert_eq!(session.vm.bytes_reserved, history_bytes, "history");

    assert!(session.advance(&flat_ticks(last)).errors.is_empty());
    assert_eq!(session.vm.bytes_reserved, history_bytes, "re-run");
    let append = session
        .vm
        .realtime_append_reservation_bytes(false)
        .expect("bounded append arithmetic");
    assert!(session.advance(&flat_ticks(HISTORY)).errors.is_empty());
    assert_eq!(session.vm.bytes_reserved, history_bytes + append, "append");
    assert!(session.advance(&flat_ticks(HISTORY)).errors.is_empty());
    assert_eq!(
        session.vm.bytes_reserved,
        history_bytes + append,
        "re-run of a realtime bar"
    );

    let ticks = flat_ticks(last);
    let transient = session
        .vm
        .incremental_advance_transient_bytes(ticks.len(), false)
        .expect("bounded transient arithmetic");
    let limit = history_bytes + transient;
    for (limit, admitted) in [(limit, true), (limit - 1, false)] {
        let options = RunOptions {
            max_vm_bytes_per_run: limit,
            ..RunOptions::default()
        };
        let mut session = IncrementalSession::new(&program, &data, &options).expect("history fits");
        let outcome = session.advance(&ticks);
        if admitted {
            assert_same_outcome(&outcome, &expected, "at the limit");
        } else {
            assert_eq!(outcome.errors.len(), 1, "{:?}", outcome.errors);
            assert_eq!(
                outcome.errors[0].kind,
                crate::RuntimeErrorKind::VmMemoryLimitExceeded
            );
        }
    }
}

/// A committed realtime bar that opened a new risk session. Its broker start
/// is taken when the bar opens, before that session begins, so a re-run
/// begins the session again at its own open, as appending the bar with only
/// the re-run's ticks does. A start taken after the session began would keep
/// the first run's open (110.5) as the session's peak, and the drop to 107
/// would trip `max_intraday_loss` and close the position.
#[test]
fn a_rerun_of_a_committed_realtime_bar_starts_its_risk_session_at_the_rerun_open() {
    let source = "//@version=6\n\
        strategy(\"R\", initial_capital = 10000, default_qty_value = 1)\n\
        strategy.risk.max_intraday_loss(2, strategy.cash)\n\
        if bar_index == 2\n    \
            strategy.entry(\"L\", strategy.long)\n\
        plot(strategy.position_size)\n\
        plot(strategy.equity)\n";
    let last = HISTORY - 1;
    let data = daily(last);
    let first = vec![
        daily_tick(last, 110.5, false),
        daily_tick(last, 111.0, true),
    ];
    let rerun = vec![
        daily_tick(last, 107.0, false),
        daily_tick(last, 108.0, true),
    ];
    let program = compile(source);
    let expected = run(&program, &data, &realtime(rerun.clone()));
    assert_eq!(expected.strategy.as_ref().unwrap().position.size, 1.0);
    let ticks: Vec<Tick> = first.iter().chain(&rerun).cloned().collect();
    let one_shot = run(&program, &data, &realtime(ticks));
    assert_same_outcome(&one_shot, &expected, "one-shot");
    let mut session =
        IncrementalSession::new(&program, &data, &RunOptions::default()).expect("session");
    // The first run of the bar commits it at its own open, so its
    // `max_intraday_loss` session starts at 110.5 and nothing trips.
    let first_run = session.advance(&first);
    assert_same_outcome(
        &first_run,
        &run(&program, &data, &realtime(first.clone())),
        "first run",
    );
    assert_eq!(first_run.strategy.as_ref().unwrap().position.size, 1.0);
    let incremental = session.advance(&rerun);
    assert_same_outcome(&incremental, &expected, "incremental");
}

/// The history run of the last bar trips `max_drawdown`: the bar drops below
/// the previous close, the broker halts trading and closes the position. A
/// re-run that stays above the previous close trips nothing, so the halt goes
/// with the run it replaced: the position stays open, and an entry on a later
/// bar fills, as appending the bar with the same ticks gives.
#[test]
fn a_rerun_that_does_not_trip_the_history_halt_keeps_trading() {
    let source = "//@version=6\n\
        strategy(\"H\", initial_capital = 10000, default_qty_value = 50)\n\
        strategy.risk.max_drawdown(150, strategy.cash)\n\
        if bar_index == 2\n    \
            strategy.entry(\"L\", strategy.long)\n\
        if bar_index == 12\n    \
            strategy.close(\"L\")\n\
        if bar_index == 13\n    \
            strategy.entry(\"M\", strategy.long)\n\
        plot(strategy.position_size)\n\
        plot(strategy.equity)\n";
    let last = HISTORY - 1;
    let mut history = hourly(HISTORY, false);
    history.open[last] = 110.0;
    history.high[last] = 110.5;
    history.low[last] = 105.5;
    history.close[last] = 106.0;
    let batch = run(&compile(source), &history, &RunOptions::default());
    let batch = batch.strategy.as_ref().expect("strategy");
    assert_eq!(
        batch.position.size, 0.0,
        "the history halts: {:?}",
        batch.trades
    );
    let ticks = vec![
        tick(last, 111.0, false),
        tick(last, 112.0, true),
        tick(HISTORY, 113.0, true),
        tick(HISTORY + 1, 114.0, true),
        tick(HISTORY + 2, 115.0, true),
    ];
    let [expected, expected_incremental] = rerun_outcomes(source, &hourly(last, false), &ticks);
    assert_same_outcome(&expected_incremental, &expected, "append");
    assert_eq!(expected.strategy.as_ref().unwrap().position.size, 50.0);
    let [one_shot, incremental] = rerun_outcomes(source, &history, &ticks);
    assert_same_outcome(&one_shot, &expected, "one-shot");
    assert_same_outcome(&incremental, &expected, "incremental");
}

/// The last history bar re-run three times: a closing run at other prices,
/// then a forming tick and two closing ticks back at the bar's own prices.
/// Each re-run starts from the bar's start that the history pass kept, not
/// from the run it replaces, so the bar ends with the batch outcome.
#[test]
fn repeated_reruns_of_the_last_history_bar_commit_the_batch_strategy_outcome() {
    let last = HISTORY - 1;
    let data = hourly(HISTORY, true);
    let price = close_of(last);
    let ticks = vec![
        tick(last, price - 3.0, true),
        tick(last, price, false),
        tick(last, price, true),
        tick(last, price, true),
    ];
    for props in &PROPS[..3] {
        let source = trading_source(props);
        let expected = run(&compile(&source), &data, &RunOptions::default());
        let [one_shot, incremental] = rerun_outcomes(&source, &data, &ticks);
        assert_same_outcome(&one_shot, &expected, &format!("one-shot{props}"));
        assert_same_outcome(&incremental, &expected, &format!("incremental{props}"));
    }
}

/// `strategy.risk.max_cons_loss_days(2)` on daily bars, long from bar 3.
/// Bar 10 is a losing day, and so is the history run of bar 11 (it opens at
/// 113 and closes at 108), so appending bar 12 after that history halts the
/// strategy and closes the position at bar 12's open.
fn loss_days(bars: usize) -> MarketData {
    let mut data = daily(bars);
    for (bar, open, close) in [(10, 112.0, 110.0), (11, 113.0, 108.0)] {
        if bar < bars {
            data.open[bar] = open;
            data.high[bar] = open + 0.5;
            data.low[bar] = close - 0.5;
            data.close[bar] = close;
        }
    }
    data
}

const CONS_LOSS_SOURCE: &str = "//@version=6\n\
    strategy(\"C\", initial_capital = 10000, default_qty_value = 1)\n\
    strategy.risk.max_cons_loss_days(2)\n\
    if bar_index == 2\n    \
        strategy.entry(\"L\", strategy.long)\n\
    plot(strategy.position_size)\n\
    plot(strategy.equity)\n";

/// A re-run of bar 11 that gains (opens at 109, closes at 111) replaces the
/// losing history run of the day. Its restored broker start has bar 11's
/// risk session not yet begun and one losing day (bar 10) not yet counted,
/// so its open begins the session again and counts bar 10 once. Bar 12 then
/// closes bar 11 as a winning day, and the position stays open, as appending
/// bar 11 with the re-run's ticks gives. Counting bar 10 a second time would
/// halt at the re-run's open; keeping the history run's session of bar 11
/// (no restore) would measure the day from its open at 113 and halt at bar
/// 12.
#[test]
fn a_rerun_that_begins_a_new_risk_session_counts_the_previous_losing_day_once() {
    let ticks = vec![
        daily_tick(11, 109.0, false),
        daily_tick(11, 111.0, true),
        daily_tick(12, 112.0, true),
    ];
    // The history alone halts at bar 12.
    let [halted, halted_incremental] = rerun_outcomes(
        CONS_LOSS_SOURCE,
        &loss_days(HISTORY),
        &[daily_tick(12, 112.0, true)],
    );
    assert_same_outcome(&halted_incremental, &halted, "history then append");
    assert_eq!(halted.strategy.as_ref().unwrap().position.size, 0.0);

    let [expected, expected_incremental] =
        rerun_outcomes(CONS_LOSS_SOURCE, &loss_days(HISTORY - 1), &ticks);
    assert_same_outcome(&expected_incremental, &expected, "append");
    assert_eq!(expected.strategy.as_ref().unwrap().position.size, 1.0);
    let [one_shot, incremental] = rerun_outcomes(CONS_LOSS_SOURCE, &loss_days(HISTORY), &ticks);
    assert_same_outcome(&one_shot, &expected, "one-shot");
    assert_same_outcome(&incremental, &expected, "incremental");
}

/// A re-run that ends on a forming tick leaves the last history bar open
/// between requests. The next request closes it, the one after appends a
/// bar, and the last re-runs that appended bar. After every request the
/// session reports what a session that appended the first bar with the same
/// ticks reports, and at the end what one run that appends both bars with
/// only the ticks that stand (the second bar's re-run, not its first run)
/// commits.
#[test]
fn a_rerun_left_forming_between_requests_then_appended_and_rerun_matches_appending() {
    let last = HISTORY - 1;
    let requests = [
        vec![tick(last, close_of(last) - 3.0, false)],
        vec![tick(last, close_of(last) + 2.0, true)],
        vec![
            tick(HISTORY, close_of(HISTORY) - 1.0, false),
            tick(HISTORY, close_of(HISTORY) + 1.0, true),
        ],
        vec![
            tick(HISTORY, close_of(HISTORY) + 4.0, false),
            tick(HISTORY, close_of(HISTORY) - 2.0, true),
        ],
    ];
    for props in PROPS {
        let program = compile(&trading_source(props));
        let session = |bars: usize| {
            IncrementalSession::new(&program, &hourly(bars, false), &RunOptions::default())
                .expect("session")
        };
        let (mut rerun, mut append) = (session(HISTORY), session(last));
        for (request, ticks) in requests.iter().enumerate() {
            let what = format!("request {request}{props}");
            let expected = append.advance(ticks);
            assert!(expected.errors.is_empty(), "{what}: {:?}", expected.errors);
            assert_same_outcome(&rerun.advance(ticks), &expected, &what);
        }
        let standing: Vec<Tick> = requests[..2]
            .iter()
            .chain(&requests[3..])
            .flatten()
            .cloned()
            .collect();
        let expected = run(&program, &hourly(last, false), &realtime(standing));
        assert_same_outcome(&rerun.result(), &expected, &format!("result{props}"));
    }
}

/// What a re-run that ends on a forming tick reports. The bar is open again,
/// as an appended bar is before its closing tick: `open_profit` marks the
/// position at that tick's close, the equity and margin lanes hold no entry
/// for the bar (the replaced run's entries are gone), and its plot cells are
/// `na`. One run and a session report the same, and so does a session that
/// appended the bar with the same tick.
#[test]
fn a_rerun_that_ends_on_a_forming_tick_marks_open_profit_at_that_tick() {
    let source = "//@version=6\n\
        strategy(\"F\", initial_capital = 10000, default_qty_value = 1)\n\
        if bar_index == 2\n    \
            strategy.entry(\"L\", strategy.long)\n\
        plot(strategy.openprofit)\n";
    let last = HISTORY - 1;
    let program = compile(source);
    let price = close_of(last) - 3.0;
    let forming = vec![tick(last, price, false)];
    let one_shot = run(
        &program,
        &hourly(HISTORY, false),
        &realtime(forming.clone()),
    );
    let session = |bars: usize| {
        let mut session =
            IncrementalSession::new(&program, &hourly(bars, false), &RunOptions::default())
                .expect("session");
        session.advance(&forming)
    };
    let expected = session(last);
    assert_same_outcome(&one_shot, &expected, "one-shot");
    assert_same_outcome(&session(HISTORY), &expected, "incremental");

    let strategy = one_shot.strategy.as_ref().unwrap();
    assert_eq!(strategy.position.size, 1.0);
    assert_eq!(
        strategy.open_profit,
        price - strategy.position.avg_price,
        "marked at the forming tick"
    );
    assert_eq!(strategy.equity.len(), last);
    assert_eq!(strategy.margin_used.len(), last);
    assert_eq!(floats(&one_shot.plots[0].values).len(), HISTORY);
    assert_eq!(floats(&one_shot.plots[0].values)[last], None);
    // The batch run marks the bar at its own close instead.
    let batch = run(&program, &hourly(HISTORY, false), &RunOptions::default());
    let batch = batch.strategy.as_ref().unwrap();
    assert_eq!(batch.equity.len(), HISTORY);
    assert_ne!(batch.open_profit, strategy.open_profit);
}

/// A re-run charges the strings of its order calls again: restoring the bar's
/// start does not give back what the replaced run charged. It reserves no
/// order memory, because the restored broker released that run's state and the
/// order takes the same room. Appending the bar with the same ticks, and no
/// earlier run of it, reserves that room.
#[test]
fn a_rerun_charges_strings_again_and_order_memory_only_above_its_peak() {
    let source = "//@version=6\n\
        strategy(\"S\", initial_capital = 10000, default_qty_value = 1)\n\
        if bar_index == 11\n    \
            strategy.entry(\"L\", strategy.long, alert_message = \"enter long at the next open\")\n\
        plot(strategy.position_size)\n";
    let program = compile(source);
    let last = HISTORY - 1;
    let ticks = flat_ticks(last);
    let counters = |session: &IncrementalSession| {
        (session.vm.bytes_reserved, session.vm.string_bytes_allocated)
    };

    let mut append =
        IncrementalSession::new(&program, &hourly(last, true), &RunOptions::default()).unwrap();
    let growth = append
        .vm
        .realtime_append_reservation_bytes(false)
        .expect("bounded append arithmetic");
    let (bytes, strings) = counters(&append);
    assert!(append.advance(&ticks).errors.is_empty());
    let appended = (
        counters(&append).0 - bytes - growth,
        counters(&append).1 - strings,
    );
    assert!(appended.0 > 0 && appended.1 > 0, "{appended:?}");

    let mut session =
        IncrementalSession::new(&program, &hourly(HISTORY, true), &RunOptions::default()).unwrap();
    for rerun in 0..2 {
        let (bytes, strings) = counters(&session);
        assert!(session.advance(&ticks).errors.is_empty());
        let (after_bytes, after_strings) = counters(&session);
        assert_eq!(
            (after_bytes - bytes, after_strings - strings),
            (0, appended.1),
            "re-run {rerun}"
        );
    }
}

/// `strategy(calc_bars_count = N)` skips the script on every history bar
/// before the last `N`, but never on the last bar, so a re-run of it still
/// starts from the start the history recorded and commits the batch outcome.
/// With one bar, the re-run bar is the first to record a strategy snapshot.
#[test]
fn a_rerun_with_calc_bars_count_commits_the_batch_strategy_outcome() {
    for (bars, position) in [(3, 1.0), (1, 0.0)] {
        let source = format!(
            "//@version=6\n\
            strategy(\"W\", default_qty_value = 1, calc_bars_count = {bars})\n\
            if bar_index == 1\n    \
                strategy.entry(\"L\", strategy.long)\n\
            if bar_index == 2\n    \
                strategy.entry(\"S\", strategy.short)\n\
            plot(strategy.position_size)\n\
            plot(strategy.position_size[1])\n"
        );
        let data = hourly(HISTORY, true);
        let expected = run(&compile(&source), &data, &RunOptions::default());
        assert_eq!(expected.strategy.as_ref().unwrap().position.size, position);
        let [one_shot, incremental] = rerun_outcomes(&source, &data, &flat_ticks(HISTORY - 1));
        assert_same_outcome(&one_shot, &expected, &format!("one-shot, {bars} bars"));
        assert_same_outcome(
            &incremental,
            &expected,
            &format!("incremental, {bars} bars"),
        );
    }
}

/// An immediate close fills on the bar that calls it, in the middle of the
/// script. The history run closes at 111 for a profit of 8; a re-run at 109
/// closes the same position there instead, for 6, and leaves one trade.
#[test]
fn a_rerun_replaces_the_immediate_close_of_the_bar() {
    let last = HISTORY - 1;
    for props in ["", ", calc_on_order_fills = true"] {
        let source = format!(
            "//@version=6\n\
            strategy(\"I\", initial_capital = 10000, default_qty_value = 1{props})\n\
            if bar_index == 2\n    \
                strategy.entry(\"L\", strategy.long)\n\
            if bar_index == 11\n    \
                strategy.close(\"L\", immediately = true)\n\
            plot(strategy.position_size)\n"
        );
        let data = hourly(HISTORY, true);
        let closed_at = |outcome: &RunOutcome, what: &str| -> Vec<(f64, f64, f64)> {
            assert!(outcome.errors.is_empty(), "{what}: {:?}", outcome.errors);
            let strategy = outcome.strategy.as_ref().expect("strategy");
            assert_eq!(strategy.position.size, 0.0, "{what}");
            strategy
                .trades
                .iter()
                .map(|trade| (trade.entry_price, trade.exit_price, trade.pnl))
                .collect()
        };
        let batch = run(&compile(&source), &data, &RunOptions::default());
        assert_eq!(closed_at(&batch, "batch"), [(103.0, 111.0, 8.0)], "{props}");
        for outcome in rerun_outcomes(&source, &data, &[tick(last, 109.0, true)]) {
            assert_eq!(
                closed_at(&outcome, "re-run"),
                [(103.0, 109.0, 6.0)],
                "{props}"
            );
        }
    }
}

/// The history run of the last bar drops to 40 and the margin call closes the
/// whole position. A re-run at 100 replaces it: no margin call, and the
/// position and the equity are what they were before the bar.
#[test]
fn a_rerun_that_stays_above_the_margin_undoes_the_margin_call() {
    let source = "//@version=6\n\
        strategy(\"G\", initial_capital = 1000, default_qty_value = 15, margin_long = 50)\n\
        if bar_index == 0\n    \
            strategy.entry(\"L\", strategy.long)\n\
        plot(strategy.position_size)\n";
    let mut data = MarketData {
        close: vec![100.0; 4],
        ..hourly(4, true)
    };
    data.open = data.close.clone();
    data.high = data.close.clone();
    data.low = data.close.clone();
    data.low[3] = 40.0;
    data.close[3] = 60.0;
    let batch = run(&compile(source), &data, &RunOptions::default());
    let batch = batch.strategy.as_ref().expect("strategy");
    assert_eq!((batch.margin_calls, batch.position.size), (1, 0.0));
    for outcome in rerun_outcomes(source, &data, &[tick(3, 100.0, true)]) {
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        let strategy = outcome.strategy.as_ref().expect("strategy");
        assert_eq!((strategy.margin_calls, strategy.position.size), (0, 15.0));
        assert!(strategy.trades.is_empty(), "{:?}", strategy.trades);
        assert_eq!(strategy.equity, [1000.0; 4]);
    }
}

/// The last history bar has its own currency rate. The rate is synced before
/// the broker's start is taken and again before the re-run uses it, so the
/// re-run marks the position at the bar's rate, as the batch run does: a gain
/// of 8 dollars at 2.0 is 16 euros.
#[test]
fn a_rerun_marks_the_position_at_the_currency_rate_of_the_bar() {
    let source = "//@version=6\n\
        strategy(\"Q\", initial_capital = 10000, default_qty_value = 1, currency = \"EUR\")\n\
        if bar_index == 2\n    \
            strategy.entry(\"L\", strategy.long)\n\
        plot(strategy.openprofit)\n";
    let mut data = hourly(HISTORY, true);
    data.syminfo.currency = "USD".into();
    let mut rates = vec![1.0; HISTORY];
    rates[HISTORY - 1] = 2.0;
    data.request_data
        .insert("currency_rate/USD/EUR".into(), rates);
    let expected = run(&compile(source), &data, &RunOptions::default());
    let strategy = expected.strategy.as_ref().expect("strategy");
    assert_eq!(strategy.open_profit, 16.0);
    assert_eq!(strategy.equity.last(), Some(&10_016.0));
    let [one_shot, incremental] = rerun_outcomes(source, &data, &flat_ticks(HISTORY - 1));
    assert_same_outcome(&one_shot, &expected, "one-shot");
    assert_same_outcome(&incremental, &expected, "incremental");
}

/// `varip` values are outside the rollback, so they count the run a re-run
/// replaces. Here the entry needs the twelfth execution: the history run of
/// bar 11 places it, and the re-run, which is the thirteenth, does not. The
/// order of the replaced run must not survive to fill on the next bar.
#[test]
fn a_rerun_keeps_the_varip_values_of_the_run_it_replaces() {
    let source = "//@version=6\n\
        strategy(\"V\", default_qty_value = 1)\n\
        varip int n = 0\n\
        n += 1\n\
        if bar_index == 11 and n == 12\n    \
            strategy.entry(\"L\", strategy.long)\n\
        plot(strategy.position_size)\n";
    let data = hourly(HISTORY, true);
    let next = tick(HISTORY, close_of(HISTORY), true);
    let position = |outcome: &RunOutcome| {
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        outcome.strategy.as_ref().expect("strategy").position.size
    };
    for outcome in rerun_outcomes(source, &data, std::slice::from_ref(&next)) {
        assert_eq!(position(&outcome), 1.0, "no re-run");
    }
    let last = HISTORY - 1;
    for outcome in rerun_outcomes(source, &data, &[tick(last, close_of(last), true), next]) {
        assert_eq!(position(&outcome), 0.0, "re-run");
    }
}

/// A re-run that stops with an error reports the broker as the re-run left
/// it: the entry of bar 10 is filled once, and the order of the replaced run
/// is gone. Without the restore that order would fill first and turn the
/// position short. The session stays failed.
#[test]
fn a_rerun_that_fails_reports_the_bar_applied_once() {
    let source = "//@version=6\n\
        strategy(\"X\", default_qty_value = 1)\n\
        if bar_index == 10\n    \
            strategy.entry(\"L\", strategy.long)\n\
        if bar_index == 11\n    \
            strategy.entry(\"S\", strategy.short)\n\
        if barstate.isrealtime\n    \
            runtime.error(\"stop\")\n\
        plot(strategy.position_size)\n";
    let last = HISTORY - 1;
    let data = hourly(HISTORY, true);
    let rerun = tick(last, close_of(last), true);
    for outcome in rerun_outcomes(source, &data, std::slice::from_ref(&rerun)) {
        assert_eq!(outcome.errors.len(), 1, "{:?}", outcome.errors);
        let strategy = outcome.strategy.as_ref().expect("strategy");
        assert_eq!(strategy.position.size, 1.0);
        assert_eq!(strategy.position.avg_price, close_of(last));
        assert!(strategy.trades.is_empty(), "{:?}", strategy.trades);
    }
    let mut session =
        IncrementalSession::new(&compile(source), &data, &RunOptions::default()).expect("session");
    let failed = session.advance(std::slice::from_ref(&rerun));
    let again = session.advance(&[rerun]);
    assert_eq!(again.errors, failed.errors);
    assert_eq!(again.strategy, failed.strategy);
}

/// The order-fill alerts of the replaced run go with it. The entry of bar 10
/// fills at the open of bar 11 and the script closes it there with the bar's
/// close in the message, so a re-run at 109 replaces `c111` with `c109` and
/// repeats neither alert.
#[test]
fn a_rerun_replaces_the_fill_alerts_of_the_bar() {
    let source = "//@version=6\n\
        strategy(\"A\", default_qty_value = 1)\n\
        if bar_index == 10\n    \
            strategy.entry(\"L\", strategy.long, alert_message = \"in\")\n\
        if bar_index == 11\n    \
            strategy.close(\"L\", immediately = true, alert_message = \"c\" + str.tostring(close))\n\
        plot(strategy.position_size)\n";
    let data = hourly(HISTORY, true);
    let alerts = |outcome: &RunOutcome| -> Vec<(u32, String)> {
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        outcome
            .alerts
            .iter()
            .map(|alert| (alert.bar, alert.message.clone()))
            .collect()
    };
    let on_the_last_bar = |messages: [&str; 2]| messages.map(|text| (11, text.to_string()));
    let batch = run(&compile(source), &data, &RunOptions::default());
    assert_eq!(alerts(&batch), on_the_last_bar(["in", "c111"]));
    for outcome in rerun_outcomes(source, &data, &[tick(HISTORY - 1, 109.0, true)]) {
        assert_eq!(alerts(&outcome), on_the_last_bar(["in", "c109"]));
    }
}

/// A history long enough that the last bar evicts closed-trade rows from the
/// 9,000-fill retention window, with a fill alert on every fill:
/// - every bar reverses, so the ledger is evicted from its front and the
///   alert stream grows with every bar;
/// - the reversals stop before the last bar, which has only a take-profit
///   exit at half a point above its close. The history bar's high reaches
///   it, so the committed run fills it and evicts the oldest row. A re-run
///   at the bar's close does not fill it, so that row stays.
///
/// The broker start therefore has to put back the rows the committed run
/// evicted and drop the alerts it added. A re-run commits what appending the
/// bar with the same ticks commits.
#[test]
#[cfg_attr(
    miri,
    ignore = "9,010-bar history exceeds the bounded Miri budget; covered natively"
)]
fn a_rerun_that_evicts_closed_trades_and_adds_fill_alerts_matches_appending() {
    let history = 9_010;
    let last = history - 1;
    let reverse = |until: usize, then: &str| {
        format!(
            "//@version=6\n\
            strategy(\"R\", default_qty_value = 1)\n\
            if bar_index < {until}\n    \
                if bar_index % 2 == 1\n        \
                    strategy.entry(\"L\", strategy.long, alert_message = \"long\")\n    \
                else\n        \
                    strategy.entry(\"S\", strategy.short, alert_message = \"short\")\n\
            {then}\
            plot(strategy.position_size)\n\
            plot(strategy.closedtrades)\n\
            plot(strategy.closedtrades.first_index)\n"
        )
    };
    let take_profit = format!(
        "if bar_index == {}\n    \
            strategy.exit(\"X\", \"L\", limit = close + 1.5, alert_message = \"x\")\n",
        last - 1
    );
    let exits_before_the_last_bar = reverse(last - 1, &take_profit);
    // The committed run of the last bar fills the take-profit, which a
    // re-run at the close does not: the cases differ by a fill.
    let batch = run(
        &compile(&exits_before_the_last_bar),
        &hourly(history, false),
        &RunOptions::default(),
    );
    let batch = batch.strategy.as_ref().expect("strategy");
    assert_eq!(
        batch.position.size, 0.0,
        "the history fills the take-profit"
    );
    let cases = [
        (reverse(history, ""), moving_ticks(last)),
        (exits_before_the_last_bar, flat_ticks(last)),
    ];
    for (source, ticks) in cases {
        let [expected, _] = rerun_outcomes(&source, &hourly(last, false), &ticks);
        let strategy = expected.strategy.as_ref().expect("strategy");
        assert!(strategy.trades.len() >= 4_000, "{}", strategy.trades.len());
        assert!(expected.alerts.len() >= 4_000, "{}", expected.alerts.len());
        let [one_shot, incremental] = rerun_outcomes(&source, &hourly(history, false), &ticks);
        assert_same_outcome(&one_shot, &expected, "one-shot");
        assert_same_outcome(&incremental, &expected, "incremental");
    }
}

/// The first `bars` of four hourly bars for a long that enters at 100 on
/// bar 1. The best price is 110 on bar 2 and 120 on bar 3.
fn trail_history(bars: usize) -> MarketData {
    MarketData {
        open: [100.0, 100.0, 102.0, 108.5][..bars].to_vec(),
        high: [100.0, 101.0, 110.0, 120.0][..bars].to_vec(),
        low: [100.0, 99.5, 102.0, 107.8][..bars].to_vec(),
        close: [100.0, 100.5, 109.0, 118.0][..bars].to_vec(),
        ..hourly(bars, true)
    }
}

/// The exit calls of a trail for the long. The call for a short entry that
/// never comes has the same exit id and changes nothing.
const TRAIL_EXITS: [&str; 3] = [
    "strategy.exit(\"X\", \"L\", trail_points = 100, trail_offset = 300)\n",
    "strategy.exit(\"X\", \"L\", trail_points = 100, trail_offset = 300)\n\
     strategy.exit(\"X\", \"S\", trail_points = 100, trail_offset = 300)\n",
    "strategy.exit(\"X\", \"S\", trail_points = 100, trail_offset = 300)\n\
     strategy.exit(\"X\", \"L\", trail_points = 100, trail_offset = 300)\n",
];

fn trail_source(props: &str, exits: &str) -> String {
    format!(
        "//@version=6\n\
        strategy(\"T\", default_qty_value = 1{props})\n\
        if bar_index == 0\n    \
            strategy.entry(\"L\", strategy.long)\n\
        {exits}\
        plot(strategy.position_size)\n"
    )
}

fn exit_fills(outcome: &RunOutcome) -> Vec<(u32, f64)> {
    let strategy = outcome.strategy.as_ref().expect("strategy");
    let trades = strategy.trades.iter();
    trades.map(|t| (t.exit_bar, t.exit_price)).collect()
}

/// The best price of a trailing stop goes back with the bar. The committed
/// run of bar 3 moved it to 120, so a stop of 117 would close the trade on the
/// first tick of the re-run. The re-run starts from 110, and the stop of 107
/// is reached on bar 4.
#[test]
fn a_rerun_starts_from_the_best_price_before_the_bar() {
    let ticks = [
        tick(3, 108.5, false),
        tick(3, 107.8, false),
        tick(3, 108.0, true),
        tick(4, 107.9, false),
        tick(4, 107.0, true),
    ];
    let data = trail_history(4);
    let before = trail_history(3);
    for exits in TRAIL_EXITS {
        for props in ["", ", calc_on_every_tick = true"] {
            let source = trail_source(props, exits);
            let appended = rerun_outcomes(&source, &before, &ticks);
            for outcome in &appended {
                assert_eq!(exit_fills(outcome), [(4, 107.0)], "{props}: {exits}");
            }
            for outcome in rerun_outcomes(&source, &data, &ticks) {
                assert_same_outcome(&outcome, &appended[0], props);
            }
        }
    }
}

/// Every tick of a live bar can call `strategy.exit` again, and the trail
/// keeps the best tick of the bar.
#[test]
fn exit_calls_on_each_live_tick_keep_the_best_price() {
    let data = trail_history(2);
    let ticks = [
        tick(2, 102.0, false),
        tick(2, 110.0, false),
        tick(2, 108.0, false),
        tick(2, 107.0, true),
    ];
    for exits in TRAIL_EXITS {
        let source = trail_source(", calc_on_every_tick = true", exits);
        for outcome in rerun_outcomes(&source, &data, &ticks) {
            assert_eq!(exit_fills(&outcome), [(2, 107.0)], "{exits}");
        }
    }
}
