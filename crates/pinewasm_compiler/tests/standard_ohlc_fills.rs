//! `fill_orders_on_standard_ohlc` fills the orders of a strategy on a Heikin
//! Ashi chart at the actual prices, which the host supplies as `standardOhlc`.
//! The script keeps seeing the chart's own bars.
use pinewasm_compiler::{
    compile, compile_and_run, run_program, CompileOptions, IncrementalSession, MarketData,
    PreparedProgram, Program, RealtimeSim, RunOptions, RunResult, RuntimeErrorKind, StandardOhlc,
    StandardPrices, Tick, Value,
};
use serde_json::json;

const NAN: f64 = f64::NAN;
const DAY: i64 = 86_400_000;

/// The actual prices of four bars.
fn standard() -> StandardOhlc {
    StandardOhlc {
        open: vec![100.0, 107.0, 111.0, 113.0],
        high: vec![110.0, 114.0, 118.0, 120.0],
        low: vec![95.0, 105.0, 109.0, 110.0],
        close: vec![108.0, 111.0, 113.0, 115.0],
    }
}

/// A chart whose own bars are `bars`. Every price is a whole number of ticks.
fn chart(bars: StandardOhlc) -> MarketData {
    let n = bars.close.len();
    MarketData {
        open: bars.open,
        high: bars.high,
        low: bars.low,
        close: bars.close,
        volume: vec![1.0; n],
        time: (0..n as i64)
            .map(|bar| 1_700_006_400_000 + bar * DAY)
            .collect(),
        mintick: 0.03125,
        ..MarketData::default()
    }
}

/// The Heikin Ashi bars of [`standard`], worked out by hand: the close is the
/// average of the four prices, and the open is the average of the previous
/// open and close (at first of the bar's own).
fn heikin_ashi() -> MarketData {
    chart(StandardOhlc {
        open: vec![104.0, 103.625, 106.4375, 109.59375],
        high: vec![110.0, 114.0, 118.0, 120.0],
        low: vec![95.0, 103.625, 106.4375, 109.59375],
        close: vec![103.25, 109.25, 112.75, 114.5],
    })
}

/// The Heikin Ashi chart with its actual prices.
fn market() -> MarketData {
    MarketData {
        standard_ohlc: Some(standard()),
        ..heikin_ashi()
    }
}

fn script(settings: &str, body: &str) -> String {
    format!("//@version=6\nstrategy(\"Fills\", initial_capital=10000{settings})\n{body}\n")
}

const ON: &str = ", fill_orders_on_standard_ohlc=true";
const ENTRY: &str = "if bar_index == 0\n    strategy.entry(\"L\", strategy.long)\n";

fn program(source: &str) -> Program {
    let result = compile(source, CompileOptions::default());
    assert!(result.success, "{source}\n{:?}", result.diagnostics);
    result.program.unwrap()
}

fn outcome(source: &str, data: &MarketData, options: &RunOptions) -> RunResult {
    run_program(&program(source), data, options)
}

fn number(value: &Value) -> f64 {
    match value {
        Value::Float(value) => *value,
        Value::Int(value) => *value as f64,
        Value::Na => NAN,
        other => panic!("unexpected {other:?}"),
    }
}

fn plots(result: &RunResult) -> Vec<Vec<f64>> {
    assert!(
        result.runtime_errors.is_empty(),
        "{:?}",
        result.runtime_errors
    );
    result
        .plots
        .iter()
        .map(|plot| plot.values.iter().map(number).collect())
        .collect()
}

#[track_caller]
fn assert_plots(source: &str, data: &MarketData, expected: &[&[f64]]) {
    assert_values(&outcome(source, data, &RunOptions::default()), expected);
}

#[track_caller]
fn assert_values(result: &RunResult, expected: &[&[f64]]) {
    // `NaN == NaN` is false, so compare the text.
    let actual = plots(result);
    let expected: Vec<Vec<f64>> = expected.iter().map(|plot| plot.to_vec()).collect();
    let text = |plots: &[Vec<f64>]| format!("{plots:?}").replace("-0.0", "0.0");
    assert_eq!(text(&actual), text(&expected));
}

/// The strategy section as JSON, so that missing values compare equal.
fn strategy(result: &RunResult) -> serde_json::Value {
    assert!(
        result.runtime_errors.is_empty(),
        "{:?}",
        result.runtime_errors
    );
    serde_json::to_value(result.strategy.as_ref().expect("a strategy")).unwrap()
}

#[track_caller]
fn assert_malformed(result: &RunResult, message: &str) {
    assert_eq!(result.runtime_errors.len(), 1);
    let error = &result.runtime_errors[0];
    assert_eq!(error.kind, RuntimeErrorKind::MalformedMarketData);
    assert!(error.message.contains(message), "{}", error.message);
}

const POSITION: &str = "plot(strategy.position_avg_price)\nplot(strategy.openprofit)\n";

#[test]
fn a_market_entry_fills_at_the_actual_open() {
    let body = format!("{ENTRY}{POSITION}plot(close)\nplot(open)\nplot(high)\nplot(low)");
    let text = script(ON, &body);
    let bars = heikin_ashi();
    // Bought at 107 and valued at the actual closes 111, 113 and 115.
    assert_plots(
        &text,
        &market(),
        &[
            &[NAN, 107.0, 107.0, 107.0],
            &[0.0, 4.0, 6.0, 8.0],
            &bars.close,
            &bars.open,
            &bars.high,
            &bars.low,
        ],
    );
    let section = outcome(&text, &market(), &RunOptions::default())
        .strategy
        .unwrap();
    assert_eq!(section.equity, [10_000.0, 10_004.0, 10_006.0, 10_008.0]);
    assert_eq!(section.open_profit, 8.0);
}

#[test]
fn orders_fill_at_the_chart_bars_without_the_option_or_the_prices() {
    let body = format!("{ENTRY}{POSITION}");
    let expected: &[&[f64]] = &[
        &[NAN, 103.625, 103.625, 103.625],
        &[0.0, 5.625, 9.125, 10.875],
    ];
    let off = ", fill_orders_on_standard_ohlc=false";
    for (settings, data) in [
        (ON, heikin_ashi()),
        ("", market()),
        (off, market()),
        ("", heikin_ashi()),
    ] {
        let text = script(settings, &body);
        assert_plots(&text, &data, expected);
        let section = outcome(&text, &data, &RunOptions::default())
            .strategy
            .unwrap();
        assert_eq!(
            section.equity,
            [10_000.0, 10_005.625, 10_009.125, 10_010.875]
        );
        assert_eq!(section.open_profit, 10.875);
    }
}

#[test]
fn a_host_override_decides_in_both_directions() {
    let fill = |settings: &str, choice: serde_json::Value| {
        let options: RunOptions =
            serde_json::from_value(json!({ "strategy": { "fillOrdersOnStandardOhlc": choice } }))
                .unwrap();
        let text = script(settings, &format!("{ENTRY}{POSITION}"));
        plots(&outcome(&text, &market(), &options))[0][1]
    };
    assert_eq!(fill("", json!(true)), 107.0);
    assert_eq!(fill(ON, json!(false)), 103.625);
    assert_eq!(fill("", json!(null)), 103.625);
    assert_eq!(fill(ON, json!(null)), 107.0);
}

#[test]
fn a_heikin_ashi_chart_keeps_its_chart_type() {
    let text = script(
        ON,
        &format!("{ENTRY}plot(strategy.position_avg_price)\nplot(chart.is_heikinashi ? 1 : 0)"),
    );
    let mut data = chart(StandardOhlc {
        open: vec![100.0, 104.5, 107.0],
        high: vec![112.0; 3],
        low: vec![90.0; 3],
        close: vec![109.0; 3],
    });
    let options: CompileOptions =
        serde_json::from_value(json!({ "chartType": "heikinashi" })).unwrap();
    let mut run = |standard: Option<StandardOhlc>| {
        data.standard_ohlc = standard;
        plots(&compile_and_run(
            &text,
            &data,
            options,
            &RunOptions::default(),
        ))
    };
    assert_eq!(run(None)[0][1], 104.5);
    let actual = StandardOhlc {
        open: vec![100.0, 107.0, 108.0],
        high: vec![112.0; 3],
        low: vec![90.0; 3],
        close: vec![109.0; 3],
    };
    let result = run(Some(actual));
    assert_eq!(result[0][1], 107.0);
    assert_eq!(result[1], [1.0; 3]);
}

#[test]
fn a_limit_order_waits_for_the_actual_price() {
    // The lowest actual price after bar 0 is 105. The chart opens bar 1 at 103.625.
    let body = "if bar_index == 0\n    strategy.entry(\"L\", strategy.long, limit=104)\nplot(strategy.position_avg_price)";
    assert_plots(&script(ON, body), &market(), &[&[NAN; 4]]);
    assert_plots(
        &script("", body),
        &market(),
        &[&[NAN, 103.625, 103.625, 103.625]],
    );
}

#[test]
fn orders_on_close_fill_at_the_actual_close() {
    let text = |fills: &str| {
        script(
            &format!("{fills}, process_orders_on_close=true"),
            &format!("{ENTRY}plot(strategy.openprofit)"),
        )
    };
    let on = outcome(&text(ON), &market(), &RunOptions::default());
    assert_values(&on, &[&[0.0, 3.0, 5.0, 7.0]]);
    let on = on.strategy.unwrap();
    assert_eq!(on.position.avg_price, 108.0);
    assert_eq!(on.equity, [10_000.0, 10_003.0, 10_005.0, 10_007.0]);
    let off = outcome(&text(""), &market(), &RunOptions::default());
    assert_eq!(off.strategy.unwrap().position.avg_price, 103.25);
}

#[test]
fn an_immediate_close_fills_at_the_actual_close() {
    let body = format!(
        "{ENTRY}if bar_index == 2\n    strategy.close(\"L\", immediately=true)\nplot(strategy.netprofit)\nplot(strategy.closedtrades.exit_price(0))"
    );
    // From 107 to 113, and on the chart bars from 103.625 to 112.75.
    assert_plots(
        &script(ON, &body),
        &market(),
        &[&[0.0, 0.0, 0.0, 6.0], &[NAN, NAN, 113.0, 113.0]],
    );
    assert_plots(
        &script("", &body),
        &market(),
        &[&[0.0, 0.0, 0.0, 9.125], &[NAN, NAN, 112.75, 112.75]],
    );
}

#[test]
fn a_percent_of_equity_order_is_sized_at_the_actual_close() {
    let sizing = ", default_qty_type=strategy.percent_of_equity, default_qty_value=50";
    let body = format!("{ENTRY}plot(strategy.position_size)\nplot(strategy.openprofit)");
    // 5000 buys 46 whole contracts at 108 and 48 at 103.25.
    assert_plots(
        &script(&format!("{ON}{sizing}"), &body),
        &market(),
        &[&[0.0, 46.0, 46.0, 46.0], &[0.0, 184.0, 276.0, 368.0]],
    );
    assert_eq!(
        plots(&outcome(
            &script(sizing, &body),
            &market(),
            &RunOptions::default()
        ))[0][3],
        48.0
    );
}

#[test]
fn a_risk_rule_follows_the_actual_prices() {
    // The actual low of bar 1 is 2 below the entry at 107. The chart bar never
    // goes below its open, but its close is 4.75 below its high.
    let body = format!(
        "strategy.risk.max_drawdown(2, strategy.cash)\n{ENTRY}plot(strategy.netprofit)\nplot(strategy.openprofit)"
    );
    assert_plots(
        &script(ON, &body),
        &market(),
        &[&[0.0, -2.0, -2.0, -2.0], &[0.0; 4]],
    );
    assert_plots(
        &script("", &body),
        &market(),
        &[&[0.0, 5.625, 5.625, 5.625], &[0.0; 4]],
    );
}

#[test]
fn a_recalculation_after_a_fill_sees_the_whole_chart_bar() {
    let settings = ", calc_on_order_fills=true";
    let body = format!(
        "varip float seenHigh = na\nvarip float seenLow = na\n{ENTRY}strategy.exit(\"X\", \"L\", profit=160, loss=64)\nif bar_index == 1 and na(seenHigh)\n    seenHigh := high\n    seenLow := low\nplot(strategy.netprofit)\nplot(seenHigh)\nplot(seenLow)"
    );
    // Bar 1 fills the entry at 107 and goes to its low of 105 first.
    let seen: [&[f64]; 2] = [
        &[NAN, 114.0, 114.0, 114.0],
        &[NAN, 103.625, 103.625, 103.625],
    ];
    assert_plots(
        &script(&format!("{ON}{settings}"), &body),
        &market(),
        &[&[0.0, -2.0, -2.0, -2.0], seen[0], seen[1]],
    );
    assert_plots(
        &script(settings, &body),
        &market(),
        &[&[0.0, 5.0, 5.0, 5.0], seen[0], seen[1]],
    );
}

#[test]
fn each_history_tick_shows_the_script_the_chart_path() {
    let body = format!(
        "varip closes = array.new_float()\nif bar_index == 1\n    closes.push(close)\n{ENTRY}plot(strategy.position_avg_price)\nplot(bar_index == 1 ? closes.size() : na)\n{}",
        (0..4)
            .map(|step| format!("plot(bar_index == 1 and closes.size() > {step} ? closes.get({step}) : na)"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    let result = outcome(
        &script(&format!("{ON}, calc_on_every_history_tick=true"), &body),
        &market(),
        &RunOptions::default(),
    );
    let on_bar_1: Vec<f64> = plots(&result).iter().map(|plot| plot[1]).collect();
    // The chart's low is its open, so the low comes before the high. The
    // order from the open of bar 0 fills at that bar's next actual price, its low.
    assert_eq!(on_bar_1, [95.0, 4.0, 103.625, 103.625, 114.0, 109.25]);
}

/// Scripts that read no price, so that only the broker's prices can matter.
const PRICE_FREE: [(&str, &str); 15] = [
    ("", "strategy.risk.max_cons_loss_days(2)\nif bar_index >= 45\n    strategy.entry(\"L\", strategy.long)"),
    ("", "if bar_index % 7 == 0\n    strategy.entry(\"L\", strategy.long)\nif bar_index % 7 == 4\n    strategy.close(\"L\")"),
    ("", "if bar_index % 5 == 0\n    strategy.entry(\"L\", strategy.long, limit=99)\nif bar_index % 11 == 0\n    strategy.entry(\"S\", strategy.short, limit=102)"),
    ("", "if bar_index % 5 == 0\n    strategy.entry(\"L\", strategy.long, stop=101)\nif bar_index % 9 == 0\n    strategy.entry(\"S\", strategy.short, stop=99)"),
    ("", "if bar_index % 6 == 0\n    strategy.entry(\"L\", strategy.long, stop=100.5, limit=100)\nif bar_index % 13 == 0\n    strategy.cancel_all()"),
    ("", "if bar_index % 6 == 0\n    strategy.entry(\"L\", strategy.long)\nstrategy.exit(\"X\", \"L\", trail_points=8, trail_offset=12, loss=60)"),
    (", pyramiding=3", "if bar_index % 3 == 0\n    strategy.entry(\"L\" + str.tostring(bar_index % 9), strategy.long)\nif bar_index % 20 == 0\n    strategy.close_all(immediately=true)"),
    (", default_qty_type=strategy.percent_of_equity, default_qty_value=40", "if bar_index % 8 == 0\n    strategy.entry(\"L\", strategy.long)\nif bar_index % 8 == 5\n    strategy.entry(\"S\", strategy.short)"),
    (", commission_type=strategy.commission.percent, commission_value=0.1, slippage=2", "if bar_index % 4 == 0\n    strategy.entry(\"L\", strategy.long)\nif bar_index % 4 == 2\n    strategy.close(\"L\", immediately=true)"),
    (", margin_long=20, default_qty_value=480", "if bar_index % 10 == 0\n    strategy.entry(\"L\", strategy.long)"),
    (", calc_bars_count=30", "if bar_index % 4 == 0\n    strategy.entry(\"L\", strategy.long)\nstrategy.exit(\"X\", \"L\", profit=40, loss=40)"),
    (", calc_on_order_fills=true", "if strategy.position_size == 0\n    strategy.entry(\"L\", strategy.long)\nstrategy.exit(\"X\", \"L\", profit=40, loss=40)"),
    (", process_orders_on_close=true, calc_on_order_fills=true", "if bar_index % 4 == 0\n    strategy.entry(\"L\", strategy.long)\nif bar_index % 4 == 1 and strategy.position_size > 0\n    strategy.close(\"L\", immediately=true)"),
    (", calc_on_every_history_tick=true, calc_on_order_fills=true", "if strategy.position_size == 0\n    strategy.entry(\"S\", strategy.short)\nelse if bar_index % 5 == 0\n    strategy.close_all(immediately=true)"),
    ("", "strategy.risk.max_intraday_loss(3, strategy.cash)\nstrategy.risk.max_drawdown(15, strategy.percent_of_equity)\nif bar_index % 3 == 0\n    strategy.entry(\"L\", strategy.long, qty=3)"),
];

/// A repeatable walk of `n` actual bars, on whole ticks of 1/32.
fn walk(n: usize) -> StandardOhlc {
    let mut state = 0x1234_5678_u32;
    let mut draw = |span: u32| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        f64::from((state >> 16) % span) / 32.0
    };
    let (mut bars, mut last) = (StandardOhlc::default(), 100.0);
    for _ in 0..n {
        let open = last + draw(33) - 0.5;
        let close = open + draw(129) - 2.0 + (100.0 - open) / 8.0;
        let close = (close * 32.0_f64).round() / 32.0;
        bars.open.push(open);
        bars.close.push(close);
        bars.high.push(open.max(close) + draw(49));
        bars.low.push(open.min(close) - draw(49));
        last = close;
    }
    bars
}

/// The Heikin Ashi chart of `bars`, with a missing bar where one is missing.
fn converted(bars: &StandardOhlc) -> MarketData {
    let (mut own, mut previous) = (StandardOhlc::default(), None);
    for bar in 0..bars.close.len() {
        let (o, h, l, c) = (
            bars.open[bar],
            bars.high[bar],
            bars.low[bar],
            bars.close[bar],
        );
        let open = previous.unwrap_or(f64::midpoint(o, c));
        let close = (o + h + l + c) / 4.0;
        let missing = close.is_nan();
        own.open.push(open);
        own.high
            .push(if missing { NAN } else { h.max(open).max(close) });
        own.low
            .push(if missing { NAN } else { l.min(open).min(close) });
        own.close.push(close);
        previous = Some(if missing {
            open
        } else {
            f64::midpoint(open, close)
        });
    }
    MarketData {
        standard_ohlc: Some(bars.clone()),
        ..chart(own)
    }
}

/// The one check that no broker call kept a chart price.
#[test]
fn a_script_that_reads_no_price_runs_as_on_the_actual_bars() {
    let mut bars = walk(120);
    for gap in [false, true] {
        if gap {
            for lane in [
                &mut bars.open,
                &mut bars.high,
                &mut bars.low,
                &mut bars.close,
            ] {
                lane[50] = NAN;
            }
        }
        for (settings, body) in PRICE_FREE {
            let data = converted(&bars);
            let on = program(&script(&format!("{ON}{settings}"), body));
            let options = RunOptions::default();
            let expected = strategy(&run_program(&on, &chart(bars.clone()), &options));
            let actual = strategy(&run_program(&on, &data, &options));
            assert_eq!(actual, expected, "gap {gap}: {settings}\n{body}");
            // The check can only fail if the two charts trade differently.
            let own = MarketData {
                standard_ohlc: None,
                ..data
            };
            assert_ne!(
                strategy(&run_program(&on, &own, &options)),
                expected,
                "{settings}\n{body}"
            );
        }
    }
}

fn tick(bar_index: usize, chart: [f64; 4], actual: Option<[f64; 4]>, is_bar_close: bool) -> Tick {
    Tick {
        bar_index,
        open: chart[0],
        high: chart[1],
        low: chart[2],
        close: chart[3],
        volume: 1.0,
        time: 1_700_006_400_000 + bar_index as i64 * DAY,
        standard_ohlc: actual.map(|[open, high, low, close]| StandardPrices {
            open,
            high,
            low,
            close,
        }),
        trading_day: None,
        time_now: None,
        is_bar_close,
    }
}

fn first_bars(mut data: MarketData, bars: usize) -> MarketData {
    for lane in [
        &mut data.open,
        &mut data.high,
        &mut data.low,
        &mut data.close,
        &mut data.volume,
    ] {
        lane.truncate(bars);
    }
    data.time.truncate(bars);
    if let Some(standard) = data.standard_ohlc.as_mut() {
        for lane in [
            &mut standard.open,
            &mut standard.high,
            &mut standard.low,
            &mut standard.close,
        ] {
            lane.truncate(bars);
        }
    }
    data
}

const LIVE_ENTRY: &str = "if bar_index == 1\n    strategy.entry(\"L\", strategy.long)\nplot(strategy.position_avg_price)\nplot(strategy.openprofit)\nplot(close)";

fn live_ticks() -> [Tick; 2] {
    [
        tick(
            2,
            [106.4375, 112.0, 106.4375, 111.5],
            Some([111.0, 112.0, 111.0, 112.0]),
            false,
        ),
        tick(
            2,
            [106.4375, 118.0, 106.4375, 112.75],
            Some([111.0, 118.0, 109.0, 113.0]),
            true,
        ),
    ]
}

#[test]
fn live_ticks_fill_at_their_actual_price() {
    let on = program(&script(ON, LIVE_ENTRY));
    let history = first_bars(market(), 2);
    let ticks = live_ticks();
    let expected: &[&[f64]] = &[
        &[NAN, NAN, 112.0],
        &[0.0, 0.0, 1.0],
        &[103.25, 109.25, 112.75],
    ];

    let options = RunOptions {
        realtime: Some(RealtimeSim {
            ticks: ticks.to_vec(),
        }),
        ..RunOptions::default()
    };
    let batch = run_program(&on, &history, &options);
    assert_values(&batch, expected);
    let section = batch.strategy.as_ref().unwrap();
    assert_eq!(section.equity, [10_000.0, 10_000.0, 10_001.0]);
    assert_eq!(section.open_profit, 1.0);

    let session = || IncrementalSession::new(&on, &history, &RunOptions::default()).unwrap();
    let mut live = session();
    let open = live.advance(&ticks[..1]);
    assert_eq!(open.strategy.as_ref().unwrap().position.avg_price, 112.0);
    assert_eq!(open.strategy.as_ref().unwrap().open_profit, 0.0);
    let closed = live.advance(&ticks[1..]);
    assert_values(&closed, expected);
    assert_eq!(strategy(&closed), strategy(&batch));

    let mut sampled = session();
    let samples = sampled.advance_samples(&ticks).unwrap();
    assert_eq!(number(&samples[1].values[0]), 112.0);
    assert_eq!(number(&samples[1].values[1]), 1.0);
}

/// `calc_bars_count` starts the script at chart bar 1 here, and its orders fill
/// at the actual prices of the same chart bars.
#[test]
fn a_calculation_window_keeps_the_actual_prices_of_its_bars() {
    let setting = format!("{ON}, calc_bars_count=3");
    let windowed = program(&script(&setting, ENTRY));
    let result = run_program(&windowed, &market(), &RunOptions::default());
    assert!(result.runtime_errors.is_empty());
    let section = result.strategy.as_ref().unwrap();
    assert_eq!(section.position.avg_price, 111.0);
    assert_eq!(section.equity, [10_000.0, 10_000.0, 10_002.0, 10_004.0]);

    let setting = format!("{ON}, calc_bars_count=1");
    let windowed = program(&script(&setting, ENTRY));
    let options = RunOptions {
        realtime: Some(RealtimeSim {
            ticks: live_ticks().to_vec(),
        }),
        ..RunOptions::default()
    };
    let result = run_program(&windowed, &first_bars(market(), 2), &options);
    assert!(result.runtime_errors.is_empty());
    let section = result.strategy.as_ref().unwrap();
    assert_eq!(section.position.avg_price, 112.0);
    assert_eq!(section.equity, [10_000.0, 10_000.0, 10_001.0]);
}

#[test]
fn a_tick_that_reruns_the_last_history_bar_fills_at_its_actual_price() {
    let on = program(&script(ON, &format!("{ENTRY}{POSITION}")));
    let history = first_bars(market(), 2);
    let mut live = IncrementalSession::new(&on, &history, &RunOptions::default()).unwrap();
    assert_values(&live.result(), &[&[NAN, 107.0], &[0.0, 4.0]]);
    let rerun = live.advance(&[tick(
        1,
        [103.625, 114.0, 103.625, 109.0],
        Some([107.0, 114.0, 105.0, 110.0]),
        true,
    )]);
    assert_values(&rerun, &[&[NAN, 110.0], &[0.0, 0.0]]);
    // The next bar is valued at its own actual close.
    let next = live.advance(&[tick(
        2,
        [106.0, 118.0, 106.0, 112.75],
        Some([111.0, 118.0, 109.0, 113.0]),
        true,
    )]);
    assert_values(&next, &[&[NAN, 110.0, 110.0], &[0.0, 0.0, 3.0]]);

    // A re-run that ends on a forming tick marks the open profit at that
    // tick's actual close: a fill at 110, then 113.
    let mut open = IncrementalSession::new(&on, &history, &RunOptions::default()).unwrap();
    let ticks = [(109.0, 110.0), (106.0, 113.0)].map(|(chart, actual)| {
        tick(
            1,
            [103.625, 114.0, 103.625, chart],
            Some([107.0, 114.0, 105.0, actual]),
            false,
        )
    });
    let forming = open.advance(&ticks);
    assert_eq!(forming.strategy.as_ref().unwrap().open_profit, 3.0);
}

/// Live ticks and the settings that run the script more than once.
#[test]
fn live_scripts_that_read_no_price_run_as_on_the_actual_bars() {
    let bars = walk(60);
    let data = converted(&bars);
    let plain = chart(bars.clone());
    let ticks = |feed: &MarketData, with_actual: bool| -> Vec<Tick> {
        (39..60)
            .flat_map(|bar| {
                let at = |bars: &MarketData, close: f64| {
                    [bars.open[bar], bars.high[bar], bars.low[bar], close]
                };
                let own = feed.close[bar];
                let actual = |close| with_actual.then(|| at(&plain, close));
                [
                    tick(bar, at(feed, own + 1.0), actual(bars.low[bar]), false),
                    tick(bar, at(feed, own - 1.0), actual(bars.high[bar]), false),
                    tick(bar, at(feed, own), actual(bars.close[bar]), true),
                ]
            })
            .collect()
    };
    let plain_ticks: Vec<Tick> = ticks(&data, true)
        .into_iter()
        .map(|mut tick| {
            let actual = tick.standard_ohlc.take().unwrap();
            tick.open = actual.open;
            tick.high = actual.high;
            tick.low = actual.low;
            tick.close = actual.close;
            tick
        })
        .collect();
    for (settings, body) in PRICE_FREE {
        for every_tick in ["", ", calc_on_every_tick=true"] {
            let on = program(&script(&format!("{ON}{settings}{every_tick}"), body));
            let run = |data: &MarketData, ticks: &[Tick]| {
                let options = RunOptions::default();
                let mut live =
                    IncrementalSession::new(&on, &first_bars(data.clone(), 40), &options).unwrap();
                strategy(&live.advance(ticks))
            };
            assert_eq!(
                run(&data, &ticks(&data, true)),
                run(&plain, &plain_ticks),
                "{settings}{every_tick}\n{body}"
            );
        }
    }
}

#[test]
fn a_run_on_actual_prices_needs_them_on_every_tick() {
    let on = program(&script(ON, LIVE_ENTRY));
    let start = |data: MarketData| {
        IncrementalSession::new(&on, &first_bars(data, 2), &RunOptions::default()).unwrap()
    };
    let [with, _] = live_ticks();
    let without = Tick {
        standard_ohlc: None,
        ..with.clone()
    };
    for (data, tick, message) in [
        (market(), &without, "tick 0 has no standardOhlc"),
        (
            heikin_ashi(),
            &with,
            "tick 0 has standardOhlc but the history has none",
        ),
    ] {
        let mut session = start(data);
        let result = session.advance(std::slice::from_ref(tick));
        assert_malformed(&result, message);
        assert_eq!(result.runtime_errors[0].bar_index, Some(2));
        assert_eq!(session.resident_bars(), 2);
        assert!(session.is_failed());
    }
    // A missing price needs a missing chart close.
    for wrong in [NAN, f64::INFINITY] {
        let result = start(market()).advance(&[tick(
            2,
            [106.0, 112.0, 106.0, 111.5],
            Some([111.0, 112.0, wrong, 112.0]),
            true,
        )]);
        assert_malformed(&result, "standardOhlc.low must be a finite price");
    }
    let gap = tick(2, [106.4375, NAN, NAN, NAN], Some([NAN; 4]), true);
    let result = start(market()).advance(&[gap]);
    assert_values(&result, &[&[NAN; 3], &[0.0; 3], &[103.25, 109.25, NAN]]);

    // Every other run ignores the field.
    let indicator = "//@version=6\nindicator(\"I\")\nplot(close)";
    for text in [script("", LIVE_ENTRY), indicator.to_string()] {
        for data in [market(), heikin_ashi()] {
            for tick in [&with, &without] {
                let history = first_bars(data.clone(), 2);
                let mut session =
                    IncrementalSession::new(&program(&text), &history, &RunOptions::default())
                        .unwrap();
                let result = session.advance(std::slice::from_ref(tick));
                assert!(result.runtime_errors.is_empty());
            }
        }
    }
}

#[test]
fn a_session_can_start_with_no_bars() {
    let on = program(&script(ON, &format!("{ENTRY}{POSITION}")));
    let mut session =
        IncrementalSession::new(&on, &first_bars(market(), 0), &RunOptions::default()).unwrap();
    let ticks: Vec<Tick> = (0..2)
        .map(|bar| tick(bar, [100.0; 4], Some([107.0; 4]), true))
        .collect();
    assert_values(&session.advance(&ticks), &[&[NAN, 107.0], &[0.0, 0.0]]);
}

#[test]
fn malformed_actual_prices_are_refused_for_every_script() {
    let indicator = "//@version=6\nindicator(\"I\")\nplot(close)".to_string();
    let wrong = |change: fn(&mut StandardOhlc)| {
        let mut data = market();
        change(data.standard_ohlc.as_mut().unwrap());
        data
    };
    for text in [script(ON, ENTRY), script("", ENTRY), indicator] {
        for (data, message) in [
            (
                wrong(|bars| bars.low.truncate(3)),
                "one entry per chart bar (open 4, high 4, low 3, close 4, bars 4)",
            ),
            (
                wrong(|bars| bars.close.push(1.0)),
                "one entry per chart bar (open 4, high 4, low 4, close 5, bars 4)",
            ),
            (
                wrong(|bars| *bars = StandardOhlc::default()),
                "(open 0, high 0, low 0, close 0, bars 4)",
            ),
            (
                wrong(|bars| bars.open[2] = NAN),
                "standardOhlc.open must be a finite price at bar 2",
            ),
            (
                wrong(|bars| bars.high[1] = f64::INFINITY),
                "standardOhlc.high must be a finite price at bar 1",
            ),
            (
                wrong(|bars| bars.close[3] = f64::NEG_INFINITY),
                "standardOhlc.close must be a finite price at bar 3",
            ),
        ] {
            let result = outcome(&text, &data, &RunOptions::default());
            assert_malformed(&result, message);
            assert!(
                IncrementalSession::new(&program(&text), &data, &RunOptions::default()).is_err()
            );
        }
    }
}

#[test]
fn a_bar_without_prices_has_no_actual_prices_either() {
    // A Heikin Ashi open comes from the bar before, so it is still there.
    let mut data = market();
    for lane in [&mut data.high, &mut data.low, &mut data.close] {
        lane[2] = NAN;
    }
    let actual = data.standard_ohlc.as_mut().unwrap();
    for lane in [
        &mut actual.open,
        &mut actual.high,
        &mut actual.low,
        &mut actual.close,
    ] {
        lane[2] = NAN;
    }
    let closes: &[f64] = &[103.25, 109.25, NAN, 114.5];
    assert_plots(
        "//@version=6\nindicator(\"I\")\nplot(close)",
        &data,
        &[closes],
    );
    let body = format!("{ENTRY}plot(strategy.position_avg_price)\nplot(close)");
    assert_plots(
        &script("", &body),
        &data,
        &[&[NAN, 103.625, 103.625, 103.625], closes],
    );
    assert_plots(
        &script(ON, &body),
        &data,
        &[&[NAN, 107.0, 107.0, 107.0], closes],
    );
    // An infinite price is never a missing one.
    data.standard_ohlc.as_mut().unwrap().low[2] = f64::INFINITY;
    let result = outcome(&script(ON, &body), &data, &RunOptions::default());
    assert_malformed(&result, "standardOhlc.low must be a finite price at bar 2");
}

#[test]
fn market_data_and_ticks_survive_a_json_round_trip() {
    let mut data = market();
    data.close[2] = NAN;
    data.standard_ohlc.as_mut().unwrap().low[2] = NAN;
    let text = serde_json::to_value(&data).unwrap();
    assert_eq!(
        text["standardOhlc"]["low"],
        json!([95.0, 105.0, null, 110.0])
    );
    let read: MarketData = serde_json::from_value(text.clone()).unwrap();
    assert_eq!(serde_json::to_value(read).unwrap(), text);
    let text = serde_json::to_value(heikin_ashi()).unwrap();
    assert!(text.get("standardOhlc").is_none());

    let [with, _] = live_ticks();
    let text = serde_json::to_value(&with).unwrap();
    assert_eq!(
        text["standardOhlc"],
        json!({ "open": 111.0, "high": 112.0, "low": 111.0, "close": 112.0 })
    );
    assert_eq!(serde_json::from_value::<Tick>(text.clone()).unwrap(), with);
    let mut none = text;
    none["standardOhlc"] = json!(null);
    let none: Tick = serde_json::from_value(none).unwrap();
    assert_eq!(none.standard_ohlc, None);
    assert!(serde_json::to_value(none)
        .unwrap()
        .get("standardOhlc")
        .is_none());
    // Every array and every price is required.
    let mut partial = serde_json::to_value(market()).unwrap();
    partial["standardOhlc"]
        .as_object_mut()
        .unwrap()
        .remove("low");
    assert!(serde_json::from_value::<MarketData>(partial).is_err());
}

#[test]
fn requests_read_the_chart_bars() {
    let body = format!(
        "{ENTRY}plot(request.security(syminfo.tickerid, \"1W\", close))\nplot(request.security(syminfo.tickerid, timeframe.period, high))\n[o, c] = request.security(syminfo.tickerid, \"2D\", [open, close])\nplot(o)\nplot(c)\nplot(array.size(request.security_lower_tf(syminfo.tickerid, \"60\", close)))"
    );
    let text = script(ON, &body);
    let with = plots(&outcome(&text, &market(), &RunOptions::default()));
    let without = plots(&outcome(&text, &heikin_ashi(), &RunOptions::default()));
    assert_eq!(format!("{with:?}"), format!("{without:?}"));
}

#[test]
fn a_prepared_program_keeps_no_prices_between_runs() {
    let on = PreparedProgram::new(program(&script(ON, &format!("{ENTRY}{POSITION}")))).unwrap();
    for _ in 0..2 {
        for (data, fill) in [(market(), 107.0), (heikin_ashi(), 103.625)] {
            let result = on.run_profiled(&data, &RunOptions::default(), None);
            assert_eq!(plots(&result)[0][1], fill);
        }
    }
}
