//! An order whose price is already reached when a run places it fills on the
//! next tick, like a market order, and not on the tick of that run.
use super::*;
use crate::{CsilProgram, StrategyRunOverrides};

const TICKS: &str = ", calc_on_every_history_tick=true";
const LIMIT_CHECK: &str = ", calc_on_order_fills=true, backtest_fill_limits_assumption=5";

/// The path of the second bar is 100, 110, 90, 104.
const DOWN_LAST: [Ohlc; 4] = [
    (100., 100., 100., 100.),
    (100., 110., 90., 104.),
    (104., 112., 95., 106.),
    (106., 108., 99., 101.),
];

/// Entry price, exit bar and exit price of each closed trade.
fn trades(outcome: &RunOutcome) -> Vec<(f64, u32, f64)> {
    let strategy = outcome.strategy.as_ref().expect("strategy");
    let trade = |t: &crate::StrategyTrade| (t.entry_price, t.exit_bar, t.exit_price);
    strategy.trades.iter().map(trade).collect()
}

/// The number of the run on the first bar's close.
fn first_close(settings: &str) -> u32 {
    if settings.contains("history_tick") {
        3
    } else {
        0
    }
}

/// Run on `LOW_FIRST` with a calculation on each tick. The second bar's run at
/// the price `at` calls `order`.
fn placed_at(at: u32, order: &str, settings: &str) -> RunOutcome {
    let body = format!("if bar_index == 1 and close == {at}\n    {order}\n");
    run_strategy_full(
        &counting(&format!("{FILLS_AND_TICKS}{settings}"), &body),
        &LOW_FIRST,
    )
}

/// A long and a short position, each closed by orders that are reached in the
/// run at the entry's fill.
#[test]
fn a_reached_order_fills_on_the_next_tick() {
    let long = [
        "strategy.order(\"S\", strategy.short)",
        "strategy.order(\"S\", strategy.short, limit=1)",
        "strategy.order(\"S\", strategy.short, limit=100)",
        "strategy.order(\"S\", strategy.short, stop=1000)",
        "strategy.order(\"S\", strategy.short, stop=1000, limit=1)",
        "strategy.exit(\"S\", limit=1)",
        "strategy.exit(\"S\", \"E\", stop=1000)",
        "strategy.exit(\"S\", limit=1, stop=1000)",
        "strategy.exit(\"S\", trail_price=1, trail_offset=0)",
    ];
    let short = [
        "strategy.order(\"S\", strategy.long)",
        "strategy.order(\"S\", strategy.long, limit=1000)",
        "strategy.order(\"S\", strategy.long, limit=105)",
        "strategy.order(\"S\", strategy.long, stop=1)",
        "strategy.order(\"S\", strategy.long, stop=1, limit=1000)",
        "strategy.exit(\"S\", limit=1000)",
        "strategy.exit(\"S\", \"E\", stop=1)",
        "strategy.exit(\"S\", limit=1000, stop=1)",
        "strategy.exit(\"S\", trail_price=1000, trail_offset=0)",
    ];
    // The low comes first for the short position: 100, 90, 110, 104.
    let mut low_first = DOWN_LAST;
    low_first[1] = (100., 111., 90., 104.);
    for (direction, open, orders, bars, next) in [
        ("long", ">", long, DOWN_LAST, 110.),
        ("short", "<", short, low_first, 90.),
    ] {
        for order in orders {
            for (settings, runs, exit_bar, exit) in [
                (FILLS, [0., 3., 4., 5.], 1, next),
                (FILLS_AND_TICKS, [3., 7., 11., 15.], 1, next),
                (TICKS, [3., 7., 11., 15.], 1, next),
                // Without these settings the next tick is the next open.
                ("", [0., 1., 2., 3.], 2, 104.),
            ] {
                let last = first_close(settings);
                let body = format!(
                    "if n == {last}
    strategy.entry(\"E\", strategy.{direction})
if strategy.position_size {open} 0
    {order}
"
                );
                let outcome = run_strategy_full(&counting(settings, &body), &bars);
                let what = format!("{order}{settings}");
                assert_eq!(trades(&outcome), [(100., exit_bar, exit)], "{what}");
                assert_eq!(plot(&outcome, 0), some(&runs), "{what}: runs");
            }
        }
    }
}

/// Like a script that places a market order on each run.
#[test]
fn only_reached_orders_run_four_times_a_bar() {
    let bars = [(100., 110., 95., 108.); 6];
    let runs = [0., 4., 8., 12., 16., 20.];
    for (settings, price, average) in [
        (FILLS, "limit=1000", 103.25),
        (FILLS, "stop=1", 103.25),
        // This setting records the limit itself, also for a fill at a tick.
        (LIMIT_CHECK, "limit=1000", 1000.),
    ] {
        let body =
            format!("strategy.order(\"o\" + str.tostring(n), strategy.long, qty=1, {price})\n");
        let outcome = run_strategy_full(&counting(settings, &body), &bars);
        assert_runs(&outcome, &runs, &runs, price);
        let mut expected = [Some(average); 6];
        expected[0] = None;
        assert_eq!(plot(&outcome, 3), expected, "{settings} {price}");
    }
}

/// The path is 100, 95, 110, 108. A limit order whose limit is worse than the
/// next tick fills at the limit, between the ticks, with a run of its own.
#[test]
fn a_reached_limit_never_fills_worse_than_its_limit() {
    let shared = [3., 7., 11.];
    let own_run = [3., 8., 12.];
    for (at, order, price, runs) in [
        (95, "strategy.long, limit=120", 110., shared),
        (95, "strategy.long, limit=110", 110., shared),
        (95, "strategy.long, limit=100", 100., own_run),
        (110, "strategy.short, limit=100", 108., shared),
        (110, "strategy.short, limit=109", 109., own_run),
        // A reached stop is a market order, or activates its limit order.
        (95, "strategy.long, stop=90", 110., shared),
        (95, "strategy.long, stop=90, limit=100", 100., own_run),
        (110, "strategy.short, stop=111, limit=100", 108., shared),
        (110, "strategy.short, stop=111, limit=109", 109., own_run),
        // Not reached at the tick that places it.
        (95, "strategy.long, stop=104", 104., own_run),
        (95, "strategy.long, stop=100, limit=120", 100., own_run),
        (110, "strategy.long, limit=109", 109., own_run),
        // Only the stop is reached, and the limit is on the rest of the move.
        (110, "strategy.long, stop=105, limit=109", 109., own_run),
    ] {
        let outcome = placed_at(at, &format!("strategy.order(\"o\", {order})"), "");
        let position = if order.contains("short") { -1. } else { 1. };
        assert_runs(&outcome, &runs, &[0., position, position], order);
        assert_eq!(plot(&outcome, 3)[1], Some(price), "{order}");
    }
    let outcome = placed_at(95, "strategy.order(\"o\", strategy.long, limit=90)", "");
    assert_runs(&outcome, &shared, &[0.; 3], "limit=90");
}

/// `backtest_fill_limits_assumption` decides whether a limit is reached. A
/// limit at 95.05 needs 94.95 with ten ticks. The recorded price is the limit.
#[test]
fn a_limit_that_needs_more_ticks_is_not_reached() {
    for (ticks, limit, runs, average) in [
        (10, "95.05", [3., 7., 11.], None),
        // On the way to 110, and at 110 with the limit as its price.
        (5, "100", [3., 8., 12.], Some(100.)),
        (5, "120", [3., 7., 11.], Some(120.)),
    ] {
        let order = format!("strategy.order(\"o\", strategy.long, limit={limit})");
        let settings = format!(", backtest_fill_limits_assumption={ticks}");
        let outcome = placed_at(95, &order, &settings);
        assert_eq!(plot(&outcome, 0), some(&runs), "{limit}");
        assert_eq!(plot(&outcome, 3)[1], average, "{limit}");
    }
}

/// Slippage moves a stop or market fill, never a limit fill: 111 and 110.
#[test]
fn a_reached_stop_slips_and_a_reached_limit_does_not() {
    let orders = "strategy.order(\"A\", strategy.long, limit=120)
    strategy.order(\"B\", strategy.long, stop=90)";
    let outcome = placed_at(95, orders, ", slippage=100");
    assert_eq!(plot(&outcome, 3)[1], Some(110.5));
}

/// The position opens at 100 and the run at 95 or 110 places the exit.
#[test]
fn an_exit_that_is_reached_when_placed_waits_for_the_next_tick() {
    for (at, exit, price, comment) in [
        (95, "trail_price=90, trail_offset=0", 110., "trail"),
        // The trail starts at 95 and follows the price to 110.
        (95, "trail_price=90, trail_offset=200", 108., "trail"),
        // The look at 95 must not start a trail there.
        (95, "trail_price=100, trail_offset=1500", 95., ""),
        (95, "limit=1, stop=1000", 110., "tp"),
        (95, "stop=96", 110., "sl"),
        // The next tick, 108, is worse than the limit.
        (110, "limit=109", 109., "tp"),
        (110, "limit=109, stop=1000", 109., "tp"),
        (
            110,
            "limit=109, stop=1000, trail_price=1, trail_offset=0",
            109.,
            "tp",
        ),
    ] {
        let last = first_close(TICKS);
        let body = format!(
            "if n == {last}
    strategy.entry(\"L\", strategy.long)
if bar_index == 1 and close == {at}
    strategy.exit(\"X\", {exit}, comment_profit=\"tp\", comment_loss=\"sl\", comment_trailing=\"trail\")
"
        );
        let outcome = run_strategy_full(&counting(TICKS, &body), &LOW_FIRST);
        if comment.is_empty() {
            assert_eq!(trades(&outcome), [], "{exit}");
            continue;
        }
        assert_eq!(trades(&outcome), [(100., 1, price)], "{exit}");
        let trade = &outcome.strategy.as_ref().unwrap().trades[0];
        assert_eq!(trade.comment.as_deref(), Some(comment), "{exit}");
    }
}

/// A run between two ticks is at the price of the fill that caused it. An
/// order reached there fills at the end of the move, also on the closing tick.
#[test]
fn a_reached_order_from_a_run_between_ticks_fills_at_the_end_of_the_move() {
    // A fills at 109 between 110 and 108. The closing run sees B at 108.
    for price in ["", ", limit=120", ", limit=109", ", stop=1"] {
        let body = format!(
            "if bar_index == 1 and close == 110
    strategy.order(\"A\", strategy.long, limit=109)
if strategy.position_size == 1
    strategy.order(\"B\", strategy.long{price})
"
        );
        let outcome = run_strategy_full(&counting(FILLS_AND_TICKS, &body), &LOW_FIRST);
        assert_runs(&outcome, &[3., 8., 12.], &[0., 2., 2.], price);
        assert_eq!(plot(&outcome, 3)[1], Some(108.5), "{price}");
    }
    // A fills at 104 between 95 and 110.
    for (order, runs, position, average) in [
        // Runs at 104, 110 and the close.
        ("strategy.long, limit=120", [0., 3., 4.], 2., Some(107.)),
        ("strategy.long, limit=110", [0., 3., 4.], 2., Some(107.)),
        // 110 is worse than the limit, so the order rests. It fills at 109 on
        // the next move, or not at all.
        ("strategy.long, limit=109", [0., 3., 4.], 2., Some(106.5)),
        ("strategy.long, limit=105", [0., 2., 3.], 1., Some(104.)),
        // Not reached at 104. The next move starts at 110.
        ("strategy.short, limit=106", [0., 3., 4.], 0., None),
    ] {
        let body = format!(
            "if n == 0
    strategy.order(\"A\", strategy.long, stop=104)
if n == 1
    strategy.order(\"B\", {order})
"
        );
        let outcome = run_strategy_full(&counting(FILLS, &body), &LOW_FIRST);
        assert_runs(&outcome, &runs, &[0., position, position], order);
        assert_eq!(plot(&outcome, 3)[1], average, "{order}");
        if average.is_none() {
            assert_eq!(trades(&outcome), [(104., 1, 110.)]);
        }
    }
}

/// The run is between two ticks, and the end of the move is worse than the
/// exit's limit. A stop or trailing stop that is reached too still fills there.
#[test]
fn a_reached_stop_fills_at_the_end_of_the_move_beside_a_reached_limit() {
    // The paths are 100, 95, 110, 96 and 100, 105, 90, 104. The entry fills
    // between the last two ticks. The next bar opens at 120 or 80.
    let long = [
        (100., 100., 100., 100.),
        (100., 110., 95., 96.),
        (120., 125., 119., 121.),
    ];
    let short = [
        (100., 100., 100., 100.),
        (100., 105., 90., 104.),
        (80., 81., 75., 79.),
    ];
    for (direction, bars, at, entry, end, next, legs) in [
        (
            "long",
            long,
            110,
            105.,
            96.,
            120.,
            ["limit=100", "stop=1000", "trail_price=1, trail_offset=0"],
        ),
        (
            "short",
            short,
            90,
            95.,
            104.,
            80.,
            ["limit=100", "stop=1", "trail_price=1000, trail_offset=0"],
        ),
    ] {
        let [limit, stop, trail] = legs;
        for (exit, bar, price, comment) in [
            (stop.to_string(), 1, end, "sl"),
            (trail.to_string(), 1, end, "trail"),
            (format!("{limit}, {stop}"), 1, end, "sl"),
            (format!("{limit}, {trail}"), 1, end, "trail"),
            // The limit alone rests, also beside a stop that is not reached.
            (limit.to_string(), 2, next, "tp"),
            (format!("{limit}, stop={end}"), 2, next, "tp"),
        ] {
            let body = format!(
                "if bar_index == 1 and close == {at}
    strategy.entry(\"E\", strategy.{direction}, limit={entry})
if n == 7
    strategy.exit(\"X\", {exit}, comment_profit=\"tp\", comment_loss=\"sl\", comment_trailing=\"trail\")
"
            );
            let outcome = run_strategy_full(&counting(FILLS_AND_TICKS, &body), &bars);
            let what = format!("{direction} {exit}");
            assert_eq!(trades(&outcome), [(entry, bar, price)], "{what}");
            let trade = &outcome.strategy.as_ref().unwrap().trades[0];
            assert_eq!(trade.comment.as_deref(), Some(comment), "{what}");
        }
    }
}

/// An order from a run between two ticks that is not reached at the price of
/// that run does not fill on the rest of the move. If the end of the move
/// reaches it, it fills at the start of the next move and has its own run.
#[test]
fn an_order_reached_only_at_the_end_of_a_move_fills_with_the_next_move() {
    // The path is 100, 110, 90, 104. A fills at 99 on the way to 90, and B at 90.
    for (order, runs) in [
        ("limit=95", [3., 9., 13., 17.]),
        // Reached at 99, so it shares the run at 90.
        ("limit=99", [3., 8., 12., 16.]),
    ] {
        let body = format!(
            "if bar_index == 0
    strategy.order(\"A\", strategy.long, limit=99)
if n == 6
    strategy.order(\"B\", strategy.long, {order})
"
        );
        let outcome = run_strategy_full(&counting(FILLS_AND_TICKS, &body), &DOWN_LAST);
        assert_runs(&outcome, &runs, &[0., 2., 2., 2.], order);
        assert_eq!(plot(&outcome, 3)[1], Some(94.5), "{order}");
    }
}

/// Prices after the fill of a closing order are not part of its trade, and
/// those before it are.
#[test]
fn excursions_end_at_the_fill_of_a_reached_exit() {
    // Path 100, 110, 90, 104.
    for (settings, entry, condition, exit, trade, down, up) in [
        // At 110. The limit is on the way to 90.
        (
            FILLS_AND_TICKS,
            "",
            "close == 110",
            "limit=95",
            (100., 1, 95.),
            5.,
            10.,
        ),
        (
            FILLS_AND_TICKS,
            "",
            "close == 110",
            "stop=1000",
            (100., 1, 90.),
            10.,
            10.,
        ),
        // Between 110 and 90, at 99. The limit rests at 90 and fills later.
        (
            FILLS,
            ", limit=99",
            "strategy.position_size > 0",
            "limit=95",
            (99., 1, 95.),
            9.,
            0.,
        ),
        (
            FILLS,
            ", limit=99",
            "strategy.position_size > 0",
            "stop=1000",
            (99., 1, 90.),
            9.,
            0.,
        ),
    ] {
        let last = first_close(settings);
        let body = format!(
            "if n == {last}
    strategy.entry(\"L\", strategy.long{entry})
if bar_index == 1 and {condition}
    strategy.exit(\"X\", {exit})
plot(strategy.closedtrades.max_drawdown(0))
plot(strategy.closedtrades.max_runup(0))
plot(strategy.max_drawdown)
"
        );
        let outcome = run_strategy_full(&counting(settings, &body), &DOWN_LAST);
        assert_eq!(trades(&outcome), [trade], "{exit}");
        let last = |index| plot(&outcome, index)[3];
        assert_eq!((last(0), last(1)), (Some(down), Some(up)), "{exit}");
        assert_eq!(last(2), Some(down), "{exit}: account drawdown");
    }
}

/// The exit at 95 comes before the tick at 90, where the loss of an open
/// position would reach the limit. An exit that rests over that tick is late.
#[test]
fn a_risk_limit_acts_at_the_tick_after_a_reached_exit() {
    for (settings, entry, condition, price) in [
        (FILLS_AND_TICKS, "", "close == 110", 95.),
        (FILLS, ", limit=99", "strategy.position_size > 0", 90.),
    ] {
        let last = first_close(settings);
        let body = format!(
            "strategy.risk.max_drawdown(7, strategy.cash)
if n == {last}
    strategy.entry(\"L\", strategy.long{entry})
if bar_index == 1 and {condition}
    strategy.exit(\"X\", limit=95)
"
        );
        let outcome = run_strategy_full(&counting(settings, &body), &DOWN_LAST);
        assert_eq!(trades(&outcome)[0].2, price, "{condition}");
    }
}

/// Nothing trades at a missing price. The order waits for the next known one.
#[test]
fn a_reached_order_waits_when_the_next_price_is_missing() {
    let mut bars = DOWN_LAST;
    bars[1].2 = f64::NAN;
    // The path is now 100, missing, 110, 104. Stops of 105 are reached at 100
    // but not at 110, and still fill there: the move starts at 100.
    for order in [
        "strategy.order(\"S\", strategy.short, limit=1)",
        "strategy.order(\"S\", strategy.short, stop=1000)",
        "strategy.order(\"S\", strategy.short, stop=105)",
        "strategy.order(\"S\", strategy.short, stop=1000, limit=1)",
        "strategy.exit(\"S\", limit=1)",
        "strategy.exit(\"S\", stop=1000)",
        "strategy.exit(\"S\", stop=105)",
        "strategy.exit(\"S\", trail_price=1, trail_offset=0)",
    ] {
        let body = format!(
            "if bar_index == 0
    strategy.entry(\"L\", strategy.long)
if strategy.position_size > 0
    {order}
"
        );
        let outcome = run_strategy_full(&counting(FILLS, &body), &bars);
        assert_eq!(trades(&outcome), [(100., 1, 110.)], "{order}");
        let equity = &outcome.strategy.as_ref().unwrap().equity;
        assert!(equity.iter().all(|value| value.is_finite()), "{order}");
    }
}

/// A limit order that the open passes fills at the open, also when
/// `backtest_fill_limits_assumption` records the limit. Its run is at the
/// open, so an order of that run fills at the next tick.
#[test]
fn an_order_from_a_fill_in_an_opening_gap_waits_for_the_next_tick() {
    let bars = [
        (100., 100., 100., 100.),
        (100., 101., 99.5, 100.),
        (95., 112., 94., 106.),
        (106., 106., 106., 106.),
    ];
    for (settings, entry) in [(FILLS, 95.), (LIMIT_CHECK, 99.)] {
        for more in ["", TICKS] {
            for price in ["", ", stop=1000", ", limit=1"] {
                let last = first_close(more);
                let body = format!(
                    "if n == {last}
    strategy.entry(\"L\", strategy.long, limit=99)
if strategy.position_size > 0
    strategy.order(\"S\", strategy.short{price})
"
                );
                let outcome =
                    run_strategy_full(&counting(&format!("{settings}{more}"), &body), &bars);
                // With the assumption, a limit order records its limit.
                let exit = if entry == 99. && price == ", limit=1" {
                    1.
                } else {
                    94.
                };
                let what = format!("{settings}{more}{price}");
                assert_eq!(trades(&outcome), [(entry, 2, exit)], "{what}");
                let runs = if more.is_empty() {
                    [0., 1., 4., 5.]
                } else {
                    [3., 7., 11., 15.]
                };
                assert_eq!(plot(&outcome, 0), some(&runs), "{what}");
            }
        }
    }
}

/// An exit that waited for its entry was not placed by a run at the entry's
/// fill, so it can fill at the same price (assumed). A call in that run is a
/// new order.
#[test]
fn an_exit_that_waited_for_its_entry_can_fill_with_it() {
    for (settings, from_entry) in [("", ""), ("", "\"L\", "), (FILLS, "\"L\", ")] {
        for again in ["false", "strategy.position_size > 0"] {
            let body = format!(
                "if bar_index == 0
    strategy.entry(\"L\", strategy.long)
if bar_index == 0 or {again}
    strategy.exit(\"X\", {from_entry}stop=1000)
"
            );
            let outcome = run_strategy_full(&counting(settings, &body), &LOW_FIRST);
            // The children of the first call fill at the start of the move,
            // before the end of the move that the second call waits for.
            let exit = if again == "false" || settings.is_empty() {
                100.
            } else {
                95.
            };
            assert_eq!(trades(&outcome), [(100., 1, exit)], "{settings}{again}");
        }
    }
}

/// A call in the run at the entries' fill is a new order for the entry it names
/// only, also when another entry has an exit with the same id.
#[test]
fn a_call_for_another_entry_does_not_make_a_shared_exit_new() {
    for (named, stop, exit) in [("L", 1, 100.), ("M", 105, 110.)] {
        let body = format!(
            "if bar_index == 0
    strategy.entry(\"L\", strategy.long)
    strategy.entry(\"M\", strategy.long)
    strategy.exit(\"X\", \"M\", stop=105)
if strategy.opentrades == 2
    strategy.exit(\"X\", \"{named}\", stop={stop})
"
        );
        let settings = format!("{FILLS}, close_entries_rule=\"ANY\"");
        let outcome = run_strategy_full(&counting(&settings, &body), &DOWN_LAST);
        assert_eq!(trades(&outcome), [(100., 1, exit)], "{named}");
    }
}

/// If the entry fills between two ticks, the exit that waited for it fills when
/// the next move starts. After the last move of a bar that is the next open.
#[test]
fn an_exit_that_waited_for_an_entry_between_ticks_fills_with_the_next_move() {
    // The path is 100, 110, 90, 104, and the next open is 104.
    for (settings, entry, exit) in [
        ("limit=99", 99., 90.),
        ("stop=105", 105., 110.),
        ("limit=100", 100., 100.),
    ]
    .into_iter()
    .flat_map(|(order, entry, exit)| ["", FILLS].map(|s| ((s, order), entry, exit)))
    {
        let (settings, order) = settings;
        let body = format!(
            "if bar_index == 0
    strategy.entry(\"L\", strategy.long, {order})
    strategy.exit(\"X\", \"L\", stop=1000)
"
        );
        let outcome = run_strategy_full(&counting(settings, &body), &DOWN_LAST);
        assert_eq!(trades(&outcome), [(entry, 1, exit)], "{settings} {order}");
    }
    let mut gap = DOWN_LAST;
    gap[2] = (106., 112., 95., 106.);
    let body = "if bar_index == 1 and close == 90
    strategy.entry(\"L\", strategy.long, stop=95)
    strategy.exit(\"X\", \"L\", stop=1000)
";
    let outcome = run_strategy_full(&counting(TICKS, body), &gap);
    assert_eq!(trades(&outcome), [(95., 2, 106.)]);
}

/// A run that changes an order judges its new price at its own tick.
#[test]
fn a_changed_order_is_judged_at_the_tick_that_changes_it() {
    for (second, average) in [(120, Some(108.)), (90, None)] {
        let body = format!(
            "if bar_index == 1 and close == 95
    strategy.order(\"o\", strategy.long, limit=90)
if bar_index == 1 and close == 110
    strategy.order(\"o\", strategy.long, limit={second})
"
        );
        let outcome = run_strategy_full(&counting(TICKS, &body), &LOW_FIRST);
        assert_eq!(plot(&outcome, 3)[1], average, "limit={second}");
    }
}

/// Orders that fill on one tick do not cancel each other.
#[test]
fn reached_orders_of_one_group_fill_together() {
    let group = "oca_name=\"g\", oca_type=strategy.oca.cancel";
    for (first, second, position) in [
        ("", "", 2.),
        ("limit=120, ", "stop=90, ", 2.),
        ("", "limit=90, ", 1.),
    ] {
        let orders = format!(
            "strategy.order(\"A\", strategy.long, {first}{group})
    strategy.order(\"B\", strategy.long, {second}{group})"
        );
        let outcome = placed_at(95, &orders, "");
        assert_eq!(plot(&outcome, 2)[1], Some(position), "{first}{second}");
        assert_eq!(plot(&outcome, 3)[1], Some(110.), "{first}{second}");
    }
}

/// A live tick has no path from the tick before it. A limit that the next tick
/// passes waits until the price comes back.
#[test]
fn a_reached_order_from_a_live_tick_fills_on_the_next_tick() {
    let ticks = [
        tick(2, 105., false),
        tick(2, 107., false),
        tick(2, 104., false),
        tick(2, 106., true),
    ];
    let live = ", calc_on_every_tick=true";
    for (settings, price, average) in [
        (live, "", 107.),
        (live, ", limit=1000", 107.),
        (live, ", stop=1", 107.),
        (live, ", limit=106", 104.),
        (
            ", calc_on_every_tick=true, calc_on_order_fills=true",
            ", limit=1000",
            107.,
        ),
    ] {
        let body = format!(
            "if bar_index == 2 and close == 105\n    strategy.order(\"o\", strategy.long{price})\n"
        );
        for outcome in live_outcomes(&counting(settings, &body), &ticks) {
            assert_eq!(plot(&outcome, 3)[2], Some(average), "{settings}{price}");
        }
    }
}

/// No path is known between two bars or two live ticks. A stop that is not
/// reached any more at the new price rests, also with default settings.
#[test]
fn a_reached_stop_rests_if_a_gap_takes_the_price_back() {
    let bars = [
        (100., 100., 100., 100.),
        (100., 108., 99., 107.),
        (104., 105., 103., 104.),
        (104., 107., 103., 104.),
    ];
    for settings in ["", FILLS, TICKS] {
        for (order, average) in [
            ("stop=106", [None, None, None, Some(106.)]),
            ("stop=104", [None, None, Some(104.), Some(104.)]),
        ] {
            let body = format!(
                "if bar_index == 1 and close == 107
    strategy.order(\"o\", strategy.long, {order})
"
            );
            let outcome = run_strategy_full(&counting(settings, &body), &bars);
            assert_eq!(plot(&outcome, 3), average, "{settings} {order}");
        }
    }
    let ticks = [
        tick(2, 107., false),
        tick(2, 104., false),
        tick(2, 103., true),
    ];
    for (order, average) in [("stop=106", None), ("stop=104", Some(104.))] {
        let body = format!(
            "if bar_index == 2 and close == 107\n    strategy.order(\"o\", strategy.long, {order})\n"
        );
        for outcome in live_outcomes(&counting(", calc_on_every_tick=true", &body), &ticks) {
            assert_eq!(plot(&outcome, 3)[2], average, "live {order}");
        }
    }
}

/// `process_orders_on_close` asks for the fill on the same closing tick.
#[test]
fn the_close_pass_fills_a_reached_order_on_its_own_tick() {
    for price in ["", ", limit=1000", ", stop=1"] {
        let body = format!("if bar_index == 1\n    strategy.entry(\"L\", strategy.long{price})\n");
        for settings in [
            ", process_orders_on_close=true",
            ", process_orders_on_close=true, calc_on_order_fills=true",
        ] {
            let outcome = run_strategy_full(&counting(settings, &body), &LOW_FIRST);
            let entry = outcome.strategy.as_ref().unwrap();
            assert_eq!(entry.first_entry_price, Some(108.), "{settings}{price}");
            assert_eq!(entry.first_entry_bar, Some(1), "{settings}{price}");
        }
    }
}

/// The host can switch the setting on, also for a program that was saved.
#[test]
fn a_host_setting_and_a_saved_program_follow_the_same_rule() {
    let body = "if bar_index == 0
    strategy.entry(\"L\", strategy.long)
if strategy.position_size > 0
    strategy.order(\"S\", strategy.short, limit=1)
";
    let options = RunOptions {
        strategy: StrategyRunOverrides {
            calc_on_order_fills: Some(true),
            ..Default::default()
        },
        ..RunOptions::default()
    };
    let program = compile(&counting("", body));
    let saved = CsilProgram::from_json(&program.to_json()).unwrap();
    for program in [program, saved] {
        let outcome = run(&program, &ohlc_data(&DOWN_LAST), &options);
        assert_eq!(trades(&outcome), [(100., 1, 110.)]);
    }
}
