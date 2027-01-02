//! `strategy.exit` calls that share one exit id. A call with `from_entry`
//! changes only the exits of the entries it names, and a call without it
//! changes the exits of every entry. The rules come from the Pine manual:
//! <https://www.tradingview.com/pine-script-docs/concepts/strategies/#strategyexit>
//!
//! Every expected fill is worked out by hand from the bars. An entry of bar
//! `N` fills at the open of bar `N + 1`.
use super::run_strategy;
use crate::StrategyOutcome;

type Bar = (f64, f64, f64, f64);

/// A long from 100 falls through 95 on bar 2.
const FALL: [Bar; 5] = [
    (100.0, 100.0, 100.0, 100.0),
    (100.0, 101.0, 99.0, 100.0),
    (100.0, 100.5, 94.0, 94.5),
    (94.5, 95.0, 90.0, 91.0),
    (91.0, 92.0, 90.0, 91.0),
];

/// The best price of a long is 110 on bar 2, and bar 3 falls to 101.
const RISE: [Bar; 5] = [
    (100.0, 100.0, 100.0, 100.0),
    (100.0, 101.0, 99.5, 100.5),
    (102.0, 110.0, 102.0, 108.0),
    (108.0, 108.0, 101.0, 102.0),
    (102.0, 102.0, 102.0, 102.0),
];

/// `A` enters at 100 on bar 1 and `B` at 104 on bar 2. Bar 3 reaches 101 and
/// bar 4 reaches 95.
const TWO_TRADES: [Bar; 6] = [
    (100.0, 100.0, 100.0, 100.0),
    (100.0, 101.0, 99.5, 100.0),
    (104.0, 105.0, 103.0, 104.0),
    (104.0, 104.0, 100.5, 102.0),
    (102.0, 102.0, 94.0, 95.0),
    (95.0, 95.0, 95.0, 95.0),
];

const ENTER_TWO: &str = "if bar_index == 0\n    strategy.entry(\"A\", strategy.long)\n\
    if bar_index == 1\n    strategy.entry(\"B\", strategy.long)\n";
const ANY: &str = ", pyramiding=3, close_entries_rule=\"ANY\"";
const FIFO: &str = ", pyramiding=3";

/// The bars with every price `p` as `200 - p`.
fn mirrored(bars: &[Bar]) -> Vec<Bar> {
    bars.iter()
        .map(|(open, high, low, close)| (200.0 - open, 200.0 - low, 200.0 - high, 200.0 - close))
        .collect()
}

fn run_body(props: &str, body: &str, bars: &[Bar]) -> StrategyOutcome {
    let source = format!(
        "//@version=6\nstrategy(\"S\", initial_capital=10000, default_qty_value=1{props})\n{body}plot(close)\n"
    );
    run_strategy(&source, bars)
}

fn exit_fills(outcome: &StrategyOutcome) -> Vec<(u32, f64)> {
    let trades = outcome.trades.iter();
    trades.map(|t| (t.exit_bar, t.exit_price)).collect()
}

/// `(entry id, exit bar, exit price)` of every closed trade.
fn closed(outcome: &StrategyOutcome) -> Vec<(&str, u32, f64)> {
    let trades = outcome.trades.iter();
    trades
        .map(|t| (t.entry_id.as_str(), t.exit_bar, t.exit_price))
        .collect()
}

fn exit(id: &str, entry: &str, legs: &str) -> String {
    format!("strategy.exit(\"{id}\", \"{entry}\", {legs})\n")
}

/// Both orders of two calls.
fn both_orders(first: &str, second: &str) -> [String; 2] {
    [format!("{first}{second}"), format!("{second}{first}")]
}

/// `lines` indented under `if condition`.
fn when(condition: &str, lines: &str) -> String {
    let lines: String = lines.lines().map(|line| format!("    {line}\n")).collect();
    format!("if {condition}\n{lines}")
}

/// A long and a short strategy with one exit id for both sides and calls on
/// every bar. The call for the side that is not open does nothing.
#[test]
fn one_exit_id_serves_a_long_and_a_short_entry() {
    let cases = [
        ("long", "stop=95", "stop=105", FALL.to_vec(), (2, 95.0)),
        ("short", "stop=95", "stop=105", mirrored(&FALL), (2, 105.0)),
        ("long", "loss=500", "loss=500", FALL.to_vec(), (2, 95.0)),
        ("short", "loss=500", "loss=500", mirrored(&FALL), (2, 105.0)),
        ("long", "limit=105", "limit=95", mirrored(&FALL), (2, 105.0)),
        ("short", "limit=105", "limit=95", FALL.to_vec(), (2, 95.0)),
        (
            "long",
            "profit=500",
            "profit=500",
            mirrored(&FALL),
            (2, 105.0),
        ),
        (
            "short",
            "profit=500",
            "profit=500",
            FALL.to_vec(),
            (2, 95.0),
        ),
        (
            "long",
            "stop=95, limit=120",
            "stop=105, limit=80",
            FALL.to_vec(),
            (2, 95.0),
        ),
        (
            "short",
            "stop=95, limit=120",
            "stop=105, limit=80",
            mirrored(&FALL),
            (2, 105.0),
        ),
        (
            "long",
            "trail_points=100, trail_offset=300",
            "trail_points=100, trail_offset=300",
            RISE.to_vec(),
            (3, 107.0),
        ),
        (
            "short",
            "trail_points=100, trail_offset=300",
            "trail_points=100, trail_offset=300",
            mirrored(&RISE),
            (3, 93.0),
        ),
        (
            "long",
            "loss=2000, trail_price=101, trail_offset=300",
            "loss=2000, trail_price=99, trail_offset=300",
            RISE.to_vec(),
            (3, 107.0),
        ),
    ];
    for (side, long, short, bars, fill) in &cases {
        let id = if *side == "long" { "Long" } else { "Short" };
        let entry = when(
            "bar_index == 0",
            &format!("strategy.entry(\"{id}\", strategy.{side})"),
        );
        for calls in both_orders(&exit("X", "Long", long), &exit("X", "Short", short)) {
            for props in [
                "",
                ", calc_on_order_fills=true",
                ", calc_on_every_tick=true",
                ", process_orders_on_close=true",
            ] {
                let outcome = run_body(props, &format!("{entry}{calls}"), bars);
                assert_eq!(exit_fills(&outcome), [*fill], "{side}{props}: {calls}");
                assert_eq!(outcome.position.size, 0.0, "{side}{props}: {calls}");
            }
        }
    }
}

#[test]
fn two_trades_keep_their_own_exit() {
    let calls = both_orders(&exit("X", "A", "stop=95"), &exit("X", "B", "stop=101"));
    for calls in calls {
        for calls in [calls.clone(), when("bar_index == 2", &calls)] {
            let body = format!("{ENTER_TWO}{calls}");
            let outcome = run_body(ANY, &body, &TWO_TRADES);
            assert_eq!(
                closed(&outcome),
                [("B", 3, 101.0), ("A", 4, 95.0)],
                "{calls}"
            );
        }
        // Each entry keeps its exit, and the first trade closes first.
        let outcome = run_body(FIFO, &format!("{ENTER_TWO}{calls}"), &TWO_TRADES);
        assert_eq!(
            closed(&outcome),
            [("A", 3, 101.0), ("B", 4, 95.0)],
            "FIFO: {calls}"
        );
    }
}

/// Calls on the first bar only, before any entry fills.
#[test]
fn exits_wait_for_the_entry_they_name() {
    let bars = [
        (100.0, 100.0, 100.0, 100.0),
        (100.0, 101.0, 99.0, 100.0),
        (100.0, 100.0, 97.0, 98.0),
        (98.0, 98.0, 94.0, 94.5),
        (94.5, 103.0, 94.0, 102.5),
        (102.5, 106.0, 102.0, 105.5),
        (105.0, 105.0, 105.0, 105.0),
    ];
    let long = "strategy.entry(\"Long\", strategy.long, limit=98)\n";
    let short = "strategy.entry(\"Short\", strategy.short, limit=102)\n";
    for calls in both_orders(
        &exit("X", "Long", "stop=95"),
        &exit("X", "Short", "stop=105"),
    ) {
        let run = |entries: &str| {
            let body = when("bar_index == 0", &format!("{entries}{calls}"));
            run_body("", &body, &bars)
        };
        let outcome = run(long);
        assert_eq!(closed(&outcome), [("Long", 3, 95.0)], "{calls}");
        let outcome = run(&format!("{long}{short}"));
        let both = [("Long", 3, 95.0), ("Short", 5, 105.0)];
        assert_eq!(closed(&outcome), both, "{calls}");
        assert_eq!(outcome.trades[1].entry_price, 102.0);
        // No entry waits, so nothing is kept for the entry of the next bar.
        let body = format!(
            "{}{}",
            when("bar_index == 0", &calls),
            when("bar_index == 1", "strategy.entry(\"Long\", strategy.long)")
        );
        let outcome = run_body("", &body, &bars);
        assert_eq!(closed(&outcome), [], "{calls}");
        assert_eq!(outcome.position.size, 1.0);
    }
}

/// The last call that reaches a trade or a waiting entry decides.
#[test]
fn calls_with_and_without_from_entry_share_an_id() {
    let all = "strategy.exit(\"X\", stop=95)\n";
    let named = exit("X", "B", "stop=101");
    // B is a trade on bar 2 and a waiting entry on bar 1.
    for bar in ["bar_index == 2", "bar_index == 1", "bar_index >= 1", "true"] {
        let run = |calls: String| {
            let body = format!("{ENTER_TWO}{}", when(bar, &calls));
            run_body(ANY, &body, &TWO_TRADES)
        };
        let outcome = run(format!("{all}{named}"));
        let own = [("B", 3, 101.0), ("A", 4, 95.0)];
        assert_eq!(closed(&outcome), own, "{bar}");
        let outcome = run(format!("{named}{all}"));
        // Both fill at 95, in the order in which the exits were created. On bar
        // 2 the first call creates the one of B.
        let mut shared = [("A", 4, 95.0), ("B", 4, 95.0)];
        if bar == "bar_index == 2" {
            shared.reverse();
        }
        assert_eq!(closed(&outcome), shared, "{bar}");
    }
}

/// A call without `from_entry` ends when the position closes. An entry that
/// fills later than that keeps the exit that names it.
#[test]
fn a_named_exit_outlives_a_later_call_that_ends_first() {
    let named = exit("X", "Short", "stop=105");
    let bars = [
        (100.0, 100.0, 100.0, 100.0),
        (100.0, 101.0, 99.0, 100.0),
        (100.0, 101.0, 99.0, 100.0),
        (100.0, 101.0, 99.0, 100.0),
        (100.0, 107.0, 99.0, 106.0),
        (106.0, 106.0, 106.0, 106.0),
    ];
    // The short entry closes the long trade that the last call reaches. The
    // last call would close the short trade at 103, or never.
    for legs in ["stop=103", "stop=float(na)"] {
        for calls in both_orders(&named, &format!("strategy.exit(\"X\", {legs})\n")) {
            let body = format!(
                "if bar_index == 0\n    strategy.entry(\"Long\", strategy.long)\n{}",
                when(
                    "bar_index == 2",
                    &format!("strategy.entry(\"Short\", strategy.short)\n{calls}")
                )
            );
            let outcome = run_body("", &body, &bars);
            let both = [("Long", 3, 100.0), ("Short", 4, 105.0)];
            assert_eq!(closed(&outcome), both, "{calls}");
        }
    }
    // Both entries wait while flat. The last call reaches the long trade and
    // ends with it.
    let bars = [
        (100.0, 100.0, 100.0, 100.0),
        (100.0, 101.0, 99.0, 100.0),
        (100.0, 100.0, 97.0, 98.0),
        (98.0, 98.0, 94.0, 94.5),
        (94.5, 103.0, 94.0, 102.5),
        (102.5, 106.0, 102.0, 105.5),
        (105.0, 105.0, 105.0, 105.0),
    ];
    let long = exit("X", "Long", "stop=95");
    let calls = format!(
        "strategy.entry(\"Long\", strategy.long, limit=98)\n\
        strategy.entry(\"Short\", strategy.short, limit=102)\n\
        {long}{named}strategy.exit(\"X\", loss=350)\n"
    );
    let outcome = run_body("", &when("bar_index == 0", &calls), &bars);
    let both = [("Long", 3, 94.5), ("Short", 5, 105.0)];
    assert_eq!(closed(&outcome), both);
}

/// Each call reserves its part of a trade, and a later call gets what is left.
/// When an entry fills, the exits that name it come first, then the others, each
/// kind in the order of the first calls.
#[test]
fn waiting_exits_reserve_by_kind_and_first_call() {
    let bars = [
        (100.0, 100.0, 100.0, 100.0),
        (100.0, 101.0, 99.0, 100.0),
        (100.0, 106.0, 99.5, 104.0),
        (104.0, 104.0, 94.0, 95.0),
        (95.0, 95.0, 95.0, 95.0),
    ];
    let entry = when(
        "bar_index == 0",
        "strategy.entry(\"Long\", strategy.long, qty=4)",
    );
    let other = exit("SL", "Short", "stop=105");
    let split = [(2, 105.0, 2.0), (3, 95.0, 2.0)];
    let check = |bar: &str, calls: &str, fills: &[(u32, f64, f64)]| {
        let body = format!("{entry}{}", when(bar, calls));
        let outcome = run_body("", &body, &bars);
        let trades = outcome.trades.iter();
        let closed: Vec<_> = trades.map(|t| (t.exit_bar, t.exit_price, t.qty)).collect();
        assert_eq!(closed, fills, "{body}");
    };
    let whole = [(3, 95.0, 4.0)];
    for (named, target, stop) in [
        (None, "", ""),
        (Some("stop"), "", "\"Long\", "),
        (Some("target"), "\"Long\", ", ""),
    ] {
        let fills = |first: &str| match named.unwrap_or(first) {
            "target" => &split[..],
            _ => &whole[..],
        };
        let target = format!("strategy.exit(\"TP\", {target}qty_percent=50, limit=105)\n");
        let stop = format!("strategy.exit(\"SL\", {stop}stop=95)\n");
        let (first, last) = (
            format!("{target}{stop}{other}"),
            format!("{stop}{other}{target}"),
        );
        // The trade is open, so the first call takes its part first.
        check("bar_index == 1", &first, &split);
        check("bar_index == 1", &last, &whole);
        for bar in ["bar_index == 0", "true"] {
            check(bar, &first, fills("target"));
            check(bar, &last, fills("stop"));
        }
        // A repeated call keeps the place of the first one.
        let repeated = format!("strategy.exit(\"SL\", stop=80)\n{target}{stop}");
        check("bar_index == 0", &repeated, fills("stop"));
    }
}

/// A named call without a price or a size takes the exit from its own entry,
/// also from one that still waits, and from no other.
#[test]
fn a_named_call_without_an_order_removes_only_its_own_exit() {
    let all = "strategy.exit(\"X\", stop=95)\n";
    let each = format!("{}{}", exit("X", "A", "stop=95"), exit("X", "B", "stop=95"));
    for bar in ["bar_index == 2", "bar_index == 1"] {
        for first in [all, &each] {
            for legs in ["stop=float(na)", "stop=95, qty=0"] {
                let calls = format!("{first}{}", exit("X", "B", legs));
                let body = format!("{ENTER_TWO}{}", when(bar, &calls));
                let outcome = run_body(ANY, &body, &TWO_TRADES);
                assert_eq!(closed(&outcome), [("A", 4, 95.0)], "{bar}: {calls}");
                assert_eq!(outcome.position.size, 1.0, "{bar}: {calls}");
            }
        }
    }
}

#[test]
fn an_unnamed_exit_still_serves_later_entries() {
    let bars = [
        TWO_TRADES[0],
        TWO_TRADES[1],
        TWO_TRADES[2],
        (104.0, 104.0, 102.0, 103.0),
        (103.0, 103.0, 100.5, 102.0),
        (102.0, 102.0, 94.0, 95.0),
        (95.0, 95.0, 95.0, 95.0),
    ];
    let calls = format!(
        "strategy.exit(\"X\", stop=95)\n{}strategy.entry(\"C\", strategy.long)\n",
        exit("X", "B", "stop=101")
    );
    let body = format!("{ENTER_TWO}{}", when("bar_index == 2", &calls));
    let outcome = run_body(ANY, &body, &bars);
    assert_eq!(
        closed(&outcome),
        [("B", 4, 101.0), ("A", 5, 95.0), ("C", 5, 95.0)]
    );
}

#[test]
fn a_shared_exit_id_after_a_reversal() {
    let bars = [
        (100.0, 100.0, 100.0, 100.0),
        (100.0, 101.0, 99.0, 100.0),
        (100.0, 101.0, 99.0, 100.0),
        (102.0, 103.0, 101.0, 102.0),
        (102.0, 108.0, 101.0, 107.0),
        (107.0, 111.0, 106.0, 110.0),
        (110.0, 110.0, 89.0, 90.0),
    ];
    let entries = "if bar_index == 0\n    strategy.entry(\"Long\", strategy.long)\n\
        if bar_index == 2\n    strategy.entry(\"Short\", strategy.short)\n";
    for calls in both_orders(
        &exit("X", "Long", "stop=90"),
        &exit("X", "Short", "stop=110"),
    ) {
        let outcome = run_body("", &format!("{entries}{calls}"), &bars);
        let trades = [("Long", 3, 102.0), ("Short", 5, 110.0)];
        assert_eq!(closed(&outcome), trades, "{calls}");
        assert_eq!(outcome.position.size, 0.0);
    }
}

#[test]
fn a_stored_exit_does_not_reach_another_entry() {
    let exits = format!(
        "{}{}",
        exit("X", "Long", "stop=95"),
        exit("X", "Short", "stop=105")
    );
    let bars = [
        (100.0, 100.0, 100.0, 100.0),
        (100.0, 101.0, 99.0, 100.0),
        (100.0, 100.0, 94.0, 94.5),
        (94.5, 95.0, 90.0, 91.0),
        (91.0, 91.0, 80.0, 81.0),
        (81.0, 110.0, 80.0, 108.0),
    ];
    // The entry that the exit waits for is cancelled.
    let body = format!(
        "{}{}",
        when(
            "bar_index == 0",
            &format!("strategy.entry(\"Long\", strategy.long, limit=90)\n{exits}")
        ),
        when(
            "bar_index == 1",
            "strategy.cancel(\"Long\")\nstrategy.entry(\"Other\", strategy.long)"
        )
    );
    let outcome = run_body("", &body, &bars);
    assert_eq!(closed(&outcome), []);
    assert_eq!(outcome.position.size, 1.0);
    // The trade that had the exit is closed.
    let body = format!(
        "{}{}",
        when(
            "bar_index == 0",
            &format!("strategy.entry(\"Long\", strategy.long)\n{exits}")
        ),
        when("bar_index == 3", "strategy.entry(\"Other\", strategy.long)")
    );
    let outcome = run_body("", &body, &bars);
    assert_eq!(closed(&outcome), [("Long", 2, 95.0)]);
    assert_eq!(outcome.position.size, 1.0);
}

#[test]
fn cancel_removes_a_shared_exit_from_every_entry() {
    let calls = format!(
        "{}{}strategy.cancel(\"X\")\n",
        exit("X", "A", "stop=95"),
        exit("X", "B", "stop=101")
    );
    let body = format!("{ENTER_TWO}{}", when("bar_index == 2", &calls));
    let waiting = when(
        "bar_index == 0",
        &format!(
            "strategy.entry(\"A\", strategy.long)\nstrategy.entry(\"B\", strategy.long)\n{calls}"
        ),
    );
    for body in [body, waiting] {
        let outcome = run_body(ANY, &body, &TWO_TRADES);
        assert_eq!(closed(&outcome), [], "{body}");
        assert_eq!(outcome.position.size, 2.0, "{body}");
    }
}

#[test]
fn partial_exits_keep_their_reservations() {
    let bars = [
        (100.0, 100.0, 100.0, 100.0),
        (100.0, 101.0, 99.0, 100.0),
        (100.0, 106.0, 99.5, 104.0),
        (104.0, 104.0, 94.0, 95.0),
        (95.0, 95.0, 95.0, 95.0),
    ];
    let targets = both_orders(
        &exit("TP", "Long", "qty_percent=50, limit=105"),
        &exit("TP", "Short", "qty_percent=50, limit=95"),
    );
    let stops = both_orders(
        &exit("SL", "Long", "stop=95"),
        &exit("SL", "Short", "stop=105"),
    );
    for (targets, stops) in targets.iter().zip(&stops) {
        for bar in ["bar_index == 1", "bar_index == 0"] {
            let entry = when(
                "bar_index == 0",
                "strategy.entry(\"Long\", strategy.long, qty=4)",
            );
            let body = format!("{entry}{}", when(bar, &format!("{targets}{stops}")));
            let outcome = run_body("", &body, &bars);
            let fills: Vec<_> = outcome
                .trades
                .iter()
                .map(|t| (t.exit_bar, t.exit_price, t.qty))
                .collect();
            assert_eq!(fills, [(2, 105.0, 2.0), (3, 95.0, 2.0)], "{body}");
        }
    }
}

/// Calls for two entries are two commands, also with one id. A fill of one
/// reduces the other in their group. The exits that one call makes for two
/// trades stay independent.
#[test]
fn calls_for_two_entries_share_a_named_oca_group() {
    let bars = [
        TWO_TRADES[0],
        TWO_TRADES[1],
        TWO_TRADES[2],
        (105.0, 107.0, 104.0, 106.0),
        (106.0, 111.0, 106.0, 110.0),
        (110.0, 110.0, 90.0, 92.0),
        (92.0, 92.0, 92.0, 92.0),
    ];
    let run = |calls: &str| {
        let body = format!("{ENTER_TWO}{}", when("bar_index == 2", calls));
        run_body(ANY, &body, &bars)
    };
    for (a, b) in [("X", "X"), ("X", "Y")] {
        let calls = format!(
            "{}{}",
            exit(a, "A", "stop=95, oca_name=\"g\""),
            exit(b, "B", "limit=110, oca_name=\"g\"")
        );
        let outcome = run(&calls);
        assert_eq!(closed(&outcome), [("B", 4, 110.0)], "{calls}");
        assert_eq!(outcome.position.size, 1.0, "{calls}");
    }
    // The unnamed call reaches A, and the named one takes B over.
    let calls = format!(
        "strategy.exit(\"X\", stop=95, oca_name=\"g\")\n{}",
        exit("X", "B", "limit=110, oca_name=\"g\"")
    );
    assert_eq!(closed(&run(&calls)), [("B", 4, 110.0)]);
    let one_call = run("strategy.exit(\"X\", profit=600, oca_name=\"g\")\n");
    assert_eq!(closed(&one_call), [("A", 3, 106.0), ("B", 4, 110.0)]);
}

/// An order that is no exit keeps its place in the group of an exit with its
/// id: the fill of the exit does not reduce it.
#[test]
fn an_order_with_the_id_of_an_exit_is_not_reduced_by_it() {
    let bars = [
        (100.0, 100.0, 100.0, 100.0),
        (100.0, 101.0, 99.0, 100.0),
        (100.0, 105.0, 99.0, 104.0),
        (104.0, 104.0, 89.0, 90.0),
        (90.0, 90.0, 90.0, 90.0),
    ];
    for from_entry in ["\"L\", ", ""] {
        for (id, size) in [("X", 3.0), ("Y", 2.0)] {
            let calls = format!(
                "strategy.order(\"{id}\", strategy.long, qty=3, limit=90, oca_name=\"g\", oca_type=strategy.oca.reduce)\n\
                strategy.exit(\"X\", {from_entry}limit=104, oca_name=\"g\")\n"
            );
            let body = format!(
                "if bar_index == 0\n    strategy.entry(\"L\", strategy.long)\n{}",
                when("bar_index == 1", &calls)
            );
            let outcome = run_body("", &body, &bars);
            assert_eq!(closed(&outcome), [("L", 2, 104.0)], "{calls}");
            assert_eq!(outcome.position.size, size, "{calls}");
        }
    }
}

/// `strategy.close(..., immediately=true)` closes a trade inside a
/// calculation. Its exit stays in the book until the next price, and a later
/// call for the same entry still removes it. Otherwise that exit would count
/// its price of 95 for the other trades too.
///
/// A enters at 100 and B at the low of 99.5, both on bar 1. On bar 4 the high
/// of 103.5 fills C and closes A. B then closes at 101 with a profit on all of
/// its way, and C falls to 94, which is 9.5 under its entry.
#[test]
fn a_call_after_an_immediate_close_removes_the_exit_of_the_closed_trade() {
    let bars = [
        TWO_TRADES[0],
        TWO_TRADES[1],
        TWO_TRADES[2],
        (104.0, 104.0, 103.0, 103.0),
        (103.0, 103.5, 94.0, 95.0),
        (95.0, 95.0, 95.0, 95.0),
    ];
    for (a, b_id) in [("XA", "XB"), ("X", "X")] {
        let exits = format!(
            "{}{}strategy.entry(\"C\", strategy.long, stop=103.5)\n",
            exit(a, "A", "stop=95"),
            exit(b_id, "B", "stop=101")
        );
        let close = format!(
            "strategy.close(\"A\", immediately=true)\n{}",
            exit(a, "A", "stop=95")
        );
        let body = format!(
            "if bar_index == 0 and strategy.opentrades == 0\n    strategy.entry(\"A\", strategy.long)\n\
            if bar_index == 1 and strategy.opentrades == 1\n    strategy.entry(\"B\", strategy.long)\n{}{}",
            when("bar_index == 3 and strategy.opentrades == 2", &exits),
            when("strategy.opentrades == 3", &close)
        );
        let outcome = run_body(&format!("{ANY}, calc_on_order_fills=true"), &body, &bars);
        assert_eq!(closed(&outcome), [("A", 4, 103.5), ("B", 4, 101.0)]);
        let b = &outcome.trades[1];
        assert_eq!((b.entry_price, b.max_drawdown), (99.5, 0.0), "{a} {b_id}");
        assert_eq!(outcome.max_drawdown, 9.5, "{a} {b_id}");
    }
}
