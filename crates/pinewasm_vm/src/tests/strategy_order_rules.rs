//! Which order fills first, how long a `strategy.exit` stays in force, and what
//! it closes.
//!
//! Every expected fill is worked out by hand from the bars. An entry of bar
//! `N` fills at the open of bar `N + 1`. A tick is 0.01.
use super::run_strategy;
use crate::StrategyOutcome;

type Bar = (f64, f64, f64, f64);
/// Entry id, entry price, exit price and quantity of a closed trade.
type Trade<'a> = (&'a str, f64, f64, f64);

const ANY: &str = ", close_entries_rule=\"ANY\"";

const fn flat(price: f64) -> Bar {
    (price, price, price, price)
}

/// The bars with every price `p` as `200 - p`.
fn mirrored(bars: &[Bar]) -> Vec<Bar> {
    bars.iter()
        .map(|(open, high, low, close)| (200.0 - open, 200.0 - low, 200.0 - high, 200.0 - close))
        .collect()
}

fn run_body(props: &str, body: &str, bars: &[Bar]) -> StrategyOutcome {
    let source = format!(
        "//@version=6\nstrategy(\"S\", initial_capital=100000, default_qty_value=1, pyramiding=5{props})\n{body}plot(close)\n"
    );
    run_strategy(&source, bars)
}

fn closed(outcome: &StrategyOutcome) -> Vec<Trade<'_>> {
    let trades = outcome.trades.iter();
    trades
        .map(|t| (t.entry_id.as_str(), t.entry_price, t.exit_price, t.qty))
        .collect()
}

/// `(exit id, exit price)` of each closed trade.
fn exits(outcome: &StrategyOutcome) -> Vec<(&str, f64)> {
    let trades = outcome.trades.iter();
    trades
        .map(|t| (t.exit_id.as_deref().unwrap_or(""), t.exit_price))
        .collect()
}

/// `calls` on one bar. Each call ends with a line break.
fn on(bar: usize, calls: &str) -> String {
    let calls: String = calls.lines().map(|call| format!("    {call}\n")).collect();
    format!("if bar_index == {bar}\n{calls}")
}

// The path of a bar.

/// The exit has a level on each side. The one that the path visits first fills.
#[test]
fn the_high_comes_first_only_if_the_open_is_nearer_to_it() {
    for (bar, long_exit) in [
        ((100.0, 110.0, 90.0, 100.0), 91.0),
        ((100.0, 109.99, 90.0, 100.0), 109.0),
        ((100.0, 110.0, 90.01, 100.0), 91.0),
    ] {
        for side in ["long", "short"] {
            let legs = if side == "long" {
                "limit=109, stop=91"
            } else {
                "limit=91, stop=109"
            };
            let body = on(
                0,
                &format!(
                    "strategy.entry(\"E\", strategy.{side})\nstrategy.exit(\"X\", \"E\", {legs})\n"
                ),
            );
            let outcome = run_body("", &body, &[flat(100.0), flat(100.0), bar, flat(100.0)]);
            assert_eq!(exits(&outcome), [("X", long_exit)], "{side} {bar:?}");
        }
    }
}

// A trailing stop without an offset.

/// The trail is activated at 103, or 97 for a short. A missing offset is 0.
#[test]
fn a_trail_without_an_offset_fills_at_its_activation_level() {
    // The price falls to 100.5 first and then rises to 105.
    let on_the_way = [
        flat(100.0),
        flat(100.0),
        (101.0, 105.0, 100.5, 104.0),
        flat(104.0),
    ];
    // The level is the high of the bar.
    let exact = [
        flat(100.0),
        flat(100.0),
        (101.0, 103.0, 100.5, 102.0),
        flat(102.0),
    ];
    // The open is better than the level.
    let gap = [
        flat(100.0),
        flat(100.0),
        (104.0, 106.0, 101.0, 105.0),
        flat(105.0),
    ];
    for (bars, fill) in [(on_the_way, 103.0), (exact, 103.0), (gap, 104.0)] {
        for offset in [
            // The compiler wants another leg beside a missing offset.
            ", loss=5000",
            ", trail_offset=0",
            ", trail_offset=float(na)",
            ", trail_offset=0.9",
        ] {
            for (side, level) in [
                ("long", "trail_points=300"),
                ("long", "trail_price=103"),
                ("short", "trail_points=300"),
                ("short", "trail_price=97"),
            ] {
                let body = format!(
                    "{}strategy.exit(\"X\", \"E\", {level}{offset})\n",
                    on(0, &format!("strategy.entry(\"E\", strategy.{side})\n"))
                );
                let (bars, fill) = if side == "long" {
                    (bars.to_vec(), fill)
                } else {
                    (mirrored(&bars), 200.0 - fill)
                };
                let outcome = run_body("", &body, &bars);
                assert_eq!(exits(&outcome), [("X", fill)], "{side} {level}{offset}");
            }
        }
    }
    // The level is not reached, or the offset is negative.
    let below = [
        flat(100.0),
        flat(100.0),
        (101.0, 102.99, 100.5, 102.0),
        flat(102.0),
    ];
    for (bars, offset) in [
        (below, ", trail_offset=0"),
        (on_the_way, ", trail_offset=-1"),
    ] {
        let body = on(
            0,
            &format!("strategy.entry(\"E\", strategy.long)\nstrategy.exit(\"X\", \"E\", trail_points=300{offset})\n"),
        );
        assert_eq!(exits(&run_body("", &body, &bars)), [], "{offset}");
    }
}

// Orders that fill on one move.

#[test]
fn orders_of_one_move_fill_as_the_price_reaches_them() {
    let entry = "strategy.entry(\"E\", strategy.long, qty=3)\n";
    let up = [
        flat(100.0),
        flat(100.0),
        (100.0, 110.0, 99.0, 110.0),
        flat(110.0),
    ];
    let legs = |legs: [&str; 3]| {
        let calls = ["P", "Q", "R"].iter().zip(legs);
        let calls: String = calls
            .map(|(id, leg)| format!("strategy.exit(\"{id}\", \"E\", qty=1, {leg})\n"))
            .collect();
        on(1, &calls)
    };
    let body = format!(
        "{}{}",
        on(0, entry),
        legs(["limit=106", "trail_price=103, trail_offset=0", "limit=109"])
    );
    let outcome = run_body("", &body, &up);
    assert_eq!(exits(&outcome), [("Q", 103.0), ("P", 106.0), ("R", 109.0)]);

    // The stops of a long on the way down from 100 to 90.
    let down = [
        flat(100.0),
        flat(100.0),
        (100.0, 101.0, 90.0, 90.0),
        flat(90.0),
    ];
    let body = format!(
        "{}{}",
        on(0, entry),
        legs(["stop=92", "stop=97", "stop=95"])
    );
    let outcome = run_body("", &body, &down);
    assert_eq!(exits(&outcome), [("Q", 97.0), ("R", 95.0), ("P", 92.0)]);

    // The same for entries: a stop at 104 and a limit at 103 that the price
    // passes on the way to its activation at 105 and reaches on the way back.
    let body = on(
        0,
        "strategy.order(\"SL\", strategy.long, stop=105, limit=103)\n\
         strategy.order(\"S\", strategy.long, stop=104)\n",
    );
    let bars = [flat(100.0), (100.0, 106.0, 99.5, 101.0), flat(101.0)];
    let close = format!("{body}{}", on(1, "strategy.close_all()\n"));
    assert_eq!(
        closed(&run_body("", &close, &bars)),
        [("S", 104.0, 101.0, 1.0), ("SL", 103.0, 101.0, 1.0)]
    );
}

/// At one price the older order fills first. A repeated call changes the waiting
/// exit, which keeps its place.
#[test]
fn orders_at_one_price_fill_in_the_order_of_their_creation() {
    let bars = [
        flat(100.0),
        flat(100.0),
        flat(100.0),
        (100.0, 110.0, 99.0, 110.0),
        flat(110.0),
    ];
    let exit =
        |id: &str, limit: u32| format!("strategy.exit(\"{id}\", \"E\", qty=1, limit={limit})\n");
    let entry = on(0, "strategy.entry(\"E\", strategy.long, qty=3)\n");
    let first = on(
        1,
        &format!("{}{}{}", exit("C", 105), exit("A", 105), exit("B", 105)),
    );
    let outcome = run_body("", &format!("{entry}{first}"), &bars);
    let order = [("C", 105.0), ("A", 105.0), ("B", 105.0)];
    assert_eq!(exits(&outcome), order);
    // `C` changes from 108 to 105 and is still the first one.
    let first = on(
        1,
        &format!("{}{}{}", exit("C", 108), exit("A", 105), exit("B", 105)),
    );
    let again = on(2, &exit("C", 105));
    let outcome = run_body("", &format!("{entry}{first}{again}"), &bars);
    assert_eq!(exits(&outcome), order);
    // A cancelled exit loses its place.
    let again = on(2, &format!("strategy.cancel(\"C\")\n{}", exit("C", 105)));
    let outcome = run_body("", &format!("{entry}{first}{again}"), &bars);
    let order = [("A", 105.0), ("B", 105.0), ("C", 105.0)];
    assert_eq!(exits(&outcome), order);
}

// One waiting order for each id.

#[test]
fn an_entry_call_changes_the_waiting_order_with_its_id() {
    let bars = [
        flat(100.0),
        flat(100.0),
        (99.0, 99.0, 89.0, 90.0),
        flat(90.0),
    ];
    let waiting = on(0, "strategy.entry(\"E\", strategy.long, qty=2, limit=90)\n");
    for (again, size, price) in [
        // The limit order becomes a market order, which fills at 99.
        ("strategy.entry(\"E\", strategy.long)\n", 1.0, 99.0),
        (
            "strategy.entry(\"E\", strategy.long, limit=95)\n",
            1.0,
            95.0,
        ),
        (
            "strategy.entry(\"E\", strategy.short, qty=3, stop=97)\n",
            -3.0,
            97.0,
        ),
        // An id that a filled order had is free, and so is another id.
        (
            "strategy.entry(\"F\", strategy.long, limit=93)\n",
            3.0,
            91.0,
        ),
    ] {
        let body = format!("{waiting}{}", on(1, again));
        let position = run_body("", &body, &bars).position;
        assert_eq!(
            (position.size, position.avg_price),
            (size, price),
            "{again}"
        );
    }
    let body = format!(
        "{}{}",
        on(0, "strategy.entry(\"E\", strategy.long)\n"),
        on(1, "strategy.entry(\"E\", strategy.long, limit=90)\n")
    );
    let position = run_body("", &body, &bars).position;
    assert_eq!((position.size, position.avg_price), (2.0, 95.0));
}

// How long a named exit stays in force.

#[test]
fn a_named_exit_ends_with_the_last_trade_and_order_of_its_entry() {
    let rise = (100.0, 106.0, 99.5, 100.0);
    let bars = [
        flat(100.0),
        flat(100.0),
        rise,
        flat(100.0),
        flat(100.0),
        rise,
        flat(100.0),
    ];
    let enter = "strategy.entry(\"E\", strategy.long)\n";
    let exit = "strategy.exit(\"X\", \"E\", limit=105)\n";
    // Bar 2 closes the trade, and nothing with the id waits. So the entry of
    // bar 3 gets no exit, and bar 5 does not close it.
    let body = format!("{}{}{}", on(0, enter), on(1, exit), on(3, enter));
    let outcome = run_body("", &body, &bars);
    assert_eq!(closed(&outcome), [("E", 100.0, 105.0, 1.0)]);
    assert_eq!(outcome.position.size, 1.0);

    // An order with the id waits at 95 while the trade closes. It gets the exit
    // on bar 3, and bar 5 closes it.
    let mut dip = bars;
    dip[3] = (100.0, 100.0, 94.0, 100.0);
    let add = "strategy.entry(\"E\", strategy.long, limit=95)\n";
    for calls in [format!("{exit}{add}"), format!("{add}{exit}")] {
        let body = format!("{}{}", on(0, enter), on(1, &calls));
        let outcome = run_body("", &body, &dip);
        let both = [("E", 100.0, 105.0, 1.0), ("E", 95.0, 105.0, 1.0)];
        assert_eq!(closed(&outcome), both, "{calls}");
    }

    // The only order with the id is cancelled, so the exit is gone too.
    for cancel in ["strategy.cancel(\"E\")\n", "strategy.cancel_all()\n"] {
        let body = format!(
            "{}{}",
            on(0, &format!("{add}{exit}")),
            on(1, &format!("{cancel}{enter}"))
        );
        let outcome = run_body("", &body, &bars);
        assert_eq!(closed(&outcome), [], "{cancel}");
        assert_eq!(outcome.position.size, 1.0, "{cancel}");
    }
}

/// An order with the same id that turns the position around does not get the exit
/// that was called for the trade before it. A call after the turn works as usual.
#[test]
fn a_named_exit_does_not_pass_to_an_order_that_reverses_its_entry() {
    let bars = [
        flat(100.0),
        flat(100.0),
        flat(100.0),
        (100.0, 106.0, 94.0, 100.0),
        flat(100.0),
        (100.0, 106.0, 94.0, 100.0),
    ];
    let enter = "strategy.entry(\"E\", strategy.long)\n";
    let reverse = "strategy.entry(\"E\", strategy.short)\n";
    let exit = "strategy.exit(\"X\", \"E\", profit=500, loss=500)\n";
    let turned = ("E", 100.0, 100.0, 1.0);
    // The exit is called before the reversing order, or on its bar while the
    // trade before it is still open.
    for first in [
        format!("{}{}", on(1, exit), on(1, reverse)),
        on(1, &format!("{reverse}{exit}")),
        on(0, exit) + &on(1, reverse),
    ] {
        let body = format!("{}{first}", on(0, enter));
        let outcome = run_body("", &body, &bars);
        assert_eq!(closed(&outcome), [turned], "{first}");
        assert_eq!(outcome.position.size, -1.0, "{first}");

        // On bar 5 the low is as near to the open as the high, so the path
        // visits the low first, where the short trade takes its profit.
        let body = format!("{body}{}", on(4, exit));
        let outcome = run_body("", &body, &bars);
        let both = [turned, ("E", 100.0, 95.0, 1.0)];
        assert_eq!(closed(&outcome), both, "{first}");
        assert_eq!(outcome.position.size, 0.0, "{first}");
    }
}

/// The long order waits with an exit, and a call on bar 1 turns it around. A long
/// order of bar 2 is a new one, which needs its own exit call.
#[test]
fn a_named_exit_ends_when_its_waiting_entry_changes_direction() {
    let bars = [
        flat(100.0),
        flat(100.0),
        flat(100.0),
        flat(100.0),
        (100.0, 106.0, 94.0, 100.0),
        flat(100.0),
    ];
    let long = "strategy.entry(\"E\", strategy.long, limit=50)\n";
    let turn = "strategy.entry(\"E\", strategy.short, limit=150)\n";
    let again = "strategy.entry(\"E\", strategy.long)\n";
    let exit = "strategy.exit(\"X\", \"E\", profit=500)\n";
    let first = on(0, &format!("{long}{exit}"));
    for (turned, size) in [(on(1, turn), 1.0), (String::new(), 0.0)] {
        let body = format!("{first}{turned}{}", on(2, again));
        let outcome = run_body("", &body, &bars);
        assert_eq!(outcome.position.size, size, "{body}");
    }
}

// Which exits an entry gets.

/// The entry has 4 contracts. The exits ask for more than that.
#[test]
fn an_entry_goes_to_the_exits_that_name_it_first() {
    let bars = [
        flat(100.0),
        flat(100.0),
        (100.0, 110.0, 99.0, 110.0),
        flat(110.0),
    ];
    let enter = "strategy.entry(\"E\", strategy.long, qty=4)\n";
    let all = "strategy.exit(\"U\", qty=3, limit=105)\n";
    let named = "strategy.exit(\"N\", \"E\", qty=3, limit=106)\n";
    let other = "strategy.exit(\"M\", \"E\", qty=3, limit=107)\n";
    for (calls, fills) in [
        (format!("{all}{named}"), [(105.0, 1.0), (106.0, 3.0)]),
        (format!("{named}{all}"), [(105.0, 1.0), (106.0, 3.0)]),
        // Of two that name it, the first call comes first, also if it is
        // repeated after the other one.
        (format!("{all}{named}{other}"), [(106.0, 3.0), (107.0, 1.0)]),
        (format!("{all}{other}{named}"), [(106.0, 1.0), (107.0, 3.0)]),
        (
            format!("{named}{other}{named}"),
            [(106.0, 3.0), (107.0, 1.0)],
        ),
    ] {
        let outcome = run_body("", &on(0, &format!("{enter}{calls}")), &bars);
        let trades: Vec<_> = closed(&outcome).iter().map(|t| (t.2, t.3)).collect();
        assert_eq!(trades, fills, "{calls}");
    }
}

// An exit fills once for each entry.

#[test]
fn an_exit_that_has_filled_does_not_close_another_part() {
    let rise = (100.0, 106.0, 99.5, 100.0);
    let bars = [
        flat(100.0),
        flat(100.0),
        rise,
        flat(100.0),
        rise,
        rise,
        flat(100.0),
    ];
    let fall = mirrored(&bars);
    for props in [
        "",
        ANY,
        ", calc_on_order_fills=true",
        ", process_orders_on_close=true",
    ] {
        for (side, bars, level) in [("long", &bars[..], 105), ("short", &fall[..], 95)] {
            for size in ["qty=1", "qty_percent=25"] {
                let enter = format!("strategy.entry(\"E\", strategy.{side}, qty=4)\n");
                let exit =
                    |id: &str| format!("strategy.exit(\"{id}\", \"E\", {size}, limit={level})\n");
                let price = f64::from(level);
                let part = ("E", 100.0, price, 1.0);
                // The call on every bar closes one contract on bar 2.
                let body = format!("{}{}", on(0, &enter), exit("X"));
                let outcome = run_body(props, &body, bars);
                assert_eq!(closed(&outcome), [part], "{props} {side} {size}");
                assert_eq!(outcome.position.size.abs(), 3.0);
                // So does one that is cancelled and called again after that.
                let again =
                    body.clone() + &on(3, &format!("strategy.cancel(\"X\")\n{}", exit("X")));
                let outcome = run_body(props, &again, bars);
                assert_eq!(closed(&outcome), [part], "{props} {side} {size}");
                // Another id closes another part.
                let body = format!("{body}{}", on(3, &exit("Y")));
                let outcome = run_body(props, &body, bars);
                assert_eq!(closed(&outcome).len(), 2, "{props} {side} {size}");
                let trades: Vec<_> = exits(&outcome);
                assert_eq!(trades, [("X", price), ("Y", price)], "{props} {side}");
            }
        }
    }
    // A new entry with the same id gets the exit again. It fills on bar 4.
    let body = format!(
        "{}{}strategy.exit(\"X\", \"E\", qty=1, limit=105)\n",
        on(0, "strategy.entry(\"E\", strategy.long, qty=4)\n"),
        on(3, "strategy.entry(\"E\", strategy.long, qty=2)\n")
    );
    for (props, trades) in [
        ("", [("E", 100.0, 105.0, 1.0), ("E", 100.0, 105.0, 1.0)]),
        (ANY, [("E", 100.0, 105.0, 1.0), ("E", 100.0, 105.0, 1.0)]),
    ] {
        let outcome = run_body(props, &body, &bars);
        assert_eq!(closed(&outcome), trades, "{props}");
        assert_eq!(outcome.position.size, 4.0, "{props}");
    }
}

// Exits follow the filled entry order, and FIFO closes the oldest trade.

/// `A` enters at 100 and 99, and `B` at 99.5 between them. The exits of `A` are
/// at 104 and 103, and the one of `B` is at 102.5.
fn ladder(extra: &str, side: &str) -> String {
    let enter = |id: &str| format!("strategy.entry(\"{id}\", strategy.{side})\n");
    format!(
        "{}{}{}strategy.exit(\"XA\", \"A\", profit=400)\nstrategy.exit(\"XB\", \"B\", profit=300)\n{extra}",
        on(0, &enter("A")),
        on(1, &enter("B")),
        on(2, &enter("A"))
    )
}

const LADDER: [Bar; 7] = [
    flat(100.0),
    flat(100.0),
    flat(99.5),
    flat(99.0),
    (99.0, 103.2, 98.5, 103.2),
    (103.2, 104.5, 103.0, 104.0),
    flat(104.0),
];

#[test]
fn an_exit_waits_for_its_own_entry_while_the_oldest_trade_closes() {
    let fifo = [
        ("A", 100.0, 102.5, 1.0),
        ("B", 99.5, 103.0, 1.0),
        ("A", 99.0, 104.0, 1.0),
    ];
    let outcome = run_body("", &ladder("", "long"), &LADDER);
    assert_eq!(closed(&outcome), fifo);
    assert_eq!(
        exits(&outcome),
        [("XB", 102.5), ("XA", 103.0), ("XA", 104.0)]
    );
    // After bar 4 the youngest trade is open, and the exit at 104 waits.
    let outcome = run_body("", &ladder("", "long"), &LADDER[..5]);
    assert_eq!(closed(&outcome), fifo[..2]);
    let position = (outcome.position.size, outcome.position.avg_price);
    assert_eq!(position, (1.0, 99.0));

    // With "ANY" each exit closes the trade of its entry.
    let any = [
        ("B", 99.5, 102.5, 1.0),
        ("A", 99.0, 103.0, 1.0),
        ("A", 100.0, 104.0, 1.0),
    ];
    let outcome = run_body(ANY, &ladder("", "long"), &LADDER);
    assert_eq!(closed(&outcome), any);

    let outcome = run_body("", &ladder("", "short"), &mirrored(&LADDER));
    let short = fifo.map(|(id, entry, exit, qty)| (id, 200.0 - entry, 200.0 - exit, qty));
    assert_eq!(closed(&outcome), short);
}

/// `A`, `B` and `C` enter at 100, 99.5 and 99. Their exits are at 104.5, 102.5
/// and 103. Extra calculations change nothing.
#[test]
fn extra_calculations_keep_the_exits_of_each_entry() {
    let body = format!(
        "{}strategy.exit(\"XA\", \"A\", profit=450)\nstrategy.exit(\"XB\", \"B\", profit=300)\n\
         strategy.exit(\"XC\", \"C\", profit=400)\n",
        on(
            0,
            "strategy.entry(\"A\", strategy.long)\nstrategy.entry(\"B\", strategy.long, limit=99.5)\n\
             strategy.entry(\"C\", strategy.long, limit=99)\n"
        ).replace("== 0", "== 0 and strategy.opentrades == 0")
    );
    for (rule, trades) in [
        (
            "",
            [
                ("A", 100.0, 102.5, 1.0),
                ("B", 99.5, 103.0, 1.0),
                ("C", 99.0, 104.5, 1.0),
            ],
        ),
        (
            ANY,
            [
                ("B", 99.5, 102.5, 1.0),
                ("C", 99.0, 103.0, 1.0),
                ("A", 100.0, 104.5, 1.0),
            ],
        ),
    ] {
        for props in [
            "",
            ", calc_on_order_fills=true",
            ", calc_on_every_history_tick=true",
            ", calc_on_order_fills=true, calc_on_every_history_tick=true",
        ] {
            let outcome = run_body(&format!("{rule}{props}"), &body, &LADDER);
            assert_eq!(closed(&outcome), trades, "{rule}{props}");
        }
    }
}

/// The same entries, filled at the close of their own bar.
#[test]
fn exits_follow_their_entries_with_process_orders_on_close() {
    let mut bars = LADDER.to_vec();
    bars.remove(0);
    let outcome = run_body(", process_orders_on_close=true", &ladder("", "long"), &bars);
    assert_eq!(
        closed(&outcome),
        [
            ("A", 100.0, 102.5, 1.0),
            ("B", 99.5, 103.0, 1.0),
            ("A", 99.0, 104.0, 1.0),
        ]
    );
}

/// An order on bar 3 fills at 99 on bar 4 and closes the trade from 100.
#[test]
fn other_closing_orders_take_from_the_exits_of_an_entry() {
    for (close, rest) in [
        // The entry `B` is done. The exits of `A` close the two other trades.
        (
            "strategy.close(\"B\")\n",
            [("B", 99.5, 103.0, 1.0), ("A", 99.0, 104.0, 1.0)],
        ),
        // The older one of `A` is done, which had the exit at 104.
        (
            "strategy.close(\"A\", qty=1)\n",
            [("B", 99.5, 102.5, 1.0), ("A", 99.0, 103.0, 1.0)],
        ),
        // An order without an entry takes from the oldest entry.
        (
            "strategy.order(\"R\", strategy.short, qty=1)\n",
            [("B", 99.5, 102.5, 1.0), ("A", 99.0, 103.0, 1.0)],
        ),
    ] {
        let body = ladder(&on(3, close), "long");
        let outcome = run_body("", &body, &LADDER);
        let trades = [("A", 100.0, 99.0, 1.0), rest[0], rest[1]];
        assert_eq!(closed(&outcome), trades, "{close}");
        assert_eq!(outcome.position.size, 0.0, "{close}");
    }
}

/// A trade can lose a part to the exit of another entry, and two entries can
/// have their exits on one trade.
#[test]
fn exits_of_parts_close_parts_of_the_oldest_trade() {
    let enter =
        |id: &str, qty: u32| format!("strategy.entry(\"{id}\", strategy.long, qty={qty})\n");
    let bars = [
        flat(100.0),
        flat(100.0),
        flat(99.0),
        (99.0, 102.5, 98.5, 102.5),
        (102.5, 104.5, 102.0, 104.0),
        flat(104.0),
    ];
    let exits =
        "strategy.exit(\"XA\", \"A\", limit=104)\nstrategy.exit(\"XB\", \"B\", limit=102)\n";
    // `B` takes one of the two contracts of `A`. The exit of `A` still has two.
    let body = format!("{}{}{exits}", on(0, &enter("A", 2)), on(1, &enter("B", 1)));
    let outcome = run_body("", &body, &bars);
    let trades = [
        ("A", 100.0, 102.0, 1.0),
        ("A", 100.0, 104.0, 1.0),
        ("B", 99.0, 104.0, 1.0),
    ];
    assert_eq!(closed(&outcome), trades);
    // `B` takes the trade of `A` and two of its own three. The rest of that
    // trade goes to the exit of `A`.
    let body = format!("{}{}{exits}", on(0, &enter("A", 1)), on(1, &enter("B", 3)));
    let outcome = run_body("", &body, &bars);
    let trades = [
        ("A", 100.0, 102.0, 1.0),
        ("B", 99.0, 102.0, 2.0),
        ("B", 99.0, 104.0, 1.0),
    ];
    assert_eq!(closed(&outcome), trades);
}

/// 19 contracts cost 1,900, so the margin is 950 of 1,000. At 90 the equity is
/// 810 and the margin 855. The 45 that are missing are one contract, and a
/// margin call closes four times as much.
#[test]
fn a_margin_call_takes_from_the_exit_of_the_oldest_entry() {
    let source = format!(
        "//@version=6\nstrategy(\"S\", initial_capital=1000, pyramiding=2, margin_long=50)\n{}{}\
         strategy.exit(\"XA\", \"A\", limit=110)\nstrategy.exit(\"XB\", \"B\", limit=120)\nplot(close)\n",
        on(0, "strategy.entry(\"A\", strategy.long, qty=10)\n"),
        on(1, "strategy.entry(\"B\", strategy.long, qty=9)\n")
    );
    let bars = [
        flat(100.0),
        flat(100.0),
        flat(100.0),
        (100.0, 100.0, 90.0, 100.0),
        (100.0, 111.0, 99.0, 111.0),
        (111.0, 121.0, 110.5, 121.0),
        flat(121.0),
    ];
    let outcome = run_strategy(&source, &bars);
    let trades = [
        ("A", 100.0, 90.0, 4.0),
        ("A", 100.0, 110.0, 6.0),
        ("B", 100.0, 120.0, 9.0),
    ];
    assert_eq!(closed(&outcome), trades);
}

/// A close of the whole position lists its trades by entry id and then by age
/// with "ANY", and by age only with "FIFO".
#[test]
fn close_all_lists_the_trades_by_entry_id_with_any() {
    let bars = [
        flat(100.0),
        flat(100.0),
        flat(101.0),
        flat(102.0),
        flat(103.0),
    ];
    let enter = |id: &str| format!("strategy.entry(\"{id}\", strategy.long)\n");
    for close in [
        "strategy.close_all()",
        "strategy.close_all(immediately=true)",
    ] {
        let body = format!(
            "{}{}{}{}",
            on(0, &enter("B")),
            on(1, &enter("A")),
            on(2, &enter("B")),
            on(3, close)
        );
        for (props, entries) in [
            ("", [("B", 100.0), ("A", 101.0), ("B", 102.0)]),
            (ANY, [("A", 101.0), ("B", 100.0), ("B", 102.0)]),
        ] {
            let outcome = run_body(props, &body, &bars);
            let trades: Vec<_> = closed(&outcome).iter().map(|t| (t.0, t.1)).collect();
            assert_eq!(trades, entries, "{close} {props}");
            assert_eq!(outcome.position.size, 0.0);
        }
    }
}
