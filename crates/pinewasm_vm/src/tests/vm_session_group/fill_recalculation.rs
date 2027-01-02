//! A fill-triggered recalculation of a historical strategy bar re-runs the
//! script from the bar-open state: a `var` counter steps once per bar however
//! many times the bar runs, while a `varip` counter counts every run.
//!
//! A tick runs the script once with its fills applied, also when the tick has
//! a calculation of its own (the close, or every tick when that is set). Only
//! a fill between two ticks, and a fill that the tick's own calculation
//! creates, add a run.
use super::super::{compile, data_from_close, floats, ohlc_data, run_strategy_full, tick};
use crate::{run, IncrementalSession, RealtimeSim, RunOptions, RunOutcome, Tick};

mod reached_orders;

type Ohlc = (f64, f64, f64, f64);
/// Settings, ticks, and the run counter and position of each bar.
type LiveCase<'a> = (&'a str, &'a [Tick], [f64; 3], [f64; 3]);

/// Reverses the position on every run, so each run leaves a market order for
/// the next tick. `n` is the index of the run, from zero.
const FLIP: &str = "if strategy.position_size <= 0
    strategy.entry(\"Long\", strategy.long)
else
    strategy.entry(\"Short\", strategy.short)
";

/// A script with a run counter `n`. It plots the counter, a `var` bar
/// counter, the position and its average price.
fn counting(settings: &str, body: &str) -> String {
    format!(
        "//@version=6
strategy(\"S\", initial_capital=1000000, default_qty_value=1, pyramiding=100{settings})
varip int n = -1
n += 1
var int bars = 0
bars += 1
{body}plot(n)
plot(bars)
plot(strategy.position_size)
plot(strategy.position_avg_price)
"
    )
}

fn plot(outcome: &RunOutcome, index: usize) -> Vec<Option<f64>> {
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    floats(&outcome.plots[index].values)
}

fn some(values: &[f64]) -> Vec<Option<f64>> {
    values.iter().copied().map(Some).collect()
}

/// Check the run counter, the bar counter and the position of each bar.
fn assert_runs(outcome: &RunOutcome, n: &[f64], position: &[f64], what: &str) {
    assert_eq!(plot(outcome, 0), some(n), "{what}: runs");
    let bars: Vec<f64> = (1..=n.len()).map(|bar| bar as f64).collect();
    assert_eq!(plot(outcome, 1), some(&bars), "{what}: bar-open state");
    assert_eq!(plot(outcome, 2), some(position), "{what}: position");
}

const FILLS: &str = ", calc_on_order_fills=true";
const FILLS_AND_TICKS: &str = ", calc_on_order_fills=true, calc_on_every_history_tick=true";

/// The second bar's path is 100, 95, 110, 108.
const LOW_FIRST: [Ohlc; 3] = [
    (100., 100., 100., 100.),
    (100., 110., 95., 108.),
    (108., 108., 108., 108.),
];

/// The second bar's path is 10, 11.5, 8, 11.
const HIGH_FIRST: [Ohlc; 3] = [(9., 9., 9., 9.), (10., 11.5, 8., 11.), (12., 12., 12., 12.)];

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

/// Every tick of a bar fills the order of the run before it, so each bar after
/// the first runs four times. The run on the closing tick is also the regular
/// closing run. A bar whose four prices are equal still has four ticks.
#[test]
fn a_bar_that_fills_on_all_four_ticks_runs_four_times() {
    let flat = [(10., 10., 10., 10.); 6];
    let moving = [(100., 110., 95., 108.); 6];
    for bars in [flat, moving] {
        let outcome = run_strategy_full(&counting(FILLS, FLIP), &bars);
        assert_runs(
            &outcome,
            &[0., 4., 8., 12., 16., 20.],
            &[0., -1., -1., -1., -1., -1.],
            "order fills",
        );
        // The closing run holds the position that opened at the close.
        let mut average = [Some(bars[0].3); 6];
        average[0] = None;
        assert_eq!(plot(&outcome, 3), average);
        // Every tick has a calculation of its own, also on the first bar. The
        // fills add none.
        let outcome = run_strategy_full(&counting(FILLS_AND_TICKS, FLIP), &bars);
        assert_runs(
            &outcome,
            &[3., 7., 11., 15., 19., 23.],
            &[1.; 6],
            "order fills and history ticks",
        );
        assert_eq!(plot(&outcome, 3), [Some(bars[0].3); 6]);
        // The setting can also come from the host.
        let options = RunOptions {
            strategy: crate::StrategyRunOverrides {
                calc_on_order_fills: Some(true),
                ..Default::default()
            },
            ..RunOptions::default()
        };
        let program = compile(&counting("", FLIP));
        assert_runs(
            &run(&program, &ohlc_data(&bars), &options),
            &[0., 4., 8., 12., 16., 20.],
            &[0., -1., -1., -1., -1., -1.],
            "run override",
        );
    }
}

/// Each run adds one order with its own ID. Run `n` sees the `n` orders of the
/// runs before it, and a bar adds four.
#[test]
fn a_new_order_on_each_run_grows_the_position_by_four_a_bar() {
    let body = "strategy.order(\"o\" + str.tostring(n), strategy.long, qty=1)\n";
    let outcome = run_strategy_full(&counting(FILLS, body), &[(100., 110., 95., 108.); 6]);
    let runs = [0., 4., 8., 12., 16., 20.];
    assert_runs(&outcome, &runs, &runs, "one order a run");
    // Each tick of the path 100, 95, 110, 108 fills one order at its price.
    let mut average = [Some((100. + 95. + 110. + 108.) / 4.); 6];
    average[0] = None;
    assert_eq!(plot(&outcome, 3), average);
}

/// An order placed on the tick at 8 fills on the closing tick at 11. That tick
/// runs once, and the run sees the fill.
#[test]
fn a_fill_on_the_closing_tick_shares_the_closing_run() {
    for kind in ["", ", stop=11"] {
        let body = format!(
            "if bar_index == 1 and close == 8\n    strategy.entry(\"L\", strategy.long{kind})\n"
        );
        let outcome = run_strategy_full(&counting(FILLS_AND_TICKS, &body), &HIGH_FIRST);
        assert_runs(&outcome, &[3., 7., 11.], &[0., 1., 1.], kind);
        assert_eq!(plot(&outcome, 3), [None, Some(11.), Some(11.)]);
    }
}

/// A stop at 10 fills on the move from 8 to 11, before the closing tick. That
/// fill has a run of its own, and the closing run follows. Both start from the
/// bar-open state, so `var bars` steps once on that bar.
#[test]
fn a_fill_between_the_last_two_ticks_runs_before_the_close() {
    let body =
        "if bar_index == 1 and close == 8\n    strategy.entry(\"L\", strategy.long, stop=10)\n";
    let outcome = run_strategy_full(&counting(FILLS_AND_TICKS, body), &HIGH_FIRST);
    assert_runs(&outcome, &[3., 8., 12.], &[0., 1., 1.], "stop=10");
    assert_eq!(plot(&outcome, 3), [None, Some(10.), Some(10.)]);
}

/// A stop at 10 and a market order both fill on the move from 8 to 11. The
/// market order fills at 11, so the closing run comes after both fills and is
/// the only one.
#[test]
fn a_move_with_a_fill_at_its_end_runs_once() {
    let body = "if bar_index == 1 and close == 8
    strategy.order(\"A\", strategy.long, stop=10)
    strategy.order(\"B\", strategy.long)
";
    let outcome = run_strategy_full(&counting(FILLS_AND_TICKS, body), &HIGH_FIRST);
    assert_runs(&outcome, &[3., 7., 11.], &[0., 2., 2.], "stop and market");
    assert_eq!(plot(&outcome, 3), [None, Some(10.5), Some(10.5)]);
}

/// The sell limit fills at 110, the end of a move, and runs the script. The
/// buy limit it places fills at 109, before the close, and runs it again. An
/// order from that run which fills at the close adds no run: the closing run
/// sees it.
#[test]
fn an_order_from_a_run_between_ticks_shares_the_closing_run() {
    let body = |quantity: u32, last: &str| {
        format!(
            "if n == 0
    strategy.order(\"A\", strategy.short, limit=110)
if n == 1
    strategy.order(\"B\", strategy.long, qty={quantity}, limit=109)
if n == 2
    {last}
"
        )
    };
    for (quantity, last, position, average) in [
        (1, "strategy.cancel_all()", 0., None),
        (1, "strategy.order(\"C\", strategy.long)", 1., Some(108.)),
        (2, "strategy.close_all(immediately=true)", 0., None),
    ] {
        let source = counting(FILLS, &body(quantity, last));
        let outcome = run_strategy_full(&source, &LOW_FIRST);
        assert_runs(&outcome, &[0., 3., 4.], &[0., position, position], last);
        assert_eq!(plot(&outcome, 3), [None, average, average], "{last}");
    }
}

/// A fill between two ticks keeps its run on each part of the path, so a bar
/// can run more than four times. A market order from such a run fills at the
/// end of the move. It adds a run there, except on the closing tick.
#[test]
fn fills_between_ticks_add_runs_on_each_part_of_the_path() {
    // The path is 100, 95, 110, 108. The first order fills at the open.
    let resting = "if n == 0
    strategy.order(\"M\", strategy.long)
if strategy.position_size == 1
    strategy.order(\"A\", strategy.long, limit=97)
if strategy.position_size == 2
    strategy.order(\"B\", strategy.long, stop=104)
if strategy.position_size == 3
    strategy.order(\"C\", strategy.long, limit=109)
";
    let outcome = run_strategy_full(&counting(FILLS, resting), &LOW_FIRST);
    // Runs at 100, 97, 104, 109 and the close.
    assert_runs(&outcome, &[0., 5., 6.], &[0., 4., 4.], "resting orders");
    let average = Some((100. + 97. + 104. + 109.) / 4.);
    assert_eq!(plot(&outcome, 3), [None, average, average]);

    let with_market = "if n == 0
    strategy.order(\"M\", strategy.long)
if n == 1
    strategy.order(\"A\", strategy.long, limit=97)
if n == 2
    strategy.order(\"M2\", strategy.long)
    strategy.order(\"B\", strategy.long, stop=104)
if n == 4
    strategy.order(\"B2\", strategy.long)
    strategy.order(\"C\", strategy.long, limit=109)
if n == 6
    strategy.order(\"C2\", strategy.long)
";
    let outcome = run_strategy_full(&counting(FILLS, with_market), &LOW_FIRST);
    // Runs at 100, 97, 95, 104, 110, 109 and the close.
    assert_runs(&outcome, &[0., 7., 8.], &[0., 7., 7.], "market orders");
    let average = Some((100. + 97. + 95. + 104. + 110. + 109. + 108.) / 7.);
    assert_eq!(plot(&outcome, 3), [None, average, average]);
}

/// The run on the closing tick closes the position it sees. That fill is newer
/// than the run, so the script runs once more.
#[test]
fn an_immediate_close_from_the_shared_closing_run_adds_a_run() {
    let body = "if bar_index == 1 and close == 8
    strategy.entry(\"L\", strategy.long)
if strategy.position_size > 0
    strategy.close_all(immediately=true)
";
    let outcome = run_strategy_full(&counting(FILLS_AND_TICKS, body), &HIGH_FIRST);
    assert_runs(&outcome, &[3., 8., 12.], &[0.; 3], "immediate close");
    let trades = outcome.strategy.unwrap().trades;
    assert_eq!(trades.len(), 1);
    assert_eq!((trades[0].entry_price, trades[0].exit_price), (11., 11.));
}

/// The order of the closing run fills on the same tick, after that run, and
/// adds one run. The order of the added run waits for the next open.
#[test]
fn a_fill_of_the_close_pass_adds_a_run_after_the_shared_closing_run() {
    let settings = ", calc_on_order_fills=true, process_orders_on_close=true";
    let outcome = run_strategy_full(&counting(settings, FLIP), &[(100., 110., 95., 108.); 6]);
    assert_runs(
        &outcome,
        &[1., 6., 11., 16., 21., 26.],
        &[1., -1., 1., -1., 1., -1.],
        "close pass",
    );
    assert_eq!(plot(&outcome, 3), [Some(108.); 6]);
}

/// Close, high and position of each run of the second bar, on the path 100, 95,
/// 110, 108. The run after an immediate close sees the prices of the run that
/// made it: the path so far after a regular calculation, else the whole bar.
#[test]
fn a_run_after_an_immediate_close_keeps_the_prices_of_its_tick() {
    let body = |entry_run: u32, kind: &str| {
        format!(
            "varip string seen = \"\"
if n == {entry_run}
    strategy.entry(\"L\", strategy.long{kind})
if bar_index == 1 and strategy.position_size > 0
    strategy.close_all(immediately=true)
if bar_index == 1
    seen += str.format(\"{{0}}/{{1}}/{{2}} \", close, high, strategy.position_size)
if barstate.islast
    log.info(seen)
"
        )
    };
    for (settings, entry_run, kind, expected) in [
        // The last run of the first bar places the entry, which fills at the
        // open.
        (FILLS, 0, "", "108/110/1 108/110/0 108/110/0 "),
        (
            FILLS_AND_TICKS,
            3,
            "",
            "100/100/1 100/100/0 95/100/0 110/110/0 108/110/0 ",
        ),
        // The entry fills at 97, before the tick at 95. The close fills at that
        // tick, whose regular calculation needs no added run.
        (FILLS, 0, ", limit=97", "108/110/1 108/110/0 108/110/0 "),
        (
            FILLS_AND_TICKS,
            3,
            ", limit=97",
            "100/100/0 108/110/1 95/100/0 110/110/0 108/110/0 ",
        ),
    ] {
        let outcome = run_strategy_full(&counting(settings, &body(entry_run, kind)), &LOW_FIRST);
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        let seen = &outcome.logs.last().expect("log").message;
        assert_eq!(seen, expected, "{settings}{kind}");
    }
}

/// Two history bars, then live ticks on bar 2: in one run, and in a session
/// that takes one tick at a time.
fn live_outcomes(source: &str, ticks: &[Tick]) -> [RunOutcome; 2] {
    let program = compile(source);
    let data = data_from_close(&[10., 11.]);
    let options = RunOptions {
        realtime: Some(RealtimeSim {
            ticks: ticks.to_vec(),
        }),
        ..RunOptions::default()
    };
    let one_shot = run(&program, &data, &options);
    let mut session =
        IncrementalSession::new(&program, &data, &RunOptions::default()).expect("session");
    let mut incremental = session.result();
    for tick in ticks {
        incremental = session.advance(std::slice::from_ref(tick));
    }
    [one_shot, incremental]
}

/// A live tick that fills an order runs the script once, also when it closes
/// the bar or every live tick has a calculation of its own.
#[test]
fn a_live_tick_that_fills_an_order_runs_once() {
    let two = [tick(2, 12., false), tick(2, 13., true)];
    let one = [tick(2, 13., true)];
    let every_tick = ", calc_on_order_fills=true, calc_on_every_tick=true";
    let close_pass = ", calc_on_order_fills=true, process_orders_on_close=true";
    let cases: [LiveCase; 6] = [
        (FILLS, &two, [0., 4., 6.], [0., -1., -1.]),
        (FILLS, &one, [0., 4., 5.], [0., -1., 1.]),
        (every_tick, &two, [0., 4., 6.], [0., -1., -1.]),
        (every_tick, &one, [0., 4., 5.], [0., -1., 1.]),
        // The fill after the closing run adds one run.
        (close_pass, &two, [1., 6., 9.], [1., -1., 1.]),
        (close_pass, &one, [1., 6., 8.], [1., -1., -1.]),
    ];
    for (settings, ticks, n, position) in cases {
        for outcome in live_outcomes(&counting(settings, FLIP), ticks) {
            let what = format!("{settings}, {} ticks", ticks.len());
            assert_runs(&outcome, &n, &position, &what);
        }
    }
}

/// The entry fills on the closing live tick, whose run closes it at once. Only
/// the immediate close adds a run.
#[test]
fn an_immediate_close_on_a_live_closing_tick_adds_a_run() {
    let body = "if bar_index == 1
    strategy.entry(\"L\", strategy.long)
if bar_index == 2 and strategy.position_size > 0
    strategy.close_all(immediately=true)
";
    for outcome in live_outcomes(&counting(FILLS, body), &[tick(2, 13., true)]) {
        assert_runs(&outcome, &[0., 1., 3.], &[0.; 3], "live immediate close");
        let trades = outcome.strategy.unwrap().trades;
        assert_eq!(trades.len(), 1);
        assert_eq!((trades[0].entry_price, trades[0].exit_price), (13., 13.));
    }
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
