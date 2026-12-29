//! Calendar weeks and months in standalone WebAssembly `request.security`.
//!
//! A same-symbol request for `W`, `nW`, `M` or `nM` groups the chart's bars
//! by calendar date, as the `pinewasm_vm` interpreter groups them: a bar is
//! dated by its calculated close minus one millisecond (the request carries no
//! `timeClose` or `tradingDay` lane), read on the exchange's clock, but a daily bar
//! is in the month of the day it covers when the session lies within one local
//! day. Weekly buckets follow the declared exchange week, and `n` months
//! follow the absolute month index. Every test here
//! runs the interpreter over the same bars, timeframe, timezone and session
//! and compares bar for bar: the plot lanes and, from a strategy module, the
//! trades and the net profit. Where the interpreter refuses to group, the
//! module refuses too; where the module refuses a case the interpreter
//! serves, the test names it.

use pinewasm_aot::{
    compile_standalone_wasm_program_with_config, AotError, StandaloneWasmBuildConfig,
    StandaloneWasmModuleType, StandaloneWasmOptions,
};
use pinewasm_compiler::{compile, CompileOptions};
use pinewasm_mir::Value;
use pinewasm_vm::{run, MarketData, RunOptions};

fn compile_csil(source: &str) -> pinewasm_csil::CsilProgram {
    let result = compile(source, CompileOptions::all());
    assert!(
        !result
            .diagnostics
            .iter()
            .any(pinewasm_span::Diagnostic::is_error),
        "sample must compile: {:?}",
        result.diagnostics
    );
    result.program.expect("program")
}

/// The build the JavaScript binding makes: a strategy module, signal slice on.
fn build(source: &str) -> Result<Vec<u8>, AotError> {
    compile_standalone_wasm_program_with_config(
        &compile_csil(source),
        &StandaloneWasmOptions {
            signal_plot: None,
            module_type: StandaloneWasmModuleType::Strategy,
        },
        &StandaloneWasmBuildConfig {
            signal_slice: true,
            ..StandaloneWasmBuildConfig::default()
        },
    )
}

fn custom_section(wasm: &[u8], name: &str) -> Option<serde_json::Value> {
    wasmparser::Parser::new(0)
        .parse_all(wasm)
        .find_map(|payload| match payload {
            Ok(wasmparser::Payload::CustomSection(reader)) if reader.name() == name => {
                Some(serde_json::from_slice(reader.data()).expect("JSON section"))
            }
            _ => None,
        })
}

/// One evaluation on a fresh instance: the output document, or the error.
fn evaluate(wasm: &[u8], input: &[u8]) -> Result<Vec<u8>, String> {
    let engine = wasmi::Engine::default();
    let module = wasmi::Module::new(&engine, wasm).expect("wasmi accepts the module");
    let mut store = wasmi::Store::new(&engine, ());
    let instance = <wasmi::Linker<()>>::new(&engine)
        .instantiate_and_start(&mut store, &module)
        .expect("instantiate with an empty linker");
    let memory = instance.get_memory(&store, "memory").expect("memory");
    let ptr = instance
        .get_typed_func::<i32, i32>(&store, "alloc")
        .expect("alloc")
        .call(&mut store, input.len() as i32)
        .expect("alloc call") as usize;
    memory.data_mut(&mut store)[ptr..ptr + input.len()].copy_from_slice(input);
    let packed = instance
        .get_typed_func::<(i32, i32), i64>(&store, "evaluate_indicator_cabi")
        .expect("evaluate")
        .call(&mut store, (ptr as i32, input.len() as i32))
        .expect("evaluate call") as u64;
    let read = |store: &wasmi::Store<()>, packed: u64| {
        let (at, len) = ((packed >> 32) as usize, (packed & 0xffff_ffff) as usize);
        memory.data(store)[at..at + len].to_vec()
    };
    if packed == 0 {
        let error = instance
            .get_typed_func::<(), i64>(&store, "last_error")
            .expect("last_error")
            .call(&mut store, ())
            .expect("last_error call") as u64;
        return Err(String::from_utf8(read(&store, error)).expect("UTF-8 error"));
    }
    Ok(read(&store, packed))
}

struct Bar {
    time: i64,
    open: f64,
    high: f64,
    low: f64,
    close: f64,
    volume: f64,
}

/// Bars opening at `times`, with a deterministic walk that trends both ways
/// and a volume that varies, so a sum over the wrong bars shows.
fn bars_at(times: impl IntoIterator<Item = i64>) -> Vec<Bar> {
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut price = 1000.0_f64;
    times
        .into_iter()
        .enumerate()
        .map(|(i, time)| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let drift = [0.004, -0.003, 0.002][(i / 150) % 3];
            let noise = ((state % 1001) as f64 - 500.0) / 50_000.0;
            let open = price;
            price *= 1.0 + drift + noise;
            Bar {
                time,
                open,
                high: open.max(price) * 1.002,
                low: open.min(price) * 0.998,
                close: price,
                volume: 100.0 + (state % 97) as f64,
            }
        })
        .collect()
}

/// `count` bars `step` milliseconds apart from `start`.
fn walk(count: usize, start: i64, step: i64) -> Vec<Bar> {
    bars_at((0..count).map(|i| start + i as i64 * step))
}

/// [`walk`] with every bar `drop` accepts left out: a feed with gaps.
fn walk_missing(count: usize, start: i64, step: i64, drop: impl Fn(usize) -> bool) -> Vec<Bar> {
    bars_at(
        (0..count)
            .filter(|i| !drop(*i))
            .map(|i| start + i as i64 * step),
    )
}

fn market_data(bars: &[Bar], timeframe: &str, timezone: &str, session: &str) -> MarketData {
    let mut data = MarketData::default();
    for bar in bars {
        data.open.push(bar.open);
        data.high.push(bar.high);
        data.low.push(bar.low);
        data.close.push(bar.close);
        data.volume.push(bar.volume);
        data.time.push(bar.time);
    }
    // No `timeClose` and no `tradingDay`: the module's request carries
    // neither, so the interpreter dates bars without them.
    data.timeframe = timeframe.to_string();
    data.syminfo.timezone = timezone.to_string();
    data.syminfo.session_hours = session.to_string();
    data.syminfo.mincontract = 0.001;
    data
}

/// The JSON request over `bars` on chart `timeframe`, exchange `timezone`
/// and session `session`, with the option `params` (`"name":index` pairs).
fn request(bars: &[Bar], timeframe: &str, timezone: &str, session: &str, params: &str) -> String {
    let mut out = format!(
        "{{\"version\":1,\"params\":{{{params}}},\"timeframe\":{},\"timezone\":{},\"session_hours\":{},\"include_results\":true,\"mincontract\":0.001,\"bars\":[",
        serde_json::Value::from(timeframe),
        serde_json::Value::from(timezone),
        serde_json::Value::from(session),
    );
    for (i, bar) in bars.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"time\":{},\"open\":{:?},\"high\":{:?},\"low\":{:?},\"close\":{:?},\"volume\":{:?}}}",
            bar.time, bar.open, bar.high, bar.low, bar.close, bar.volume
        ));
    }
    out.push_str("]}");
    out
}

/// A plot cell as the module serializes it: a number, or `null` for `na`.
fn cell(value: &Value) -> Option<f64> {
    match value {
        Value::Float(f) if f.is_finite() => Some(*f),
        Value::Int(i) => Some(*i as f64),
        _ => None,
    }
}

/// One option of a finite string input: the module's parameter name and
/// option index, and the input's id and option text for the interpreter.
#[derive(Clone, Copy)]
struct Choice<'a> {
    param: &'a str,
    index: usize,
    input: u32,
    text: &'a str,
}

/// Where a feed is traded: the exchange timezone and declared session.
#[derive(Clone, Copy, Debug)]
struct Exchange {
    timezone: &'static str,
    session: &'static str,
}

const UTC: Exchange = Exchange {
    timezone: "UTC",
    session: "",
};

/// Exchanges on which the interpreter groups calendar weeks and months
/// without a `tradingDay` lane: around the clock, no session on UTC, and a
/// session within one local day, on fixed offsets either side of UTC.
const SETTLED: [Exchange; 5] = [
    UTC,
    Exchange {
        timezone: "UTC",
        session: "24x7",
    },
    Exchange {
        timezone: "UTC-5",
        session: "0930-1600",
    },
    Exchange {
        timezone: "UTC+05:30",
        session: "24x7",
    },
    Exchange {
        timezone: "GMT+14",
        session: "0000-0000",
    },
];

/// Run `source` in the interpreter and in its standalone module `wasm` over
/// the same bars, chart timeframe and exchange with `choices` selected, and
/// require the same plot lanes, trades and net profit. Returns the number
/// of closed trades.
fn assert_matches(
    source: &str,
    wasm: &[u8],
    bars: &[Bar],
    chart: &str,
    exchange: Exchange,
    choices: &[Choice],
) -> usize {
    let what = format!(
        "{chart:?} {exchange:?} {:?}",
        choices.first().map(|c| c.text)
    );
    let data = market_data(bars, chart, exchange.timezone, exchange.session);
    let mut options = RunOptions::default();
    for choice in choices {
        options.inputs.insert(
            choice.input,
            pinewasm_hir::InputValue::String(choice.text.to_string()),
        );
    }
    let expected = run(&compile_csil(source), &data, &options);
    assert!(expected.errors.is_empty(), "{what}: {:?}", expected.errors);
    let params: Vec<String> = choices
        .iter()
        .map(|choice| format!("{}:{}", serde_json::Value::from(choice.param), choice.index))
        .collect();
    let input = request(
        bars,
        chart,
        exchange.timezone,
        exchange.session,
        &params.join(","),
    );
    let out = evaluate(wasm, input.as_bytes()).unwrap_or_else(|e| panic!("{what}: {e}"));
    let actual: serde_json::Value = serde_json::from_slice(&out).expect("output JSON");
    let plots = actual["plots"].as_array().expect("plots");
    assert_eq!(plots.len(), expected.plots.len(), "{what}: plot count");
    let mut present = 0usize;
    for (lane, series) in plots.iter().zip(&expected.plots) {
        let lane = lane.as_array().expect("plot lane");
        assert_eq!(lane.len(), series.values.len(), "{what}: bars");
        for (bar, (actual, expected)) in lane.iter().zip(&series.values).enumerate() {
            let expected = cell(expected);
            present += usize::from(expected.is_some());
            assert_eq!(
                actual.as_f64(),
                expected,
                "{what}: plot {:?} at bar {bar}",
                series.title
            );
        }
    }
    assert!(present > 0, "{what}: the fixture must plot values");
    let Some(trades) = actual["strategy"]["trades"].as_array() else {
        return 0;
    };
    let strategy = expected.strategy.expect("strategy outcome");
    assert_eq!(trades.len(), strategy.trades.len(), "{what}: trades");
    for (row, trade) in trades.iter().zip(&strategy.trades) {
        assert_eq!(row["entryBar"].as_f64(), Some(f64::from(trade.entry_bar)));
        assert_eq!(row["exitBar"].as_f64(), Some(f64::from(trade.exit_bar)));
        assert_eq!(row["entryPrice"].as_f64(), Some(trade.entry_price));
        assert_eq!(row["exitPrice"].as_f64(), Some(trade.exit_price));
        assert_eq!(row["qty"].as_f64(), Some(trade.qty));
        assert_eq!(row["pnl"].as_f64(), Some(trade.pnl));
    }
    assert_eq!(
        actual["strategy"]["netProfit"].as_f64(),
        Some(strategy.net_profit),
        "{what}: net profit"
    );
    strategy.trades.len()
}

/// The error the interpreter stops `source` with.
fn interpreter_error(
    source: &str,
    bars: &[Bar],
    chart: &str,
    exchange: Exchange,
    choices: &[Choice],
) -> String {
    let data = market_data(bars, chart, exchange.timezone, exchange.session);
    let mut options = RunOptions::default();
    for choice in choices {
        options.inputs.insert(
            choice.input,
            pinewasm_hir::InputValue::String(choice.text.to_string()),
        );
    }
    let outcome = run(&compile_csil(source), &data, &options);
    outcome
        .errors
        .first()
        .unwrap_or_else(|| panic!("{chart:?} {exchange:?}: the interpreter ran"))
        .message
        .clone()
}

/// Whether the interpreter runs `source` without an error.
fn interpreter_runs(source: &str, bars: &[Bar], chart: &str, exchange: Exchange) -> bool {
    let data = market_data(bars, chart, exchange.timezone, exchange.session);
    run(&compile_csil(source), &data, &RunOptions::default())
        .errors
        .is_empty()
}

fn module_error(
    wasm: &[u8],
    bars: &[Bar],
    chart: &str,
    exchange: Exchange,
    params: &str,
) -> String {
    let input = request(bars, chart, exchange.timezone, exchange.session, params);
    evaluate(wasm, input.as_bytes()).expect_err("the module ran")
}

const MINUTE: i64 = 60_000;
const HOUR: i64 = 3_600_000;
const DAY: i64 = 86_400_000;
/// 2023-11-15T00:00:00Z, a Wednesday.
const NOV_2023: i64 = 1_700_006_400_000;
/// 2024-01-01T00:00:00Z, a Monday.
const JAN_2024: i64 = 1_704_067_200_000;

const UNSETTLED: &str =
    "Indicator failure: where this market's session starts each requested bucket is not settled in PineWASM yet";
const TIMEZONE: &str = "Indicator failure: standalone WebAssembly groups bars only on a fixed-offset exchange clock or a time zone the module carries, and this request's timezone is neither";
const MONTHLY_CHART: &str = "Indicator failure: standalone WebAssembly does not regroup a monthly chart into calendar weeks";
const UNAVAILABLE: &str =
    "Indicator failure: this request.security timeframe is not available in standalone WebAssembly";

/// Every way of reading a calendar request the module serves, for timeframe
/// literal `tf`: a plain source under each `gaps` and `lookahead`
/// combination, the volume sum, an expression over the aggregated bar, and
/// `ta.sma` and `ta.ema` whose lengths come from an input, inside the
/// request. Orders follow the requested close, so a wrong bucket moves a
/// trade.
fn literal_source(tf: &str) -> String {
    let rs = |expr: &str, args: &str| {
        format!("request.security(syminfo.tickerid, \"{tf}\", {expr}{args})")
    };
    [
        format!("strategy(\"Calendar {tf}\", initial_capital = 100000)\n"),
        "len = input.int(3, \"Length\")\n".into(),
        format!("c = {}\n", rs("close", "")),
        "plot(c, \"close\")\n".into(),
        format!(
            "plot({}, \"high, lookahead\")\n",
            rs("high", ", lookahead = barmerge.lookahead_on")
        ),
        format!(
            "plot({}, \"low, gaps\")\n",
            rs("low", ", gaps = barmerge.gaps_on")
        ),
        format!(
            "plot({}, \"open, gaps and lookahead\")\n",
            rs(
                "open",
                ", gaps = barmerge.gaps_on, lookahead = barmerge.lookahead_on"
            )
        ),
        format!("plot({}, \"volume\")\n", rs("volume", "")),
        format!(
            "plot({}, \"ohlc4\")\n",
            rs("(open + high + low + close) / 4", "")
        ),
        format!("plot({}, \"sma\")\n", rs("ta.sma(close, len)", "")),
        format!(
            "plot({}, \"ema, lookahead\")\n",
            rs(
                "ta.ema(close, len + 1)",
                ", lookahead = barmerge.lookahead_on"
            )
        ),
        "if close > c\n    strategy.entry(\"L\", strategy.long)\n".into(),
        "if close < c\n    strategy.close(\"L\")\n".into(),
    ]
    .concat()
}

/// Intraday and daily feeds that cross week, month and year boundaries,
/// February of a leap year among them, each with the chart timeframe it is
/// read on. Some have bars missing.
fn calendar_feeds() -> Vec<(&'static str, Vec<Bar>)> {
    vec![
        // One-minute bars over a weekend and a Monday.
        ("1", walk(4_000, JAN_2024 - 2 * DAY - 7 * HOUR, MINUTE)),
        // Fifteen minutes across the end of January, a weekend left out.
        (
            "15",
            walk_missing(3_200, JAN_2024 + 27 * DAY, 15 * MINUTE, |i| {
                (i / 96) % 7 == 5 || (i / 96) % 7 == 6
            }),
        ),
        // Hourly from mid-November to March: three month ends, a year end
        // and a leap February, with a two-day gap.
        (
            "60",
            walk_missing(2_900, NOV_2023, HOUR, |i| (1_000..1_048).contains(&i)),
        ),
        // Four-hour bars over two years, starting mid-session.
        ("240", walk(4_400, NOV_2023 + 6 * HOUR, 4 * HOUR)),
        // Daily bars at midnight over three years, without weekends.
        (
            "1D",
            walk_missing(1_100, NOV_2023, DAY, |i| matches!(i % 7, 3 | 4)),
        ),
        // Daily bars stamped at 14:30 UTC, as an exchange's open, so the
        // nominal close falls on the next date.
        ("1D", walk(1_100, NOV_2023 + 14 * HOUR + 30 * MINUTE, DAY)),
        // The same feed on an odd spelling of the chart timeframe.
        (" d ", walk(400, JAN_2024 + 14 * HOUR + 30 * MINUTE, DAY)),
        // Two-day bars over five years.
        ("2D", walk(900, NOV_2023 - 300 * DAY, 2 * DAY)),
    ]
}

#[test]
fn calendar_literals_group_bars_as_the_interpreter_does() {
    let feeds = calendar_feeds();
    let mut traded = 0;
    for tf in ["W", "2W", "3W", "M", "3M", "5M", "12M"] {
        let source = literal_source(tf);
        let wasm = build(&source).unwrap_or_else(|e| panic!("{tf}: {e}"));
        for (chart, bars) in &feeds {
            for exchange in SETTLED {
                traded += assert_matches(&source, &wasm, bars, chart, exchange, &[]);
            }
        }
    }
    assert!(traded > 500, "the fixtures must trade: {traded}");
}

#[test]
fn a_sunday_exchange_week_matches_the_interpreter() {
    // Sunday January 5, 2025 at 10:00 in Riyadh (07:00 UTC).
    let first = 1_736_060_400_000_i64;
    let bars = bars_at(
        (0..42)
            .filter(|day| day % 7 < 5)
            .flat_map(|day| (0..5).map(move |hour| first + day * DAY + hour * HOUR)),
    );
    let exchange = Exchange {
        timezone: "Asia/Riyadh",
        session: "1000-1500:12345",
    };
    for timeframe in ["W", "2W"] {
        let source = literal_source(timeframe);
        let wasm = build(&source).expect("standalone strategy");
        assert_matches(&source, &wasm, &bars, "60", exchange, &[]);
    }
}

#[test]
fn calendar_literals_in_other_spellings_follow_the_interpreter() {
    // Case, padding and an explicit count of one are the same timeframe to
    // both; so is any spelling of a month count, which the front end passes
    // as a number.
    let bars = walk(2_000, NOV_2023, 4 * HOUR);
    for tf in [
        "w", "1W", " 2w ", "1w", "m", "1M", "3m", " 6M ", "02M", "+2M",
    ] {
        let source = literal_source(tf);
        let wasm = build(&source).unwrap_or_else(|e| panic!("{tf:?}: {e}"));
        for exchange in [UTC, SETTLED[2]] {
            assert_matches(&source, &wasm, &bars, "240", exchange, &[]);
        }
    }
    // A week count with a sign or a leading zero: the
    // interpreter reads each, but the module serves weeks only as a plain
    // count, so it refuses them at build rather than read them differently.
    for tf in ["+2W", "02W"] {
        let error = build(&literal_source(tf)).expect_err(tf);
        assert!(
            error.to_string().ends_with(
                "request.security: the module cannot serve its timeframe; it serves fixed \
                 lengths up to 100 years, and calendar weeks and months written as a count and a \
                 unit, such as \"2W\" or \"3M\""
            ),
            "{tf:?}: {error}"
        );
    }
}

/// One chart plotting a request for each of `timeframes`. The interpreter
/// reserves memory per bar for each request's cache, so a feed of 51,000
/// bars carries only a handful at a time.
fn counts_source(timeframes: &[String]) -> String {
    let mut source = String::from("strategy(\"Counts\")\n");
    for (i, tf) in timeframes.iter().enumerate() {
        let (source_series, args) = if i % 2 == 0 {
            ("close", "")
        } else {
            ("open", ", lookahead = barmerge.lookahead_on")
        };
        source.push_str(&format!(
            "plot(request.security(syminfo.tickerid, \"{tf}\", {source_series}{args}), \"{tf}\")\n"
        ));
    }
    source
}

#[test]
fn every_week_and_month_count_matches_the_interpreter_from_1960_to_2100() {
    // Daily bars from 1960-01-01 to 2100-12-31: every leap rule, the
    // multiweek restart at the first Monday of each year, the absolute
    // month index for counts that do not divide twelve, and Euclidean
    // division before the epoch.
    let start = -3_653 * DAY;
    let end = 4_133_894_400_000;
    let count = ((end - start) / DAY + 1) as usize;
    let bars = walk(count, start, DAY);
    let timeframes: Vec<String> = (1..=10)
        .map(|weeks| format!("{weeks}W"))
        .chain((1..=13).map(|months| format!("{months}M")))
        .collect();
    for chunk in timeframes.chunks(6) {
        let source = counts_source(chunk);
        let wasm = build(&source).expect("every count is served");
        for exchange in [
            UTC,
            Exchange {
                timezone: "UTC+05:30",
                session: "24x7",
            },
            Exchange {
                timezone: "UTC-11",
                session: "0930-1600",
            },
        ] {
            assert_matches(&source, &wasm, &bars, "1D", exchange, &[]);
        }
    }
}

/// The month's open and the week's volume, whose values show how each bar is
/// dated.
const MONTH_END: &str = concat!(
    "strategy(\"Month end\")\n",
    "plot(request.security(syminfo.tickerid, \"M\", open, lookahead = barmerge.lookahead_on), \"month open\")\n",
    "plot(request.security(syminfo.tickerid, \"W\", volume), \"week volume\")\n",
);
/// 2024-10-31T00:00:00Z.
const OCT_31: i64 = 1_730_332_800_000;

/// Whether the interpreter starts a month at bar 10 of `bars`.
fn starts_a_month(bars: &[Bar], exchange: Exchange) -> bool {
    let data = market_data(bars, "1D", exchange.timezone, exchange.session);
    let outcome = run(&compile_csil(MONTH_END), &data, &RunOptions::default());
    outcome.plots[0].values[10] == Value::Float(bars[10].open)
}

#[test]
fn a_month_end_bar_is_dated_by_its_close_on_the_exchange_clock() {
    // A daily bar opening at 02:00 UTC on 31 October closes at 02:00 on
    // 1 November: November in UTC, but still 31 October in UTC-5.
    let bars = walk(20, OCT_31 + 2 * HOUR - 10 * DAY, DAY);
    let wasm = build(MONTH_END).expect("standalone");
    for (timezone, november) in [("UTC", true), ("UTC-5", false)] {
        let exchange = Exchange {
            timezone,
            session: "24x7",
        };
        assert_matches(MONTH_END, &wasm, &bars, "1D", exchange, &[]);
        assert_eq!(starts_a_month(&bars, exchange), november, "{timezone}");
    }
}

#[test]
fn a_daily_bar_belongs_to_the_month_of_the_day_it_covers() {
    // The bar of 31 October, stamped at 00:00 UTC, at local midnight or at the
    // session's open, which can be in the evening before. None is in November.
    let wasm = build(MONTH_END).expect("standalone");
    for (timezone, session, midnight, open) in [
        ("UTC-5", "0930-1600", 5 * HOUR, 14 * HOUR + 30 * MINUTE),
        ("UTC+9", "0900-1130,1230-1500", -9 * HOUR, 0),
        ("UTC+8", "2100-2300,0900-1500", -8 * HOUR, -11 * HOUR),
        ("UTC", "0800-1630", 0, 8 * HOUR),
    ] {
        let exchange = Exchange { timezone, session };
        for stamp in [0, midnight, open] {
            let bars = walk(20, OCT_31 + stamp - 10 * DAY, DAY);
            assert_matches(MONTH_END, &wasm, &bars, "1D", exchange, &[]);
            assert!(!starts_a_month(&bars, exchange), "{timezone}: {stamp}");
            let next = walk(20, OCT_31 + stamp - 9 * DAY, DAY);
            assert!(starts_a_month(&next, exchange), "{timezone}: {stamp}");
        }
    }
    // The week of Monday 25 August 2025 closes in August, even on a
    // weekly feed stamped at the session open.
    let monday = OCT_31 + 298 * DAY;
    for stamp in [0, 5 * HOUR, 14 * HOUR + 30 * MINUTE] {
        let exchange = Exchange {
            timezone: "UTC-5",
            session: "0930-1600",
        };
        let bars = walk(20, monday + stamp - 70 * DAY, 7 * DAY);
        assert_matches(MONTH_END, &wasm, &bars, "1W", exchange, &[]);
        let data = market_data(&bars, "1W", exchange.timezone, exchange.session);
        let outcome = run(&compile_csil(MONTH_END), &data, &RunOptions::default());
        let opens = outcome.plots[0].values[10] == Value::Float(bars[10].open);
        assert!(!opens, "{stamp}");
        assert_eq!(
            outcome.plots[0].values[11],
            Value::Float(bars[11].open),
            "{stamp}"
        );
    }
}

#[test]
fn an_input_switches_one_module_between_fixed_and_calendar_timeframes() {
    let source = concat!(
        "strategy(\"Switch\", initial_capital = 100000)\n",
        "tf = input.timeframe(\"240\", \"Trend Timeframe\", options = [\"240\", \"D\", \"W\", \"M\", \"2W\", \"3M\", \"\"])\n",
        "len = input.int(4, \"Length\")\n",
        "c = request.security(syminfo.tickerid, tf, close)\n",
        "plot(c, \"close\")\n",
        "plot(request.security(syminfo.tickerid, tf, ta.sma(close, len), lookahead = barmerge.lookahead_on), \"sma\")\n",
        "plot(request.security(syminfo.tickerid, tf, high - low, gaps = barmerge.gaps_on), \"range\")\n",
        "if close > c\n    strategy.entry(\"L\", strategy.long)\n",
        "if close < c\n    strategy.close(\"L\")\n",
    );
    let wasm = build(source).expect("every option is servable");
    let options = ["240", "D", "W", "M", "2W", "3M", ""];
    let feeds = [
        ("60", walk(3_000, NOV_2023, HOUR)),
        ("240", walk(3_000, NOV_2023 + 2 * HOUR, 4 * HOUR)),
    ];
    let mut traded = 0;
    for (chart, bars) in &feeds {
        // Around the clock, or no session on UTC: an intraday width is
        // settled there too.
        for exchange in [UTC, SETTLED[1], SETTLED[3]] {
            for (index, text) in options.into_iter().enumerate() {
                let choice = Choice {
                    param: "trend_timeframe",
                    index,
                    input: 0,
                    text,
                };
                traded += assert_matches(source, &wasm, bars, chart, exchange, &[choice]);
            }
        }
    }
    assert!(traded > 100, "the fixture must trade: {traded}");
    // The capabilities count a calendar option by its nominal length, not
    // by its encoding.
    let capabilities = custom_section(&wasm, "pinewasm_capabilities").expect("capabilities");
    assert_eq!(
        capabilities["request_timeframes"],
        serde_json::json!({"smallest_overall": 14_400})
    );
}

#[test]
fn a_calendar_request_counts_its_nominal_length_among_the_request_timeframes() {
    use serde_json::json;
    for (body, expected) in [
        (
            "h = request.security(syminfo.tickerid, \"M\", close)\n",
            json!({"smallest_always_executed_literal": 2_592_000, "smallest_overall": 2_592_000}),
        ),
        (
            "h = request.security(syminfo.tickerid, \"3W\", close)\n",
            json!({"smallest_always_executed_literal": 1_814_400, "smallest_overall": 1_814_400}),
        ),
        (
            "tf = input.string(\"M\", \"Trend Timeframe\", options = [\"M\", \"2W\", \"12M\"])\nh = request.security(syminfo.tickerid, tf, close)\n",
            json!({"smallest_overall": 1_209_600}),
        ),
        (
            "tf = input.timeframe(\"W\", \"Trend Timeframe\")\nh = request.security(syminfo.tickerid, tf, close)\n",
            json!({"smallest_always_executed_literal": 604_800, "smallest_overall": 604_800}),
        ),
    ] {
        let source =
            format!("indicator(\"RT\")\n{body}plot(na(h) ? 0 : close > h ? 1 : -1, \"Signal\")\n");
        let wasm = build(&source).unwrap_or_else(|e| panic!("{body}: {e}"));
        let capabilities = custom_section(&wasm, "pinewasm_capabilities").expect("capabilities");
        assert_eq!(capabilities["request_timeframes"], expected, "{body}");
        assert_eq!(
            capabilities["required_fields"],
            json!(["timeframe", "timezone", "session_hours"])
        );
    }
}

#[test]
fn a_free_text_default_and_a_held_input_group_by_the_calendar() {
    // A free-text timeframe input has no wire lane: the module runs its
    // declared default, as the interpreter does without an override.
    let source = concat!(
        "strategy(\"Default\", initial_capital = 100000)\n",
        "tf = input.timeframe(\"2W\", \"Trend Timeframe\")\n",
        "c = request.security(syminfo.tickerid, tf, close)\n",
        "plot(c, \"close\")\n",
        "if close > c\n    strategy.entry(\"L\", strategy.long)\n",
        "if close < c\n    strategy.close(\"L\")\n",
    );
    let bars = walk(2_000, NOV_2023, 4 * HOUR);
    let wasm = build(source).expect("the default is served");
    assert_matches(source, &wasm, &bars, "240", UTC, &[]);

    // A held input runs the caller's text, as an interpreter override does.
    for held in ["M", "3M", "W"] {
        let wasm = compile_standalone_wasm_program_with_config(
            &compile_csil(source),
            &StandaloneWasmOptions {
                signal_plot: None,
                module_type: StandaloneWasmModuleType::Strategy,
            },
            &StandaloneWasmBuildConfig {
                signal_slice: true,
                held_text_inputs: [(0, held.to_string())].into_iter().collect(),
                ..StandaloneWasmBuildConfig::default()
            },
        )
        .unwrap_or_else(|e| panic!("held {held}: {e}"));
        let choice = Choice {
            param: "unused",
            index: 0,
            input: 0,
            text: held,
        };
        // The module has no wire lane for the input, so the parameter it is
        // sent is ignored; the interpreter takes the held text as an override.
        assert_matches(source, &wasm, &bars, "240", SETTLED[2], &[choice]);
    }
}

#[test]
fn option_spellings_are_served_exactly_where_they_are_canonical() {
    let options = [
        " w ", "2w", "3m", "5228W", "1220M", "0W", "+2W", "02W", "5229W", "1221M", "0M", "4H",
        "abc",
    ];
    let quoted: Vec<String> = options.iter().map(|o| format!("\"{o}\"")).collect();
    let source = format!(
        concat!(
            "strategy(\"Spellings\")\n",
            "tf = input.string(\" w \", \"Trend Timeframe\", options = [{}])\n",
            "plot(request.security(syminfo.tickerid, tf, close), \"close\")\n",
            "plot(request.security(syminfo.tickerid, tf, volume, lookahead = barmerge.lookahead_on), \"volume\")\n",
        ),
        quoted.join(", ")
    );
    let wasm = build(&source).expect("some options are servable");
    let bars = walk(1_500, NOV_2023, 4 * HOUR);
    for (index, text) in options.into_iter().enumerate() {
        let choice = Choice {
            param: "trend_timeframe",
            index,
            input: 0,
            text,
        };
        let params = format!("\"trend_timeframe\":{index}");
        match text {
            // Canonical: served, bar for bar as the interpreter groups.
            " w " | "2w" | "3m" | "5228W" | "1220M" => {
                assert_matches(&source, &wasm, &bars, "240", UTC, &[choice]);
            }
            // Past the interpreter's ceiling: both refuse.
            "5229W" | "1221M" => {
                let interpreter = interpreter_error(&source, &bars, "240", UTC, &[choice]);
                assert!(interpreter.contains("out of range"), "{interpreter}");
                assert_eq!(module_error(&wasm, &bars, "240", UTC, &params), UNAVAILABLE);
            }
            // Unknown units and zero counts must not select daily prices.
            "0W" | "0M" | "4H" | "abc" => {
                let error = interpreter_error(&source, &bars, "240", UTC, &[choice]);
                assert!(error.contains("invalid timeframe"), "{error}");
                assert!(error.contains(text), "{error}");
                assert_eq!(module_error(&wasm, &bars, "240", UTC, &params), UNAVAILABLE);
            }
            // Padded or signed calendar counts are valid in the interpreter.
            "+2W" | "02W" => {
                assert!(interpreter_runs_with(&source, &bars, "240", UTC, choice));
                assert_eq!(
                    module_error(&wasm, &bars, "240", UTC, &params),
                    UNAVAILABLE,
                    "{text:?}"
                );
            }
            other => unreachable!("{other}"),
        }
    }
}

fn interpreter_runs_with(
    source: &str,
    bars: &[Bar],
    chart: &str,
    exchange: Exchange,
    choice: Choice,
) -> bool {
    let data = market_data(bars, chart, exchange.timezone, exchange.session);
    let mut options = RunOptions::default();
    options.inputs.insert(
        choice.input,
        pinewasm_hir::InputValue::String(choice.text.to_string()),
    );
    run(&compile_csil(source), &data, &options)
        .errors
        .is_empty()
}

#[test]
fn a_session_or_clock_the_interpreter_refuses_is_refused_by_the_module() {
    let bars = walk(800, NOV_2023, HOUR);
    for tf in ["W", "3M"] {
        let source = literal_source(tf);
        let wasm = build(&source).expect("standalone");
        // A fixed offset off UTC with no session declared, and an overnight
        // session: where a day starts is not settled.
        for exchange in [
            Exchange {
                timezone: "UTC-5",
                session: "",
            },
            Exchange {
                timezone: "UTC-5",
                session: "1700-1600",
            },
            Exchange {
                timezone: "UTC",
                session: "1700-1600",
            },
        ] {
            let interpreter = interpreter_error(&source, &bars, "60", exchange, &[]);
            assert!(
                interpreter.contains("does not group these bars"),
                "{tf} {exchange:?}: {interpreter}"
            );
            assert_eq!(
                module_error(&wasm, &bars, "60", exchange, ""),
                UNSETTLED,
                "{tf} {exchange:?}"
            );
        }
        // A zone whose clock changes during the bars (New York, November
        // 2023): both follow it, dating each bar on the exchange's clock at
        // its close.
        for session in ["0930-1600", "24x7"] {
            let new_york = Exchange {
                timezone: "America/New_York",
                session,
            };
            assert_matches(&source, &wasm, &bars, "60", new_york, &[]);
        }
        // Daily bars opening at midnight New York standard time: from 10 March
        // each closes on the next date on the exchange's clock, so the bar of
        // Sunday 10 March closes on Monday and starts a week.
        let daily = walk(120, 1_706_763_600_000, DAY);
        let new_york = Exchange {
            timezone: "America/New_York",
            session: "24x7",
        };
        assert_matches(&source, &wasm, &daily, "1D", new_york, &[]);
        // A zone of the database the module does not carry: refused.
        let pitcairn = Exchange {
            timezone: "Pacific/Pitcairn",
            session: "24x7",
        };
        assert!(interpreter_runs(&source, &bars, "60", pitcairn));
        assert_eq!(module_error(&wasm, &bars, "60", pitcairn, ""), TIMEZONE);
    }
}

#[test]
fn a_daily_chart_as_long_as_the_calendar_unit_takes_no_exemption() {
    // The interpreter exempts a calendar request only on the chart's own
    // calendar, not on a daily chart of the same nominal length: `W` on a
    // `7D` chart and `M` on a `30D` chart are grouped by the session rules.
    for (chart, tf, step) in [("7D", "W", 7 * DAY), ("30D", "M", 30 * DAY)] {
        let bars = walk(200, NOV_2023, step);
        let source = literal_source(tf);
        let wasm = build(&source).expect("standalone");
        let off_utc = Exchange {
            timezone: "UTC-5",
            session: "",
        };
        let interpreter = interpreter_error(&source, &bars, chart, off_utc, &[]);
        assert!(
            interpreter.contains("does not group these bars"),
            "{chart}: {interpreter}"
        );
        assert_eq!(module_error(&wasm, &bars, chart, off_utc, ""), UNSETTLED);
        // Where the session settles the grouping, both serve it.
        for exchange in [UTC, SETTLED[2]] {
            assert_matches(&source, &wasm, &bars, chart, exchange, &[]);
        }
    }
}

#[test]
fn a_weekly_chart_groups_calendar_requests_as_the_interpreter_does() {
    // Weekly bars opening on Monday, and on Sunday evening as a forex feed
    // does.
    let feeds = [
        walk(300, JAN_2024 - 200 * 7 * DAY, 7 * DAY),
        walk(300, JAN_2024 - 200 * 7 * DAY - 2 * HOUR, 7 * DAY),
    ];
    for tf in ["W", "2W", "M", "3M"] {
        let source = literal_source(tf);
        let wasm = build(&source).expect("standalone");
        for bars in &feeds {
            for exchange in SETTLED {
                assert_matches(&source, &wasm, bars, "1W", exchange, &[]);
            }
        }
    }
    // The chart's own calendar is never refused, whatever the session, in
    // the interpreter or the module. Any other is grouped by the session.
    let off_utc = Exchange {
        timezone: "UTC-5",
        session: "",
    };
    let own = literal_source("W");
    assert_matches(
        &own,
        &build(&own).expect("own"),
        &feeds[0],
        "1W",
        off_utc,
        &[],
    );
    let two = literal_source("2W");
    assert_matches(
        &two,
        &build(&two).expect("own"),
        &feeds[0],
        "2W",
        off_utc,
        &[],
    );
    for (tf, chart) in [("2W", "1W"), ("M", "1W")] {
        let source = literal_source(tf);
        let wasm = build(&source).expect("standalone");
        let interpreter = interpreter_error(&source, &feeds[0], chart, off_utc, &[]);
        assert!(
            interpreter.contains("does not group these bars"),
            "{tf} on {chart}: {interpreter}"
        );
        assert_eq!(
            module_error(&wasm, &feeds[0], chart, off_utc, ""),
            UNSETTLED,
            "{tf} on {chart}"
        );
    }
    // A calendar request below the chart: the interpreter stops on it
    // whatever the session, and so does the module, which leaves that check
    // to the host (`request_timeframes`) only for a fixed width.
    for (tf, chart) in [("W", "2W"), ("2W", "3W"), ("W", "8D")] {
        let source = literal_source(tf);
        let wasm = build(&source).expect("standalone");
        for exchange in [UTC, off_utc] {
            let interpreter = interpreter_error(&source, &feeds[0], chart, exchange, &[]);
            assert!(
                interpreter.contains("lower than the chart"),
                "{tf} on {chart}: {interpreter}"
            );
            assert_eq!(
                module_error(&wasm, &feeds[0], chart, exchange, ""),
                UNAVAILABLE,
                "{tf} on {chart} {exchange:?}"
            );
        }
    }
    // The chart's own calendar on a zone whose clock changes: both date
    // every bar on the exchange's clock at its close.
    let new_york = Exchange {
        timezone: "America/New_York",
        session: "",
    };
    assert_matches(
        &own,
        &build(&own).expect("own"),
        &feeds[0],
        "1W",
        new_york,
        &[],
    );
}

/// Monthly bars opening at 00:00 UTC on the first of each month, from
/// January 2023 to December 2025.
fn monthly_bars() -> Vec<Bar> {
    let mut times = Vec::new();
    for year in 2023..=2025 {
        for month in 1..=12 {
            times.push(pinewasm_tz::days_from_civil(year, month, 1) * DAY);
        }
    }
    bars_at(times)
}

#[test]
fn the_interpreter_keeps_february_and_march_separate_on_a_monthly_chart() {
    // Each opening value belongs to its own month across leap years.
    let bars = monthly_bars();
    let source = concat!(
        "indicator(\"Monthly\")\n",
        "plot(request.security(syminfo.tickerid, \"M\", open, lookahead = barmerge.lookahead_on), \"month open\")\n",
    );
    let data = market_data(&bars, "1M", "UTC", "");
    let outcome = run(&compile_csil(source), &data, &RunOptions::default());
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    let values: Vec<Option<f64>> = outcome.plots[0].values.iter().map(cell).collect();
    for (index, bar) in bars.iter().enumerate() {
        let month = index % 12 + 1;
        let expected = bar.open;
        assert_eq!(
            values[index],
            Some(expected),
            "month {month} of bar {index}"
        );
    }
}

#[test]
fn monthly_bars_close_at_the_calendar_boundary_and_group_by_month() {
    let bars = monthly_bars();
    let source = concat!(
        "strategy(\"Monthly\")\n",
        "plot(request.security(syminfo.tickerid, \"1M\", close))\n",
        "plot(request.security(syminfo.tickerid, \"2M\", open, lookahead = barmerge.lookahead_on))\n",
        "plot(request.security(syminfo.tickerid, \"3M\", open, lookahead = barmerge.lookahead_on))\n",
        "plot(time_close)\n",
    );
    let wasm = build(source).expect("standalone");
    assert_matches(source, &wasm, &bars, "1M", UTC, &[]);
    let data = market_data(&bars, "1M", "UTC", "");
    let outcome = run(&compile_csil(source), &data, &RunOptions::default());
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    for (index, bar) in bars.iter().enumerate() {
        let value = |plot: usize| cell(&outcome.plots[plot].values[index]);
        assert_eq!(value(0), Some(bar.close), "{index}");
        for width in [2, 3] {
            assert_eq!(
                value(width - 1),
                Some(bars[index - index % width].open),
                "{index}"
            );
        }
        let next = data
            .time
            .get(index + 1)
            .copied()
            .unwrap_or(1_767_225_600_000);
        assert_eq!(value(3), Some(next as f64), "{index}");
    }
}

#[test]
fn monthly_bars_follow_the_stock_session_through_clock_changes() {
    // NYSE first trading days in 2024, at 09:30 New York time.
    let bars = bars_at(
        [2, 1, 1, 1, 1, 3, 1, 1, 3, 1, 1, 2]
            .into_iter()
            .enumerate()
            .map(|(i, day)| {
                let hour = if (3..=10).contains(&i) { 13 } else { 14 };
                pinewasm_tz::days_from_civil(2024, i64::try_from(i).unwrap() + 1, day) * DAY
                    + hour * HOUR
                    + 30 * MINUTE
            }),
    );
    let source = concat!(
        "strategy(\"Quarter\")\n",
        "plot(request.security(syminfo.tickerid, \"3M\", open, lookahead = barmerge.lookahead_on))\n",
        "plot(time_close)\n",
    );
    let exchange = Exchange {
        timezone: "America/New_York",
        session: "0930-1600:23456",
    };
    assert_matches(
        source,
        &build(source).expect("standalone"),
        &bars,
        "1M",
        exchange,
        &[],
    );
    let data = market_data(&bars, "1M", exchange.timezone, exchange.session);
    let outcome = run(&compile_csil(source), &data, &RunOptions::default());
    for i in 0..12 {
        assert_eq!(
            cell(&outcome.plots[0].values[i]),
            Some(bars[i - i % 3].open),
            "{i}"
        );
    }
    // June ends on Sunday. The last session closed on Friday, at 20:00 UTC.
    assert_eq!(
        data.time_close_at(5),
        pinewasm_tz::days_from_civil(2024, 6, 28) * DAY + 20 * HOUR
    );
}

#[test]
fn monthly_charts_serve_months_and_refuse_weeks() {
    let bars = monthly_bars();
    for tf in ["M", "W", "3M", "2W"] {
        let source = literal_source(tf);
        let wasm = build(&source).expect("standalone");
        for chart in ["1M", "M", "3M"] {
            if tf.ends_with('W') {
                assert_eq!(
                    module_error(&wasm, &bars, chart, UTC, ""),
                    MONTHLY_CHART,
                    "{tf} on {chart}"
                );
            } else if chart == "3M" && tf == "M" {
                assert_eq!(module_error(&wasm, &bars, chart, UTC, ""), UNAVAILABLE);
            } else {
                assert_matches(&source, &wasm, &bars, chart, UTC, &[]);
            }
        }
    }
    // An input can select either the chart's period or its literal name.
    let source = concat!(
        "strategy(\"Monthly option\")\n",
        "tf = input.string(\"\", \"Trend Timeframe\", options = [\"\", \"M\"])\n",
        "plot(request.security(syminfo.tickerid, tf, close), \"close\")\n",
    );
    let wasm = build(source).expect("standalone");
    let own = Choice {
        param: "trend_timeframe",
        index: 0,
        input: 0,
        text: "",
    };
    assert_matches(source, &wasm, &bars, "1M", UTC, &[own]);
    assert_matches(
        source,
        &wasm,
        &bars,
        "1M",
        UTC,
        &[Choice {
            index: 1,
            text: "M",
            ..own
        }],
    );
    // The numbered status is the runtime's own.
    assert_eq!(pinewasm_aot::status::SECURITY_CALENDAR_CHART, 18);
}

#[test]
fn a_calendar_request_that_never_runs_cannot_fail_the_evaluation() {
    // As in the interpreter, a lane is settled only where a site reading it
    // executes: an unsettled session, a changing clock and a monthly chart
    // all pass while the request does not run.
    let source = concat!(
        "strategy(\"Never\", initial_capital = 100000)\n",
        "tf = input.string(\"60\", \"Trend Timeframe\", options = [\"60\", \"W\"])\n",
        "x = bar_index < 0 ? request.security(syminfo.tickerid, \"M\", close) : 0\n",
        "plot(x, \"never\")\n",
        "y = bar_index < 0 ? request.security(syminfo.tickerid, tf, close) : 1\n",
        "plot(y, \"never selected\")\n",
    );
    let wasm = build(source).expect("standalone");
    let hourly = walk(300, NOV_2023, HOUR);
    let week = Choice {
        param: "trend_timeframe",
        index: 1,
        input: 0,
        text: "W",
    };
    for exchange in [
        Exchange {
            timezone: "UTC-5",
            session: "1700-1600",
        },
        Exchange {
            timezone: "America/New_York",
            session: "",
        },
    ] {
        assert_matches(source, &wasm, &hourly, "60", exchange, &[week]);
    }
    assert_matches(source, &wasm, &monthly_bars(), "1M", UTC, &[week]);
}

#[test]
fn time_and_timeframe_change_over_a_calendar_week_or_month_still_need_a_host() {
    for call in [
        "plot(time(\"W\"))\n",
        "plot(time(\"M\"))\n",
        "plot(time(\"2W\"))\n",
        "plot(timeframe.change(\"2W\") ? 1 : 0)\n",
        "plot(timeframe.change(\"M\") ? 1 : 0)\n",
    ] {
        let source = format!("indicator(\"Time\")\n{call}");
        assert!(build(&source).is_err(), "{call}");
    }
    // A fixed width beside them is still served.
    assert!(build("indicator(\"Time\")\nplot(time(\"240\"))\n").is_ok());
}

#[test]
fn engine_functions_inside_a_calendar_request_match_the_interpreter() {
    // The TA engine runs once per calendar bucket, with its own state, as it
    // does per fixed-width bucket.
    let mut source = String::from("strategy(\"Engine\", initial_capital = 100000)\n");
    for (tf, expression) in [
        ("W", "ta.rsi(close, 5)"),
        ("M", "ta.wma(close, 3)"),
        ("2W", "ta.hma(close, 4)"),
        ("W", "ta.vwma(close, 3)"),
        ("3M", "ta.atr(2)"),
    ] {
        source.push_str(&format!(
            "plot(request.security(syminfo.tickerid, \"{tf}\", {expression}), \"{tf} {expression}\")\n"
        ));
    }
    let wasm = build(&source).expect("standalone");
    let feeds = [
        ("240", walk(5_000, NOV_2023 - 400 * DAY, 4 * HOUR)),
        (
            "1D",
            walk_missing(1_500, NOV_2023 - 900 * DAY, DAY, |i| i % 7 == 5),
        ),
    ];
    for (chart, bars) in &feeds {
        for exchange in [UTC, SETTLED[2]] {
            assert_matches(&source, &wasm, bars, chart, exchange, &[]);
        }
    }
}

#[test]
fn a_period_comparison_guards_a_calendar_request_chosen_from_options() {
    // `timeframe.period` compared with known strings decides whether a
    // weekly or monthly request chosen from an options list runs. The
    // comparison is byte for byte, as in the interpreter: on a `1W` chart
    // the `W` option differs from the period, so the request runs and is
    // grouped; on a `1M` chart the guard skips the request, so the monthly
    // chart status never fires.
    let source = concat!(
        "strategy(\"Guarded\", initial_capital = 100000)\n",
        "tf = input.timeframe(\"W\", \"Trend Timeframe\", options = [\"W\", \"2W\", \"M\", \"3M\"])\n",
        "skip = timeframe.period == \"1M\" or timeframe.period == tf\n",
        "c = skip ? close : request.security(syminfo.tickerid, tf, close)\n",
        "plot(c, \"close\")\n",
        "plot(skip ? 1 : 0, \"skipped\")\n",
        "if close > c\n    strategy.entry(\"L\", strategy.long)\n",
        "if close < c\n    strategy.close(\"L\")\n",
    );
    let wasm = build(source).expect("the comparison and every option are servable");
    let options = ["W", "2W", "M", "3M"];
    let choice = |index: usize| Choice {
        param: "trend_timeframe",
        index,
        input: 0,
        text: options[index],
    };
    let feeds = [
        ("60", walk(3_000, NOV_2023, HOUR)),
        (
            "1D",
            walk_missing(1_500, NOV_2023 - 900 * DAY, DAY, |i| i % 7 == 5),
        ),
        ("1W", walk(300, JAN_2024 - 200 * 7 * DAY, 7 * DAY)),
        // The period is the chart text: `W` equals the `W` option, so that
        // option skips the request while `2W` and `M` still run it.
        ("W", walk(300, JAN_2024 - 200 * 7 * DAY, 7 * DAY)),
        ("1M", monthly_bars()),
    ];
    let mut traded = 0;
    for (chart, bars) in &feeds {
        for exchange in [UTC, SETTLED[2]] {
            for index in 0..options.len() {
                traded += assert_matches(source, &wasm, bars, chart, exchange, &[choice(index)]);
            }
        }
    }
    assert!(traded > 50, "the fixture must trade: {traded}");
    // `M` is not `1M` byte for byte, so on a chart spelled `M` the guard
    // lets the request run for every option but `M` itself. The interpreter
    // groups `3M` and stops on `W` and `2W`, which are below the chart; the
    // module groups months too and refuses the weekly options.
    let bars = monthly_bars();
    assert_matches(source, &wasm, &bars, "M", UTC, &[choice(2)]);
    assert_matches(source, &wasm, &bars, "M", UTC, &[choice(3)]);
    for index in [0, 1] {
        let data = market_data(&bars, "M", UTC.timezone, UTC.session);
        let mut run_options = RunOptions::default();
        run_options.inputs.insert(
            0,
            pinewasm_hir::InputValue::String(options[index].to_string()),
        );
        let outcome = run(&compile_csil(source), &data, &run_options);
        assert!(
            outcome.errors[0].message.contains("lower than the chart"),
            "{:?}",
            outcome.errors
        );
        assert_eq!(
            module_error(
                &wasm,
                &bars,
                "M",
                UTC,
                &format!("\"trend_timeframe\":{index}")
            ),
            MONTHLY_CHART,
            "{} on M",
            options[index]
        );
    }
}

#[test]
fn a_chart_with_no_millisecond_length_fails_a_calendar_module_as_the_interpreter_does() {
    // The interpreter refuses market data whose nominal bar closes leave
    // `i64` before any script runs. A calendar lane reads those closes, so
    // the module refuses too, whether or not a site reading the lane runs,
    // and before a refusal such a site would only report if it ran (here a
    // calendar shorter than the chart, or a monthly chart).
    const OUT_OF_RANGE: &str = "timeframe close time exceeds the i64 timestamp range";
    let bars = walk(40, JAN_2024, DAY);
    for tf in ["W", "M", "3M"] {
        for guard in ["bar_index < 0", "bar_index >= 0"] {
            let source = format!(
                "strategy(\"p\")\nplot({guard} ? request.security(syminfo.tickerid, \"{tf}\", close) : 1)\n"
            );
            let wasm = build(&source).expect("standalone");
            for chart in ["100000000000000W", "100000000000000M"] {
                let what = format!("{tf} {guard} on {chart}");
                let expected = interpreter_error(&source, &bars, chart, UTC, &[]);
                assert!(expected.contains(OUT_OF_RANGE), "{what}: {expected}");
                let actual = module_error(&wasm, &bars, chart, UTC, "");
                assert!(actual.starts_with(OUT_OF_RANGE), "{what}: {actual}");
            }
        }
    }
}

#[test]
fn sparse_intraday_requests_wait_for_their_close() {
    let source = concat!(
        "strategy(\"Late bucket\")\n",
        "plot(request.security(syminfo.tickerid, \"60\", close))\n",
        "plot(request.security(syminfo.tickerid, \"60\", close, gaps = barmerge.gaps_on))\n",
        "plot(request.security(syminfo.tickerid, \"60\", close + 10))\n",
        "plot(request.security(syminfo.tickerid, \"60\", close, lookahead = barmerge.lookahead_on))\n",
        "plot(time_close)\n",
        "plot(timenow)\n",
    );
    let wasm = build(source).expect("standalone");
    for (start, exchange) in [(JAN_2024, UTC), (JAN_2024 + 870 * MINUTE, SETTLED[2])] {
        let times = [0, 58, 60, 61, 119, 177, 239, 240, 299, 365, 389];
        let bars = bars_at(times.map(|m| start + m * MINUTE));
        assert_matches(source, &wasm, &bars, "1", exchange, &[]);
    }
    // Multiple holes just before hour boundaries, including one
    // across an entire close. Keep the regular developing tail.
    let bars = walk_missing(301, JAN_2024, MINUTE, |i| {
        matches!(i, 58 | 59 | 119 | 179..=183)
    });
    assert_matches(source, &wasm, &bars, "1", UTC, &[]);
}

#[test]
fn a_weekly_bar_ending_in_june_stays_in_june() {
    // A 09:30 Monday open plus seven days would put the first bar in July.
    // The final Friday of that week belongs to June.
    let source = concat!(
        "strategy(\"Weekly close\")\n",
        "plot(request.security(syminfo.tickerid, \"M\", open, lookahead = barmerge.lookahead_on))\n",
        "plot(time_close)\n",
    );
    let bars = bars_at([1_719_235_800_000, 1_719_840_600_000]);
    let exchange = Exchange {
        timezone: "America/New_York",
        session: "0930-1600:23456",
    };
    let wasm = build(source).expect("weekly chart");
    assert_matches(source, &wasm, &bars, "1W", exchange, &[]);
    let data = market_data(&bars, "1W", exchange.timezone, exchange.session);
    assert_eq!(data.time_close_at(0), 1_719_604_800_000);
}

#[test]
fn explicit_weeks_use_the_feed_anchor_and_the_dated_change() {
    let monday = 20_458_i64; // 2026-01-05
    for source in [
        counts_source(&["1W".into(), "2W".into(), "3W".into(), "1M".into()]),
        literal_source("1W"),
    ] {
        let wasm = build(&source).expect("calendar requests");
        for session in [
            "1;1000-1500",
            "1;1000-1500:12345",
            "1;1000-1500:12345#20260105/2;1000-1500:23456",
        ] {
            let exchange = Exchange {
                timezone: "UTC+3",
                session,
            };
            for (tf, per_day, stamp) in [
                ("60", 5, 7 * HOUR),
                ("1D", 1, -3 * HOUR),
                ("1D", 1, 7 * HOUR),
            ] {
                let days = (monday - 29..monday + 28).filter(|day| {
                    let offset = i64::from(!session.contains('#') || *day < monday);
                    (day - monday + offset).rem_euclid(7) < 5
                });
                let bars = bars_at(
                    days.flat_map(|day| (0..per_day).map(move |h| day * DAY + stamp + h * HOUR)),
                );
                assert_matches(&source, &wasm, &bars, tf, exchange, &[]);
            }
        }
    }
}
