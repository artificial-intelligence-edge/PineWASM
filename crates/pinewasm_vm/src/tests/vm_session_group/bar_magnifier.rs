//! `use_bar_magnifier` walks the lower bars that the host supplies. Every
//! expected fill is worked out by hand from the prices in the test, or by the
//! small walker at the end of the file.
use super::super::{compile, floats};
use crate::bar_magnifier::magnifier_timeframe;
use crate::{
    run, BarMagnifierReport, IncrementalSession, MarketData, RealtimeSim, RequestTimeframeBars,
    RunOptions, RunOutcome, RuntimeErrorKind, StandardOhlc, Tick,
};

const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;
type Ohlc = (f64, f64, f64, f64);
const FLAT: Ohlc = (100.0, 101.0, 99.0, 100.0);

/// Daily bars from the epoch on, each with a volume of 24.
fn daily(bars: &[Ohlc]) -> MarketData {
    MarketData {
        open: bars.iter().map(|bar| bar.0).collect(),
        high: bars.iter().map(|bar| bar.1).collect(),
        low: bars.iter().map(|bar| bar.2).collect(),
        close: bars.iter().map(|bar| bar.3).collect(),
        volume: vec![24.0; bars.len()],
        time: (0..bars.len() as i64).map(|bar| bar * DAY).collect(),
        timeframe: "1D".into(),
        mintick: 0.01,
        ..MarketData::default()
    }
}

/// Lower bars of `width` milliseconds that open at the given times.
fn feed(width: i64, bars: &[(i64, Ohlc, f64)]) -> RequestTimeframeBars {
    RequestTimeframeBars {
        time: bars.iter().map(|bar| bar.0).collect(),
        time_close: bars.iter().map(|bar| bar.0 + width).collect(),
        open: bars.iter().map(|bar| bar.1 .0).collect(),
        high: bars.iter().map(|bar| bar.1 .1).collect(),
        low: bars.iter().map(|bar| bar.1 .2).collect(),
        close: bars.iter().map(|bar| bar.1 .3).collect(),
        volume: bars.iter().map(|bar| bar.2).collect(),
    }
}

/// Consecutive hourly bars from the open of day `day` on.
fn hours(day: i64, bars: &[Ohlc]) -> RequestTimeframeBars {
    let rows: Vec<_> = (0..)
        .zip(bars)
        .map(|(hour, &bar)| (day * DAY + hour * HOUR, bar, 1.0))
        .collect();
    feed(HOUR, &rows)
}

/// A flat day, `bar`, and a flat day, with `lower` inside `bar`.
fn magnified(bar: Ohlc, lower: &[Ohlc]) -> MarketData {
    let mut data = daily(&[FLAT, bar, FLAT]);
    data.request_bars.insert("60".into(), hours(1, lower));
    data
}

const DIP_FIRST: Ohlc = (100.0, 110.0, 89.0, 100.0);
/// `DIP_FIRST` hour by hour: down to 89, up to 110, back to 100.
const DIP_FIRST_HOURS: [Ohlc; 3] = [
    (100.0, 100.0, 89.0, 89.0),
    (89.0, 110.0, 89.0, 110.0),
    (110.0, 110.0, 100.0, 100.0),
];

/// A strategy that runs `orders` on the first bar.
fn script(arguments: &str, orders: &[&str]) -> String {
    let mut source = format!("//@version=6\nstrategy(\"S\"{arguments})\nif bar_index == 0\n");
    for order in orders {
        source += &format!("    {order}\n");
    }
    source + "plot(strategy.netprofit)\n"
}

const ON: &str = ", use_bar_magnifier=true";
const LONG: &str = "strategy.entry(\"a\", strategy.long)";
const SHORT: &str = "strategy.entry(\"a\", strategy.short)";
const BRACKET: &str = "strategy.exit(\"x\", \"a\", limit=108, stop=92)";

fn outcome_with(source: &str, data: &MarketData, options: &RunOptions) -> RunOutcome {
    let outcome = run(&compile(source), data, options);
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    outcome
}

fn outcome(source: &str, data: &MarketData) -> RunOutcome {
    outcome_with(source, data, &RunOptions::default())
}

fn plot(outcome: &RunOutcome, index: usize) -> Vec<f64> {
    let values = floats(&outcome.plots[index].values);
    values.into_iter().map(|v| v.unwrap_or(f64::NAN)).collect()
}

fn report(outcome: &RunOutcome) -> BarMagnifierReport {
    let strategy = outcome.strategy.as_ref().expect("a strategy");
    strategy.bar_magnifier.clone().expect("a report")
}

fn counts(outcome: &RunOutcome) -> (u32, u32, u32) {
    let report = report(outcome);
    (
        report.bars_magnified,
        report.bars_without_data,
        report.bars_not_matching,
    )
}

/// The net profit of `orders` on `bar`, with the magnifier and without it.
fn profits(orders: &[&str], bar: Ohlc, lower: &[Ohlc]) -> (f64, f64) {
    let data = magnified(bar, lower);
    let on = outcome(&script(ON, orders), &data);
    assert_eq!(counts(&on), (1, 2, 0));
    let off = outcome(&script("", orders), &data);
    assert_eq!(off.strategy.as_ref().unwrap().bar_magnifier, None);
    (plot(&on, 0)[2], plot(&off, 0)[2])
}

fn exit_price(outcome: &RunOutcome) -> f64 {
    outcome.strategy.as_ref().unwrap().trades[0].exit_price
}

#[test]
fn the_leg_that_the_lower_bars_reach_first_fills() {
    let orders = [LONG, BRACKET];
    assert_eq!(profits(&orders, DIP_FIRST, &DIP_FIRST_HOURS), (-8.0, 8.0));
    let peak_first = [
        (100.0, 111.0, 100.0, 111.0),
        (111.0, 111.0, 90.0, 90.0),
        (90.0, 100.0, 90.0, 100.0),
    ];
    let bar = (100.0, 111.0, 90.0, 100.0);
    assert_eq!(profits(&orders, bar, &peak_first), (8.0, -8.0));
    let short = [SHORT, "strategy.exit(\"x\", \"a\", limit=92, stop=108)"];
    assert_eq!(profits(&short, bar, &peak_first), (-8.0, 8.0));
}

/// The high and the low are four ticks from the open. In floats the high can
/// look nearer, but the path visits the low first, as for any two equal distances.
#[test]
fn the_low_comes_first_when_both_extremes_are_equally_near() {
    let (near, far) = ((25.76, 25.8, 25.72), (25.74, 25.78, 25.7));
    assert!(near.1 - near.0 < near.0 - near.2);
    assert!(far.1 - far.0 > far.0 - far.2);
    for (open, high, low) in [near, far] {
        let bar = (open, high, low, open);
        let exit = format!("strategy.exit(\"x\", \"a\", limit={high}, stop={low})");
        let orders = [LONG, exit.as_str()];
        let result = outcome(&script(ON, &orders), &magnified(bar, &[bar]));
        assert_eq!(counts(&result), (1, 2, 0));
        assert_eq!(exit_price(&result), low);
    }
    // One tick decides.
    let bar = (25.74, 25.77, 25.7, 25.74);
    let orders = [LONG, "strategy.exit(\"x\", \"a\", limit=25.77, stop=25.7)"];
    let result = outcome(&script(ON, &orders), &magnified(bar, &[bar]));
    assert_eq!(exit_price(&result), 25.77);
}

/// The run option turns the setting on and off, over the declaration.
#[test]
fn a_run_option_selects_the_magnifier() {
    let data = magnified(DIP_FIRST, &DIP_FIRST_HOURS);
    for (declared, option, expected) in [("", true, -8.0), (ON, false, 8.0)] {
        let mut options = RunOptions::default();
        options.strategy.use_bar_magnifier = Some(option);
        let source = script(declared, &[LONG, BRACKET]);
        let result = outcome_with(&source, &data, &options);
        assert_eq!(plot(&result, 0), [0.0, expected, expected]);
        let strategy = result.strategy.unwrap();
        assert_eq!(strategy.bar_magnifier.is_some(), option);
    }
}

/// The price jumps over the stop between two lower bars, so the stop fills at
/// the open after the jump.
#[test]
fn a_gap_between_lower_bars_fills_at_the_next_open() {
    let lower = [(100.0, 100.0, 98.0, 98.0), (90.0, 110.0, 89.0, 100.0)];
    assert_eq!(profits(&[LONG, BRACKET], DIP_FIRST, &lower), (-10.0, 8.0));
}

#[test]
fn a_trailing_stop_follows_the_lower_bars() {
    let exit = "strategy.exit(\"x\", \"a\", trail_points=300, trail_offset=200)";
    let lower = [
        (100.0, 105.0, 100.0, 102.0),
        (102.0, 110.0, 102.0, 110.0),
        (110.0, 110.0, 104.0, 104.0),
    ];
    let bar = (100.0, 110.0, 100.0, 104.0);
    assert_eq!(profits(&[LONG, exit], bar, &lower), (3.0, 8.0));
}

/// A gap in the direction of the position moves the trailing stop, also when
/// the price turns at once. The long trail is at 105 - 2, the short one at
/// 95 + 2.
#[test]
fn a_favorable_gap_moves_a_trailing_stop() {
    let exit = "strategy.exit(\"x\", \"a\", trail_points=100, trail_offset=200)";
    let rise: [Ohlc; 2] = [(100.0, 102.0, 100.0, 102.0), (105.0, 105.0, 99.0, 99.0)];
    let fall: [Ohlc; 2] = [(100.0, 100.0, 98.0, 98.0), (95.0, 101.0, 95.0, 101.0)];
    for (entry, bars, expected) in [(LONG, rise, 103.0), (SHORT, fall, 97.0)] {
        // Between two lower bars.
        let (first, second) = (bars[0], bars[1]);
        let whole = (
            first.0,
            first.1.max(second.1),
            first.2.min(second.2),
            second.3,
        );
        let result = outcome(&script(ON, &[entry, exit]), &magnified(whole, &bars));
        assert_eq!(counts(&result), (1, 2, 0));
        assert_eq!(exit_price(&result), expected);
        // Between two chart bars, without the magnifier.
        let data = daily(&[FLAT, first, second]);
        assert_eq!(
            exit_price(&outcome(&script("", &[entry, exit]), &data)),
            expected
        );
    }
}

/// A daily bar ends with its session: a lower bar after it does not belong to
/// the bar, and one before the end does, also over a weekend.
#[test]
fn lower_bars_belong_to_the_session_of_a_daily_bar() {
    let source = script(ON, &[LONG, BRACKET]);
    let [first, second, third] = DIP_FIRST_HOURS;
    let after = (120.0, 121.0, 119.0, 120.0);
    // Tuesday 5 March 2024, 09:30 in New York. The market closes at 16:00.
    let tuesday = 1_709_649_000_000;
    // Friday 5 January 2024, 21:00 in Shanghai, opens the trading day that ends
    // on Monday at 15:00.
    let friday = 1_704_459_600_000;
    for (zone, hours, opens, rows) in [
        (
            "America/New_York",
            "0930-1600:23456",
            [tuesday - DAY, tuesday, tuesday + DAY],
            vec![
                (tuesday, first, 1.0),
                (tuesday + HOUR, second, 1.0),
                (tuesday + 6 * HOUR, third, 1.0),
                (tuesday + 13 * HOUR / 2, after, 1.0),
            ],
        ),
        (
            "Asia/Shanghai",
            "2100-2300,0900-1500:23456",
            [friday - DAY, friday, friday + 3 * DAY],
            vec![
                (friday, first, 1.0),
                (friday + HOUR, second, 1.0),
                (friday + 60 * HOUR, third, 1.0),
                (friday + 66 * HOUR, after, 1.0),
            ],
        ),
    ] {
        let mut data = daily(&[FLAT, DIP_FIRST, FLAT]);
        data.time = opens.to_vec();
        data.syminfo.timezone = zone.into();
        data.syminfo.session_hours = hours.into();
        data.request_bars.insert("60".into(), feed(HOUR / 2, &rows));
        let result = outcome(&source, &data);
        assert_eq!(counts(&result), (1, 2, 0), "{zone}");
        assert_eq!(plot(&result, 0), [0.0, -8.0, -8.0], "{zone}");
    }
}

/// The position falls to 89 before the limit at 108 fills.
#[test]
fn drawdown_is_measured_on_the_lower_bars() {
    let orders = [LONG, "strategy.exit(\"x\", \"a\", limit=108)"];
    let data = magnified(DIP_FIRST, &DIP_FIRST_HOURS);
    for (setting, drawdown) in [(ON, 11.0), ("", 0.0)] {
        let source = script(setting, &orders) + "plot(strategy.max_drawdown)\n";
        let result = outcome(&source, &data);
        assert_eq!(plot(&result, 0)[1], 8.0);
        assert_eq!(plot(&result, 1)[1], drawdown);
    }
}

/// The entry at 105 fills in the first hour and its stop at 95 in the second.
/// The default path goes to 94, then to 110: it fills the entry on the way up
/// and the exit joins the book at 110.
#[test]
fn an_entry_and_its_exit_fill_in_one_bar() {
    let orders = [
        "strategy.entry(\"a\", strategy.long, stop=105)",
        "strategy.exit(\"x\", \"a\", limit=109, stop=95)",
    ];
    let lower = [
        (100.0, 106.0, 100.0, 104.0),
        (104.0, 104.0, 94.0, 94.0),
        (94.0, 110.0, 94.0, 100.0),
    ];
    let bar = (100.0, 110.0, 94.0, 100.0);
    assert_eq!(profits(&orders, bar, &lower), (-10.0, 5.0));
}

#[test]
fn every_price_of_the_path_runs_the_script_when_asked() {
    let bars = [DIP_FIRST; 3];
    let mut data = daily(&bars);
    let rows: Vec<_> = (0..9)
        .map(|i: i64| {
            let (day, hour) = (i / 3, i % 3);
            let volume = [4.0, 8.0, 12.0][hour as usize];
            let bar = DIP_FIRST_HOURS[hour as usize];
            (day * DAY + hour * HOUR, bar, volume)
        })
        .collect();
    data.request_bars.insert("60".into(), feed(HOUR, &rows));
    let source = "//@version=6\n\
        strategy(\"S\", use_bar_magnifier=true, calc_on_every_history_tick=true)\n\
        varip int runs = 0\n\
        runs += 1\n\
        if bar_index == 1\n    \
            log.info(\"{0} {1} {2} {3}\", high, low, close, volume)\n\
        plot(runs)\n";
    let result = outcome(source, &data);
    assert_eq!(plot(&result, 0), [12.0, 24.0, 36.0]);
    let messages: Vec<_> = result.logs.iter().map(|log| &log.message).collect();
    // Hour 1 is 100, 100, 89, 89. Hour 2 is 89, 89, 110, 110. Hour 3 is 110,
    // 110, 100, 100. High and low are the extremes so far.
    assert_eq!(
        messages,
        [
            "100 100 100 1",
            "100 100 100 2",
            "100 89 89 3",
            "100 89 89 4",
            "100 89 89 6",
            "100 89 89 8",
            "110 89 110 10",
            "110 89 110 12",
            "110 89 110 15",
            "110 89 110 18",
            "110 89 100 21",
            "110 89 100 24",
        ]
    );
    let off = source.replace("use_bar_magnifier=true, ", "");
    assert_eq!(plot(&outcome(&off, &data), 0), [4.0, 8.0, 12.0]);

    // A volume the chart does not have stays missing at every price.
    data.volume[1] = f64::NAN;
    let result = outcome(source, &data);
    let missing = |message: &str| message.split(' ').nth(3) == Some("NaN");
    assert_eq!(result.logs.len(), 12);
    assert!(
        result.logs.iter().all(|log| missing(&log.message)),
        "{:?}",
        result.logs
    );
}

/// A request sees the developing chart bar at each lower price, not the bar's
/// final prices.
#[test]
fn a_request_sees_the_path_so_far() {
    let data = magnified(DIP_FIRST, &DIP_FIRST_HOURS);
    let source = "//@version=6\n\
        strategy(\"S\", use_bar_magnifier=true, calc_on_every_history_tick=true)\n\
        own = request.security(syminfo.tickerid, \"\", high)\n\
        week = request.security(syminfo.tickerid, \"1W\", high, lookahead=barmerge.lookahead_on)\n\
        if bar_index == 1\n    log.info(\"{0} {1}\", own, week)\n\
        plot(close)\n";
    let result = outcome(source, &data);
    let messages: Vec<_> = result.logs.iter().map(|log| &log.message).collect();
    let (before, after) = ("100 101", "110 110");
    assert_eq!(
        messages,
        [
            before, before, before, before, before, before, after, after, after, after, after,
            after
        ]
    );
}

/// On a Heikin Ashi chart whose orders fill at the actual prices, the lower
/// bars are actual ones too: they have to match those prices, not the chart's,
/// and the broker walks them. The script still sees the chart bar's own four
/// prices, each for a quarter of the lower prices.
#[test]
fn lower_bars_go_with_the_prices_that_orders_fill_at() {
    const ACTUAL: &str = ", use_bar_magnifier=true, fill_orders_on_standard_ohlc=true";
    let actual = magnified(DIP_FIRST, &DIP_FIRST_HOURS);
    let mut chart = magnified((97.0, 110.0, 89.0, 99.0), &DIP_FIRST_HOURS);
    chart.standard_ohlc = Some(StandardOhlc {
        open: actual.open.clone(),
        high: actual.high.clone(),
        low: actual.low.clone(),
        close: actual.close.clone(),
    });
    let whole = |outcome: &RunOutcome| serde_json::to_value(&outcome.strategy).unwrap();
    for calculation in [
        "",
        ", process_orders_on_close=true",
        ", calc_on_order_fills=true",
        ", calc_on_every_history_tick=true",
        ", calc_on_every_history_tick=true, calc_on_order_fills=true",
    ] {
        let source = script(&format!("{ACTUAL}{calculation}"), &[LONG, BRACKET]);
        let result = outcome(&source, &chart);
        assert_eq!(counts(&result), (1, 2, 0), "{calculation}");
        assert_eq!(exit_price(&result), 92.0, "{calculation}");
        assert_eq!(whole(&result), whole(&outcome(&source, &actual)));
        // Without the actual prices the same lower bars are not the chart's.
        let source = script(&format!("{ON}{calculation}"), &[LONG, BRACKET]);
        assert_eq!(counts(&outcome(&source, &chart)), (0, 2, 1));
    }
    // Lower bars that have the chart's prices are not the actual ones.
    let own = [(97.0, 110.0, 89.0, 99.0)];
    chart.request_bars.insert("60".into(), hours(1, &own));
    let result = outcome(&script(ACTUAL, &[LONG, BRACKET]), &chart);
    assert_eq!(counts(&result), (0, 2, 1));
    assert_eq!(exit_price(&result), 108.0);

    chart.request_bars = actual.request_bars;
    let source = format!(
        "//@version=6\nstrategy(\"S\"{ACTUAL}, calc_on_every_history_tick=true)\n\
         if bar_index == 1\n    log.info(\"{{0}} {{1}} {{2}}\", high, low, close)\n\
         plot(close)\n"
    );
    let result = outcome(&source, &chart);
    let messages: Vec<_> = result.logs.iter().map(|log| &log.message).collect();
    let steps = ["97 97 97", "97 89 89", "110 89 110", "110 89 99"];
    assert_eq!(messages, steps.map(|step| [step; 3]).concat());
}

/// The run after a fill places the bracket. The entry fills at the first
/// price of the bar, and the bracket fills at a later one. That run sees the
/// whole chart bar. With a run at every price, the fill shares the run of its
/// own price, which sees the path so far.
#[test]
fn a_run_after_a_fill_sees_the_whole_bar() {
    let data = magnified(DIP_FIRST, &DIP_FIRST_HOURS);
    let whole = "110 89 100 24";
    for (more, profit, seen) in [
        (", use_bar_magnifier=true", -8.0, whole),
        ("", 8.0, whole),
        (
            ", use_bar_magnifier=true, calc_on_every_history_tick=true",
            -8.0,
            "100 100 100 0.25",
        ),
    ] {
        let source = format!(
            "//@version=6\nstrategy(\"S\", calc_on_order_fills=true{more})\n\
             varip string seen = na\n\
             if bar_index == 0 and volume == 24\n    {LONG}\n\
             if strategy.position_size > 0\n    {BRACKET}\n    \
                 if na(seen)\n        \
                     seen := str.format(\"{{0}} {{1}} {{2}} {{3}}\", high, low, close, volume)\n        \
                     log.info(seen)\n\
             plot(strategy.netprofit)\n"
        );
        let result = outcome(&source, &data);
        assert_eq!(plot(&result, 0)[2], profit, "{more}");
        assert_eq!(result.logs[0].message, seen, "{more}");
    }
}

/// Every run reverses the position at the next price. The closing run of the
/// magnified bar is the one at its last lower price, not at the end of each
/// lower bar, so three lower bars give twelve runs.
#[test]
fn a_fill_at_every_lower_price_runs_the_script_once_each() {
    let data = magnified(DIP_FIRST, &DIP_FIRST_HOURS);
    for (more, runs) in [
        (ON, [0.0, 12.0, 16.0]),
        ("", [0.0, 4.0, 8.0]),
        (
            ", use_bar_magnifier=true, calc_on_every_history_tick=true",
            [3.0, 15.0, 19.0],
        ),
    ] {
        let source = format!(
            "//@version=6\nstrategy(\"S\", calc_on_order_fills=true{more})\n\
             if strategy.position_size <= 0\n    {LONG}\nelse\n    \
                 strategy.entry(\"b\", strategy.short)\n\
             varip int n = -1\nn += 1\nplot(n)\n"
        );
        assert_eq!(plot(&outcome(&source, &data), 0), runs, "{more}");
    }
}

/// A stop that is reached in the run that places it fills at the next price of
/// the same lower bar. Nothing trades between two lower bars, so after the
/// last price of one the order is judged again at the next open.
#[test]
fn a_reached_stop_fills_at_the_next_lower_price() {
    let lower = [(100.0, 109.0, 90.0, 107.0), (104.0, 106.0, 99.0, 100.0)];
    let data = magnified((100.0, 109.0, 90.0, 100.0), &lower);
    for (at, stop, average) in [
        (109.0, 106.0, 90.0),
        (107.0, 106.0, 106.0),
        (107.0, 104.0, 104.0),
    ] {
        let source = format!(
            "//@version=6\n\
             strategy(\"S\", use_bar_magnifier=true, calc_on_every_history_tick=true)\n\
             if bar_index == 1 and close == {at}\n    \
                 strategy.order(\"a\", strategy.long, stop={stop})\n\
             plot(strategy.position_avg_price)\n"
        );
        assert_eq!(plot(&outcome(&source, &data), 0)[1], average, "{at} {stop}");
    }
}

/// The setting changes the broker, not the chart.
#[test]
fn chart_values_do_not_change() {
    let source = |setting: &str| {
        format!(
            "//@version=6\nstrategy(\"S\"{setting})\nplot(open)\nplot(high)\nplot(low)\n\
             plot(close)\nplot(volume)\nplot(hl2)\nplot(ta.ema(close, 2))\nplot(ta.atr(2))\n\
             plot(request.security(syminfo.tickerid, \"1W\", close))\n"
        )
    };
    let bar = (100.1, 110.3, 89.7, 100.2);
    let lower = [
        (100.1, 100.1, 89.7, 89.9),
        (89.9, 110.3, 89.9, 110.0),
        (110.0, 110.0, 100.2, 100.2),
    ];
    let data = magnified(bar, &lower);
    let on = outcome(&source(ON), &data);
    assert_eq!(counts(&on), (1, 2, 0));
    assert_eq!(on.plots, outcome(&source(""), &data).plots);
    let mut without = data;
    without.request_bars.clear();
    assert_eq!(on.plots, outcome(&source(ON), &without).plots);
}

#[test]
fn magnifier_timeframes() {
    for (chart, expected) in [
        ("1S", None),
        ("2S", Some("1S")),
        ("29S", Some("1S")),
        ("30S", Some("5S")),
        ("59S", Some("5S")),
        ("1", Some("10S")),
        ("4", Some("10S")),
        ("5", Some("30S")),
        ("9", Some("30S")),
        ("10", Some("1")),
        ("14", Some("1")),
        ("15", Some("2")),
        ("29", Some("2")),
        ("30", Some("5")),
        ("45", Some("5")),
        ("59", Some("5")),
        ("60", Some("10")),
        ("239", Some("10")),
        ("240", Some("30")),
        ("1439", Some("30")),
        ("D", Some("60")),
        ("1D", Some("60")),
        ("2D", Some("60")),
        ("3D", Some("240")),
        ("6D", Some("240")),
        ("7D", Some("1D")),
        ("1W", Some("1D")),
        ("1M", Some("1D")),
        ("12M", Some("1D")),
        ("", Some("60")),
        ("hourly", None),
        // Bars of ticks have no length in time.
        ("1T", None),
        ("100T", None),
        ("0", None),
    ] {
        assert_eq!(magnifier_timeframe(chart), expected, "{chart}");
    }
}

/// Without lower bars the run is the run without the setting, and says so.
#[test]
fn bars_without_data_are_reported() {
    let data = daily(&[FLAT, DIP_FIRST, FLAT]);
    let mut on = outcome(&script(ON, &[LONG, BRACKET]), &data);
    let off = outcome(&script("", &[LONG, BRACKET]), &data);
    let expected = BarMagnifierReport {
        timeframe: Some("60".into()),
        bars_without_data: 3,
        ..BarMagnifierReport::default()
    };
    assert_eq!(
        on.strategy.as_mut().unwrap().bar_magnifier.take(),
        Some(expected)
    );
    assert_eq!(on, off);
    let json = serde_json::to_string(&off).unwrap();
    assert!(!json.contains("barMagnifier"), "{json}");

    let mut seconds = data;
    seconds.timeframe = "1S".into();
    seconds.time = vec![0, 1000, 2000];
    let result = outcome(&script(ON, &[LONG, BRACKET]), &seconds);
    assert_eq!(report(&result), BarMagnifierReport::default());
    let json = serde_json::to_value(&result).unwrap();
    assert_eq!(
        json["strategy"]["barMagnifier"],
        serde_json::json!({"barsMagnified": 0, "barsWithoutData": 0, "barsNotMatching": 0})
    );
}

/// Lower bars that are not the chart bar's own keep the default path, which
/// takes the profit of 8.
#[test]
fn lower_bars_must_have_the_prices_of_the_chart_bar() {
    let hour = DIP_FIRST_HOURS;
    let scaled = hour.map(|(o, h, l, c)| (o * 4.0, h * 4.0, l * 4.0, c * 4.0));
    let mut higher = hour;
    higher[1].1 = 112.0;
    let mut opens = hour;
    opens[0].0 = 99.0;
    let mut closes = hour;
    closes[2].3 = 101.0;
    let cases: [(&str, &[Ohlc]); 6] = [
        ("the first hour is missing", &hour[1..]),
        ("the last hour is missing", &hour[..2]),
        ("other price adjustment", &scaled),
        ("a higher high", &higher),
        ("another open", &opens),
        ("another close", &closes),
    ];
    for (what, lower) in cases {
        let result = outcome(&script(ON, &[LONG, BRACKET]), &magnified(DIP_FIRST, lower));
        assert_eq!(counts(&result), (0, 2, 1), "{what}");
        assert_eq!(plot(&result, 0)[2], 8.0, "{what}");
    }
    // Less than half a tick is no difference.
    for (offset, expected) in [(0.004, (1, 2, 0)), (0.006, (0, 2, 1))] {
        for lane in 0..4 {
            let mut lower = hour;
            match lane {
                0 => lower[0].0 -= offset,
                1 => lower[1].1 -= offset,
                2 => lower[0].2 += offset,
                _ => lower[2].3 += offset,
            }
            let mut data = magnified(DIP_FIRST, &lower);
            // Keep the other lower prices off the extreme that moved.
            if lane == 1 {
                let feed = data.request_bars.get_mut("60").unwrap();
                feed.close[1] = 109.0;
                feed.open[2] = 109.0;
                feed.high[2] = 109.0;
            } else if lane == 2 {
                let feed = data.request_bars.get_mut("60").unwrap();
                feed.close[0] = 90.0;
                feed.open[1] = 90.0;
                feed.low[1] = 90.0;
            }
            let result = outcome(&script(ON, &[LONG, BRACKET]), &data);
            assert_eq!(counts(&result), expected, "lane {lane}, offset {offset}");
        }
    }
}

/// The path uses the chart's own price where a lower price is the same one:
/// the entry fills at the chart's open and a limit at the chart's high fills.
#[test]
fn a_price_within_half_a_tick_is_the_chart_price() {
    let lower = [
        (100.004, 100.004, 89.0, 89.0),
        (89.0, 109.996, 89.0, 109.0),
        (109.0, 109.0, 100.0, 100.004),
    ];
    let orders = [LONG, "strategy.exit(\"x\", \"a\", limit=110)"];
    let result = outcome(&script(ON, &orders), &magnified(DIP_FIRST, &lower));
    assert_eq!(counts(&result), (1, 2, 0));
    let trade = &result.strategy.as_ref().unwrap().trades[0];
    assert_eq!((trade.entry_price, trade.exit_price), (100.0, 110.0));
}

/// A day on the exchange's clock has 23 or 25 hours when the clock changes.
/// A lower bar belongs to the chart bar in which it opens.
#[test]
fn lower_bars_belong_to_the_bar_in_which_they_open() {
    let start = |days: i64, hours: i64| days * DAY + hours * HOUR;
    // 8 March 2026 from 05:00 to 04:00 UTC and 1 November from 04:00 to 05:00.
    for (first, length) in [(start(20_520, 5), 23), (start(20_758, 4), 25)] {
        let mut data = daily(&[DIP_FIRST, FLAT]);
        data.syminfo.timezone = "America/New_York".into();
        data.time = vec![first, first + length * HOUR];
        let mut rows: Vec<_> = (0..length)
            .map(|hour| (first + hour * HOUR, (100.0, 100.0, 100.0, 100.0), 1.0))
            .collect();
        // The last hour alone reaches the extremes of the first day.
        rows.last_mut().unwrap().1 = DIP_FIRST;
        rows.push((first + length * HOUR, FLAT, 1.0));
        data.request_bars.insert("60".into(), feed(HOUR, &rows));
        let result = outcome(&script(ON, &[LONG]), &data);
        assert_eq!(counts(&result), (2, 0, 0), "{length} hours");
        // A supplied close ends the day before that hour.
        data.time_close = vec![first + (length - 1) * HOUR, first + 40 * HOUR];
        let result = outcome(&script(ON, &[LONG]), &data);
        assert_eq!(counts(&result), (1, 0, 1), "{length} hours");
    }
    // Bars of 25 minutes with bars of 2: the one from 24 to 26 is in the first.
    let minute = 60_000;
    let mut data = daily(&[DIP_FIRST, FLAT]);
    data.timeframe = "25".into();
    data.time = vec![0, 25 * minute];
    let rows = [(24 * minute, DIP_FIRST, 1.0), (26 * minute, FLAT, 1.0)];
    data.request_bars
        .insert("2".into(), feed(2 * minute, &rows));
    assert_eq!(counts(&outcome(&script(ON, &[LONG]), &data)), (2, 0, 0));
}

#[test]
fn only_the_magnifier_timeframe_is_accepted_below_the_chart() {
    let refused = |data: &MarketData| {
        let error = data.validate().expect_err("refused");
        assert_eq!(error.kind, RuntimeErrorKind::MalformedMarketData);
        error.message
    };
    let with = |timeframe: &str, key: &str| {
        let mut data = daily(&[FLAT, DIP_FIRST, FLAT]);
        data.timeframe = timeframe.into();
        let lower = hours(1, &DIP_FIRST_HOURS);
        data.request_bars.insert(key.into(), lower);
        data
    };
    assert!(with("1D", "60").validate().is_ok());
    for key in ["30", "5", "240"] {
        assert_eq!(
            refused(&with("1D", key)),
            format!("requestBars timeframe `{key}` is below the chart timeframe. The bar magnifier of a `1D` chart reads `60`")
        );
    }
    let mut weekly = with("1W", "1D");
    weekly.time = vec![0, 7 * DAY, 14 * DAY];
    assert!(weekly.validate().is_ok());
    let days = weekly.request_bars.remove("1D").unwrap();
    weekly.request_bars.insert("D".into(), days.clone());
    assert!(weekly.validate().is_ok());
    assert_eq!(counts(&outcome(&script(ON, &[LONG]), &weekly)).1, 2);
    weekly.request_bars.insert("1D".into(), days);
    assert!(refused(&weekly).contains("duplicate requestBars timeframe"));

    let change = |edit: fn(&mut RequestTimeframeBars)| {
        let mut data = with("1D", "60");
        edit(data.request_bars.get_mut("60").unwrap());
        refused(&data)
    };
    assert!(change(|feed| feed.low.truncate(2)).contains("one equal, nonzero length"));
    assert!(change(|feed| feed.high[1] = f64::NAN).contains("at index 1"));
    assert!(change(|feed| feed.time_close[0] += 1).contains("at index 1"));

    let mut feeds = daily(&[FLAT; 3]);
    let lower = hours(1, &DIP_FIRST_HOURS);
    let other = std::collections::HashMap::from([("60".to_string(), lower)]);
    feeds.request_feeds.insert("X".into(), other);
    assert!(refused(&feeds).contains("is below the chart timeframe"));
}

/// Every script accepts the bars, and only the broker reads them.
#[test]
fn requests_and_other_scripts_do_not_see_the_lower_bars() {
    let data = magnified(DIP_FIRST, &DIP_FIRST_HOURS);
    let mut without = data.clone();
    without.request_bars.clear();
    for source in [
        "//@version=6\nindicator(\"I\")\nplot(request.security(syminfo.tickerid, \"1W\", close))\n",
        "//@version=6\nstrategy(\"S\")\nplot(request.security(syminfo.tickerid, \"1W\", close))\n",
    ] {
        assert_eq!(outcome(source, &data), outcome(source, &without));
    }
    for timeframe in ["\"60\"", "input.timeframe(\"60\")"] {
        let source = format!(
            "//@version=6\nstrategy(\"S\"{ON})\nplot(request.security(syminfo.tickerid, {timeframe}, close))\n"
        );
        let result = run(&compile(&source), &data, &RunOptions::default());
        assert_eq!(
            result.errors[0].kind,
            RuntimeErrorKind::SecurityTimeframeBelowChart
        );
    }
    // A requested feed works beside them.
    let mut both = data;
    let week = feed(7 * DAY, &[(-3 * DAY, (1.0, 500.0, 1.0, 400.0), 1.0)]);
    both.request_bars.insert("1W".into(), week);
    let source = script(ON, &[LONG, BRACKET])
        + "plot(request.security(syminfo.tickerid, \"1W\", high, lookahead=barmerge.lookahead_on))\n";
    let result = outcome(&source, &both);
    assert_eq!(plot(&result, 0)[2], -8.0);
    assert_eq!(plot(&result, 1), [500.0; 3]);
}

/// Bars that the run leaves out are in no count.
#[test]
fn skipped_bars_are_not_counted() {
    let data = magnified(DIP_FIRST, &DIP_FIRST_HOURS);
    let source = script(", use_bar_magnifier=true, calc_bars_count=2", &[LONG]);
    assert_eq!(counts(&outcome(&source, &data)), (1, 1, 0));
    let options = RunOptions {
        max_bars: Some(2),
        ..RunOptions::default()
    };
    let result = outcome_with(&script(ON, &[LONG, BRACKET]), &data, &options);
    assert_eq!(counts(&result), (1, 1, 0));
    assert_eq!(plot(&result, 0), [0.0, -8.0]);
}

/// Each lower bar costs four instructions of the run, taken before it is read,
/// and the bars are part of the memory that a run reserves.
#[test]
fn lower_bars_are_charged() {
    let data = magnified(DIP_FIRST, &DIP_FIRST_HOURS);
    let mut without = data.clone();
    without.request_bars.clear();
    // The script places no order, so both runs execute the same instructions.
    let program = compile("//@version=6\nstrategy(\"S\", use_bar_magnifier=true)\nplot(close)\n");
    let result = |data: &MarketData, limit: u64| {
        let options = RunOptions {
            max_instructions_per_run: limit,
            ..RunOptions::default()
        };
        run(&program, data, &options)
    };
    let needed = (1..10_000)
        .find(|&limit| result(&without, limit).errors.is_empty())
        .expect("a sufficient limit");
    assert!(result(&data, needed + 12).errors.is_empty());
    assert!(!result(&data, needed + 11).errors.is_empty());
    // One bar costs a third. With one unit too few, bar 1 stops before it runs.
    let error = result(&data, needed / 3 + 11).errors.remove(0);
    assert_eq!(error.kind, RuntimeErrorKind::RunInstructionLimitExceeded);
    assert_eq!((error.bar_index, error.instruction_offset), (Some(1), None));

    let memory = |data: &MarketData, limit: usize| {
        let options = RunOptions {
            max_vm_bytes_per_run: limit,
            ..RunOptions::default()
        };
        run(&program, data, &options)
    };
    let limit = (1..1_000)
        .map(|step| step * 1_024)
        .find(|&limit| memory(&without, limit).errors.is_empty())
        .expect("a sufficient limit");
    let mut long = data;
    let rows: Vec<_> = (0..1_000)
        .map(|hour| (3 * DAY + hour * HOUR, FLAT, 1.0))
        .collect();
    long.request_bars.insert("60".into(), feed(HOUR, &rows));
    let result = memory(&long, limit);
    assert_eq!(result.bars_executed, 0);
    assert_eq!(
        result.errors[0].kind,
        RuntimeErrorKind::VmMemoryLimitExceeded
    );
}

fn tick(bar_index: usize, price: f64, is_bar_close: bool) -> Tick {
    Tick {
        bar_index,
        open: price,
        high: price,
        low: price,
        close: price,
        volume: 1.0,
        time: bar_index as i64 * DAY,
        trading_day: None,
        time_now: None,
        is_bar_close,
        standard_ohlc: None,
    }
}

/// A run with magnified history goes live, and live ticks are not magnified.
#[test]
fn live_ticks_follow_a_magnified_history() {
    let data = magnified(DIP_FIRST, &DIP_FIRST_HOURS);
    let source = script(ON, &[LONG, BRACKET])
        + "if bar_index == 2\n    strategy.order(\"b\", strategy.long, limit=95)\n\
           plot(strategy.position_avg_price)\n\
           plot(request.security(syminfo.tickerid, \"1W\", close))\n";
    let program = compile(&source);
    let ticks = vec![
        tick(3, 97.0, false),
        tick(3, 94.0, false),
        tick(3, 96.0, true),
        tick(3, 96.0, true),
    ];
    let options = RunOptions {
        realtime: Some(RealtimeSim {
            ticks: ticks.clone(),
        }),
        ..RunOptions::default()
    };
    let batch = run(&program, &data, &options);
    assert!(batch.errors.is_empty(), "{:?}", batch.errors);
    assert_eq!(counts(&batch), (1, 2, 0));
    assert_eq!(plot(&batch, 0), [0.0, -8.0, -8.0, -8.0]);

    let mut without = data.clone();
    without.request_bars.clear();
    assert_eq!(run(&program, &without, &options).plots[2], batch.plots[2]);

    let mut session =
        IncrementalSession::new(&program, &data, &RunOptions::default()).expect("a session");
    let history = run(&program, &data, &RunOptions::default());
    assert_eq!(session.result(), history);
    let mut live = history;
    for tick in ticks {
        live = session.advance(&[tick]);
        assert!(live.errors.is_empty(), "{:?}", live.errors);
    }
    assert_eq!(counts(&live), (1, 2, 0));
    assert_eq!(live.plots, batch.plots);

    let mut requested = data;
    let week = feed(21 * DAY, &[(0, FLAT, 1.0)]);
    requested.request_bars.insert("3W".into(), week);
    let refused = run(&program, &requested, &options);
    assert!(refused.errors[0].message.contains("complete history"));
}

/// Ticks that run the last history bar again replace its magnified fills, so
/// the bar leaves the count it was in. A second re-run changes nothing more.
#[test]
fn a_bar_that_ticks_run_again_leaves_the_counts() {
    // The day before is flat. This one goes up to 110 first on its own path,
    // and the ticks do too.
    let days = daily(&[FLAT, DIP_FIRST]);
    let with = |lower: &[Ohlc]| {
        let mut data = days.clone();
        data.request_bars.insert("60".into(), hours(1, lower));
        data
    };
    let program = compile(&script(ON, &[LONG, BRACKET]));
    let prices = [100.0, 110.0, 89.0, 100.0];
    let ticks: Vec<_> = (0..8)
        .map(|index| tick(1, prices[index % 4], index % 4 == 3))
        .collect();
    let options = RunOptions {
        realtime: Some(RealtimeSim {
            ticks: ticks.clone(),
        }),
        ..RunOptions::default()
    };
    for (data, before, profit) in [
        (with(&DIP_FIRST_HOURS), (1, 1, 0), -8.0),
        (with(&[FLAT]), (0, 1, 1), 8.0),
        (days.clone(), (0, 2, 0), 8.0),
    ] {
        let batch = run(&program, &data, &options);
        assert!(batch.errors.is_empty(), "{:?}", batch.errors);
        assert_eq!(counts(&batch), (0, 1, 0));
        assert_eq!(plot(&batch, 0), [0.0, 10.0]);

        let mut session =
            IncrementalSession::new(&program, &data, &RunOptions::default()).expect("a session");
        let history = session.result();
        assert_eq!(counts(&history), before);
        assert_eq!(plot(&history, 0), [0.0, profit]);
        for tick in &ticks {
            let live = session.advance(std::slice::from_ref(tick));
            assert!(live.errors.is_empty(), "{:?}", live.errors);
            assert_eq!(counts(&live), (0, 1, 0));
        }
        // An appended bar is in no count either.
        assert_eq!(counts(&session.advance(&[tick(2, 100.0, true)])), (0, 1, 0));
    }
}

/// JSON from a run before the report existed still loads.
#[test]
fn the_report_survives_json() {
    let data = magnified(DIP_FIRST, &DIP_FIRST_HOURS);
    let result = outcome(&script(ON, &[LONG, BRACKET]), &data);
    let mut json = serde_json::to_value(&result).unwrap();
    assert_eq!(
        json["strategy"]["barMagnifier"],
        serde_json::json!({
            "timeframe": "60", "barsMagnified": 1, "barsWithoutData": 2, "barsNotMatching": 0
        })
    );
    let loaded: RunOutcome = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(report(&loaded), report(&result));
    json["strategy"]
        .as_object_mut()
        .unwrap()
        .remove("barMagnifier");
    let loaded: RunOutcome = serde_json::from_value(json).unwrap();
    assert_eq!(loaded.strategy.unwrap().bar_magnifier, None);
}

/// A linear congruential generator, so that each run walks the same bars.
struct Random(u64);

impl Random {
    fn below(&mut self, bound: u64) -> i64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) % bound) as i64
    }
}

/// An exit order in ticks from the entry price, which is 0 here. Prices are
/// ticks in the direction of the position.
#[derive(Clone, Copy)]
enum Exit {
    Bracket { limit: i64, stop: i64 },
    Trail { points: i64, offset: i64 },
}

/// Walk `bars` after an entry at the first open. Returns the bar and the price
/// of the exit. Within a bar the price moves; between bars it jumps.
fn walk(exit: Exit, bars: &[[i64; 4]], up_is: i64) -> Option<(usize, i64)> {
    let mut best: Option<i64> = None;
    for (index, &[open, high, low, close]) in bars.iter().enumerate() {
        let path = if (high - open).abs() < (open - low).abs() {
            [open, high, low, close]
        } else {
            [open, low, high, close]
        };
        let path = path.map(|price| price * up_is);
        for step in 0..4 {
            let (from, to) = (path[step.max(1) - 1], path[step]);
            match exit {
                Exit::Bracket { limit, stop } => {
                    if from >= limit || from <= stop {
                        return Some((index, from));
                    }
                    if to >= limit {
                        return Some((index, limit));
                    }
                    if to <= stop {
                        return Some((index, stop));
                    }
                }
                Exit::Trail { points, offset } => {
                    if let Some(best) = best {
                        let stop = best - offset;
                        if from <= stop {
                            return Some((index, from));
                        }
                        if to <= stop {
                            return Some((index, stop));
                        }
                    }
                    if best.is_some() || to >= points {
                        best = Some(best.unwrap_or(to).max(to));
                    }
                }
            }
        }
    }
    None
}

/// Random days made of random hours, against [`walk`].
#[test]
fn fills_agree_with_an_independent_walk() {
    let mut random = Random(7);
    let (mut exits, mut changed) = (0, 0);
    for case in 0..400 {
        let long = case % 2 == 0;
        let up_is = if long { 1 } else { -1 };
        // Day 0 is flat at 0 ticks, which is a price of 100.
        let mut price = 0;
        let mut lower = Vec::new();
        let mut chart = vec![[0; 4]];
        for day in 1..=4 {
            let mut whole: Option<[i64; 4]> = None;
            for hour in 0..6 {
                if (day, hour) != (1, 0) && random.below(2) == 0 {
                    price += random.below(161) - 80;
                }
                let close = price + random.below(121) - 60;
                let high = price.max(close) + random.below(40);
                let low = price.min(close) - random.below(40);
                let bar = [price, high, low, close];
                lower.push((day * DAY + hour * 4 * HOUR, bar));
                whole = Some(whole.map_or(bar, |whole| {
                    [whole[0], whole[1].max(high), whole[2].min(low), close]
                }));
                price = close;
            }
            chart.push(whole.unwrap());
        }
        let exit = if case % 4 < 2 {
            Exit::Bracket {
                limit: 60 + random.below(150),
                stop: -60 - random.below(150),
            }
        } else {
            Exit::Trail {
                points: 1 + random.below(120),
                offset: 1 + random.below(150),
            }
        };
        let priced = |[open, high, low, close]: [i64; 4]| {
            let price = |ticks: i64| (10_000 + ticks) as f64 / 100.0;
            (price(open), price(high), price(low), price(close))
        };
        let bars: Vec<_> = chart.iter().map(|&bar| priced(bar)).collect();
        let rows: Vec<_> = lower
            .iter()
            .map(|&(time, bar)| (time, priced(bar), 1.0))
            .collect();
        let mut data = daily(&bars);
        data.request_bars.insert("60".into(), feed(HOUR, &rows));
        let order = match exit {
            Exit::Bracket { limit, stop } => format!(
                "strategy.exit(\"x\", \"a\", limit={:?}, stop={:?})",
                (10_000 + up_is * limit) as f64 / 100.0,
                (10_000 + up_is * stop) as f64 / 100.0
            ),
            Exit::Trail { points, offset } => {
                format!("strategy.exit(\"x\", \"a\", trail_points={points}, trail_offset={offset})")
            }
        };
        let source = script(ON, &[if long { LONG } else { SHORT }, &order]);
        let result = outcome(&source, &data);
        assert_eq!(counts(&result), (4, 1, 0));
        let hourly: Vec<_> = lower.iter().map(|row| row.1).collect();
        let expected =
            walk(exit, &hourly, up_is).map(|(hour, price)| (1 + hour as u32 / 6, price * up_is));
        let trades = &result.strategy.as_ref().unwrap().trades;
        let found = trades.first().map(|trade| {
            let ticks = trade.exit_price * 100.0 - 10_000.0;
            assert!((ticks - ticks.round()).abs() < 1e-6);
            (trade.exit_bar, ticks.round() as i64)
        });
        assert_eq!(found, expected, "case {case}\n{source}\n{lower:?}");
        exits += usize::from(found.is_some());
        let default = outcome(&source.replace(ON, ""), &data);
        changed += usize::from(default.strategy.unwrap().trades != *trades);
    }
    assert!(exits > 300 && changed > 50, "{exits} {changed}");
}

/// Exits a distance in ticks away have levels on the tick grid, and a lower bar
/// that touches one exactly fills it. In decimal ticks the sum of the prices
/// would miss the level by a float step.
#[test]
fn exits_in_ticks_fill_on_an_exact_touch_of_a_lower_bar() {
    let at = |ticks: i32| f64::from(ticks) * 0.1;
    let bar = |[open, high, low, close]: [i32; 4]| (at(open), at(high), at(low), at(close));
    let flat = [102, 102, 102, 102];
    let bracket = "strategy.exit(\"x\", \"a\", profit=3, loss=3)";
    let trail = "strategy.exit(\"x\", \"a\", trail_points=3, trail_offset=2)";
    // The chart bar and its lower bars, and the exits with the magnifier and
    // without it.
    let cases = [
        // The stop loss at 99 comes first in the lower bars, the take profit at
        // 105 in the chart bar.
        (
            bracket,
            [102, 105, 98, 102],
            [[102, 102, 99, 99], [99, 105, 98, 102]],
            Some(99),
            Some(105),
        ),
        // The high of 105 starts the trail. The jump to 107 moves its stop to
        // 105, and the low of the second bar touches it.
        (
            trail,
            [102, 107, 101, 105],
            [[102, 105, 101, 105], [107, 107, 105, 105]],
            Some(105),
            Some(105),
        ),
        // One tick less does not reach it.
        (
            trail,
            [102, 107, 101, 106],
            [[102, 105, 101, 105], [107, 107, 106, 106]],
            None,
            None,
        ),
        // The first lower bar rises to 105 and falls to 103, where the trail
        // stops. The chart bar only shows the fall from 108.
        (
            trail,
            [102, 108, 101, 103],
            [[102, 105, 101, 103], [103, 108, 103, 103]],
            Some(103),
            Some(106),
        ),
    ];
    for (exit, whole, lower, on, off) in cases {
        let mut data = daily(&[bar(flat), bar(whole), bar([104, 104, 104, 104])]);
        data.mintick = 0.1;
        data.request_bars
            .insert("60".into(), hours(1, &lower.map(bar)));
        for (setting, expected) in [(ON, on), ("", off)] {
            let result = outcome(&script(setting, &[LONG, exit]), &data);
            if setting == ON {
                assert_eq!(counts(&result), (1, 2, 0));
            }
            let first = (result.strategy.as_ref().unwrap().trades.first())
                .filter(|trade| trade.exit_bar == 1)
                .map(|trade| trade.exit_price);
            assert_eq!(first, expected.map(at), "{setting} {exit} {whole:?}");
        }
    }
}

/// The trail reaches 110 on the first day. On the second day the lower bars
/// rise to 113 before they fall, so the stop is 110. The chart bar falls first
/// and stops at 107. A call on every calculation changes neither.
#[test]
fn a_repeated_trailing_exit_follows_the_lower_bars() {
    let exit = "strategy.exit(\"x\", \"a\", trail_points=100, trail_offset=300)";
    let mut data = daily(&[
        FLAT,
        (100.0, 110.0, 100.0, 108.0),
        (108.0, 113.0, 104.0, 105.0),
        FLAT,
    ]);
    let mut lower = hours(
        1,
        &[(100.0, 104.0, 100.0, 103.0), (103.0, 110.0, 103.0, 108.0)],
    );
    let second = hours(
        2,
        &[
            (108.0, 108.0, 107.5, 107.8),
            (107.8, 113.0, 107.8, 113.0),
            (113.0, 113.0, 104.0, 105.0),
        ],
    );
    lower.time.extend(second.time);
    lower.time_close.extend(second.time_close);
    lower.open.extend(second.open);
    lower.high.extend(second.high);
    lower.low.extend(second.low);
    lower.close.extend(second.close);
    lower.volume.extend(second.volume);
    data.request_bars.insert("60".into(), lower);
    for (setting, expected) in [(ON, 110.0), ("", 107.0)] {
        for calculation in [
            "",
            ", calc_on_order_fills=true",
            ", calc_on_every_history_tick=true",
            ", process_orders_on_close=true",
        ] {
            let arguments = format!("{setting}{calculation}");
            let once = script(&arguments, &[LONG, exit]);
            let repeated = script(&arguments, &[LONG]) + exit + "\n";
            for source in [once, repeated] {
                let result = outcome(&source, &data);
                if setting == ON {
                    assert_eq!(counts(&result), (2, 2, 0));
                }
                let trades = &result.strategy.as_ref().unwrap().trades;
                let exits: Vec<_> = trades.iter().map(|t| (t.exit_bar, t.exit_price)).collect();
                assert_eq!(exits, [(2, expected)], "{source}");
            }
        }
    }
}

/// Lower bars do not have the prices of a chart bar that misses one. The broker
/// then walks the known prices of the chart bar, as without the magnifier.
#[test]
fn a_bar_with_a_missing_price_is_not_magnified() {
    let (open, high, low, close) = DIP_FIRST;
    for missing in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        for (bar, profit) in [
            // The entry fills at 89, already below the stop.
            ((missing, high, low, close), 0.0),
            ((open, missing, low, close), -8.0),
            ((open, high, missing, close), 8.0),
            ((open, high, low, missing), 8.0),
            // The entry waits for the last day.
            ((missing, missing, missing, missing), 0.0),
        ] {
            let data = magnified(bar, &DIP_FIRST_HOURS);
            let on = outcome(&script(ON, &[LONG, BRACKET]), &data);
            assert_eq!(counts(&on), (0, 2, 1), "{bar:?}");
            assert_eq!(plot(&on, 0)[2], profit, "{bar:?}");
            let off = outcome(&script("", &[LONG, BRACKET]), &data);
            let (on, off) = (on.strategy.unwrap(), off.strategy.unwrap());
            assert_eq!(on.trades, off.trades, "{bar:?}");
            assert_eq!(on.equity, off.equity, "{bar:?}");
        }
        // An order that waited fills in a magnified bar along its lower bars.
        let gap = (missing, missing, missing, missing);
        let mut data = daily(&[FLAT, gap, DIP_FIRST]);
        data.request_bars
            .insert("60".into(), hours(2, &DIP_FIRST_HOURS));
        let result = outcome(&script(ON, &[LONG, BRACKET]), &data);
        assert_eq!(counts(&result), (1, 2, 0));
        assert_eq!(plot(&result, 0), [0.0, 0.0, -8.0]);
    }
}
