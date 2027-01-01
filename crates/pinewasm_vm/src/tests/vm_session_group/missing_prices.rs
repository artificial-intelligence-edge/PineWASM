//! Bars and ticks without a price. Nothing trades there: every waiting order,
//! risk close and queued liquidation keeps its place until the next known
//! price, and the open position keeps its last known value. The expected
//! numbers are worked out by hand from the feeds, for one contract, a capital
//! of 1000 and no fees unless a test says otherwise.
use super::super::{compile, floats, ohlc_data};
use crate::{
    run, IncrementalSession, MarketData, RealtimeSim, RunOptions, RunOutcome, StrategyOutcome, Tick,
};

type Bar = (f64, f64, f64, f64);
/// Entry bar, entry price, exit bar, exit price, profit.
type Trade = (u32, f64, u32, f64, f64);

const NA: f64 = f64::NAN;
const INF: f64 = f64::INFINITY;
const GAP: Bar = (NA, NA, NA, NA);
const DAY: i64 = 86_400_000;
const START: i64 = 18_518 * DAY;

fn flat(price: f64) -> Bar {
    (price, price, price, price)
}

/// Three bars around 10, a bar without prices, then an open at 11 and at 12.
fn feed() -> Vec<Bar> {
    let mut bars = vec![(10.0, 11.0, 9.5, 10.0); 3];
    bars.extend([GAP, (11.0, 12.0, 8.5, 11.0), (12.0, 12.0, 8.0, 12.0)]);
    bars
}

/// Three bars around 10, then `bars`.
fn after_ten(bars: &[Bar]) -> Vec<Bar> {
    [&feed()[..3], bars].concat()
}

/// A rise with a gap in it.
fn rise() -> Vec<Bar> {
    let mut bars = [10.0, 10.0, 20.0].map(flat).to_vec();
    bars.push(GAP);
    bars.extend([21.0, 22.0].map(flat));
    bars
}

fn source(props: &str, body: &str) -> String {
    format!("//@version=6\nstrategy(\"G\", initial_capital = 1000{props})\n{body}")
}

fn outcome(props: &str, body: &str, data: &MarketData) -> RunOutcome {
    let outcome = run(&compile(&source(props, body)), data, &RunOptions::default());
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    outcome
}

fn strategy(props: &str, body: &str, bars: &[Bar]) -> StrategyOutcome {
    outcome(props, body, &ohlc_data(bars))
        .strategy
        .expect("strategy")
}

/// `days` false puts all bars into one trading day, true gives each its own.
fn timed(bars: &[Bar], days: bool) -> MarketData {
    let step = if days { DAY } else { 60_000 };
    MarketData {
        time: (0..bars.len() as i64)
            .map(|bar| START + bar * step)
            .collect(),
        timeframe: if days { "D" } else { "1" }.to_string(),
        ..ohlc_data(bars)
    }
}

fn trades(strategy: &StrategyOutcome) -> Vec<Trade> {
    strategy
        .trades
        .iter()
        .map(|t| (t.entry_bar, t.entry_price, t.exit_bar, t.exit_price, t.pnl))
        .collect()
}

fn check(got: &StrategyOutcome, expected: &[Trade], equity: &[f64], what: &str) {
    assert_eq!(trades(got), expected, "{what}: trades");
    assert_eq!(got.equity, equity, "{what}: equity");
}

const ENTER_THEN_CLOSE: &str = "if bar_index == 0\n    strategy.entry(\"L\", strategy.long)\n\
                                if bar_index == 2\n    strategy.close(\"L\")\n";
const ENTER_LATE: &str = "if bar_index == 2\n    strategy.entry(\"L\", strategy.long)\n";

#[test]
fn a_waiting_close_fills_at_the_next_price() {
    for body in [
        ENTER_THEN_CLOSE.to_string(),
        ENTER_THEN_CLOSE.replace("close(\"L\")", "close_all()"),
        ENTER_THEN_CLOSE.replace("close(\"L\")", "order(\"X\", strategy.short, 1)"),
    ] {
        for missing in [NA, INF, -INF] {
            let mut bars = feed();
            bars[3] = flat(missing);
            check(
                &strategy("", &body, &bars),
                &[(1, 10.0, 4, 11.0, 1.0)],
                &[1000.0, 1000.0, 1000.0, 1000.0, 1001.0, 1001.0],
                &format!("{missing}: {body}"),
            );
        }
    }
}

#[test]
fn a_waiting_entry_fills_at_the_next_price() {
    let order = ENTER_LATE.replace("strategy.entry", "strategy.order");
    for (props, body) in [
        ("", ENTER_LATE),
        (", margin_long = 0", ENTER_LATE),
        ("", &order),
    ] {
        for missing in [NA, INF, -INF] {
            let mut bars = feed();
            bars[3] = flat(missing);
            let got = strategy(props, body, &bars);
            check(
                &got,
                &[],
                &[1000.0, 1000.0, 1000.0, 1000.0, 1000.0, 1001.0],
                props,
            );
            assert_eq!((got.position.size, got.position.avg_price), (1.0, 11.0));
            assert_eq!(got.first_entry_bar, Some(4));
        }
    }
}

#[test]
fn a_waiting_reversal_closes_and_opens_at_the_next_price() {
    let body = "if bar_index == 0\n    strategy.entry(\"L\", strategy.long)\n\
                if bar_index == 2\n    strategy.entry(\"S\", strategy.short)\n";
    let got = strategy("", body, &feed());
    // Short at 11, so the last bar's close at 12 costs 1.
    check(
        &got,
        &[(1, 10.0, 4, 11.0, 1.0)],
        &[1000.0, 1000.0, 1000.0, 1000.0, 1001.0, 1000.0],
        "reversal",
    );
    assert_eq!((got.position.size, got.position.avg_price), (-1.0, 11.0));
}

#[test]
fn a_close_pass_without_a_price_waits() {
    let body = |immediately: &str| {
        format!(
            "if bar_index == 0\n    strategy.entry(\"L\", strategy.long)\n\
             if bar_index == 3\n    strategy.close_all({immediately})\n"
        )
    };
    // The entry fills on its own close, or one bar later without the close pass.
    for (props, immediately, entry) in [
        (", process_orders_on_close = true", "", 0),
        (", process_orders_on_close = true", "immediately = true", 0),
        ("", "immediately = true", 1),
    ] {
        check(
            &strategy(props, &body(immediately), &feed()),
            &[(entry, 10.0, 4, 11.0, 1.0)],
            &[1000.0, 1000.0, 1000.0, 1000.0, 1001.0, 1001.0],
            &format!("{props} {immediately}"),
        );
    }
}

/// The next bar opens at 13 and closes at 15, so a fill at its close would show.
#[test]
fn an_order_of_a_close_pass_waits_for_the_next_open() {
    let bars = [flat(10.0), flat(10.0), GAP, (13.0, 16.0, 12.0, 15.0)];
    for call in ["close(\"L\")", "entry(\"S\", strategy.short)"] {
        let body = ENTER_THEN_CLOSE.replace("close(\"L\")", call);
        let got = strategy(", process_orders_on_close = true", &body, &bars);
        assert_eq!(trades(&got), [(0, 10.0, 3, 13.0, 3.0)], "{call}");
    }
}

/// The path of the bar is 11, 12, 8.5, so 8.5 is its last known price.
#[test]
fn a_bar_without_a_close_is_valued_at_its_last_known_price() {
    let bars = after_ten(&[(11.0, 12.0, 8.5, NA), (13.0, 14.0, 12.0, 13.0)]);
    let body = "if bar_index == 0\n    strategy.entry(\"L\", strategy.long)\n\
                if bar_index == 3\n    strategy.close(\"L\")\n";
    check(
        &strategy(", process_orders_on_close = true", body, &bars),
        &[(0, 10.0, 4, 13.0, 3.0)],
        &[1000.0, 1000.0, 1000.0, 998.5, 1003.0],
        "close pass",
    );
    let got = strategy("", ENTER_LATE, &bars);
    check(&got, &[], &[1000.0, 1000.0, 1000.0, 997.5, 1002.0], "entry");
    assert_eq!(got.position.avg_price, 11.0);
    assert_eq!(got.margin_used, [0.0, 0.0, 0.0, 8.5, 13.0]);
}

/// Without an open the path starts at the low, which is then the first tick of
/// the bar. Every order that is reached there fills at it.
#[test]
fn a_bar_without_an_open_starts_at_its_low() {
    for missing in [NA, INF, -INF] {
        let bars = after_ten(&[(missing, 12.0, 8.5, 11.0), (13.0, 14.0, 12.0, 13.0)]);
        let sold = [(1, 10.0, 3, 8.5, -1.5)];
        let equity = [1000.0, 1000.0, 1000.0, 998.5, 998.5];
        check(
            &strategy("", ENTER_THEN_CLOSE, &bars),
            &sold,
            &equity,
            "close",
        );
        // One stop, in every form an exit can have.
        for legs in [
            "stop = 9",
            "stop = 9, limit = 20",
            "stop = 9, trail_price = 60, trail_offset = 100",
            "stop = 9, limit = 20, trail_price = 60, trail_offset = 100",
        ] {
            let body =
                ENTER_THEN_CLOSE.replace("close(\"L\")", &format!("exit(\"X\", \"L\", {legs})"));
            check(&strategy("", &body, &bars), &sold, &equity, legs);
        }
        for order in ["", ", limit = 9", ", stop = 8", ", stop = 8, limit = 9"] {
            let body = ENTER_LATE.replace("long)", &format!("long{order})"));
            let got = strategy("", &body, &bars);
            check(&got, &[], &[1000.0, 1000.0, 1000.0, 1002.5, 1004.5], order);
            assert_eq!(got.position.avg_price, 8.5, "{order}");
        }
        // Not reached at the low: these fill at their own level on the way up.
        for order in [", stop = 10", ", stop = 10, limit = 10"] {
            let body = ENTER_LATE.replace("long)", &format!("long{order})"));
            assert_eq!(
                strategy("", &body, &bars).position.avg_price,
                10.0,
                "{order}"
            );
        }
    }
}

/// The entry fills at the low, so its exit sees the whole way up to the high.
#[test]
fn an_exit_of_an_entry_at_the_first_known_price_fills_on_the_way_up() {
    let body = "if bar_index == 2\n    strategy.entry(\"L\", strategy.long)\n    \
                strategy.exit(\"X\", \"L\", limit = 10)\n";
    check(
        &strategy("", body, &after_ten(&[(NA, 12.0, 8.5, 9.0)])),
        &[(3, 8.5, 3, 10.0, 1.5)],
        &[1000.0, 1000.0, 1000.0, 1001.5],
        "exit",
    );
}

#[test]
fn a_missing_high_or_low_keeps_the_fill_at_the_open() {
    for bar in [(11.0, NA, 8.5, 11.0), (11.0, 12.0, NA, 11.0)] {
        check(
            &strategy("", ENTER_THEN_CLOSE, &after_ten(&[bar])),
            &[(1, 10.0, 3, 11.0, 1.0)],
            &[1000.0, 1000.0, 1000.0, 1001.0],
            "close",
        );
    }
}

/// Prices do not jump inside a bar: the move over a missing price still
/// crosses the levels between its known neighbors.
#[test]
fn the_path_crosses_a_missing_price() {
    let bars = [
        flat(10.0),
        flat(10.0),
        flat(14.0),
        (14.0, NA, 13.8, 12.0),
        flat(12.0),
    ];
    let body = "if bar_index == 0\n    strategy.entry(\"L\", strategy.long)\n    \
                strategy.exit(\"X\", \"L\", trail_price = 12, trail_offset = 100)\n";
    // The best price is 14, so the stop trails at 13.
    check(
        &strategy("", body, &bars),
        &[(1, 10.0, 3, 13.0, 3.0)],
        &[1000.0, 1000.0, 1004.0, 1003.0, 1003.0],
        "trailing",
    );
    let bars = [flat(9.0), (9.5, NA, 9.0, 12.0), flat(12.0)];
    let body = "if bar_index == 0\n    \
                strategy.entry(\"L\", strategy.long, stop = 10, limit = 10.5)\n";
    check(
        &strategy("", body, &bars),
        &[],
        &[1000.0, 1002.0, 1002.0],
        "stop-limit",
    );
}

/// The long enters at 100, its trail starts at 101 and reaches 110 on bar 2, so
/// the stop is 107. A script that repeats the exit on every bar, also on one
/// without prices, gets the trades of a script that calls it once.
#[test]
fn a_repeated_trailing_exit_waits_over_a_missing_price() {
    let start = [flat(100.0), (100.0, 101.0, 99.5, 100.5)];
    let top = (102.0, 110.0, 102.0, 108.0);
    let fall = (108.0, 108.0, 101.0, 102.0);
    let entry = "if bar_index == 0\n    strategy.entry(\"L\", strategy.long)\n";
    let exit = "strategy.exit(\"X\", \"L\", trail_points = 100, trail_offset = 300)\n";
    for missing in [NA, INF, -INF] {
        for (rest, expected) in [
            (vec![top, flat(missing), fall], (4, 107.0)),
            (vec![top, flat(missing), flat(missing), fall], (5, 107.0)),
            // The move from 108 to 101 crosses the stop.
            (vec![top, (108.0, missing, 101.0, 102.0)], (3, 107.0)),
            // The low is the first tick of the bar.
            (vec![top, (missing, 108.0, 101.0, 102.0)], (3, 101.0)),
            // The best known price is 108.
            (vec![(102.0, missing, 102.0, 108.0), fall], (3, 105.0)),
        ] {
            let bars = [&start[..], &rest].concat();
            for props in [
                "",
                ", process_orders_on_close = true",
                ", calc_on_order_fills = true",
                ", use_bar_magnifier = true",
            ] {
                for body in [format!("{entry}    {exit}"), format!("{entry}{exit}")] {
                    let exits: Vec<_> = trades(&strategy(props, &body, &bars))
                        .iter()
                        .map(|trade| (trade.2, trade.3))
                        .collect();
                    assert_eq!(exits, [expected], "{props}: {body}{rest:?}");
                }
            }
        }
    }
}

/// No resting order trades at an infinite price either.
#[test]
fn resting_orders_do_not_fill_at_an_infinite_price() {
    let sell = "if bar_index == 0\n    strategy.entry(\"L\", strategy.long)\n\
                if bar_index == 2\n    strategy.exit(\"X\", \"L\", limit = 11.5)\n";
    let buy = "if bar_index == 2\n    strategy.entry(\"L\", strategy.long, stop = 11.5)\n";
    let cover = "if bar_index == 0\n    strategy.entry(\"S\", strategy.short)\n\
                 if bar_index == 2\n    strategy.exit(\"X\", \"S\", limit = 9, stop = 50)\n";
    for missing in [INF, -INF] {
        for bar in [flat(missing), (missing, 11.0, 9.5, 10.0)] {
            let bars = after_ten(&[bar, flat(10.0), (11.0, 12.0, 8.5, 11.0)]);
            let what = format!("{bar:?}");
            assert_eq!(
                trades(&strategy("", sell, &bars)),
                [(1, 10.0, 5, 11.5, 1.5)],
                "{what}"
            );
            let got = strategy("", buy, &bars);
            assert_eq!(got.position.avg_price, 11.5, "{what}");
            assert_eq!(got.first_entry_bar, Some(5), "{what}");
            assert_eq!(
                trades(&strategy("", cover, &bars)),
                [(1, 10.0, 5, 9.0, 1.0)],
                "{what}"
            );
        }
    }
}

/// Bar 4 visits its high of 12 before its low of 8.5.
#[test]
fn an_exit_stays_bound_to_a_waiting_entry() {
    let body = "if bar_index == 2\n    strategy.entry(\"L\", strategy.long)\n    \
                strategy.exit(\"X\", \"L\", limit = 12, stop = 9)\n";
    // The high is 1 above the open and the low 2.5 below it.
    assert_eq!(
        trades(&strategy("", body, &feed())),
        [(4, 11.0, 4, 12.0, 1.0)]
    );
}

#[test]
fn a_waiting_order_can_be_cancelled_and_replaced() {
    for (call, size) in [
        ("strategy.cancel(\"L\")", 0.0),
        ("strategy.cancel_all()", 0.0),
        ("strategy.entry(\"L\", strategy.long, qty = 2)", 2.0),
        // The waiting entry holds the only pyramiding slot.
        ("strategy.entry(\"M\", strategy.long, qty = 3)", 1.0),
    ] {
        let body = format!("{ENTER_LATE}if bar_index == 3\n    {call}\n");
        let got = strategy("", &body, &feed());
        assert_eq!(got.position.size, size, "{call}");
        assert!(got.trades.is_empty(), "{call}");
        if size > 0.0 {
            assert_eq!(got.position.avg_price, 11.0, "{call}");
        }
    }
}

/// With a free pyramiding slot a repeated call adds an order, as it does for
/// limit orders on complete data.
#[test]
fn a_repeated_entry_takes_a_free_pyramiding_slot() {
    let body = "if bar_index == 2 or bar_index == 3\n    strategy.entry(\"L\", strategy.long)\n";
    for (props, size) in [("", 1.0), (", pyramiding = 2", 2.0)] {
        assert_eq!(
            strategy(props, body, &feed()).position.size,
            size,
            "{props}"
        );
    }
}

#[test]
fn an_open_position_keeps_its_last_value() {
    let body = "if bar_index == 0\n    strategy.entry(\"L\", strategy.long)\n\
                plot(strategy.equity)\nplot(strategy.openprofit)\nplot(strategy.max_drawdown)\n";
    let equity = [1000.0, 1000.0, 1010.0, 1010.0, 1011.0, 1012.0];
    let all = outcome("", body, &ohlc_data(&rise()));
    let got = all.strategy.as_ref().expect("strategy");
    check(got, &[], &equity, "long");
    assert_eq!(got.margin_used, [0.0, 10.0, 20.0, 20.0, 21.0, 22.0]);
    let plot = |index: usize| -> Vec<f64> {
        floats(&all.plots[index].values)
            .into_iter()
            .map(|value| value.expect("a number"))
            .collect()
    };
    assert_eq!(plot(0), equity);
    assert_eq!(plot(1), [0.0, 0.0, 10.0, 10.0, 11.0, 12.0]);
    assert_eq!(plot(2), [0.0; 6]);

    let short = body.replace("strategy.long", "strategy.short");
    let equity = [1000.0, 1000.0, 990.0, 990.0, 989.0, 988.0];
    check(&strategy("", &short, &rise()), &[], &equity, "short");

    // The results of a run that ends without a price use the last one too.
    let cut = strategy("", body, &rise()[..4]);
    assert_eq!(cut.equity, [1000.0, 1000.0, 1010.0, 1010.0]);
    assert_eq!(cut.open_profit, 10.0);
    assert_eq!(cut.report_aggregates.expect("report").all.open_profit, 10.0);
}

/// A run that stops in its first bar has no bar to value the position at.
#[test]
fn a_run_that_stops_in_its_first_bar_has_no_open_profit() {
    for (props, stop, size) in [
        ("", "true", 0.0),
        (", calc_on_every_history_tick = true", "close == 13", 1.0),
    ] {
        let body = format!(
            "strategy.entry(\"L\", strategy.long)\nif {stop}\n    runtime.error(\"stop\")\n"
        );
        let all = run(
            &compile(&source(props, &body)),
            &ohlc_data(&[(10.0, 14.0, 9.0, 13.0)]),
            &RunOptions::default(),
        );
        assert_eq!((all.errors.len(), all.bars_executed), (1, 0), "{stop}");
        let got = all.strategy.expect("strategy");
        assert_eq!(got.position.size, size, "{stop}");
        assert_eq!(got.open_profit.to_bits(), 0.0_f64.to_bits(), "{stop}");
        let report = got.report_aggregates.expect("report");
        assert_eq!(report.all.open_profit, 0.0, "{stop}");
    }
}

#[test]
fn a_missing_price_does_not_trip_a_loss_rule() {
    let mut bars = rise();
    bars.extend([23.0, 24.0].map(flat));
    for rule in ["max_drawdown", "max_intraday_loss"] {
        let body = format!(
            "strategy.risk.{rule}(5, strategy.cash)\n\
             if bar_index == 0\n    strategy.entry(\"L\", strategy.long)\n\
             if bar_index == 4\n    strategy.close(\"L\")\n\
             if bar_index == 5\n    strategy.entry(\"M\", strategy.long)\n"
        );
        let got = outcome("", &body, &timed(&bars, false));
        let got = got.strategy.expect("strategy");
        assert_eq!(trades(&got), [(1, 10.0, 5, 22.0, 12.0)], "{rule}");
        assert_eq!(
            (got.position.size, got.position.avg_price),
            (1.0, 23.0),
            "{rule}"
        );
    }
}

/// The day of bar 2 loses 2. The next day has no price, so the halt cancels at
/// once and its close waits. A close from the script adds no second trade.
#[test]
fn a_risk_halt_closes_at_the_next_price() {
    for gaps in [1, 2] {
        for closes in ["", "if bar_index == 3\n    strategy.close(\"L\")\n"] {
            let mut bars = vec![flat(10.0), flat(10.0), (10.0, 10.0, 8.0, 8.0)];
            bars.extend(std::iter::repeat_n(GAP, gaps));
            bars.extend([7.0, 6.0].map(flat));
            let body = format!(
                "strategy.risk.max_cons_loss_days(1)\n\
                 if bar_index == 0\n    strategy.entry(\"L\", strategy.long)\n{closes}\
                 if bar_index == 4\n    strategy.entry(\"M\", strategy.long)\n"
            );
            let got = outcome("", &body, &timed(&bars, true));
            let got = got.strategy.expect("strategy");
            let mut equity = vec![1000.0, 1000.0, 998.0];
            equity.extend(std::iter::repeat_n(998.0, gaps));
            equity.extend([997.0, 997.0]);
            let exit = 3 + gaps as u32;
            check(&got, &[(1, 10.0, exit, 7.0, -3.0)], &equity, closes);
            assert_eq!(
                got.trades[0].exit_id.as_deref(),
                Some("risk.max_cons_loss_days")
            );
            assert_eq!(got.position.size, 0.0);
        }
    }
}

/// The day of bar 2 opens at 10 and its last known price is 8.5, so it counts
/// as a losing day although the next price is higher.
#[test]
fn a_day_without_a_close_ends_at_its_last_known_price() {
    let bars = [flat(10.0), flat(10.0), (10.0, 11.0, 8.5, NA), flat(13.0)];
    let body = "strategy.risk.max_cons_loss_days(1)\n\
                if bar_index == 0\n    strategy.entry(\"L\", strategy.long)\n";
    let got = outcome("", body, &timed(&bars, true));
    let got = got.strategy.expect("strategy");
    check(
        &got,
        &[(1, 10.0, 3, 13.0, 3.0)],
        &[1000.0, 1000.0, 998.5, 1003.0],
        "loss day",
    );
    assert_eq!(
        got.trades[0].exit_id.as_deref(),
        Some("risk.max_cons_loss_days")
    );
}

/// One trading day per slice, with one bar an hour.
fn by_day(days: &[&[Bar]]) -> MarketData {
    MarketData {
        time: (0..)
            .zip(days)
            .flat_map(|(day, bars)| {
                (0..bars.len() as i64).map(move |bar| START + day * DAY + bar * 3_600_000)
            })
            .collect(),
        timeframe: "60".to_string(),
        ..ohlc_data(&days.concat())
    }
}

/// A day starts at its first known price. The move from the last price of the
/// day before is no loss of the new day.
#[test]
fn a_loss_rule_starts_a_day_at_its_first_known_price() {
    let enter = "if bar_index == 0\n    strategy.entry(\"L\", strategy.long)\n";
    let intraday = format!("strategy.risk.max_intraday_loss(5, strategy.cash)\n{enter}");
    let days = format!("strategy.risk.max_cons_loss_days(1)\n{enter}");
    let up: &[Bar] = &[100.0, 100.0, 200.0].map(flat);
    let level: &[Bar] = &[100.0, 100.0].map(flat);
    let next: &[Bar] = &[flat(95.0)];
    for missing in [NA, INF, -INF] {
        for (body, first, second) in [
            // A profit and a loss overnight, then a day without a move.
            (&intraday, up, vec![flat(missing), flat(190.0), flat(190.0)]),
            (
                &intraday,
                up,
                vec![(missing, 190.0, 190.0, 190.0), flat(190.0)],
            ),
            (
                &intraday,
                level,
                vec![flat(missing), flat(90.0), flat(90.0)],
            ),
            (
                &intraday,
                level,
                vec![(missing, 90.0, 90.0, 90.0), flat(90.0)],
            ),
            // Day 2 rises from 90 to 95, so it is no losing day.
            (&days, level, vec![flat(missing), flat(90.0), flat(95.0)]),
            (&days, level, vec![(missing, 90.0, 90.0, 90.0), flat(95.0)]),
        ] {
            let what = format!("{body}{second:?}");
            // The rule for losing days is applied when the next day starts.
            let got = outcome("", body, &by_day(&[first, &second, next]));
            let got = got.strategy.expect("strategy");
            assert_eq!(trades(&got), [], "{what}");
            assert_eq!(got.position.size, 1.0, "{what}");
        }
    }
    // A loss inside the day still counts, from the first known price of 190.
    let second = [GAP, flat(190.0), flat(185.0)];
    let got = outcome("", &intraday, &by_day(&[up, &second]));
    let got = got.strategy.expect("strategy");
    assert_eq!(trades(&got), [(1, 100.0, 5, 185.0, 85.0)]);
}

/// Day 2 loses 2, day 3 has no price and day 4 loses 2 again.
#[test]
fn a_day_without_a_price_does_not_end_a_row_of_losing_days() {
    let body = "strategy.risk.max_cons_loss_days(2)\n\
                if bar_index == 0\n    strategy.entry(\"L\", strategy.long)\n";
    let data = by_day(&[
        &[flat(100.0), flat(100.0)],
        &[flat(100.0), flat(98.0)],
        &[GAP, GAP],
        &[flat(98.0), flat(96.0)],
        &[flat(96.0)],
    ]);
    let got = outcome("", body, &data).strategy.expect("strategy");
    assert_eq!(trades(&got), [(1, 100.0, 8, 96.0, -4.0)]);
    assert_eq!(
        got.trades[0].exit_id.as_deref(),
        Some("risk.max_cons_loss_days")
    );
}

#[test]
fn a_percent_entry_uses_the_last_known_price() {
    let props = ", default_qty_type = strategy.percent_of_equity, default_qty_value = 40";
    let late = ENTER_LATE.replace("== 2", "== 3");
    let bars = after_ten(&[GAP, flat(20.0), flat(20.0)]);
    let got = strategy(props, &late, &bars);
    // 1000 * 40% / 10, the last known price.
    assert_eq!((got.position.size, got.position.avg_price), (40.0, 20.0));
    assert_eq!(got.equity[5], 1000.0);
    let first = ENTER_LATE.replace("== 2", "== 0");
    let got = strategy(props, &first, &[GAP, flat(20.0), flat(20.0)]);
    // No price is known yet, so the fill at 20 sizes it.
    assert_eq!((got.position.size, got.position.avg_price), (20.0, 20.0));
}

#[test]
fn a_fill_after_a_gap_recalculates_once() {
    let body = format!("varip int runs = 0\nruns += 1\n{ENTER_LATE}plot(runs)\n");
    let all = outcome(", calc_on_order_fills = true", &body, &ohlc_data(&feed()));
    let runs: Vec<f64> = floats(&all.plots[0].values)
        .into_iter()
        .map(|value| value.expect("a number"))
        .collect();
    assert_eq!(runs, [1.0, 2.0, 3.0, 4.0, 6.0, 7.0]);
    assert_eq!(all.strategy.expect("strategy").position.avg_price, 11.0);
}

#[test]
fn an_order_from_a_history_tick_waits_for_a_price() {
    let body = "if bar_index == 1 and close == 8\n    strategy.entry(\"L\", strategy.long)\n";
    for (bar, entry) in [((10.0, 12.0, 8.0, NA), 2), ((10.0, NA, 8.0, 11.0), 1)] {
        let bars = [flat(10.0), bar, flat(11.0)];
        let got = strategy(", calc_on_every_history_tick = true", body, &bars);
        assert_eq!(got.first_entry_bar, Some(entry), "{bar:?}");
        assert_eq!(got.position.avg_price, 11.0, "{bar:?}");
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
        time: START + bar_index as i64 * 60_000,
        trading_day: None,
        time_now: None,
        is_bar_close,
        standard_ohlc: None,
    }
}

/// The ticks in one run, and one by one in a session.
fn live(body: &str, bars: &[Bar], ticks: &[Tick]) -> [StrategyOutcome; 2] {
    let program = compile(&source("", body));
    let data = timed(bars, false);
    let options = RunOptions {
        realtime: Some(RealtimeSim {
            ticks: ticks.to_vec(),
        }),
        ..RunOptions::default()
    };
    let mut session =
        IncrementalSession::new(&program, &data, &RunOptions::default()).expect("session");
    let mut stepped = session.result();
    for tick in ticks {
        stepped = session.advance(std::slice::from_ref(tick));
    }
    [run(&program, &data, &options), stepped].map(|outcome| {
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        outcome.strategy.expect("strategy")
    })
}

#[test]
fn live_ticks_without_a_price_fill_nothing() {
    let entry = "if bar_index == 1\n    strategy.entry(\"L\", strategy.long)\n";
    let history = [flat(10.0), flat(10.0)];
    for missing in [NA, INF, -INF] {
        let ticks = [
            tick(2, missing, false),
            tick(2, missing, true),
            tick(3, 11.0, false),
            tick(3, 12.0, true),
        ];
        // A re-run of the closed bar replaces it and changes nothing.
        let rerun = [&ticks[..], &[tick(3, 11.0, false), tick(3, 12.0, true)]].concat();
        for ticks in [&ticks[..], &rerun[..]] {
            for got in live(entry, &history, ticks) {
                check(&got, &[], &[1000.0, 1000.0, 1000.0, 1001.0], "two bars");
                assert_eq!(got.position.avg_price, 11.0);
                assert_eq!(got.first_entry_bar, Some(3));
            }
        }
        let ticks = [
            tick(2, missing, false),
            tick(2, 11.0, false),
            tick(2, 12.0, true),
        ];
        for got in live(entry, &history, &ticks) {
            check(&got, &[], &[1000.0, 1000.0, 1001.0], "one bar");
            assert_eq!(got.position.avg_price, 11.0);
        }
        // Resting orders wait as well.
        for order in ["stop = 11.5", "limit = 9"] {
            let body = entry.replace("long)", &format!("long, {order})"));
            let ticks = [tick(2, missing, false), tick(2, 10.0, true)];
            for got in live(&body, &history, &ticks) {
                assert_eq!(got.position.size, 0.0, "{order} at {missing}");
            }
        }
    }
}

/// A live day that begins without a price starts at its first known tick too.
#[test]
fn a_live_day_starts_at_its_first_known_tick() {
    let body = "strategy.risk.max_intraday_loss(5, strategy.cash)\n\
                if bar_index == 0\n    strategy.entry(\"L\", strategy.long)\n";
    let history = [100.0, 100.0, 200.0].map(flat);
    let next_day = |price: f64, close: bool| Tick {
        time: START + DAY,
        ..tick(3, price, close)
    };
    for missing in [NA, INF, -INF] {
        let ticks = |last| {
            [
                next_day(missing, false),
                next_day(190.0, false),
                next_day(last, true),
            ]
        };
        for got in live(body, &history, &ticks(186.0)) {
            assert_eq!(trades(&got), [], "{missing}");
        }
        for got in live(body, &history, &ticks(185.0)) {
            assert_eq!(trades(&got), [(1, 100.0, 3, 185.0, 85.0)], "{missing}");
        }
    }
}

#[test]
fn a_feed_without_prices_trades_nothing() {
    for props in [
        "",
        ", process_orders_on_close = true",
        ", calc_on_every_history_tick = true",
        ", calc_on_order_fills = true",
        ", default_qty_type = strategy.cash, default_qty_value = 100",
    ] {
        let got = strategy(props, ENTER_THEN_CLOSE, &[GAP; 6]);
        check(&got, &[], &[1000.0; 6], props);
        assert_eq!((got.position.size, got.open_profit), (0.0, 0.0), "{props}");
    }
}

/// Both orders of the group wait for one tick, so both fill there, as they do
/// on complete data. Each sends its alert on the bar of the fill.
#[test]
fn waiting_orders_of_one_group_fill_and_alert_together() {
    let order = |id: &str| {
        format!(
            "    strategy.order(\"{id}\", strategy.long, 1, oca_name = \"G\", \
             oca_type = strategy.oca.cancel, alert_message = \"{id}\")\n"
        )
    };
    let body = format!("if bar_index == 2\n{}{}", order("A"), order("B"));
    let all = outcome("", &body, &ohlc_data(&feed()));
    let alerts: Vec<_> = all
        .alerts
        .iter()
        .map(|a| (a.bar, a.message.as_str()))
        .collect();
    assert_eq!(alerts, [(4, "A"), (4, "B")]);
    let got = all.strategy.expect("strategy");
    assert_eq!((got.position.size, got.position.avg_price), (2.0, 11.0));
}
