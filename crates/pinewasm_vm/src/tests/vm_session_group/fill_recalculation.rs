//! A fill-triggered recalculation of a historical strategy bar re-runs the
//! script from the bar-open state: a `var` counter steps once per bar however
//! many times the bar runs, while a `varip` counter counts every run.
use super::super::{floats, run_strategy_full};

/// An immediate close on the closing tick of bar 2 fills at once and
/// schedules one more run of that bar. The entry fills at bar 1's open and
/// schedules a run there too.
#[test]
fn an_immediate_fill_on_the_closing_tick_reruns_from_the_bar_open_state() {
    let source = concat!(
        "//@version=6\n",
        "strategy(\"S\", initial_capital=10000, default_qty_value=1, calc_on_order_fills=true)\n",
        "varip int runs = 0\n",
        "runs += 1\n",
        "var int bars = 0\n",
        "bars += 1\n",
        "if bar_index == 0\n",
        "    strategy.entry(\"L\", strategy.long)\n",
        "if bar_index == 2\n",
        "    strategy.close_all(immediately=true)\n",
        "plot(runs)\n",
        "plot(bars)\n",
        "plot(strategy.position_size)\n",
    );
    let outcome = run_strategy_full(
        source,
        &[
            (9.0, 9.0, 9.0, 9.0),
            (10.0, 10.0, 10.0, 10.0),
            (11.0, 11.0, 11.0, 11.0),
            (12.0, 12.0, 12.0, 12.0),
        ],
    );
    // Bar 0 runs once; bar 1 after the entry fill and on its close; bar 2
    // on its close and after the immediate close; bar 3 once.
    assert_eq!(
        floats(&outcome.plots[0].values),
        vec![Some(1.0), Some(3.0), Some(5.0), Some(6.0)]
    );
    assert_eq!(
        floats(&outcome.plots[1].values),
        vec![Some(1.0), Some(2.0), Some(3.0), Some(4.0)]
    );
    assert_eq!(
        floats(&outcome.plots[2].values),
        vec![Some(0.0), Some(1.0), Some(0.0), Some(0.0)]
    );
}

/// A fill on the closing vertex runs the bar twice on that tick: the
/// fill-triggered run, then the regular closing run. The closing run starts
/// from the bar-open state again, so `var bars` steps once on that bar.
///
/// Bar 1 is (10, 12, 8, 11): its high is no nearer the open than its low,
/// so the path is 10, 12, 8, 11. Every history tick runs the script. On the
/// tick at 8 it places a buy limit at 10, which no earlier segment could
/// fill, and the segment 8 to 11 fills it on the closing tick.
#[test]
fn a_fill_on_the_closing_vertex_reruns_the_close_from_the_bar_open_state() {
    let source = concat!(
        "//@version=6\n",
        "strategy(\"S\", initial_capital=10000, default_qty_value=1, ",
        "calc_on_order_fills=true, calc_on_every_history_tick=true)\n",
        "varip int runs = 0\n",
        "runs += 1\n",
        "var int bars = 0\n",
        "bars += 1\n",
        "if bar_index == 1 and close == 8\n",
        "    strategy.entry(\"L\", strategy.long, limit=10)\n",
        "plot(runs)\n",
        "plot(bars)\n",
        "plot(strategy.position_size)\n",
    );
    let outcome = run_strategy_full(
        source,
        &[
            (9.0, 9.0, 9.0, 9.0),
            (10.0, 12.0, 8.0, 11.0),
            (12.0, 12.0, 12.0, 12.0),
        ],
    );
    // Four ticks a bar; bar 1's closing tick runs twice.
    assert_eq!(
        floats(&outcome.plots[0].values),
        vec![Some(4.0), Some(9.0), Some(13.0)]
    );
    assert_eq!(
        floats(&outcome.plots[1].values),
        vec![Some(1.0), Some(2.0), Some(3.0)]
    );
    assert_eq!(
        floats(&outcome.plots[2].values),
        vec![Some(0.0), Some(1.0), Some(1.0)]
    );
}

#[test]
fn replay_distinguishes_market_prices_from_crossed_triggers_and_opening_gaps() {
    // After 100, 95, 110, a market order first trades at 108. Earlier
    // stop and limit orders can trade on the way to a vertex instead.
    let bars = [
        (80., 83., 79., 81.),
        (100., 110., 95., 108.),
        (123., 125., 119., 121.),
    ];
    for (condition, kind, price) in [
        ("bar_index==0 and close==81", "", 100.),
        ("bar_index==1 and close==95", "", 110.),
        ("bar_index==1 and close==110", "", 108.),
        ("bar_index==1 and close==108", "", 123.),
        ("bar_index==1 and close==100", ",limit=97", 97.),
        ("bar_index==1 and close==95", ",stop=104", 104.),
        ("bar_index==0 and close==81", ",stop=92", 100.),
    ] {
        let source = format!(
            r#"//@version=6
strategy("Replay fills", calc_on_every_history_tick=true)
if {condition}
    strategy.entry("L", strategy.long{kind})
plot(strategy.position_avg_price)
"#
        );
        let result = run_strategy_full(&source, &bars);
        assert_eq!(
            floats(&result.plots[0].values).last(),
            Some(&Some(price)),
            "{condition} {kind}"
        );
    }
}

#[test]
fn a_market_order_from_a_fill_recalculation_waits_for_the_next_vertex() {
    // The first order fills at the second bar's open. The fill handler
    // submits a close which first trades on the next tick, the low.
    let source = r#"//@version=6
strategy("Recalculate", calc_on_order_fills=true)
if bar_index==0
    strategy.entry("L", strategy.long)
if strategy.position_size > 0
    strategy.close_all()
plot(strategy.position_size)
"#;
    let result = run_strategy_full(source, &[(90., 90., 90., 90.), (100., 110., 95., 108.)]);
    let trades = result.strategy.unwrap().trades;
    assert_eq!(trades.len(), 1);
    assert_eq!((trades[0].entry_price, trades[0].exit_price), (100., 95.));
}

#[test]
fn a_market_close_after_a_crossing_can_fill_at_the_end_of_the_segment() {
    let bars = [(100., 100., 100., 100.), (100., 110., 95., 108.)];
    for (limit, exit) in [(97, 95.), (95, 110.)] {
        let source = format!(
            r#"//@version=6
strategy("At and between ticks", calc_on_order_fills=true)
if bar_index==0
    strategy.entry("L", strategy.long, limit={limit})
if strategy.position_size>0
    strategy.close_all()
plot(strategy.position_size)
"#
        );
        let result = run_strategy_full(&source, &bars);
        let trades = result.strategy.unwrap().trades;
        assert_eq!(trades.len(), 1);
        assert_eq!(
            (trades[0].entry_price, trades[0].exit_price),
            (f64::from(limit), exit)
        );
    }
}
