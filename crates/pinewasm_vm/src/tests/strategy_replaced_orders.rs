//! A repeated order call with the same id modifies the waiting order. What
//! the order has already reached stays: the activation and the best price of a
//! trailing stop, and the activated stop of a stop-limit order. A call with
//! another activation level or limit starts again.
//!
//! Every expected price is worked out by hand from the bars: a trailing stop
//! is the best price since the activation, less the offset.
use super::run_strategy;
use crate::StrategyOutcome;

type Bar = (f64, f64, f64, f64);

/// The long enters at 100 on bar 1 and reaches its level of 101 there. The
/// best price is 110 on bar 2, and bar 3 falls from 108 to 101.
const RISE: [Bar; 5] = [
    (100.0, 100.0, 100.0, 100.0),
    (100.0, 101.0, 99.5, 100.5),
    (102.0, 110.0, 102.0, 108.0),
    (108.0, 108.0, 101.0, 102.0),
    (102.0, 102.0, 102.0, 102.0),
];

/// Like [`RISE`], but bar 3 stays above 107 and bar 4 falls from 107.9 to 104.
const PAUSE: [Bar; 6] = [
    (100.0, 100.0, 100.0, 100.0),
    (100.0, 101.0, 99.5, 100.5),
    (102.0, 110.0, 102.0, 109.0),
    (108.5, 108.6, 107.8, 108.0),
    (107.9, 108.0, 104.0, 105.0),
    (105.0, 105.0, 105.0, 105.0),
];

const TRAIL: &str = "strategy.exit(\"X\", \"L\", trail_points=100, trail_offset=300)\n";

/// The bars with every price `p` as `200 - p`, for the short side.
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

/// `exits` after a long market entry on the first bar.
fn long(exits: &str, bars: &[Bar]) -> StrategyOutcome {
    let entry = "if bar_index == 0\n    strategy.entry(\"L\", strategy.long)\n";
    run_body("", &format!("{entry}{exits}"), bars)
}

fn exit_fills(outcome: &StrategyOutcome) -> Vec<(u32, f64)> {
    let fills = outcome.trades.iter();
    fills
        .map(|trade| (trade.exit_bar, trade.exit_price))
        .collect()
}

#[test]
fn a_repeated_trailing_exit_keeps_its_best_price() {
    for exits in [
        TRAIL,
        "if bar_index == 1\n    strategy.exit(\"X\", \"L\", trail_points=100, trail_offset=300)\n",
        "if strategy.position_size > 0\n    strategy.exit(\"X\", \"L\", trail_points=100, trail_offset=300)\n",
        "strategy.exit(\"X\", \"L\", trail_price=101, trail_offset=300)\n",
        "strategy.exit(\"X\", trail_points=100, trail_offset=300)\n",
        "strategy.exit(\"X\", \"L\", loss=5000, trail_points=100, trail_offset=300)\n",
    ] {
        assert_eq!(exit_fills(&long(exits, &RISE)), [(3, 107.0)], "{exits}");
        let short = format!(
            "if bar_index == 0\n    strategy.entry(\"L\", strategy.short)\n{}",
            exits.replace("trail_price=101", "trail_price=99").replace('>', "<")
        );
        let short = run_body("", &short, &mirrored(&RISE));
        assert_eq!(exit_fills(&short), [(3, 93.0)], "short: {exits}");
    }
    for props in [
        ", calc_on_order_fills=true",
        ", calc_on_every_tick=true",
        ", process_orders_on_close=true",
    ] {
        let body = format!("if bar_index == 0\n    strategy.entry(\"L\", strategy.long)\n{TRAIL}");
        assert_eq!(
            exit_fills(&run_body(props, &body, &RISE)),
            [(3, 107.0)],
            "{props}"
        );
    }
}

#[test]
fn a_new_offset_keeps_the_best_price() {
    // The new stop is 110 - 2 = 108, which the open of bar 3 has reached.
    let exits =
        "strategy.exit(\"X\", \"L\", trail_points=100, trail_offset=bar_index == 2 ? 200 : 300)\n";
    assert_eq!(exit_fills(&long(exits, &RISE)), [(3, 108.0)]);
    // A wider offset moves the stop back to 110 - 5 = 105.
    let exits =
        "strategy.exit(\"X\", \"L\", trail_points=100, trail_offset=bar_index == 2 ? 500 : 300)\n";
    assert_eq!(exit_fills(&long(exits, &RISE)), [(3, 105.0)]);
    // With no distance the stop is the best price, or a better open.
    let exits =
        "strategy.exit(\"X\", \"L\", trail_points=100, trail_offset=bar_index == 2 ? 0 : 300)\n";
    assert_eq!(exit_fills(&long(exits, &RISE)), [(3, 108.0)]);
    let mut gap = RISE;
    gap[3] = (111.0, 113.0, 101.0, 102.0);
    assert_eq!(exit_fills(&long(exits, &gap)), [(3, 111.0)]);
}

#[test]
fn a_new_level_starts_a_new_trail() {
    // The call on bar 3 finds its close of 108 past the level of 101. So the
    // new trail is active at once, and its stop is 105.
    for level in [
        "trail_price=bar_index == 2 ? 200 : 101",
        "trail_price=bar_index == 2 ? na : 101, stop=50",
        // The same level, written in another way.
        "trail_price=bar_index == 2 ? 101 : na, trail_points=bar_index == 2 ? na : 100",
    ] {
        let exits = format!("strategy.exit(\"X\", \"L\", {level}, trail_offset=300)\n");
        assert_eq!(exit_fills(&long(&exits, &PAUSE)), [(4, 105.0)], "{level}");
    }
    // A call with the level of 200 stops the trail until the next call.
    let exits =
        "strategy.exit(\"X\", \"L\", trail_price=bar_index == 2 ? 200 : 101, trail_offset=300)\n";
    assert_eq!(exit_fills(&long(exits, &RISE)), []);
    // The level of 200 counts on bar 2. The next call starts a trail at 108.
    let exits = "if bar_index >= 1\n    strategy.exit(\"X\", \"L\", trail_price=bar_index == 1 ? 200 : 101, trail_offset=300)\n";
    assert_eq!(exit_fills(&long(exits, &RISE)), [(3, 105.0)]);
}

#[test]
fn a_trail_starts_again_after_a_call_without_one() {
    assert_eq!(exit_fills(&long(TRAIL, &PAUSE)), [(4, 107.0)], "control");
    // The call on bar 4 starts a trail at its close of 105, so the stop is 102.
    let mut bars = PAUSE.to_vec();
    bars.push((105.0, 105.0, 101.0, 101.0));
    for exits in [
        "if bar_index == 3\n    strategy.exit(\"X\", \"L\", stop=50)\nelse\n    strategy.exit(\"X\", \"L\", trail_points=100, trail_offset=300)\n",
        "strategy.exit(\"X\", \"L\", stop=50, trail_price=bar_index == 3 ? na : 101, trail_offset=300)\n",
    ] {
        assert_eq!(exit_fills(&long(exits, &bars)), [(6, 102.0)], "{exits}");
    }
    // A missing offset is 0, and the price has passed the level of 101. So the
    // exit fills at the next open, 107.9.
    for offset in ["na", "0"] {
        let exits = format!("strategy.exit(\"X\", \"L\", trail_points=100, trail_offset=bar_index == 3 ? {offset} : 300)\n");
        assert_eq!(exit_fills(&long(&exits, &bars)), [(4, 107.9)], "{offset}");
    }
}

#[test]
fn a_cancelled_trail_starts_again() {
    for cancel in ["strategy.cancel(\"X\")", "strategy.cancel_all()"] {
        // The new trail starts at the close of bar 3, 108.
        let exits = format!("if bar_index == 3\n    {cancel}\n{TRAIL}");
        assert_eq!(exit_fills(&long(&exits, &PAUSE)), [(4, 105.0)], "{cancel}");
        // The same between two calls of one calculation.
        let exits = format!("{TRAIL}if bar_index == 3\n    {cancel}\n{TRAIL}");
        assert_eq!(exit_fills(&long(&exits, &PAUSE)), [(4, 105.0)], "{cancel}");
    }
    // Another id is another exit.
    let exits = "strategy.exit(bar_index < 3 ? \"X\" : \"Y\", \"L\", trail_points=100, trail_offset=300)\nif bar_index == 3\n    strategy.cancel(\"X\")\n";
    let outcome = long(exits, &PAUSE);
    assert_eq!(
        exit_fills(&outcome),
        [],
        "X still reserves the trade on bar 3"
    );
    assert_eq!(outcome.position.size, 1.0);
}

#[test]
fn the_last_exit_call_of_a_calculation_decides_about_the_trail() {
    for exits in [
        // A call for another entry does not reach this trade.
        format!("strategy.exit(\"X\", \"S\", trail_points=100, trail_offset=300)\n{TRAIL}"),
        format!("strategy.exit(\"X\", \"L\", stop=50)\n{TRAIL}"),
        format!(
            "strategy.exit(\"X\", \"L\", stop=50)\nstrategy.exit(\"X\", \"L\", stop=60)\n{TRAIL}"
        ),
        format!("{TRAIL}strategy.exit(\"X\", \"S\", trail_points=100, trail_offset=300)\n"),
        format!("{TRAIL}{TRAIL}"),
    ] {
        assert_eq!(exit_fills(&long(&exits, &RISE)), [(3, 107.0)], "{exits}");
    }
    // This last call has no trail.
    let last = "strategy.exit(\"X\", \"L\", stop=50)\n";
    let outcome = long(&format!("{TRAIL}{last}"), &RISE);
    assert_eq!(exit_fills(&outcome), []);
    assert_eq!(outcome.position.size, 1.0);
}

#[test]
fn an_open_beyond_the_best_price_moves_the_trail() {
    // The best price is 105 before bar 3. Its open of 108 is better, so the
    // stop is 105, and the bar falls to 104.9 before it rises to 112.
    let bars = [
        (100.0, 100.0, 100.0, 100.0),
        (100.0, 103.0, 100.0, 102.0),
        (102.0, 105.0, 102.0, 104.0),
        (108.0, 112.0, 104.9, 106.0),
        (106.0, 106.0, 106.0, 106.0),
    ];
    for when in ["true", "bar_index == 1"] {
        let exits = format!(
            "if {when}\n    strategy.exit(\"X\", \"L\", trail_points=100, trail_offset=300)\n"
        );
        assert_eq!(exit_fills(&long(&exits, &bars)), [(3, 105.0)], "{when}");
        let body = format!("if bar_index == 0\n    strategy.entry(\"L\", strategy.short)\n{exits}");
        let short = run_body("", &body, &mirrored(&bars));
        assert_eq!(exit_fills(&short), [(3, 95.0)], "short: {when}");
    }
}

#[test]
fn each_trade_keeps_its_own_trail() {
    let body = "if bar_index == 0\n    strategy.entry(\"A\", strategy.long)\n\
        if bar_index == 1\n    strategy.entry(\"B\", strategy.long)\n\
        strategy.exit(\"X\", trail_points=300, trail_offset=200)\n";
    // A enters at 100: level 103, best 106.5 on bar 3, stop 104.5.
    // B enters at 104: level 107, best 107.5 on bar 5, stop 105.5.
    let bars = [
        (100.0, 100.0, 100.0, 100.0),
        (100.0, 100.5, 99.5, 100.0),
        (104.0, 105.0, 103.5, 104.5),
        (105.0, 106.5, 104.8, 106.0),
        (105.5, 105.6, 104.4, 104.4),
        (105.0, 107.5, 104.9, 107.0),
        (107.0, 107.2, 105.0, 105.0),
    ];
    let props = ", pyramiding=2, close_entries_rule=\"ANY\"";
    let outcome = run_body(props, body, &bars);
    assert_eq!(exit_fills(&outcome), [(4, 104.5), (6, 105.5)]);
}

#[test]
fn a_filled_partial_exit_does_not_pass_its_trail_on() {
    let exits = "strategy.exit(\"X\", \"L\", qty=1, trail_points=100, trail_offset=300)\n";
    let body =
        format!("if bar_index == 0\n    strategy.entry(\"L\", strategy.long, qty=2)\n{exits}");
    let outcome = run_body("", &body, &RISE);
    // The call on bar 3 is a new exit for the second contract. Its trail
    // starts at the close of 102. With the old best price it would fill on bar 4.
    assert_eq!(exit_fills(&outcome), [(3, 107.0)]);
    assert_eq!(outcome.position.size, 1.0);
}

/// Bar 1 reaches the stop of 105 and bar 2 falls to 102.2.
const PULLBACK: [Bar; 4] = [
    (100.0, 100.0, 100.0, 100.0),
    (104.0, 106.0, 104.0, 104.5),
    (104.5, 104.8, 102.2, 102.5),
    (102.5, 103.0, 102.0, 102.5),
];

/// The bar and the price of the open trade's entry.
fn entry_fill(body: &str, bars: &[Bar]) -> Option<(i64, f64)> {
    let body = format!(
        "{body}plot(strategy.opentrades > 0 ? strategy.opentrades.entry_bar_index(0) : na)\n"
    );
    let source = format!("//@version=6\nstrategy(\"S\", initial_capital=10000)\n{body}");
    let outcome = super::run_strategy_full(&source, bars);
    let entry_bar = *super::floats(&outcome.plots[0].values).last().unwrap();
    let position = outcome.strategy.expect("strategy outcome").position;
    entry_bar.map(|bar| (bar as i64, position.avg_price))
}

#[test]
fn a_repeated_stop_limit_order_stays_activated() {
    let flat = "if strategy.position_size == 0\n    ";
    for (call, low, high) in [
        (
            "strategy.entry(\"L\", ",
            "qty=1, stop=105, limit=103)\n",
            "qty=1, stop=95, limit=97)\n",
        ),
        (
            "strategy.order(\"L\", ",
            "qty=1, stop=105, limit=103)\n",
            "qty=1, stop=95, limit=97)\n",
        ),
    ] {
        let buy = format!("{flat}{call}strategy.long, {low}");
        assert_eq!(entry_fill(&buy, &PULLBACK), Some((2, 103.0)), "{call}");
        let sell = format!("{flat}{call}strategy.short, {high}");
        let short = entry_fill(&sell, &mirrored(&PULLBACK));
        assert_eq!(short, Some((2, 97.0)), "{call}");
    }
    // The two commands share their ids.
    for (first, second) in [("entry", "order"), ("order", "entry")] {
        let body = format!(
            "if bar_index == 0\n    strategy.{first}(\"L\", strategy.long, qty=1, stop=105, limit=103)\nif bar_index == 1\n    strategy.{second}(\"L\", strategy.long, qty=1, stop=105, limit=103)\n"
        );
        assert_eq!(entry_fill(&body, &PULLBACK), Some((2, 103.0)), "{first}");
    }
    // An earlier call of the same calculation leaves no trace.
    for other in ["stop=110, limit=103", "limit=90"] {
        let body = format!(
            "{flat}strategy.entry(\"L\", strategy.long, qty=1, {other})\n    strategy.entry(\"L\", strategy.long, qty=1, stop=105, limit=103)\n"
        );
        assert_eq!(entry_fill(&body, &PULLBACK), Some((2, 103.0)), "{other}");
    }
}

#[test]
fn a_changed_limit_must_reach_the_stop_again() {
    let bars = [
        PULLBACK[0],
        PULLBACK[1],
        (104.5, 104.8, 103.5, 104.0),
        (104.5, 105.0, 103.6, 104.0),
    ];
    let body = "if strategy.position_size == 0\n    strategy.entry(\"L\", strategy.long, qty=1, stop=105, limit=bar_index == 0 ? 103 : 103.8)\n";
    assert_eq!(entry_fill(body, &bars[..3]), None);
    assert_eq!(entry_fill(body, &bars), Some((3, 103.8)));
}

#[test]
fn a_changed_or_new_stop_limit_order_must_reach_its_stop() {
    for body in [
        // Another stop. Its limit of 111 could be filled at once.
        "strategy.entry(\"L\", strategy.long, qty=1, stop=bar_index == 0 ? 105 : 110, limit=bar_index == 0 ? 103 : 111)\n",
        // A plain limit order between two stop-limit orders.
        "strategy.entry(\"L\", strategy.long, qty=1, stop=bar_index == 1 ? na : 105, limit=bar_index == 1 ? 90 : 103)\n",
        // An order that changed its side.
        "strategy.entry(\"L\", strategy.short, qty=1, stop=50, limit=60)\nstrategy.entry(\"L\", strategy.long, qty=1, stop=105, limit=103)\n",
    ] {
        assert_eq!(entry_fill(body, &PULLBACK), None, "{body}");
    }
    // A cancelled order. The plain limit order shows that the order placed
    // after the cancel does wait on bar 2.
    for cancel in ["strategy.cancel(\"L\")", "strategy.cancel_all()"] {
        for (stop, fill) in [("", Some((2, 103.0))), ("stop=105, ", None)] {
            let body = format!(
                "if strategy.position_size == 0\n    {cancel}\n    strategy.order(\"L\", strategy.long, qty=1, {stop}limit=103)\n"
            );
            assert_eq!(entry_fill(&body, &PULLBACK), fill, "{body}");
        }
    }
}

/// `strategy.entry` with the id of a waiting entry changes that order, also
/// below the pyramiding limit.
#[test]
fn a_repeated_stop_limit_entry_is_one_order_whatever_pyramiding_is() {
    let mut bars = vec![PULLBACK[0]; 2];
    bars.extend(PULLBACK);
    let position = |pyramiding: u32, call: &str, bars: &[Bar]| {
        let props = format!(", pyramiding={pyramiding}");
        let body = format!("if strategy.position_size == 0\n    {call}\n");
        run_body(&props, &body, bars).position
    };
    // Three calls come before the stop is reached. The order stays activated.
    let entry = "strategy.entry(\"L\", strategy.long, stop=105, limit=103)";
    for pyramiding in [1, 2, 3] {
        let position = position(pyramiding, entry, &bars);
        assert_eq!((position.size, position.avg_price), (1.0, 103.0));
    }
    let order = entry.replace("entry", "order");
    assert_eq!(position(3, &order, &bars).size, 1.0);
}
