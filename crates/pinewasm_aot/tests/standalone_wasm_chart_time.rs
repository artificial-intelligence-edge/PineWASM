//! The chart timeframe and fixed-timezone calendars in standalone WebAssembly.
//!
//! A standalone module has no host to ask for the chart timeframe, so it
//! takes the timeframe from the request's `timeframe` field and answers
//! `timeframe.in_seconds()`, `timeframe.multiplier`, the `timeframe.is*`
//! predicates, `time_close` and `timenow` itself, and computes the calendar
//! functions of a time in a timezone a string literal names. Every test here
//! runs the `pinewasm_vm` interpreter over the same bars and timeframe and
//! compares bar for bar:
//! the plot lanes, the trades and the net profit.

use pinewasm_aot::{
    compile_standalone_wasm_program_with_config, AotError, StandaloneWasmBuildConfig,
    StandaloneWasmModuleType, StandaloneWasmOptions, StandaloneWasmSignalSemantics,
};
use pinewasm_compiler::{compile, CompileOptions};
use pinewasm_mir::Value;
use pinewasm_vm::{run, MarketData, RunOptions, RuntimeErrorKind};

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
    build_as(source, StandaloneWasmModuleType::Strategy)
}

/// An indicator module links the plain standalone runtime, a strategy
/// module the broker's.
fn build_as(source: &str, module_type: StandaloneWasmModuleType) -> Result<Vec<u8>, AotError> {
    compile_standalone_wasm_program_with_config(
        &compile_csil(source),
        &StandaloneWasmOptions {
            signal_plot: None,
            module_type,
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

/// One instance of a module, kept across evaluations as a host keeps it for
/// resident datasets.
struct Instance {
    store: wasmi::Store<()>,
    exports: wasmi::Instance,
    memory: wasmi::Memory,
}

impl Instance {
    fn new(wasm: &[u8]) -> Self {
        let engine = wasmi::Engine::default();
        let module = wasmi::Module::new(&engine, wasm).expect("wasmi accepts the module");
        let mut store = wasmi::Store::new(&engine, ());
        let instance = <wasmi::Linker<()>>::new(&engine)
            .instantiate_and_start(&mut store, &module)
            .expect("instantiate with an empty linker");
        let memory = instance.get_memory(&store, "memory").expect("memory");
        Self {
            store,
            exports: instance,
            memory,
        }
    }

    /// The output document, or the error.
    fn evaluate(&mut self, input: &[u8]) -> Result<Vec<u8>, String> {
        let ptr = self
            .exports
            .get_typed_func::<i32, i32>(&self.store, "alloc")
            .expect("alloc")
            .call(&mut self.store, input.len() as i32)
            .expect("alloc call") as usize;
        self.memory.data_mut(&mut self.store)[ptr..ptr + input.len()].copy_from_slice(input);
        let packed = self
            .exports
            .get_typed_func::<(i32, i32), i64>(&self.store, "evaluate_indicator_cabi")
            .expect("evaluate")
            .call(&mut self.store, (ptr as i32, input.len() as i32))
            .expect("evaluate call") as u64;
        if packed == 0 {
            let error = self
                .exports
                .get_typed_func::<(), i64>(&self.store, "last_error")
                .expect("last_error")
                .call(&mut self.store, ())
                .expect("last_error call") as u64;
            return Err(String::from_utf8(self.read(error)).expect("UTF-8 error"));
        }
        Ok(self.read(packed))
    }

    fn read(&self, packed: u64) -> Vec<u8> {
        let (at, len) = ((packed >> 32) as usize, (packed & 0xffff_ffff) as usize);
        self.memory.data(&self.store)[at..at + len].to_vec()
    }
}

/// One evaluation on a fresh instance: the output document, or the error.
fn evaluate(wasm: &[u8], input: &[u8]) -> Result<Vec<u8>, String> {
    Instance::new(wasm).evaluate(input)
}

#[derive(Clone, Copy)]
struct Bar {
    time: i64,
    open: f64,
    high: f64,
    low: f64,
    close: f64,
}

/// `count` bars `step` milliseconds apart from `start`, with a deterministic
/// walk that trends both ways.
fn walk(count: usize, start: i64, step: i64) -> Vec<Bar> {
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut price = 1000.0_f64;
    (0..count)
        .map(|i| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let drift = [0.004, -0.003, 0.002][(i / 150) % 3];
            let noise = ((state % 1001) as f64 - 500.0) / 50_000.0;
            let open = price;
            price *= 1.0 + drift + noise;
            Bar {
                time: start + i as i64 * step,
                open,
                high: open.max(price) * 1.002,
                low: open.min(price) * 0.998,
                close: price,
            }
        })
        .collect()
}

fn market_data(bars: &[Bar], timeframe: &str) -> MarketData {
    let mut data = MarketData::default();
    for bar in bars {
        data.open.push(bar.open);
        data.high.push(bar.high);
        data.low.push(bar.low);
        data.close.push(bar.close);
        data.volume.push(100.0);
        data.time.push(bar.time);
    }
    data.timeframe = timeframe.to_string();
    data.syminfo.mincontract = 0.001;
    data
}

/// The JSON request over `bars`, with `fields` (a `"key":value,` run) first,
/// on the interpreter's default exchange (UTC, no session) unless `fields`
/// names one.
fn request(bars: &[Bar], fields: &str) -> String {
    let mut exchange = String::new();
    if !fields.contains("\"timezone\"") {
        exchange.push_str("\"timezone\":\"UTC\",");
    }
    if !fields.contains("\"session_hours\"") {
        exchange.push_str("\"session_hours\":\"\",");
    }
    request_raw(bars, &format!("{exchange}{fields}"))
}

/// [`request`] with exactly `fields`, so a test can leave one out.
fn request_raw(bars: &[Bar], fields: &str) -> String {
    let mut out = format!("{{\"version\":1,\"params\":{{}},{fields}\"bars\":[");
    for (i, bar) in bars.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"time\":{},\"open\":{:?},\"high\":{:?},\"low\":{:?},\"close\":{:?},\"volume\":100.0}}",
            bar.time, bar.open, bar.high, bar.low, bar.close
        ));
    }
    out.push_str("]}");
    out
}

/// A `PWSWBIN1` packet: the JSON metadata, then the six lanes.
fn binary_packet(bars: &[Bar], metadata: &[u8]) -> Vec<u8> {
    let start = (16 + metadata.len() + 7) & !7;
    let mut packet = vec![0u8; start];
    packet[..8].copy_from_slice(b"PWSWBIN1");
    packet[8..12].copy_from_slice(&(bars.len() as u32).to_le_bytes());
    packet[12..16].copy_from_slice(&(metadata.len() as u32).to_le_bytes());
    packet[16..16 + metadata.len()].copy_from_slice(metadata);
    push_lanes(&mut packet, bars);
    packet
}

/// A `PWSWBIN2` upload of dataset `id`, or a `PWSWREF1` reference to it.
fn resident_packet(bars: &[Bar], metadata: &[u8], id: u64, reference: bool) -> Vec<u8> {
    let start = (24 + metadata.len() + 7) & !7;
    let mut packet = vec![0u8; start];
    packet[..8].copy_from_slice(if reference { b"PWSWREF1" } else { b"PWSWBIN2" });
    packet[8..12].copy_from_slice(&(bars.len() as u32).to_le_bytes());
    packet[12..16].copy_from_slice(&(metadata.len() as u32).to_le_bytes());
    packet[16..24].copy_from_slice(&id.to_le_bytes());
    packet[24..24 + metadata.len()].copy_from_slice(metadata);
    if !reference {
        push_lanes(&mut packet, bars);
    }
    packet
}

fn push_lanes(packet: &mut Vec<u8>, bars: &[Bar]) {
    for lane in 0..6 {
        for bar in bars {
            let value = [
                bar.open,
                bar.high,
                bar.low,
                bar.close,
                100.0,
                bar.time as f64,
            ][lane];
            packet.extend_from_slice(&value.to_le_bytes());
        }
    }
}

/// A plot cell as the module serializes it: a number, or `null` for `na`.
fn cell(value: &Value) -> Option<f64> {
    match value {
        Value::Float(f) if f.is_finite() => Some(*f),
        Value::Int(i) => Some(*i as f64),
        _ => None,
    }
}

/// Run `source` in the interpreter and in its standalone module over the
/// same bars and timeframe, and require the same plot lanes and, from a
/// strategy module, the same trades and net profit. Returns the number of
/// closed trades.
fn assert_matches_interpreter(source: &str, wasm: &[u8], bars: &[Bar], timeframe: &str) -> usize {
    assert_matches_interpreter_on(source, wasm, bars, timeframe, "UTC", "")
}

/// [`assert_matches_interpreter`] on an exchange with `timezone` and
/// declared session `session`.
fn assert_matches_interpreter_on(
    source: &str,
    wasm: &[u8],
    bars: &[Bar],
    timeframe: &str,
    timezone: &str,
    session: &str,
) -> usize {
    assert_matches_interpreter_choosing(source, wasm, bars, timeframe, timezone, session, &[])
}

/// One option of a finite string input: the module's parameter name and
/// option index, and the input's id and option text for the interpreter.
struct Choice<'a> {
    param: &'a str,
    index: usize,
    input: u32,
    text: &'a str,
}

/// [`assert_matches_interpreter_on`] with each of `choices` selected.
fn assert_matches_interpreter_choosing(
    source: &str,
    wasm: &[u8],
    bars: &[Bar],
    timeframe: &str,
    timezone: &str,
    session: &str,
    choices: &[Choice],
) -> usize {
    let mut data = market_data(bars, timeframe);
    data.syminfo.timezone = timezone.to_string();
    data.syminfo.session_hours = session.to_string();
    let mut options = RunOptions::default();
    for choice in choices {
        options.inputs.insert(
            choice.input,
            pinewasm_hir::InputValue::String(choice.text.to_string()),
        );
    }
    let expected = run(&compile_csil(source), &data, &options);
    assert!(
        expected.errors.is_empty(),
        "{timeframe:?} {timezone:?} {session:?}: {:?}",
        expected.errors
    );
    let params: Vec<String> = choices
        .iter()
        .map(|choice| format!("{}:{}", serde_json::Value::from(choice.param), choice.index))
        .collect();
    let input = request(
        bars,
        &format!(
            "\"timeframe\":{},\"timezone\":{},\"session_hours\":{},\"include_results\":true,\"mincontract\":0.001,",
            serde_json::Value::from(timeframe),
            serde_json::Value::from(timezone),
            serde_json::Value::from(session),
        ),
    )
    .replacen(
        "\"params\":{}",
        &format!("\"params\":{{{}}}", params.join(",")),
        1,
    );
    let out = evaluate(wasm, input.as_bytes()).unwrap_or_else(|e| panic!("{timeframe:?}: {e}"));
    let actual: serde_json::Value = serde_json::from_slice(&out).expect("output JSON");
    let plots = actual["plots"].as_array().expect("plots");
    assert_eq!(
        plots.len(),
        expected.plots.len(),
        "{timeframe:?}: plot count"
    );
    for (lane, series) in plots.iter().zip(&expected.plots) {
        let lane = lane.as_array().expect("plot lane");
        assert_eq!(lane.len(), series.values.len());
        for (bar, (actual, expected)) in lane.iter().zip(&series.values).enumerate() {
            assert_eq!(
                actual.as_f64(),
                cell(expected),
                "{timeframe:?}: plot {:?} at bar {bar}",
                series.title
            );
        }
    }
    let Some(trades) = actual["strategy"]["trades"].as_array() else {
        // An indicator module reports plots only.
        return 0;
    };
    let strategy = expected.strategy.expect("strategy outcome");
    assert_eq!(trades.len(), strategy.trades.len(), "{timeframe:?}: trades");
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
        "{timeframe:?}: net profit"
    );
    strategy.trades.len()
}

const HOUR: i64 = 3_600_000;
const DAY: i64 = 86_400_000;
/// 2024-01-01T00:00:00Z.
const JAN_2024: i64 = 1_704_067_200_000;

/// Every chart-timeframe read the module answers, plotted, and orders that
/// change when any of them is wrong.
const CHART_TIMEFRAME: &str = concat!(
    "strategy(\"Chart timeframe\", initial_capital = 100000)\n",
    "plot(timeframe.in_seconds(), \"seconds\")\n",
    "plot(timeframe.in_seconds(timeframe.period), \"seconds, written\")\n",
    "plot(timeframe.multiplier, \"multiplier\")\n",
    "plot(timeframe.multiplier[1], \"multiplier[1]\")\n",
    "plot(timeframe.multiplier[bar_index % 3], \"multiplier[dynamic]\")\n",
    "plot(timeframe.isseconds ? 1 : 0, \"isseconds\")\n",
    "plot(timeframe.isminutes ? 1 : 0, \"isminutes\")\n",
    "plot(timeframe.isdaily ? 1 : 0, \"isdaily\")\n",
    "plot(timeframe.isweekly ? 1 : 0, \"isweekly\")\n",
    "plot(timeframe.ismonthly ? 1 : 0, \"ismonthly\")\n",
    "plot(timeframe.isdwm ? 1 : 0, \"isdwm\")\n",
    "plot(timeframe.isintraday ? 1 : 0, \"isintraday\")\n",
    "plot(timeframe.isticks ? 1 : 0, \"isticks\")\n",
    "plot(time_close, \"time_close\")\n",
    "plot(time_close[2], \"time_close[2]\")\n",
    "plot(time_close[bar_index % 4], \"time_close[dynamic]\")\n",
    "plot(timenow, \"timenow\")\n",
    "float perDay = 86400.0 / timeframe.in_seconds()\n",
    "int every = math.max(1, math.round(math.min(perDay, 24.0)))\n",
    "if bar_index % every == 0 and close > open and timeframe.multiplier < 1000\n",
    "    strategy.entry(\"L\", strategy.long)\n",
    "if (timeframe.isintraday ? time_close - time > 2 * 3600000 : bar_index % 7 == 0) and close < open\n",
    "    strategy.close(\"L\")\n",
);

#[test]
fn chart_timeframe_reads_match_the_interpreter() {
    let wasm = build(CHART_TIMEFRAME).expect("the chart timeframe is a request field");
    let capabilities = custom_section(&wasm, "pinewasm_capabilities").expect("capabilities");
    assert_eq!(
        capabilities["required_fields"],
        serde_json::json!(["timeframe"])
    );
    let bars = walk(400, JAN_2024, HOUR);
    let mut traded = 0;
    // Every unit, a multiplier above one, the empty and padded forms, case,
    // an unknown unit, signs, an unparsable numeral and a numeral too large
    // for `i64`: the interpreter's parse decides each, and the module must
    // agree with it.
    for timeframe in [
        "1",
        "5",
        "60",
        "240",
        "1S",
        "30S",
        "1D",
        "3D",
        "1W",
        "1M",
        "12M",
        "",
        " 60 ",
        "1d",
        "1h",
        "5X",
        "+15",
        "-15",
        "0",
        "D",
        "9223372036854775808",
    ] {
        traded += assert_matches_interpreter(CHART_TIMEFRAME, &wasm, &bars, timeframe);
    }
    assert!(traded > 100, "the fixture must trade: {traded}");
}

/// The calendar functions of `time` in timezone `tz`, as written in a script.
fn calendar_source(tz: &str) -> String {
    format!(
        concat!(
            "strategy(\"Calendar\", initial_capital = 100000)\n",
            "plot(year(time, \"{tz}\"), \"year\")\n",
            "plot(month(time, \"{tz}\"), \"month\")\n",
            "plot(dayofmonth(time, \"{tz}\"), \"dayofmonth\")\n",
            "plot(dayofweek(time, \"{tz}\"), \"dayofweek\")\n",
            "plot(hour(time, \"{tz}\"), \"hour\")\n",
            "plot(minute(time, \"{tz}\"), \"minute\")\n",
            "plot(second(time, \"{tz}\"), \"second\")\n",
            "plot(weekofyear(time, \"{tz}\"), \"weekofyear\")\n",
            "plot(dayofmonth(time[1], \"{tz}\"), \"dayofmonth of the bar before\")\n",
            "if dayofweek(time, \"{tz}\") == dayofweek.monday or hour(time, \"{tz}\") == 23\n",
            "    strategy.entry(\"L\", strategy.long)\n",
            "if weekofyear(time, \"{tz}\") % 2 == 0\n",
            "    strategy.close(\"L\")\n",
        ),
        tz = tz
    )
}

/// Bar times across the calendar's edges: before and after the epoch
/// (negative milliseconds round toward the earlier second), leap days, ISO
/// weeks that belong to the neighbouring year, and the far past and future
/// a time lane holds exactly (below 2^53 ms), then an hourly walk.
fn calendar_bars() -> Vec<Bar> {
    let mut times = vec![
        -8_900_000_000_000_000,
        -62_135_596_800_000, // 0001-01-01
        -315_619_200_000,    // 1960-01-01
        -1,                  // 1969-12-31T23:59:59.999
        0,
        951_825_600_000,   // 2000-02-29T12:00
        1_609_372_800_000, // 2020-12-31 (ISO week 53)
        1_609_459_200_000, // 2021-01-01 (ISO week 53 of 2020)
        1_609_718_400_000, // 2021-01-04 (ISO week 1)
        1_709_251_199_500, // 2024-02-29T23:59:59.5
        1_735_516_800_000, // 2024-12-30 (ISO week 1 of 2025)
        4_107_542_400_000, // 2100-03-01
    ];
    let walk_start = 4_200_000_000_000;
    times.extend((0..300).map(|i| walk_start + i * 7 * HOUR / 3));
    times.push(8_900_000_000_000_000);
    let prices = walk(times.len(), 0, 1);
    times
        .into_iter()
        .zip(prices)
        .map(|(time, bar)| Bar { time, ..bar })
        .collect()
}

#[test]
fn calendar_calls_in_a_fixed_timezone_match_the_interpreter() {
    let bars = calendar_bars();
    let mut traded = 0;
    // The fixed-offset forms `pinewasm_tz::parse_fixed` reads, at its range
    // limits.
    for tz in [
        "UTC",
        "GMT",
        "UTC+3",
        "GMT-5",
        "UTC+05:30",
        "UTC-0930",
        "UTC+14:59",
        "UTC-14:59",
        " UTC+1 ",
    ] {
        let source = calendar_source(tz);
        let wasm = build(&source).unwrap_or_else(|e| panic!("{tz:?}: {e}"));
        // No timeframe read, so the request needs no `timeframe`.
        let capabilities = custom_section(&wasm, "pinewasm_capabilities").expect("capabilities");
        assert!(capabilities.get("required_fields").is_none(), "{tz:?}");
        traded += assert_matches_interpreter(&source, &wasm, &bars, "1D");
    }
    assert!(traded > 20, "the fixture must trade: {traded}");
    // Anything else keeps `host.vm`: an IANA zone, whose clocks change and
    // whose rules the module does not carry, and a name the interpreter
    // stops on. Neither is read as UTC.
    for tz in ["America/New_York", "Asia/Tokyo", "UTC+15", "UTC+5:60", ""] {
        let error = build(&calendar_source(tz)).expect_err(tz).to_string();
        assert!(
            error.starts_with("strategy feature unsupported for standalone WebAssembly:"),
            "{tz:?}: {error}"
        );
    }
}

#[test]
fn a_calendar_call_without_a_literal_timezone_still_needs_a_host() {
    // Without a timezone argument a calendar call reads the exchange
    // timezone, which the request does not carry; a timezone chosen at run
    // time is a string the module does not have either.
    for (call, feature) in [
        ("dayofmonth(time)", "dayofmonth"),
        ("dayofmonth", "dayofmonth"),
        ("weekofyear(time)", "weekofyear"),
        (
            "dayofmonth(time, close > open ? \"UTC\" : \"UTC+3\")",
            "dayofmonth",
        ),
    ] {
        let source = format!(
            "strategy(\"Exchange\")\nif {call} == 1\n    strategy.entry(\"L\", strategy.long)\n"
        );
        match build(&source) {
            Err(AotError::StrategyFeatureUnsupported { feature: named, .. }) => {
                assert_eq!(named, feature, "{call}");
            }
            other => panic!("{call}: {other:?}"),
        }
    }
}

/// Served reads in the forms a script writes them: history offsets past the
/// first bar, `na` times, user-defined functions, a period passed through a
/// local, `timeframe.main_period`, Boolean history, literal times at the
/// edges of `i64`, calendar parts of `time_close` and `timenow`, loops,
/// `switch`, arrays, and timeframe reads and calendar calls in one module.
const SERVED_FORMS: &[&str] = &[
    concat!(
        "strategy(\"History\", initial_capital = 100000)\n",
        "plot(dayofmonth(time[1], \"UTC\"), \"dom[1]\")\n",
        "plot(hour(time[bar_index % 3], \"UTC+3\"), \"hour[dynamic]\")\n",
        "plot(time_close[bar_index], \"time_close of the first bar\")\n",
        "plot(time_close[bar_index + 1], \"time_close before the first bar\")\n",
        "plot(timeframe.multiplier[bar_index + 1], \"multiplier before the first bar\")\n",
        "plot(dayofweek(time_close, \"UTC\"), \"dayofweek of time_close\")\n",
        "plot(weekofyear(time_close[1], \"UTC-5\"), \"weekofyear of time_close[1]\")\n",
        "plot(nz(hour(time[1], \"UTC\"), -1), \"nz\")\n",
    ),
    concat!(
        "strategy(\"Functions\", initial_capital = 100000)\n",
        "f(t) => dayofmonth(t, \"UTC\")\n",
        "g() => timeframe.in_seconds()\n",
        "h(x) => x + timeframe.multiplier\n",
        "k(t) => time_close - t\n",
        "plot(f(time), \"f\")\n",
        "plot(g(), \"g\")\n",
        "plot(h(1), \"h\")\n",
        "plot(k(time), \"k\")\n",
    ),
    concat!(
        "strategy(\"Periods\", initial_capital = 100000)\n",
        "tf = timeframe.period\n",
        "plot(timeframe.in_seconds(tf), \"through a local\")\n",
        "plot(timeframe.in_seconds(timeframe.main_period), \"main period\")\n",
    ),
    concat!(
        "strategy(\"Booleans\", initial_capital = 100000)\n",
        "plot(timeframe.isintraday[1] ? 1 : 0, \"isintraday[1]\")\n",
        "plot(timeframe.isdaily[bar_index % 3] ? 1 : -1, \"isdaily[dynamic]\")\n",
        "plot(timenow[1], \"timenow[1]\")\n",
        "plot(year(timenow, \"UTC\"), \"year of timenow\")\n",
        "plot(minute(time_close, \"UTC+05:30\"), \"minute of time_close\")\n",
    ),
    concat!(
        "strategy(\"Edges\", initial_capital = 100000)\n",
        "int t = bar_index % 2 == 0 ? na : time\n",
        "plot(hour(t, \"UTC+3\"), \"hour of na\")\n",
        "plot(weekofyear(-9223372036854775807, \"UTC\"), \"weekofyear of the minimum\")\n",
        "plot(hour(9223372036854775807, \"UTC+14:59\"), \"hour of the maximum\")\n",
        "plot(year(-9223372036854775807, \"UTC-14:59\"), \"year of the minimum\")\n",
    ),
    concat!(
        "strategy(\"State\", initial_capital = 100000)\n",
        "var int fridays = 0\n",
        "if timeframe.isintraday and dayofweek(time, \"UTC\") == dayofweek.friday\n",
        "    fridays += 1\n",
        "plot(fridays, \"fridays\")\n",
        "plot(array.sum(array.from(timeframe.multiplier, timeframe.in_seconds())), \"array\")\n",
        "plot(timeframe.in_seconds() / 7, \"int / int\")\n",
        "plot(timeframe.isdwm ? time_close : time, \"ternary\")\n",
        "s = 0\n",
        "for i = 0 to 2\n",
        "    s += hour(time[i], \"UTC\")\n",
        "plot(s, \"loop\")\n",
        "d = switch dayofweek(time, \"UTC\")\n",
        "    dayofweek.monday => 1\n",
        "    dayofweek.tuesday => 2\n",
        "    => 0\n",
        "plot(d, \"switch\")\n",
    ),
];

/// `timestamp` in UTC and in a fixed-offset timezone literal, with fields
/// that are literals, run-time values, `na`, out of range (months carry into
/// the year, days and hours through the arithmetic) and large enough to
/// leave `i64`, which is `na` in both.
const TIMESTAMP: &str = concat!(
    "strategy(\"Timestamp\", initial_capital = 100000)\n",
    "start = timestamp(\"UTC\", 2024, 1, 3, 0, 0)\n",
    "stop = timestamp(2024, 1, 5, 12, 30, 15)\n",
    "plot(start, \"literal start\")\n",
    "plot(stop, \"literal stop\")\n",
    "plot(timestamp(\"UTC+05:30\", 2024, 2, 29, 23, 59, 59), \"leap day in UTC+5:30\")\n",
    "plot(timestamp(\"GMT-0930\", 1969, 12, 31, 23, 59, 59), \"before the epoch\")\n",
    "plot(timestamp(2024, 13, 1, 0, 0), \"month 13\")\n",
    "plot(timestamp(2024, 0, -1, 25, 61, 61), \"fields out of range\")\n",
    "plot(timestamp(\"UTC-14:59\", 2024, -24, 1, 0, 0), \"negative months\")\n",
    "plot(timestamp(292277026, 12, 31, 0, 0), \"past the last time\")\n",
    "plot(timestamp(\"UTC+3\", 9223372036854775807, 1, 1, 0, 0), \"year leaves i64\")\n",
    "plot(timestamp(\"UTC\", 292277026, 1, 1, 0, 0), \"too close to the limit\")\n",
    "y = year(time, \"UTC\")\n",
    "plot(timestamp(\" UTC-5 \", y, month(time, \"UTC\"), dayofmonth(time, \"UTC\"), bar_index % 24, 0), \"run-time fields\")\n",
    "int field = bar_index % 5 == 0 ? na : bar_index % 28 + 1\n",
    "plot(timestamp(\"UTC+1\", 2024, 1, field, 0, 0), \"an na field\")\n",
    "plot(timestamp(2024, field, 1, 0, 0), \"an na month\")\n",
    "if time >= start and time < stop\n",
    "    strategy.entry(\"L\", strategy.long)\n",
    "if time >= stop\n",
    "    strategy.close(\"L\")\n",
);

#[test]
fn timestamp_calls_match_the_interpreter() {
    let hourly = walk(120, JAN_2024 - 5 * HOUR, HOUR);
    let edges = calendar_bars();
    let mut traded = 0;
    for module_type in [
        StandaloneWasmModuleType::Strategy,
        StandaloneWasmModuleType::Indicator,
    ] {
        let wasm =
            build_as(TIMESTAMP, module_type).unwrap_or_else(|e| panic!("{module_type:?}: {e}"));
        // No timeframe read, so the request needs no `timeframe`.
        let capabilities = custom_section(&wasm, "pinewasm_capabilities").expect("capabilities");
        assert!(capabilities.get("required_fields").is_none());
        traded += assert_matches_interpreter(TIMESTAMP, &wasm, &hourly, "60");
        assert_matches_interpreter(TIMESTAMP, &wasm, &edges, "1D");
    }
    assert!(traded > 0, "the fixture must trade: {traded}");
}

#[test]
fn timestamp_literals_follow_zone_transitions_in_a_strategy() {
    let source = r#"strategy("Civil dates", initial_capital = 100000)
h = bar_index % 5
start = timestamp("America/New_York", 2024, 3, 10, 2, 30)
stop = timestamp("US/Eastern", 2024, 11, 3, 1, 30)
plot(start, "spring gap")
plot(stop, "earlier occurrence")
plot(timestamp("America/New_York", 2024, 3, 10, h, 30), "spring")
plot(timestamp("America/New_York", 2024, 11, 3, h, 30), "fall")
plot(timestamp(" Australia/Lord_Howe ", 2024, 10, 6, h, 15), "half hour")
plot(timestamp("Europe/Berlin", 2060, 3, 28, h, 15), "future")
plot(timestamp("Asia/Kathmandu", 1986, 1, 1, h, 10), "historical")
int d = h == 2 ? na : 1
plot(timestamp("America/New_York", 2024, 11, d, h, 15), "missing field")
plot(timestamp("Etc/GMT+5", 2024, 7, 1, h, 0), "constant offset")
plot(timestamp("America/New_York", 292278994, 8, 16, 0, 0), "near the limit")
plot(timestamp("America/New_York", 292278995, 1, 1, 0, 0), "out of range")
if time >= start and time < stop
    strategy.entry("L", strategy.long)
if time >= stop
    strategy.close("L")
"#;
    let mut bars = walk(8, 1_710_046_800_000, HOUR);
    bars.extend(walk(8, 1_730_601_000_000, HOUR));
    let wasm = build(source).expect("literal timestamp zones in a strategy");
    let traded = assert_matches_interpreter_on(source, &wasm, &bars, "60", "Asia/Tokyo", "");
    assert!(traded > 0, "the fixture must trade");
}

#[test]
fn numeric_timestamps_share_the_exchange_clock_with_chart_closes() {
    let source = r#"strategy("Exchange")
plot(timestamp(2024, 1, 1))
plot(timestamp(2024, 7, 1))
plot(timestamp(year=2024, day=10, month=3, hour=2, minute=30))
plot(timestamp(2024, 11, 3, 1, 30))
plot(timestamp(2024, 1, bar_index == 0 ? int(na) : 1, bar_index))
plot(timestamp("UTC", 2024, 1, 1))
plot(time_close)
"#;
    let bars = walk(6, JAN_2024, HOUR);
    for kind in [
        StandaloneWasmModuleType::Indicator,
        StandaloneWasmModuleType::Strategy,
    ] {
        let wasm = build_as(source, kind).expect("exchange clock");
        for zone in ["America/New_York", "US/Eastern", "UTC-05:30", "Asia/Tokyo"] {
            assert_matches_interpreter_on(source, &wasm, &bars, "60", zone, "");
        }
    }
}

#[test]
fn numeric_timestamp_zone_is_optional_isolated_and_checked_on_each_request() {
    let source = "strategy(\"Exchange\")\nplot(timestamp(2024, 1, 1))\n";
    let bars = walk(3, JAN_2024, HOUR);
    for kind in [
        StandaloneWasmModuleType::Indicator,
        StandaloneWasmModuleType::Strategy,
    ] {
        let wasm = build_as(source, kind).expect("timestamp with no chart fields");
        let capabilities = custom_section(&wasm, "pinewasm_capabilities").unwrap();
        assert!(capabilities.get("required_fields").is_none());
        let mut instance = Instance::new(&wasm);
        let mut read = |fields: &str| {
            let request = request_raw(&bars, &format!("{fields}\"include_results\":true,"));
            let bytes = instance.evaluate(request.as_bytes())?;
            let document: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            Ok::<_, String>(document["plots"][0][0].as_f64().unwrap())
        };
        let midnight = 1_704_067_200_000.0;
        assert_eq!(read("").unwrap(), midnight);
        assert_eq!(
            read("\"timezone\":\"America/New_York\",").unwrap(),
            midnight + 18_000_000.0
        );
        for invalid in [
            "\"timezone\":\"Invalid/Zone\",",
            "\"timezone\":123,",
            "\"timezone\":\"UTC\",\"timezone\":\"UTC\",",
        ] {
            let error = read(invalid).unwrap_err();
            assert!(
                error.contains("timezone") || error.contains("time zone"),
                "{error}"
            );
        }
        assert_eq!(
            read("\"timezone\":\"UTC+5:30\",").unwrap(),
            midnight - 19_800_000.0
        );
        assert_eq!(read("").unwrap(), midnight);
    }
}

#[test]
fn a_timestamp_without_a_known_literal_timezone_still_needs_a_host() {
    // An unknown zone or a timezone chosen at run time keeps the host.
    for call in [
        "timestamp(\"No/Such_Zone\", 2024, 1, 1, 0, 0)",
        "timestamp(close > open ? \"UTC\" : \"UTC+3\", 2024, 1, 1, 0, 0)",
        "timestamp(syminfo.timezone, 2024, 1, 1, 0, 0)",
    ] {
        let source = format!(
            "strategy(\"Zone\")\nif time > {call}\n    strategy.entry(\"L\", strategy.long)\n"
        );
        match build(&source) {
            // `syminfo.timezone` is named too: the module has no exchange
            // timezone as a string either.
            Err(AotError::StrategyFeatureUnsupported { feature, .. }) => {
                assert!(
                    feature.split(", ").any(|f| f == "timestamp"),
                    "{call}: {feature}"
                );
            }
            other => panic!("{call}: {other:?}"),
        }
    }
}

/// A thousand calls per bar fit with a short fixed or named zone. Padding
/// either literal to 1,001 bytes exhausts the instruction budget.
#[test]
fn a_timestamp_is_charged_for_its_timezone_literal() {
    let bars = walk(2, JAN_2024, HOUR);
    let timeframe = format!("{}1", "0".repeat(999_999));
    let source = |timezone: &str| {
        format!(
            "strategy(\"Budget\")\nint s = 0\nfor i = 1 to 63\n    s += timeframe.in_seconds()\nfor j = 1 to 1000\n    s += timestamp(\"{timezone}\", 2024, 1, 1, 0, 0) % 7\nplot(s)\n"
        )
    };
    let long = format!("UTC{}", " ".repeat(998));
    let named = format!("America/New_York{}", " ".repeat(985));
    for (timezone, fits) in [
        ("UTC", true),
        ("America/New_York", true),
        (long.as_str(), false),
        (named.as_str(), false),
    ] {
        let source = source(timezone);
        let wasm = build(&source).expect("compiles");
        if fits {
            assert_matches_interpreter(&source, &wasm, &bars, &timeframe);
            continue;
        }
        let stopped = run(
            &compile_csil(&source),
            &market_data(&bars, &timeframe),
            &RunOptions::default(),
        );
        assert!(
            stopped.errors.iter().any(|e| {
                e.kind == RuntimeErrorKind::InstructionLimitExceeded && e.bar_index == Some(0)
            }),
            "{:?}",
            stopped.errors
        );
        let fields = format!("\"timeframe\":\"{timeframe}\",");
        let got = evaluate(&wasm, request(&bars, &fields).as_bytes());
        assert!(
            got.as_ref()
                .is_err_and(|e| e.contains("per-bar instruction budget exceeded")),
            "{got:?}"
        );
    }
}

#[test]
fn timeframe_change_needs_a_previous_call() {
    let bars = walk(25, JAN_2024, HOUR / 12);
    // The second site first runs at 01:00, just as the first site sees a
    // change. At 02:00 both sites have a previous hour to compare against.
    let source = concat!(
        "strategy(\"Changes\")\n",
        "plot(timeframe.change(\"60\") ? 1 : 0)\n",
        "bool later = false\n",
        "if bar_index >= 12\n",
        "    later := timeframe.change(\"60\")\n",
        "plot(later ? 1 : 0)\n",
        "plot(timeframe.change(\"1\") ? 1 : 0)\n",
    );
    let result = run(
        &compile_csil(source),
        &market_data(&bars, "5"),
        &RunOptions::default(),
    );
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert_eq!(result.plots.len(), 3);
    for bar in 0..bars.len() {
        let expected = [bar == 12 || bar == 24, bar == 24, bar > 0];
        for (series, flag) in result.plots.iter().zip(expected) {
            assert_eq!(
                cell(&series.values[bar]),
                Some(f64::from(flag)),
                "bar {bar}"
            );
        }
    }
    let wasm = build_as(source, StandaloneWasmModuleType::Indicator).expect("compiles");
    assert_matches_interpreter(source, &wasm, &bars, "5");
}

/// `timeframe.change` and `time` over a fixed-width literal, in a module and
/// in the interpreter: shorter than the chart's timeframe (`time` is `na`),
/// the chart's own, a width that divides a day, one that does not and so
/// restarts at midnight, a day, and several days walked from the first bar.
#[test]
fn a_fixed_timeframe_change_matches_the_interpreter() {
    let hourly = walk(200, JAN_2024 + 13 * HOUR, HOUR);
    let daily = walk(120, JAN_2024 + 3 * DAY, DAY);
    // Hourly bars with a weekend-sized hole and an uneven step after it.
    let mut gapped = walk(150, JAN_2024 + 13 * HOUR, HOUR);
    for (i, bar) in gapped.iter_mut().enumerate().skip(60) {
        bar.time += 50 * HOUR + if i >= 100 { 30 * 60_000 } else { 0 };
    }
    for timeframe in ["1", "120S", "60", "240", "420", "D", "1D", "2D", "3D"] {
        let source = format!(
            concat!(
                "strategy(\"Fixed change\", initial_capital = 100000)\n",
                "c = timeframe.change(\"{tf}\")\n",
                "plot(c ? 1 : 0, \"change\")\n",
                "plot(time(\"{tf}\"), \"time\")\n",
                "if c and close > open\n",
                "    strategy.entry(\"L\", strategy.long)\n",
                "if c and close < open\n",
                "    strategy.close(\"L\")\n",
            ),
            tf = timeframe
        );
        for module_type in [
            StandaloneWasmModuleType::Strategy,
            StandaloneWasmModuleType::Indicator,
        ] {
            let wasm = build_as(&source, module_type)
                .unwrap_or_else(|e| panic!("{timeframe} {module_type:?}: {e}"));
            let capabilities =
                custom_section(&wasm, "pinewasm_capabilities").expect("capabilities");
            // It compares its timeframe with the chart's, and groups bars
            // on the exchange's clock and session.
            assert_eq!(
                capabilities["required_fields"],
                serde_json::json!(["timeframe", "timezone", "session_hours"]),
                "{timeframe}"
            );
            for (bars, chart) in [
                (&hourly, "60"),
                (&hourly, "240"),
                (&daily, "1D"),
                (&daily, "1W"),
                (&daily, "1M"),
                (&gapped, "60"),
            ] {
                assert_matches_interpreter(&source, &wasm, bars, chart);
            }
        }
    }
}

#[test]
fn a_blank_timeframe_change_is_the_chart_period() {
    // The interpreter's `time` reads a timeframe that trims to nothing as
    // the chart's own: the bar's open time, with no bucket and no charge.
    // Every bar after the first changes. No `timeframe` field is needed.
    let hourly = walk(80, JAN_2024 + 13 * HOUR, HOUR);
    for timeframe in ["", " "] {
        let source = format!(
            "strategy(\"Blank change\")\nplot(timeframe.change(\"{timeframe}\") ? 1 : 0)\nplot(time(\"{timeframe}\"))\n"
        );
        let wasm = build_as(&source, StandaloneWasmModuleType::Strategy)
            .unwrap_or_else(|e| panic!("{timeframe:?}: {e}"));
        let capabilities = custom_section(&wasm, "pinewasm_capabilities").expect("capabilities");
        assert!(
            capabilities.get("required_fields").is_none(),
            "{timeframe:?}: the chart's own period needs no timeframe"
        );
        for chart in ["60", "1D"] {
            assert_matches_interpreter(&source, &wasm, &hourly, chart);
        }
    }
}

#[test]
fn a_time_open_lane_beside_a_request_security_lane_matches_the_interpreter() {
    let hourly = walk(200, JAN_2024 + 13 * HOUR, HOUR);
    let source = concat!(
        "strategy(\"Mixed lanes\")\n",
        "plot(timeframe.change(\"240\") ? 1 : 0)\n",
        "plot(request.security(syminfo.tickerid, \"240\", close))\n",
        "plot(time(\"D\"))\n",
        "plot(request.security(syminfo.tickerid, \"D\", high, lookahead = barmerge.lookahead_on))\n",
    );
    let wasm = build_as(source, StandaloneWasmModuleType::Strategy).expect("standalone");
    for chart in ["60", "240"] {
        assert_matches_interpreter(source, &wasm, &hourly, chart);
    }
}

#[test]
fn a_calendar_timeframe_change_still_needs_a_host() {
    // A calendar week or month follows the exchange's trading days, which the
    // request does not carry: such a call keeps `host.vm`, and the refusal
    // names what the script wrote.
    for timeframe in ["W", "2W", "M", "3M", "12M"] {
        let source = format!(
            "strategy(\"Calendar change\")\nif timeframe.change(\"{timeframe}\")\n    strategy.entry(\"L\", strategy.long)\n"
        );
        let error = build(&source).expect_err(timeframe).to_string();
        assert_eq!(
            error, "strategy feature unsupported for standalone WebAssembly: timeframe.change",
            "{timeframe}"
        );
    }
    // A plain `time` call is named as written.
    let error = build("strategy(\"Calendar time\")\nplot(time(\"W\"))\n")
        .expect_err("a calendar week")
        .to_string();
    assert_eq!(
        error,
        "strategy feature unsupported for standalone WebAssembly: time"
    );
}

#[test]
fn full_width_array_reductions_match_in_both_standalone_modules() {
    let source = r#"//@version=6
strategy("Arrays", initial_capital = 100000)
b = 9007199254740992
a = array.from(b+1, int(na), b+bar_index)
plot(a.min()-b)
plot(a.max()-b)
plot(a.sum()-2*b)
plot(array.sum(array.from(9223372036854775807, 1)))
"#;
    let bars = walk(10, JAN_2024, HOUR);
    for kind in [
        StandaloneWasmModuleType::Strategy,
        StandaloneWasmModuleType::Indicator,
    ] {
        let wasm = build_as(source, kind).unwrap();
        assert_matches_interpreter(source, &wasm, &bars, "60");
    }
}

#[test]
fn every_served_form_matches_the_interpreter_in_either_module_type() {
    let hourly = walk(120, JAN_2024 - 5 * HOUR, HOUR);
    let edges = calendar_bars();
    for source in SERVED_FORMS {
        for module_type in [
            StandaloneWasmModuleType::Strategy,
            StandaloneWasmModuleType::Indicator,
        ] {
            let wasm = build_as(source, module_type)
                .unwrap_or_else(|e| panic!("{module_type:?}: {e}\n{source}"));
            for timeframe in ["60", "1D", "30S"] {
                assert_matches_interpreter(source, &wasm, &hourly, timeframe);
                assert_matches_interpreter(source, &wasm, &edges, timeframe);
            }
        }
    }
}

/// A served call is charged what the interpreter charges for it: its
/// dispatch unit, then a unit per byte of its string argument after the
/// first, so a budget runs out at the same instruction.
#[test]
fn a_served_call_is_charged_for_its_string_argument() {
    let bars = walk(2, JAN_2024, HOUR);
    // A chart timeframe that reads as one minute and is a million bytes
    // long: with it, 63 calls of `timeframe.in_seconds()` a bar fit the
    // per-bar budget of 64 million instructions and 64 do not.
    let timeframe = format!("{}1", "0".repeat(999_999));
    let periods = |calls: u32| {
        format!("strategy(\"Budget\")\nint s = 0\nfor i = 1 to {calls}\n    s += timeframe.in_seconds()\n")
    };
    // After 63 of them, a thousand calendar calls a bar fit with a short
    // timezone literal and do not with a literal of a thousand and one bytes
    // that also reads as UTC. (A string constant is reserved against the
    // run's string budget each time it is pushed, so the extra cannot be
    // shown with the literal alone.)
    let calendars = |timezone: &str| {
        format!(
            "{}for j = 1 to 1000\n    s += hour(time, \"{timezone}\")\n",
            periods(63)
        )
    };
    let long = format!("UTC{}", " ".repeat(998));
    for (body, fits) in [
        (periods(63), true),
        (periods(64), false),
        (calendars("UTC"), true),
        (calendars(&long), false),
    ] {
        let source = format!("{body}plot(s)\n");
        let wasm = build(&source).expect("compiles");
        if fits {
            assert_matches_interpreter(&source, &wasm, &bars, &timeframe);
            continue;
        }
        let stopped = run(
            &compile_csil(&source),
            &market_data(&bars, &timeframe),
            &RunOptions::default(),
        );
        assert!(
            stopped.errors.iter().any(|e| {
                e.kind == RuntimeErrorKind::InstructionLimitExceeded && e.bar_index == Some(0)
            }),
            "{:?}",
            stopped.errors
        );
        let fields = format!("\"timeframe\":\"{timeframe}\",");
        let got = evaluate(&wasm, request(&bars, &fields).as_bytes());
        assert!(
            got.as_ref()
                .is_err_and(|e| e.contains("per-bar instruction budget exceeded")),
            "{got:?}"
        );
    }
}

#[test]
fn the_request_must_carry_a_valid_timeframe() {
    let source = concat!(
        "strategy(\"Needs timeframe\")\n",
        "if timeframe.in_seconds() > 60 and close > open\n",
        "    strategy.entry(\"L\", strategy.long)\n",
        "plot(close)\n",
    );
    let wasm = build(source).expect("compiles");
    let bars = walk(50, JAN_2024, HOUR);
    for (fields, error) in [
        ("", "missing required field: timeframe"),
        ("\"timeframe\":60,", "timeframe must be a string"),
        ("\"timeframe\":null,", "timeframe must be a string"),
        (
            "\"timeframe\":\"\\u0036\\u0030\",",
            "timeframe must be ASCII text without escapes",
        ),
        (
            "\"timeframe\":\"６０\",",
            "timeframe must be ASCII text without escapes",
        ),
        (
            "\"timeframe\":\"60\",\"timeframe\":\"60\",",
            "duplicate top-level key: timeframe",
        ),
    ] {
        let got = evaluate(&wasm, request(&bars, fields).as_bytes());
        assert_eq!(got.err().as_deref(), Some(error), "{fields}");
    }
    // A length with no millisecond value, and one that moves a bar's close
    // past `i64`: the interpreter refuses the market data, and the module
    // refuses the request.
    let huge = "999999999999999999D";
    let vm = run(
        &compile_csil(source),
        &market_data(&bars, huge),
        &RunOptions::default(),
    );
    assert!(!vm.errors.is_empty(), "the interpreter refuses {huge}");
    let got = evaluate(
        &wasm,
        request(&bars, &format!("\"timeframe\":\"{huge}\",")).as_bytes(),
    );
    assert!(
        got.as_ref()
            .is_err_and(|e| e.contains("has no representable millisecond duration")),
        "{got:?}"
    );
    // A close past `i64` on a later bar: the interpreter refuses the market
    // data at that bar. A run over the bars before it (`fraction`) is a run
    // over those bars alone, which it accepts.
    let late: Vec<Bar> = [JAN_2024, JAN_2024 + DAY, 9_000_000_000_000_000]
        .into_iter()
        .map(|time| Bar {
            time,
            open: 1.0,
            high: 1.0,
            low: 1.0,
            close: 1.0,
        })
        .collect();
    let past = "9223000000000000S";
    let refused = run(
        &compile_csil(source),
        &market_data(&late, past),
        &RunOptions::default(),
    );
    assert!(
        format!("{:?}", refused.errors).contains("at bar 2"),
        "{:?}",
        refused.errors
    );
    let fields = format!("\"timeframe\":\"{past}\",");
    assert_eq!(
        evaluate(&wasm, request(&late, &fields).as_bytes())
            .err()
            .as_deref(),
        Some("timeframe close time exceeds the i64 timestamp range at bar 2")
    );
    let prefix = run(
        &compile_csil(source),
        &market_data(&late[..2], past),
        &RunOptions::default(),
    );
    assert!(prefix.errors.is_empty(), "{:?}", prefix.errors);
    evaluate(
        &wasm,
        request(&late, &format!("{fields}\"fraction\":0.67,")).as_bytes(),
    )
    .expect("the two bars before it");

    // A bar time the time lane cannot hold exactly is refused, as binary
    // input refuses it, so no served read sees a rounded time.
    let unsafe_time = [Bar {
        time: 9_007_199_254_740_992,
        open: 1.0,
        high: 1.0,
        low: 1.0,
        close: 1.0,
    }];
    assert_eq!(
        evaluate(
            &wasm,
            request(&unsafe_time, "\"timeframe\":\"1D\",").as_bytes()
        )
        .err()
        .as_deref(),
        Some("bar time must be a safe integer")
    );
}

/// The same field in binary metadata, and in each reference to a resident
/// dataset, which names its own timeframe: every reply is the JSON reply,
/// and so the interpreter's.
#[test]
fn binary_and_resident_requests_carry_the_timeframe() {
    let wasm = build(CHART_TIMEFRAME).expect("compiles");
    let bars = walk(120, JAN_2024, HOUR);
    let json = |timeframe: &str| {
        assert_matches_interpreter(CHART_TIMEFRAME, &wasm, &bars, timeframe);
        let fields = format!(
            "\"timeframe\":\"{timeframe}\",\"include_results\":true,\"mincontract\":0.001,"
        );
        evaluate(&wasm, request(&bars, &fields).as_bytes()).expect("JSON request")
    };
    let metadata = |timeframe: Option<&str>| {
        let mut metadata = serde_json::json!({
            "version": 1,
            "params": {},
            "include_results": true,
            "mincontract": 0.001,
        });
        if let Some(timeframe) = timeframe {
            metadata["timeframe"] = timeframe.into();
        }
        metadata.to_string().into_bytes()
    };
    assert_eq!(
        evaluate(&wasm, &binary_packet(&bars, &metadata(Some("240")))).expect("binary request"),
        json("240")
    );
    assert_eq!(
        evaluate(&wasm, &binary_packet(&bars, &metadata(None)))
            .err()
            .as_deref(),
        Some("missing required field: timeframe")
    );
    let mut resident = Instance::new(&wasm);
    assert_eq!(
        resident
            .evaluate(&resident_packet(&bars, &metadata(Some("60")), 7, false))
            .expect("upload"),
        json("60")
    );
    assert_eq!(
        resident
            .evaluate(&resident_packet(&bars, &metadata(Some("1D")), 7, true))
            .expect("reference"),
        json("1D")
    );
    // A refused reference gives up the dataset, as any failed evaluation does.
    assert_eq!(
        resident
            .evaluate(&resident_packet(&bars, &metadata(None), 7, true))
            .err()
            .as_deref(),
        Some("missing required field: timeframe")
    );
    assert!(resident
        .evaluate(&resident_packet(&bars, &metadata(Some("1D")), 7, true))
        .unwrap_err()
        .contains("stale or missing"));
}

#[test]
fn timeframe_isticks_alone_needs_no_timeframe() {
    // Older callers can omit the field. Supplying it must change the answer.
    let source = "strategy(\"Ticks\")\nplot(timeframe.isticks ? 1 : 0)\n";
    let wasm = build(source).expect("compiles");
    let capabilities = custom_section(&wasm, "pinewasm_capabilities").expect("capabilities");
    assert!(capabilities.get("required_fields").is_none());
    let out = evaluate(
        &wasm,
        request(&walk(3, JAN_2024, HOUR), "\"include_results\":true,").as_bytes(),
    )
    .expect("no timeframe needed");
    let out: serde_json::Value = serde_json::from_slice(&out).expect("output JSON");
    assert_eq!(out["plots"], serde_json::json!([[0.0, 0.0, 0.0]]));
}

#[test]
fn tick_timeframes_match_the_interpreter_on_both_routes() {
    let source = concat!(
        "strategy(\"Ticks\")\n",
        "plot(timeframe.isticks ? timeframe.multiplier : 0)\n",
        "plot(timeframe.isticks[1] ? 1 : 0)\n",
        "plot(timeframe.isintraday ? 1 : 0)\nplot(timeframe.isdwm ? 1 : 0)\n",
        "plot(timeframe.isseconds or timeframe.isminutes ? 1 : 0)\n",
        "plot(timeframe.isdaily or timeframe.isweekly or timeframe.ismonthly ? 1 : 0)\n",
        "plot(timeframe.period == \"10T\" ? 1 : 0)\nplot(time)\nplot(year(time, \"UTC\"))\n",
    );
    let bars = walk(3, JAN_2024, 17);
    for kind in [
        StandaloneWasmModuleType::Strategy,
        StandaloneWasmModuleType::Indicator,
    ] {
        let wasm = build_as(source, kind).expect("chart timeframe");
        for tf in [
            "T", "1T", "10T", "100T", "1000T", " 10t ", "", "0T", "2T", "11T", "01T", "+1T", "1 T",
            "1TT", "badT", "1001T", "60", "30S", "1D",
        ] {
            assert_matches_interpreter(source, &wasm, &bars, tf);
        }
        let alone =
            build_as("strategy(\"T\")\nplot(timeframe.isticks ? 1 : 0)\n", kind).expect("optional");
        let capabilities = custom_section(&alone, "pinewasm_capabilities").expect("capabilities");
        assert!(capabilities.get("required_fields").is_none());
        for (field, expected) in [
            ("", 0.0),
            ("\"timeframe\":\"10T\",", 1.0),
            ("\"timeframe\":\"10\",", 0.0),
        ] {
            let fields = format!("{field}\"include_results\":true,");
            let bytes = evaluate(&alone, request(&bars, &fields).as_bytes()).expect("tick query");
            let actual: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(
                actual["plots"],
                serde_json::json!([[expected, expected, expected]])
            );
        }
        for invalid in [
            "\"timeframe\":1,",
            "\"timeframe\":\"10T\",\"timeframe\":\"60\",",
            "\"timeframe\":\"1\\u0054\",",
        ] {
            assert!(evaluate(&alone, request(&bars, invalid).as_bytes()).is_err());
        }
        let metadata = br#"{"version":1,"params":{},"timeframe":"1000T","include_results":true}"#;
        let bytes = evaluate(&alone, &binary_packet(&bars, metadata)).expect("binary tick query");
        let actual: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(actual["plots"], serde_json::json!([[1.0, 1.0, 1.0]]));
    }
}

#[test]
fn a_module_that_does_not_read_the_timeframe_ignores_the_field() {
    let source = "strategy(\"No timeframe\")\nif close > open\n    strategy.entry(\"L\", strategy.long)\nplot(close)\n";
    let wasm = build(source).expect("compiles");
    let capabilities = custom_section(&wasm, "pinewasm_capabilities").expect("capabilities");
    assert!(capabilities.get("required_fields").is_none());
    let bars = walk(50, JAN_2024, HOUR);
    let plain = evaluate(&wasm, request(&bars, "").as_bytes()).expect("no field");
    for fields in [
        "\"timeframe\":\"60\",",
        "\"timeframe\":60,",
        "\"timeframe\":\"\\u0036\",",
        "\"timeframe\":\"60\",\"timeframe\":1,",
    ] {
        assert_eq!(
            evaluate(&wasm, request(&bars, fields).as_bytes()).as_ref(),
            Ok(&plain),
            "{fields}"
        );
    }
}

#[test]
fn timeframe_period_as_a_string_still_needs_a_host() {
    // A comparison with a known string is answered
    // (`standalone_wasm_timeframe_period.rs`), as the interpreter answers it.
    let compared = "strategy(\"Period\")\nplot(timeframe.period == \"D\" ? 1 : 0)\nif timeframe.period == \"D\"\n    strategy.entry(\"L\", strategy.long)\n";
    let wasm = build(compared).expect("a comparison with a known string is served");
    let bars = walk(30, JAN_2024, HOUR);
    for timeframe in ["D", "1D", "60"] {
        assert_matches_interpreter(compared, &wasm, &bars, timeframe);
    }
    // The module has the period only as a match against known strings, not
    // as the text the interpreter chooses between, searches or reads back,
    // so those uses stay refused, by name.
    for (condition, features) in [
        (
            "timeframe.in_seconds(close > open ? timeframe.period : \"60\") > 60",
            "timeframe.in_seconds, timeframe.period",
        ),
        (
            "str.contains(timeframe.period, \"D\")",
            "str.contains, timeframe.period",
        ),
        (
            "timeframe.period[1] == \"D\"",
            "string comparison (== / !=), timeframe.period",
        ),
    ] {
        let source = format!(
            "strategy(\"Period\")\nif {condition}\n    strategy.entry(\"L\", strategy.long)\n"
        );
        match build(&source) {
            Err(AotError::StrategyFeatureUnsupported { feature, .. }) => {
                assert_eq!(feature, features, "{condition}");
            }
            other => panic!("{condition}: {other:?}"),
        }
    }
}

/// `timeframe.in_seconds` of strings the module knows when it is built: a
/// literal, a timeframe input with an options list, a choice between
/// literals, a choice between the input and a literal, and a choice of
/// `na`; then a
/// strategy that trades only while the input's timeframe is longer than
/// the chart's.
const KNOWN_TIMEFRAMES: &str = concat!(
    "strategy(\"Higher timeframe\", initial_capital = 100000)\n",
    "higher = input.timeframe(\"240\", \"Higher timeframe\", options = [\"60\", \"240\", \"D\", \"1W\", \" 2h \", \"3M\", \"30S\", \"\"])\n",
    "plot(timeframe.in_seconds(\"240\"), \"literal\")\n",
    "plot(timeframe.in_seconds(higher), \"input\")\n",
    "plot(timeframe.in_seconds(close > open ? \"30S\" : \"3D\"), \"choice\")\n",
    "plot(timeframe.in_seconds(bar_index % 3 == 0 ? higher : \"W\"), \"choice with the input\")\n",
    "plot(timeframe.in_seconds(bar_index < 0 ? \"D\" : na), \"na\")\n",
    "var string kept = \"D\"\n",
    "for i = 0 to 2\n",
    "    kept := i == 1 and close > open ? higher : kept\n",
    "plot(timeframe.in_seconds(kept), \"through a slot\")\n",
    "plot(timeframe.in_seconds(kept[1]), \"from history\")\n",
    "if timeframe.in_seconds(higher) > timeframe.in_seconds() and close > open\n",
    "    strategy.entry(\"L\", strategy.long)\n",
    "if close < open\n",
    "    strategy.close(\"L\")\n",
);

const KNOWN_TIMEFRAME_OPTIONS: [&str; 8] = ["60", "240", "D", "1W", " 2h ", "3M", "30S", ""];

#[test]
fn timeframe_in_seconds_of_a_known_string_matches_the_interpreter() {
    for module_type in [
        StandaloneWasmModuleType::Strategy,
        StandaloneWasmModuleType::Indicator,
    ] {
        let wasm = build_as(KNOWN_TIMEFRAMES, module_type)
            .unwrap_or_else(|error| panic!("{module_type:?}: {error:?}"));
        let bars = walk(300, JAN_2024, HOUR);
        let mut traded = 0;
        for chart in ["60", "240", "D", "1W"] {
            // The declared default, then every option chosen.
            traded += assert_matches_interpreter(KNOWN_TIMEFRAMES, &wasm, &bars, chart);
            for (index, text) in KNOWN_TIMEFRAME_OPTIONS.into_iter().enumerate() {
                if text == " 2h " {
                    let fields = format!("\"timeframe\":\"{chart}\",\"include_results\":true,");
                    let query = request(&bars, &fields).replacen(
                        "\"params\":{}",
                        &format!("\"params\":{{\"higher_timeframe\":{index}}}"),
                        1,
                    );
                    let error = evaluate(&wasm, query.as_bytes()).expect_err("invalid option");
                    assert!(error.contains("timeframe is not available"), "{error}");
                    continue;
                }
                traded += assert_matches_interpreter_choosing(
                    KNOWN_TIMEFRAMES,
                    &wasm,
                    &bars,
                    chart,
                    "UTC",
                    "",
                    &[Choice {
                        param: "higher_timeframe",
                        index,
                        input: 0,
                        text,
                    }],
                );
            }
        }
        if module_type == StandaloneWasmModuleType::Strategy {
            assert!(traded > 100, "the fixture must trade: {traded}");
        }
    }
}

/// An empty string measures the chart's timeframe, so a module in which one can
/// reach the call needs the request's timeframe.
#[test]
fn timeframe_in_seconds_of_an_empty_string_is_the_charts() {
    let source = concat!(
        "strategy(\"Empty timeframe\", initial_capital = 100000)\n",
        "chosen = input.timeframe(\"\", \"Chosen\", options = [\"\", \"1W\"])\n",
        "plot(timeframe.in_seconds(chosen), \"input\")\n",
        "plot(timeframe.in_seconds(\"\"), \"literal\")\n",
        "plot(timeframe.in_seconds(close > open ? \"\" : \"  \"), \"choice\")\n",
        "plot(timeframe.in_seconds(close > open ? \"\" : na), \"or na\")\n",
        "if timeframe.in_seconds(chosen) > 90000 and close > open\n",
        "    strategy.entry(\"L\", strategy.long)\n",
        "if close < open\n",
        "    strategy.close(\"L\")\n",
    );
    let bars = walk(200, JAN_2024, HOUR);
    for module_type in [
        StandaloneWasmModuleType::Strategy,
        StandaloneWasmModuleType::Indicator,
    ] {
        let wasm = build_as(source, module_type)
            .unwrap_or_else(|error| panic!("{module_type:?}: {error:?}"));
        for (chart, seconds) in [
            ("30S", 30.0),
            ("60", 3_600.0),
            ("D", 86_400.0),
            ("1W", 604_800.0),
            ("1M", 2_628_003.0),
            ("3M", 7_884_009.0),
        ] {
            assert_matches_interpreter(source, &wasm, &bars, chart);
            let fields = format!("\"timeframe\":\"{chart}\",\"include_results\":true,");
            let out = evaluate(&wasm, request(&bars, &fields).as_bytes()).expect("evaluates");
            let out: serde_json::Value = serde_json::from_slice(&out).expect("output JSON");
            for plot in 0..3 {
                for value in out["plots"][plot].as_array().expect("plot lane") {
                    assert_eq!(value.as_f64(), Some(seconds), "{chart}, plot {plot}");
                }
            }
        }
    }

    // Only a string that can be empty needs the timeframe.
    for (argument, needed) in [
        ("close > open ? \"\" : \"D\"", true),
        ("close > open ? \"60\" : \"D\"", false),
    ] {
        let source = format!(
            "strategy(\"Needed\")\nif timeframe.in_seconds({argument}) > 60 and close > open\n    strategy.entry(\"L\", strategy.long)\n"
        );
        let wasm = build(&source).expect("compiles");
        let capabilities = custom_section(&wasm, "pinewasm_capabilities").expect("capabilities");
        assert_eq!(
            capabilities.get("required_fields"),
            needed.then(|| serde_json::json!(["timeframe"])).as_ref(),
            "{argument}"
        );
        let out = evaluate(&wasm, request(&bars, "").as_bytes());
        if needed {
            let error = out.expect_err("needs the timeframe");
            assert!(
                error.contains("missing required field: timeframe"),
                "{error}"
            );
        } else {
            out.expect("needs no timeframe");
        }
    }
}

#[test]
fn timeframe_in_seconds_of_held_text_matches_the_interpreter() {
    // A free timeframe input the caller holds at a fixed value.
    let source = concat!(
        "strategy(\"Held timeframe\", initial_capital = 100000)\n",
        "higher = input.timeframe(\"240\", \"Higher timeframe\")\n",
        "plot(timeframe.in_seconds(higher), \"held\")\n",
        "if timeframe.in_seconds(higher) > timeframe.in_seconds() and close > open\n",
        "    strategy.entry(\"L\", strategy.long)\n",
        "if close < open\n",
        "    strategy.close(\"L\")\n",
    );
    let bars = walk(200, JAN_2024, HOUR);
    for held in ["240", "D", " 15 ", "2W", "x", "", "   "] {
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
        .unwrap_or_else(|error| panic!("{held:?}: {error:?}"));
        for chart in ["60", "D", "1M"] {
            let mut data = market_data(&bars, chart);
            data.syminfo.timezone = "UTC".to_string();
            let mut options = RunOptions::default();
            options
                .inputs
                .insert(0, pinewasm_hir::InputValue::String(held.to_string()));
            let expected = run(&compile_csil(source), &data, &options);
            let fields = format!(
                "\"timeframe\":\"{chart}\",\"include_results\":true,\"mincontract\":0.001,"
            );
            if held == "x" {
                assert!(expected.errors[0]
                    .message
                    .contains("invalid timeframe \"x\""));
                let error = evaluate(&wasm, request(&bars, &fields).as_bytes())
                    .expect_err("invalid held timeframe");
                assert!(error.contains("timeframe is not available"), "{error}");
                continue;
            }
            assert!(expected.errors.is_empty(), "{:?}", expected.errors);
            let out = evaluate(&wasm, request(&bars, &fields).as_bytes())
                .unwrap_or_else(|error| panic!("{held:?} on {chart}: {error}"));
            let actual: serde_json::Value = serde_json::from_slice(&out).expect("output JSON");
            let lane = actual["plots"][0].as_array().expect("plot lane");
            for (bar, (actual, expected)) in lane.iter().zip(&expected.plots[0].values).enumerate()
            {
                assert_eq!(
                    actual.as_f64(),
                    cell(expected),
                    "{held:?} on {chart} at bar {bar}"
                );
            }
            let strategy = expected.strategy.expect("strategy outcome");
            assert_eq!(
                actual["strategy"]["trades"].as_array().map(Vec::len),
                Some(strategy.trades.len()),
                "{held:?} on {chart}: trades"
            );
            assert_eq!(
                actual["strategy"]["netProfit"].as_f64(),
                Some(strategy.net_profit),
                "{held:?} on {chart}: net profit"
            );
        }
    }
}

/// Finds the first `knob` in `lo..=hi` at which the interpreter stops on the
/// first bar for the per-bar budget, and checks that the module gives the
/// interpreter's plots one step below it and stops for the per-bar budget at
/// it.
fn assert_same_budget_boundary(
    (lo, hi): (i64, i64),
    interpreter: impl Fn(i64) -> pinewasm_vm::RunOutcome,
    module: impl Fn(i64) -> Result<Vec<u8>, String>,
) {
    let stops = |knob: i64| {
        let errors = interpreter(knob).errors;
        assert!(
            errors.is_empty()
                || errors.iter().any(|e| {
                    e.kind == RuntimeErrorKind::InstructionLimitExceeded && e.bar_index == Some(0)
                }),
            "{knob}: {errors:?}"
        );
        !errors.is_empty()
    };
    let (mut fits, mut over) = (lo, hi);
    assert!(!stops(fits) && stops(over), "{lo}..={hi}");
    while over - fits > 1 {
        let middle = (fits + over) / 2;
        if stops(middle) {
            over = middle;
        } else {
            fits = middle;
        }
    }
    let out: serde_json::Value =
        serde_json::from_slice(&module(fits).expect("fits")).expect("output JSON");
    let expected = interpreter(fits);
    let lane = out["plots"][0].as_array().expect("plot lane");
    assert_eq!(lane.len(), expected.plots[0].values.len(), "{fits}");
    for (actual, expected) in lane.iter().zip(&expected.plots[0].values) {
        assert_eq!(actual.as_f64(), cell(expected), "{fits}");
    }
    let got = module(over);
    assert!(
        got.as_ref()
            .is_err_and(|e| e.contains("per-bar instruction budget exceeded")),
        "{over}: {got:?}"
    );
}

/// A loop of `calls` calls to `timeframe.in_seconds` a bar, of a held input,
/// of a choice that never picks it, and of a choice of it or `na` that picks
/// `na`.
const HELD_BUDGET: &str = concat!(
    "strategy(\"Budget\")\n",
    "calls = input.int(900, \"Calls\")\n",
    "higher = input.timeframe(\"60\", \"Higher timeframe\")\n",
    "int s = 0\n",
    "for i = 1 to calls\n",
    "    s += timeframe.in_seconds(higher)\n",
    "    s += nz(timeframe.in_seconds(close > 1e12 ? higher : \"1\"))\n",
    "    s += nz(timeframe.in_seconds(close > 1e12 ? higher : na), 1)\n",
    "plot(s)\n",
);

fn held_budget_module(program: &pinewasm_csil::CsilProgram, held: &str) -> Vec<u8> {
    compile_standalone_wasm_program_with_config(
        program,
        &StandaloneWasmOptions {
            signal_plot: None,
            module_type: StandaloneWasmModuleType::Strategy,
        },
        &StandaloneWasmBuildConfig {
            signal_slice: true,
            held_text_inputs: [(1, held.to_string())].into_iter().collect(),
            ..StandaloneWasmBuildConfig::default()
        },
    )
    .expect("compiles")
}

fn held_budget_interpreter(
    program: &pinewasm_csil::CsilProgram,
    bars: &[Bar],
    calls: i64,
    held: &str,
) -> pinewasm_vm::RunOutcome {
    let mut options = RunOptions::default();
    options
        .inputs
        .insert(0, pinewasm_hir::InputValue::Int(calls));
    options
        .inputs
        .insert(1, pinewasm_hir::InputValue::String(held.to_string()));
    run(program, &market_data(bars, "60"), &options)
}

fn held_budget_request(bars: &[Bar], calls: i64) -> String {
    request(bars, "\"timeframe\":\"60\",\"include_results\":true,").replacen(
        "\"params\":{}",
        &format!("\"params\":{{\"calls\":{calls}}}"),
        1,
    )
}

#[test]
fn timeframe_in_seconds_of_a_known_string_is_charged_for_its_length() {
    // A held timeframe that reads as one minute and is 40,960 characters
    // long, the most a string holds. The interpreter stops on the first bar at
    // some count of calls; the module must run one call fewer and stop at
    // that count. The choices that do not pick the held text cost no more
    // than the dispatch.
    let held = format!("{}1", "0".repeat(pinewasm_hir::MAX_STRING_CHARS - 1));
    let program = compile_csil(HELD_BUDGET);
    let wasm = held_budget_module(&program, &held);
    let bars = walk(2, JAN_2024, HOUR);
    assert_same_budget_boundary(
        (1, 4_000),
        |calls| held_budget_interpreter(&program, &bars, calls, &held),
        |calls| evaluate(&wasm, held_budget_request(&bars, calls).as_bytes()),
    );
}

#[test]
fn timeframe_in_seconds_of_a_known_string_is_charged_for_each_byte() {
    // A fixed count of calls and a held timeframe that grows a byte at a
    // time: a charge one unit off for each call moves the boundary.
    let program = compile_csil(HELD_BUDGET);
    let bars = walk(2, JAN_2024, HOUR);
    let held = |length: i64| format!("{}1", "0".repeat(length as usize - 1));
    let calls = 2_000;
    assert_same_budget_boundary(
        (2, 40_960),
        |length| held_budget_interpreter(&program, &bars, calls, &held(length)),
        |length| {
            let wasm = held_budget_module(&program, &held(length));
            evaluate(&wasm, held_budget_request(&bars, calls).as_bytes())
        },
    );
}

#[test]
fn a_held_text_over_the_string_limit_is_refused() {
    let program = compile_csil(HELD_BUDGET);
    for (length, fits) in [(40_960, true), (40_961, false)] {
        let held = format!("{}1", "0".repeat(length - 1));
        let built = compile_standalone_wasm_program_with_config(
            &program,
            &StandaloneWasmOptions {
                signal_plot: None,
                module_type: StandaloneWasmModuleType::Strategy,
            },
            &StandaloneWasmBuildConfig {
                held_text_inputs: [(1, held)].into_iter().collect(),
                ..StandaloneWasmBuildConfig::default()
            },
        );
        match built {
            Ok(_) => assert!(fits, "{length}"),
            Err(error) => {
                assert!(!fits, "{length}: {error}");
                assert!(
                    error.to_string().contains("40960-character limit"),
                    "{error}"
                );
            }
        }
    }
}

#[test]
fn timeframe_in_seconds_of_an_unknown_string_still_needs_a_host() {
    // Text the module cannot know when it is built keeps the call a host
    // site: a free input nobody held, and a symbol field.
    for (operand, features) in [
        (
            "input.timeframe(\"60\", \"Free\")",
            "input.timeframe with no options list, timeframe.in_seconds",
        ),
        ("syminfo.ticker", "syminfo.ticker, timeframe.in_seconds"),
        (
            "close > open ? \"D\" : syminfo.ticker",
            "syminfo.ticker, timeframe.in_seconds",
        ),
    ] {
        let source = format!(
            "strategy(\"Unknown\")\nif timeframe.in_seconds({operand}) > 60\n    strategy.entry(\"L\", strategy.long)\n"
        );
        match build(&source) {
            Err(AotError::StrategyFeatureUnsupported { feature, .. }) => {
                assert_eq!(feature, features, "{operand}");
            }
            other => panic!("{operand}: {other:?}"),
        }
    }
    // A slot that is sometimes given such text.
    let slot = "strategy(\"Unknown\")\nvar string kept = \"D\"\nif close > open\n    kept := syminfo.ticker\nif timeframe.in_seconds(kept) > 60\n    strategy.entry(\"L\", strategy.long)\n";
    match build(slot) {
        Err(AotError::StrategyFeatureUnsupported { feature, .. }) => {
            assert_eq!(feature, "syminfo.ticker, timeframe.in_seconds");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_strategy_refusal_names_the_call_not_the_argument_the_compiler_supplied() {
    // `ticker.standard()` reads `syminfo.tickerid` for its omitted
    // argument; the script wrote only the call.
    let supplied = "strategy(\"Supplied\")\nif str.length(ticker.standard()) > 3\n    strategy.entry(\"L\", strategy.long)\n";
    match build(supplied) {
        Err(AotError::StrategyFeatureUnsupported { feature, .. }) => {
            assert_eq!(feature, "str.length, ticker.standard");
        }
        other => panic!("{other:?}"),
    }
    // Written out, the argument is the script's own and is named too.
    let written = "strategy(\"Written\")\nif str.length(ticker.standard(syminfo.tickerid)) > 3\n    strategy.entry(\"L\", strategy.long)\n";
    match build(written) {
        Err(AotError::StrategyFeatureUnsupported { feature, .. }) => {
            assert_eq!(feature, "str.length, syminfo.tickerid, ticker.standard");
        }
        other => panic!("{other:?}"),
    }
}

/// A strategy whose filter length follows the chart timeframe, whose
/// momentum counts UTC calendar days, and whose orders are confined to a
/// date window by `time_close`: the reads that keep such scripts out of
/// batch parameter runs.
const TIMEFRAME_SCALED: &str = concat!(
    "//@version=6\n",
    "strategy(\"Timeframe scaled\", initial_capital = 10000, default_qty_type = strategy.percent_of_equity, default_qty_value = 95, commission_type = strategy.commission.percent, commission_value = 0.1)\n",
    "length = input.int(20, \"Length\", minval = 2)\n",
    "days = input.int(10, \"Momentum days\", minval = 2, maxval = 60)\n",
    "startDate = input.time(timestamp(\"01 Feb 2024 00:00 +0000\"), \"Start\")\n",
    "endDate = input.time(timestamp(\"01 Aug 2024 00:00 +0000\"), \"End\")\n",
    "float barSeconds = timeframe.in_seconds()\n",
    "int scaled = barSeconds > 14400 ? math.max(2, math.round(length * 14400.0 / barSeconds)) : length\n",
    "float alpha = 2.0 / (scaled + 1)\n",
    "var float basis = na\n",
    "basis := na(basis) ? close : basis + alpha * (close - basis)\n",
    "var array<float> dailyCloses = array.new<float>()\n",
    "if bar_index > 0 and dayofmonth(time, \"UTC\") != dayofmonth(time[1], \"UTC\")\n",
    "    array.push(dailyCloses, close[1])\n",
    "    if array.size(dailyCloses) > days\n",
    "        array.shift(dailyCloses)\n",
    "bool rising = array.size(dailyCloses) == days and close > array.get(dailyCloses, 0)\n",
    "bool inWindow = time >= startDate and time_close < endDate\n",
    "if inWindow and rising and close > basis and strategy.position_size == 0\n",
    "    strategy.entry(\"L\", strategy.long)\n",
    "if strategy.position_size > 0 and (close < basis or time_close >= endDate)\n",
    "    strategy.close(\"L\", immediately = time_close >= endDate)\n",
    "plot(basis, \"Basis\")\n",
);

#[test]
fn a_timeframe_scaled_strategy_matches_the_interpreter_on_each_chart() {
    let wasm = build(TIMEFRAME_SCALED).expect("compiles for batch parameter runs");
    let mut traded = 0;
    for (timeframe, step, count) in [
        ("240", 4 * HOUR, 2000),
        ("60", HOUR, 6000),
        ("1D", DAY, 400),
    ] {
        let bars = walk(count, JAN_2024 - 30 * DAY, step);
        traded += assert_matches_interpreter(TIMEFRAME_SCALED, &wasm, &bars, timeframe);
    }
    assert!(traded > 10, "the fixture must trade: {traded}");
}

/// A strategy whose orders follow each grouping a module serves.
const GROUPED: &str = concat!(
    "strategy(\"Grouped\", initial_capital = 100000)\n",
    "d = timeframe.change(\"D\")\n",
    "plot(d ? 1 : 0, \"day\")\n",
    "plot(time(\"D\"), \"day open\")\n",
    "plot(request.security(syminfo.tickerid, \"D\", high), \"day high\")\n",
    "if d and close > open\n",
    "    strategy.entry(\"L\", strategy.long)\n",
    "if d and close < open\n",
    "    strategy.close(\"L\")\n",
);

/// [`GROUPED`] with intraday and multi-day buckets too.
const GROUPED_INTRADAY: &str = concat!(
    "strategy(\"Grouped intraday\", initial_capital = 100000)\n",
    "c = timeframe.change(\"240\")\n",
    "plot(c ? 1 : 0, \"four hours\")\n",
    "plot(time(\"120\"), \"two-hour open\")\n",
    "plot(timeframe.change(\"2D\") ? 1 : 0, \"two days\")\n",
    "plot(request.security(syminfo.tickerid, \"240\", close), \"four-hour close\")\n",
    "if c and close > open\n",
    "    strategy.entry(\"L\", strategy.long)\n",
    "if c and close < open\n",
    "    strategy.close(\"L\")\n",
);

#[test]
fn a_module_that_groups_bars_requires_the_exchange_fields() {
    let bars = walk(50, JAN_2024, HOUR);
    let wasm = build(GROUPED).expect("standalone");
    let capabilities = custom_section(&wasm, "pinewasm_capabilities").expect("capabilities");
    // `time("D")` compares its timeframe with the chart's too.
    assert_eq!(
        capabilities["required_fields"],
        serde_json::json!(["timeframe", "timezone", "session_hours"])
    );
    for (fields, missing) in [
        ("\"timezone\":\"UTC\",\"session_hours\":\"\",", "timeframe"),
        ("\"timeframe\":\"60\",\"session_hours\":\"\",", "timezone"),
        (
            "\"timeframe\":\"60\",\"timezone\":\"UTC\",",
            "session_hours",
        ),
    ] {
        let error = evaluate(&wasm, request_raw(&bars, fields).as_bytes()).expect_err(missing);
        assert_eq!(error, format!("missing required field: {missing}"));
    }
    for (fields, message) in [
        (
            "\"timeframe\":\"60\",\"timezone\":5,\"session_hours\":\"\",",
            "timezone must be a string",
        ),
        (
            "\"timeframe\":\"60\",\"timezone\":\"UTC\",\"session_hours\":\"9-5\",",
            "session_hours must be a session specification such as 24x7 or 0930-1600:23456",
        ),
    ] {
        let error = evaluate(&wasm, request_raw(&bars, fields).as_bytes()).expect_err(message);
        assert_eq!(error, message);
    }
}

#[test]
fn a_fixed_offset_exchange_groups_bars_as_the_interpreter_does() {
    let hourly = walk(400, JAN_2024 + 3 * HOUR, HOUR);
    let daily = walk(120, JAN_2024 + 14 * HOUR + 30 * 60_000, DAY);
    let grouped = build(GROUPED).expect("standalone");
    let intraday = build(GROUPED_INTRADAY).expect("standalone");
    let mut traded = 0;
    for timezone in ["UTC-5", "UTC+05:30", "GMT+14", "UTC"] {
        // Around the clock: every grouping is settled. (The intraday
        // requests sit below a daily chart's period, which the interpreter
        // refuses, so they run on hourly bars only.)
        for (bars, chart) in [(&hourly, "60"), (&daily, "1D")] {
            traded +=
                assert_matches_interpreter_on(GROUPED, &grouped, bars, chart, timezone, "24x7");
        }
        traded += assert_matches_interpreter_on(
            GROUPED_INTRADAY,
            &intraday,
            &hourly,
            "60",
            timezone,
            "24x7",
        );
        // A day session settles days.
        traded +=
            assert_matches_interpreter_on(GROUPED, &grouped, &daily, "1D", timezone, "0930-1600");
    }
    // No session declared on a UTC exchange: the midnight walk.
    traded += assert_matches_interpreter_on(GROUPED_INTRADAY, &intraday, &hourly, "60", "UTC", "");
    assert!(traded > 20, "the fixtures must trade: {traded}");
}

/// The error the interpreter stops `source` with, over `bars` on the
/// exchange `timezone` with session `session`.
fn interpreter_error(
    source: &str,
    bars: &[Bar],
    chart: &str,
    timezone: &str,
    session: &str,
) -> String {
    let mut data = market_data(bars, chart);
    data.syminfo.timezone = timezone.to_string();
    data.syminfo.session_hours = session.to_string();
    let outcome = run(&compile_csil(source), &data, &RunOptions::default());
    outcome
        .errors
        .first()
        .unwrap_or_else(|| panic!("{timezone:?} {session:?}: the interpreter ran"))
        .message
        .clone()
}

fn module_error(wasm: &[u8], bars: &[Bar], chart: &str, timezone: &str, session: &str) -> String {
    let fields = format!(
        "\"timeframe\":{},\"timezone\":{},\"session_hours\":{},",
        serde_json::Value::from(chart),
        serde_json::Value::from(timezone),
        serde_json::Value::from(session),
    );
    evaluate(wasm, request(bars, &fields).as_bytes()).expect_err("the module ran")
}

/// A module that reads the variable `ta.vwap` needs the exchange's days, and a
/// request has no `tradingDay` with which a host could settle an overnight
/// session.
#[test]
fn the_ta_vwap_variable_stops_where_the_day_is_not_settled() {
    let source = concat!(
        "strategy(\"VW\")\nplot(ta.vwap)\n",
        "if ta.crossover(close, ta.vwap)\n    strategy.entry(\"L\", strategy.long)\n",
        "if ta.crossunder(close, ta.vwap)\n    strategy.close(\"L\")\n",
    );
    let wasm = build(source).expect("standalone");
    let hourly = walk(60, JAN_2024 + 13 * HOUR, HOUR);
    assert!(assert_matches_interpreter(source, &wasm, &hourly, "60") > 0);

    let overnight = "1700-1600:23456";
    let interpreter = interpreter_error(source, &hourly, "60", "America/New_York", overnight);
    assert!(
        interpreter.starts_with("`time(\"1D\")`: PineWASM does not group these bars"),
        "{interpreter}"
    );
    assert_eq!(
        module_error(&wasm, &hourly, "60", "America/New_York", overnight),
        "Indicator failure: where this market's session starts each requested bucket is not settled in PineWASM yet"
    );
    // The interpreter knows more time zones than a module carries.
    assert!(
        module_error(&wasm, &hourly, "60", "America/Winnipeg", "24x7").starts_with(
            "Indicator failure: standalone WebAssembly groups bars only on a fixed-offset"
        )
    );

    // An input that is off does not help where a condition that changes from bar to
    // bar decides as well, because the average needs every bar. Alone it does.
    for (condition, stops) in [
        ("show and close > ta.vwap", false),
        ("show and close > open and close > ta.vwap", true),
    ] {
        let source = format!(
            "strategy(\"VW\")\nshow = input.bool(false)\nplot({condition} ? 1 : 0)\n\
             if close > open\n    strategy.entry(\"L\", strategy.long)\n\
             if close < open\n    strategy.close(\"L\")\n"
        );
        let wasm = build(&source).expect("standalone");
        let (zone, session) = ("America/New_York", overnight);
        if stops {
            assert!(interpreter_error(&source, &hourly, "60", zone, session).contains("buckets"));
            assert!(module_error(&wasm, &hourly, "60", zone, session).contains("is not settled"));
        } else {
            let trades =
                assert_matches_interpreter_on(&source, &wasm, &hourly, "60", zone, session);
            assert!(trades > 0);
        }
    }
}

#[test]
fn an_unsettled_session_is_refused_by_the_module_and_the_interpreter() {
    let hourly = walk(100, JAN_2024 + 13 * HOUR, HOUR);
    let wasm = build(GROUPED_INTRADAY).expect("standalone");
    for (timezone, session) in [
        ("UTC-4", "0900-1130,1230-1500"),
        ("UTC-5", ""),
        ("UTC", "1700-1600"),
    ] {
        let interpreter = interpreter_error(GROUPED_INTRADAY, &hourly, "60", timezone, session);
        assert!(
            interpreter.contains("does not group these bars"),
            "{interpreter}"
        );
        assert_eq!(
            module_error(&wasm, &hourly, "60", timezone, session),
            "Indicator failure: where this market's session starts each requested bucket is not settled in PineWASM yet",
            "{timezone:?} {session:?}"
        );
    }
    // A day of an overnight session is unsettled too, without a lane.
    let wasm = build(GROUPED).expect("standalone");
    let interpreter = interpreter_error(GROUPED, &hourly, "60", "UTC", "1700-1600");
    assert!(
        interpreter.contains("does not group these bars"),
        "{interpreter}"
    );
    assert!(module_error(&wasm, &hourly, "60", "UTC", "1700-1600").contains("not settled"));
}

/// Every intraday site a module serves, on a five-minute chart.
const DAY_SESSION: &str = concat!(
    "strategy(\"Day session\", initial_capital = 100000)\n",
    "c = timeframe.change(\"60\")\n",
    "plot(c ? 1 : 0, \"hour\")\n",
    "plot(timeframe.change(\"45\") ? 1 : 0, \"45 minutes\")\n",
    "plot(time(\"60\"), \"hour open\")\n",
    "plot(time(\"240\"), \"four-hour open\")\n",
    "plot(time(\"720\"), \"session open\")\n",
    "h = request.security(syminfo.tickerid, \"60\", close)\n",
    "plot(h, \"hour close\")\n",
    "plot(request.security(syminfo.tickerid, \"60\", high, gaps = barmerge.gaps_on), \"gaps\")\n",
    "plot(request.security(syminfo.tickerid, \"90\", low, lookahead = barmerge.lookahead_on), \"lookahead\")\n",
    "plot(request.security(syminfo.tickerid, \"60\", ta.sma(close, 2)), \"average\")\n",
    "if c and close > open\n",
    "    strategy.entry(\"L\", strategy.long)\n",
    "if c and close < h\n",
    "    strategy.close(\"L\")\n",
);
const STOCK: &str = "0930-1600:23456";
/// Thursday 4 January 2024, 09:30 on a clock five hours behind UTC.
const THURSDAY_OPEN: i64 = 1_704_378_600_000;
const MINUTE: i64 = 60_000;

/// Five-minute bars of Thursday, Friday and Monday, with the bars dropped for
/// which `missing` holds, given the day's number and the minute of the session.
fn stock_days(missing: impl Fn(i64, i64) -> bool) -> Vec<Bar> {
    let opens: Vec<i64> = [0, 1, 4]
        .into_iter()
        .flat_map(|day| (0..390).step_by(5).map(move |minute| (day, minute)))
        .filter(|&(day, minute)| !missing(day, minute))
        .map(|(day, minute)| THURSDAY_OPEN + day * 24 * HOUR + minute * MINUTE)
        .collect();
    let mut bars = walk(opens.len(), 0, 1);
    for (bar, open) in bars.iter_mut().zip(opens) {
        bar.time = open;
    }
    bars
}

#[test]
fn a_day_session_groups_intraday_bars_as_the_interpreter_does() {
    // Each module type links a runtime file of its own.
    let strategy = build_as(DAY_SESSION, StandaloneWasmModuleType::Strategy).expect("strategy");
    let indicator = build_as(DAY_SESSION, StandaloneWasmModuleType::Indicator).expect("indicator");
    for bars in [
        stock_days(|_, _| false),
        // The open, the first bar of a later bucket and a whole bucket are
        // missing, and Monday starts at 11:00.
        stock_days(|day, minute| match day {
            0 => minute < 10 || minute == 60 || (120..180).contains(&minute),
            1 => minute % 35 == 0,
            _ => minute < 90,
        }),
    ] {
        let matched = |wasm: &[u8]| {
            assert_matches_interpreter_on(DAY_SESSION, wasm, &bars, "5", "UTC-5", STOCK)
        };
        let signals = matched(&strategy);
        matched(&indicator);
        assert!(signals > 2, "only {signals} signals");
    }
    // A timeframe chosen in an input is grouped by the same rule.
    let chosen = concat!(
        "strategy(\"Chosen\")\n",
        "tf = input.string(\"60\", \"Higher timeframe\", options = [\"60\", \"45\", \"720\"])\n",
        "plot(request.security(syminfo.tickerid, tf, close), \"close\")\n",
        "plot(request.security(syminfo.tickerid, tf, ta.sma(high, 2)), \"average\")\n",
    );
    let wasm = build_as(chosen, StandaloneWasmModuleType::Indicator).expect("indicator");
    let bars = stock_days(|day, minute| day == 1 && minute < 10);
    for (index, text) in ["60", "45", "720"].into_iter().enumerate() {
        let choice = Choice {
            param: "higher_timeframe",
            index,
            input: 0,
            text,
        };
        assert_matches_interpreter_choosing(chosen, &wasm, &bars, "5", "UTC-5", STOCK, &[choice]);
    }
    // The buckets themselves, not only their agreement: the bars of 09:30 to
    // 10:25 read 09:30, and the last half hour reads 15:30.
    let bars = stock_days(|_, _| false);
    let mut data = market_data(&bars, "5");
    data.syminfo.timezone = "UTC-5".to_string();
    data.syminfo.session_hours = STOCK.to_string();
    let outcome = run(&compile_csil(DAY_SESSION), &data, &RunOptions::default());
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    let opens = &outcome.plots[2].values;
    for (bar, minutes) in [(0, 0), (11, 0), (12, 60), (71, 300), (72, 360), (77, 360)] {
        let expected = (THURSDAY_OPEN + minutes * MINUTE) as f64;
        assert_eq!(opens[bar], Value::Float(expected), "bar {bar}");
    }
}

const OUTSIDE: &str =
    "Indicator failure: a bar opens outside this market's session, so no requested bucket holds it";

#[test]
fn a_plain_indicator_groups_a_day_session_by_the_same_rule() {
    // Without a strategy in the script the module links the runtime file that
    // has no broker, and reports the changes of the plotted signal.
    let source = concat!(
        "indicator(\"Plain\")\n",
        "h = request.security(syminfo.tickerid, \"60\", close)\n",
        "plot(timeframe.change(\"45\") ? 0 : close > h ? 1 : -1)\n",
    );
    let wasm = compile_standalone_wasm_program_with_config(
        &compile_csil(source),
        &StandaloneWasmOptions {
            signal_plot: Some(0),
            module_type: StandaloneWasmModuleType::Strategy,
        },
        &StandaloneWasmBuildConfig {
            signal_semantics: StandaloneWasmSignalSemantics::PostureEvents,
            ..StandaloneWasmBuildConfig::default()
        },
    )
    .expect("standalone");
    let fields =
        format!("\"timeframe\":\"5\",\"timezone\":\"UTC-5\",\"session_hours\":\"{STOCK}\",");
    for bars in [
        stock_days(|_, _| false),
        stock_days(|day, minute| minute == 60 || day == 1 && minute < 10),
    ] {
        let mut data = market_data(&bars, "5");
        data.syminfo.timezone = "UTC-5".to_string();
        data.syminfo.session_hours = STOCK.to_string();
        let outcome = run(&compile_csil(source), &data, &RunOptions::default());
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        let mut expected = Vec::new();
        let mut before = 0;
        for (bar, value) in bars.iter().zip(&outcome.plots[0].values) {
            let signal = cell(value).expect("a signal") as i64;
            if signal != before {
                expected.push((bar.time, signal));
            }
            before = signal;
        }
        assert!(expected.len() > 30, "only {} changes", expected.len());
        let out = evaluate(&wasm, request(&bars, &fields).as_bytes()).expect("evaluate");
        let out: serde_json::Value = serde_json::from_slice(&out).expect("output JSON");
        let signals = out["signals"].as_array().expect("signals").iter();
        let integer = |value: &serde_json::Value| value.as_i64().expect("an integer");
        let actual: Vec<_> = signals
            .map(|s| (integer(&s["time"]), integer(&s["direction"])))
            .collect();
        assert_eq!(actual, expected);
    }
    let mut bars = stock_days(|_, _| false);
    bars[0].time -= 5 * MINUTE;
    assert_eq!(module_error(&wasm, &bars, "5", "UTC-5", STOCK), OUTSIDE);
}

#[test]
fn a_bar_outside_a_day_session_is_refused_by_the_module_and_the_interpreter() {
    let modules = [
        StandaloneWasmModuleType::Strategy,
        StandaloneWasmModuleType::Indicator,
    ]
    .map(|module_type| build_as(DAY_SESSION, module_type).expect("standalone"));
    let bars = stock_days(|_, _| false);
    for (at, time) in [
        // Before the open, at the close, and on the Saturday in between.
        (0, THURSDAY_OPEN - 5 * MINUTE),
        (78, THURSDAY_OPEN + 390 * MINUTE),
        (156, THURSDAY_OPEN + 48 * HOUR),
    ] {
        let mut bars = bars.clone();
        bars.insert(at, Bar { time, ..bars[at] });
        let interpreter = interpreter_error(DAY_SESSION, &bars, "5", "UTC-5", STOCK);
        let named = format!("bar {at} (opening at {time}) is outside session");
        assert!(interpreter.contains(&named), "{interpreter}");
        for wasm in &modules {
            assert_eq!(module_error(wasm, &bars, "5", "UTC-5", STOCK), OUTSIDE);
        }
    }
    // Hourly bars round the clock do not belong to a day session either.
    let wasm = build(GROUPED_INTRADAY).expect("standalone");
    let hourly = walk(100, JAN_2024 + 13 * HOUR, HOUR);
    let interpreter = interpreter_error(GROUPED_INTRADAY, &hourly, "60", "UTC-4", "0930-1600");
    assert!(interpreter.contains("is outside session"), "{interpreter}");
    assert_eq!(
        module_error(&wasm, &hourly, "60", "UTC-4", "0930-1600"),
        OUTSIDE
    );
}

/// [`market_data`] on an exchange's clock and session.
fn market_data_in(bars: &[Bar], timeframe: &str, timezone: &str, session: &str) -> MarketData {
    let mut data = market_data(bars, timeframe);
    data.syminfo.timezone = timezone.to_string();
    data.syminfo.session_hours = session.to_string();
    data
}

const CLOCK_CHANGE: &str = "Indicator failure: the exchange's clock changes during these bars, and where a requested bucket starts across a repeated or skipped hour is not settled in PineWASM yet";

/// 2024-03-05T00:00:00Z, five days before New York's clocks go forward.
const MAR_5_2024: i64 = 1_709_596_800_000;

#[test]
fn an_exchange_whose_clocks_change_groups_bars_as_the_interpreter_does() {
    // Hourly bars around the clock from 5 to 15 March 2024: New York's
    // clocks go forward on the 10th.
    let hourly = walk(240, MAR_5_2024, HOUR);
    // Each module type links a runtime file of its own.
    let modules = [
        StandaloneWasmModuleType::Strategy,
        StandaloneWasmModuleType::Indicator,
    ];
    let grouped = modules.map(|module_type| build_as(GROUPED, module_type).expect("standalone"));
    for (timezone, session) in [
        ("America/New_York", "24x7"),
        ("america/new_york", "24x7"),
        // Spaces around the name do not count.
        (" America/New_York ", "24x7"),
        ("America/New_York", "0930-1600"),
        ("US/Mountain", "24x7"),
        // Other names of zones the module carries.
        ("America/Denver", "24x7"),
        ("Asia/Ashgabat", "24x7"),
        ("asia/calcutta", "24x7"),
        ("Europe/London", "0800-1630"),
        // A zone that has only ever kept one offset is that fixed offset, so
        // UTC under its zone name needs no session either.
        ("Asia/Kolkata", "24x7"),
        ("Etc/UTC", ""),
        ("Zulu", ""),
    ] {
        for wasm in &grouped {
            assert_matches_interpreter_on(GROUPED, wasm, &hourly, "60", timezone, session);
        }
    }
    // Intraday buckets around the clock: grouped while the clock holds, and
    // refused, as the interpreter refuses them, once it changes.
    let wasm = build(GROUPED_INTRADAY).expect("standalone");
    let january = walk(120, JAN_2024 + 13 * HOUR, HOUR);
    assert_matches_interpreter_on(
        GROUPED_INTRADAY,
        &wasm,
        &january,
        "60",
        "America/New_York",
        "24x7",
    );
    let interpreter =
        interpreter_error(GROUPED_INTRADAY, &hourly, "60", "America/New_York", "24x7");
    assert!(interpreter.contains("changes during them"), "{interpreter}");
    assert_eq!(
        module_error(&wasm, &hourly, "60", "America/New_York", "24x7"),
        CLOCK_CHANGE
    );
    // A day session that holds the skipped hour: refused on both routes,
    // from 01:00 on Sunday 10 March.
    let sunday = walk(12, 1_710_050_400_000, HOUR);
    let interpreter = interpreter_error(
        GROUPED_INTRADAY,
        &sunday,
        "60",
        "America/New_York",
        "0100-2300",
    );
    assert!(
        interpreter.contains("changes inside session"),
        "{interpreter}"
    );
    assert_eq!(
        module_error(&wasm, &sunday, "60", "America/New_York", "0100-2300"),
        CLOCK_CHANGE
    );
    // On 3 November the clock went back over the hour from 01:00, which came
    // first at 05:00 UTC: a session of that hour opened twice. Refused on both
    // routes, and one opening alone is not.
    let hour = |open: i64| walk(4, open, 15 * MINUTE);
    let (first, second) = (hour(1_730_610_000_000), hour(1_730_613_600_000));
    let twice = [first.clone(), second.clone()].concat();
    let interpreter = interpreter_error(DAY_SESSION, &twice, "15", "America/New_York", "0100-0200");
    assert!(
        interpreter.contains("changes inside session"),
        "{interpreter}"
    );
    for module_type in modules {
        let wasm = build_as(DAY_SESSION, module_type).expect("standalone");
        for once in [&first, &second] {
            assert_matches_interpreter_on(
                DAY_SESSION,
                &wasm,
                once,
                "15",
                "America/New_York",
                "0100-0200",
            );
        }
        assert_eq!(
            module_error(&wasm, &twice, "15", "America/New_York", "0100-0200"),
            CLOCK_CHANGE
        );
    }
    // A zone of the database the module does not carry is refused.
    assert!(run(
        &compile_csil(GROUPED),
        &market_data_in(&hourly, "60", "Pacific/Pitcairn", "24x7"),
        &RunOptions::default()
    )
    .errors
    .is_empty());
    assert_eq!(
        module_error(&grouped[0], &hourly, "60", "Pacific/Pitcairn", "24x7"),
        "Indicator failure: standalone WebAssembly groups bars only on a fixed-offset exchange clock or a time zone the module carries, and this request's timezone is neither"
    );
}

#[test]
fn a_day_session_across_a_clock_change_groups_as_the_interpreter_does() {
    // Five-minute bars of the regular session on Friday 8 March (EST) and
    // Monday 11 March 2024 (EDT): the session opens at 09:30 on the exchange's
    // clock on both days, an hour apart in UTC.
    let opens: Vec<i64> = [1_709_908_200_000_i64, 1_710_163_800_000]
        .into_iter()
        .flat_map(|open| {
            (0..390)
                .step_by(5)
                .map(move |minute| open + minute * MINUTE)
        })
        .collect();
    let mut bars = walk(opens.len(), 0, 1);
    for (bar, open) in bars.iter_mut().zip(opens) {
        bar.time = open;
    }
    let wasm = build_as(DAY_SESSION, StandaloneWasmModuleType::Strategy).expect("strategy");
    let signals =
        assert_matches_interpreter_on(DAY_SESSION, &wasm, &bars, "5", "America/New_York", STOCK);
    assert!(signals > 0, "no signal");
    // The same bars on the fixed offset of the first day put Monday's open
    // at 08:30, outside the session: refused on both routes.
    let interpreter = interpreter_error(DAY_SESSION, &bars, "5", "UTC-5", STOCK);
    assert!(interpreter.contains("outside session"), "{interpreter}");
}

#[test]
fn a_grouping_that_never_runs_cannot_fail_the_evaluation() {
    // As in the interpreter, a site is settled only when it executes.
    let source = concat!(
        "strategy(\"Never\", initial_capital = 100000)\n",
        "x = bar_index < 0 ? time(\"240\") : 0\n",
        "plot(x, \"never\")\n",
    );
    let hourly = walk(60, JAN_2024 + 13 * HOUR, HOUR);
    let wasm = build(source).expect("standalone");
    for (timezone, session) in [("UTC-4", "0930-1600"), ("America/New_York", "24x7")] {
        assert_matches_interpreter_on(source, &wasm, &hourly, "60", timezone, session);
    }
}

#[test]
fn a_request_no_longer_than_the_charts_runs_on_any_session_and_zone() {
    // Each bar is its own bucket, so neither the module nor the interpreter
    // needs the session or the clock; both run, bar for bar alike.
    let source = concat!(
        "strategy(\"Own period\", initial_capital = 100000)\n",
        "c = timeframe.change(\"60\")\n",
        "plot(c ? 1 : 0, \"own change\")\n",
        "plot(time(\"60\"), \"own open\")\n",
        "plot(na(time(\"30\")) ? 1 : 0, \"lower\")\n",
        "plot(request.security(syminfo.tickerid, timeframe.period, close), \"period close\")\n",
        "plot(request.security(syminfo.tickerid, \"60\", high), \"hour high\")\n",
        "if c and close > open\n",
        "    strategy.entry(\"L\", strategy.long)\n",
        "if c and close < open\n",
        "    strategy.close(\"L\")\n",
    );
    let wasm = build(source).expect("standalone");
    let hourly = walk(120, JAN_2024 + 14 * HOUR, HOUR);
    let mut traded = 0;
    for (timezone, session) in [
        ("UTC-5", "0930-1600"),
        ("America/New_York", "0930-1600"),
        ("America/New_York", "24x7"),
        // Half an hour off the hour grid, with clock changes: grouped at the
        // first bar's offset, as in the interpreter.
        ("Australia/Adelaide", "24x7"),
        ("UTC", "1700-1600"),
    ] {
        traded += assert_matches_interpreter_on(source, &wasm, &hourly, "60", timezone, session);
    }
    assert!(traded > 10, "the fixture must trade: {traded}");
    // Two bars an hour on an hourly chart share an hour's bucket, on the
    // exchange's grid at the first bar's offset, half an hour off UTC's.
    let half_hourly = walk(120, JAN_2024 + 14 * HOUR, HOUR / 2);
    assert_matches_interpreter_on(
        source,
        &wasm,
        &half_hourly,
        "60",
        "Australia/Adelaide",
        "24x7",
    );
}

#[test]
fn intraday_closes_stop_at_the_exchange_session_end_in_both_module_types() {
    for module_type in [
        StandaloneWasmModuleType::Strategy,
        StandaloneWasmModuleType::Indicator,
    ] {
        let wasm = build_as(CHART_TIMEFRAME, module_type).expect("chart closes");
        // Seven hourly bars starting at 09:30, on either side of the
        // spring clock change. Only the last bar is half an hour long.
        for start in [1_709_908_200_000, 1_710_163_800_000] {
            let bars = walk(7, start, HOUR);
            assert_matches_interpreter_on(
                CHART_TIMEFRAME,
                &wasm,
                &bars,
                "60",
                "America/New_York",
                "0930-1600:23456",
            );
        }
    }
}

#[test]
fn chart_close_and_timenow_follow_the_exchange_week_or_month_in_both_module_types() {
    const SOURCE: &str = concat!(
        "strategy(\"Calendar closes\")\n",
        "plot(time_close)\n",
        "plot(timenow)\n",
    );
    // February 2024 has a leap day. June's final session is on Friday
    // the 28th, and a fixed 30D bar keeps its width across the March DST change.
    let stock = "0930-1600:23456";
    for kind in [
        StandaloneWasmModuleType::Indicator,
        StandaloneWasmModuleType::Strategy,
    ] {
        let wasm = build_as(SOURCE, kind).expect("chart closes");
        for (tf, zone, hours, open, close) in [
            ("M", "UTC", "24x7", 1_706_745_600_000, 1_709_251_200_000_i64),
            (
                "M",
                "America/New_York",
                stock,
                1_717_421_400_000,
                1_719_604_800_000,
            ),
            (
                "W",
                "America/New_York",
                stock,
                1_717_421_400_000,
                1_717_790_400_000,
            ),
            (
                "30D",
                "America/New_York",
                "24x7",
                1_709_044_200_000,
                1_711_636_200_000,
            ),
        ] {
            let bars = walk(1, open, DAY);
            let input = request(
                &bars,
                &format!(
                    "\"timeframe\":\"{tf}\",\"timezone\":\"{zone}\",\"session_hours\":\"{hours}\",\"include_results\":true,"
                ),
            );
            let out = evaluate(&wasm, input.as_bytes()).expect("calendar bar");
            let result: serde_json::Value = serde_json::from_slice(&out).unwrap();
            for plot in 0..2 {
                assert_eq!(
                    result["plots"][plot][0].as_f64(),
                    Some(close as f64),
                    "{tf}, {zone}"
                );
            }
            assert_matches_interpreter_on(SOURCE, &wasm, &bars, tf, zone, hours);
        }
        let invalid = request(
            &walk(1, JAN_2024, DAY),
            "\"timeframe\":\"M\",\"timezone\":\"Missing/Zone\",",
        );
        let error = evaluate(&wasm, invalid.as_bytes()).unwrap_err();
        assert!(error.contains("time_close needs a fixed offset"), "{error}");
    }
}

/// A daily bar ends with the session of its trading day, in both module types and
/// for each spelling of the timeframe and form of the request. Another
/// implementation of the IANA rules gave the instants.
#[test]
fn a_daily_bar_closes_with_its_session_in_both_module_types() {
    const SOURCE: &str = "strategy(\"Daily closes\")\nplot(time_close)\nplot(timenow)\n";
    const SPLIT: &str = "0900-1130,1230-1500:23456";
    const EVENING: &str = "2100-2300,0900-1500:23456";
    const NEEDS_ZONE: &str = "time_close needs a fixed offset";
    let (new_york, tokyo) = ("America/New_York", "Asia/Tokyo");
    let friday: i64 = 1_709_908_200_000; // 2024-03-08, 09:30 in New York
    for kind in [
        StandaloneWasmModuleType::Indicator,
        StandaloneWasmModuleType::Strategy,
    ] {
        let wasm = build_as(SOURCE, kind).expect("chart closes");
        for (tf, zone, hours, open, close) in [
            ("1D", new_york, STOCK, friday, 1_709_931_600_000),
            ("D", new_york, STOCK, friday, 1_709_931_600_000),
            ("1440", new_york, STOCK, friday, 1_709_931_600_000),
            // At local midnight and at 00:00 UTC.
            ("1D", new_york, STOCK, 1_709_874_000_000, 1_709_931_600_000),
            ("1D", new_york, STOCK, 1_709_856_000_000, 1_709_931_600_000),
            ("1D", "UTC-5", STOCK, friday, 1_709_931_600_000),
            ("1D", tokyo, SPLIT, 1_709_510_400_000, 1_709_532_000_000),
            (
                "1D",
                "America/Chicago",
                "1700-1600:23456",
                1_709_506_800_000,
                1_709_589_600_000,
            ),
            // Friday evening opens Monday's trading day.
            (
                "1D",
                "Asia/Shanghai",
                EVENING,
                1_704_459_600_000,
                1_704_697_200_000,
            ),
            ("1D", new_york, "24x7", friday, friday + DAY),
            ("1D", new_york, "", friday, friday + DAY),
            ("2D", new_york, STOCK, friday, friday + 2 * DAY),
            // A bar of ticks has the nominal length of a day, but is not one.
            ("1T", new_york, STOCK, friday, friday + DAY),
        ] {
            let label = format!("{tf}, {zone}, {hours}, {open}");
            let bars = walk(1, open, DAY);
            let fields = format!(
                "\"timeframe\":\"{tf}\",\"timezone\":\"{zone}\",\"session_hours\":\"{hours}\",\"include_results\":true"
            );
            let metadata = format!("{{\"version\":1,\"params\":{{}},{fields}}}");
            for input in [
                request(&bars, &format!("{fields},")).into_bytes(),
                binary_packet(&bars, metadata.as_bytes()),
            ] {
                let out = evaluate(&wasm, &input).expect("a daily bar");
                let result: serde_json::Value = serde_json::from_slice(&out).unwrap();
                for plot in 0..2 {
                    let read = result["plots"][plot][0].as_f64();
                    assert_eq!(read, Some(close as f64), "{label}");
                }
            }
            assert_matches_interpreter_on(SOURCE, &wasm, &bars, tf, zone, hours);
        }
        // Bars of their own for days that the session leaves out, from 17:00 and from
        // midnight in New York on 6 June 2024 on.
        for open in [1_717_707_600_000, 1_717_646_400_000] {
            let (bars, hours) = (walk(6, open, DAY), "1700-1700:23456");
            assert_matches_interpreter_on(SOURCE, &wasm, &bars, "1D", new_york, hours);
        }
        // Only a bar that follows a session needs the clock of the exchange.
        let bars = walk(1, friday, DAY);
        for hours in [STOCK, SPLIT, EVENING, "1700-1600:23456"] {
            let error = module_error(&wasm, &bars, "1D", "Missing/Zone", hours);
            assert!(error.contains(NEEDS_ZONE), "{hours}: {error}");
        }
        for (tf, hours) in [
            ("1D", "24x7"),
            ("1D", "0000-0000:23456"),
            ("1D", ""),
            // The list does not tell on which date the day ends.
            ("1D", "0900-1500,2100-0230"),
            ("2D", STOCK),
            ("1T", STOCK),
            ("60", SPLIT),
        ] {
            let fields = format!(
                "\"timeframe\":\"{tf}\",\"timezone\":\"Missing/Zone\",\"session_hours\":\"{hours}\","
            );
            let out = evaluate(&wasm, request(&bars, &fields).as_bytes());
            assert!(out.is_ok(), "{tf}, {hours}: {out:?}");
        }
    }
}

/// The close of a daily bar does not date it: a Sunday that trades from 10:00 stays
/// in the week of the Monday after it, as in the interpreter.
#[test]
fn a_daily_close_does_not_regroup_the_weeks() {
    const SOURCE: &str = concat!(
        "strategy(\"Weeks\")\n",
        "plot(request.security(syminfo.tickerid, \"W\", open, lookahead = barmerge.lookahead_on))\n",
        "plot(request.security(syminfo.tickerid, \"M\", close))\n",
        "plot(time_close)\n",
    );
    let wasm = build(SOURCE).expect("weeks");
    // 10:00 in Riyadh, from Sunday 7 January 2024, five days a week.
    let sunday = 1_704_610_800_000;
    let mut bars = walk(15, sunday, DAY);
    for (bar, day) in bars.iter_mut().zip((0..21).filter(|day| day % 7 < 5)) {
        bar.time = sunday + day * DAY;
    }
    let (zone, hours) = ("Asia/Riyadh", "1000-1500:12345");
    assert_matches_interpreter_on(SOURCE, &wasm, &bars, "1D", zone, hours);
    let fields = format!(
        "\"timeframe\":\"1D\",\"timezone\":\"{zone}\",\"session_hours\":\"{hours}\",\"include_results\":true,"
    );
    let out = evaluate(&wasm, request(&bars, &fields).as_bytes()).expect("weeks");
    let result: serde_json::Value = serde_json::from_slice(&out).unwrap();
    for (bar, own) in bars.iter().enumerate() {
        let sunday = bars[bar / 5 * 5].open;
        assert_eq!(result["plots"][0][bar].as_f64(), Some(sunday), "bar {bar}");
        let close = Some((own.time + 5 * HOUR) as f64);
        assert_eq!(result["plots"][2][bar].as_f64(), close, "bar {bar}");
    }
}

/// Monthly bars stamped at 00:00 UTC, which is 09:00 in Tokyo and 01:00 in
/// London's summer. The module groups them by the month that they are of.
#[test]
fn a_quarter_holds_its_own_months_east_of_greenwich() {
    const SOURCE: &str = concat!(
        "strategy(\"Quarters\")\n",
        "plot(request.security(syminfo.tickerid, \"1M\", close))\n",
        "plot(request.security(syminfo.tickerid, \"3M\", close))\n",
    );
    let wasm = build(SOURCE).expect("quarters");
    let mut bars = walk(12, JAN_2024, DAY);
    for (bar, month) in bars.iter_mut().zip(1..) {
        bar.time = pinewasm_tz::days_from_civil(2024, month, 1) * DAY;
    }
    for zone in ["Asia/Tokyo", "Europe/London", "UTC", "America/New_York"] {
        for session in ["24x7", "0900-1700:23456"] {
            let fields = format!(
                "\"timeframe\":\"M\",\"timezone\":\"{zone}\",\"session_hours\":\"{session}\",\"include_results\":true,"
            );
            let out = evaluate(&wasm, request(&bars, &fields).as_bytes()).expect("quarters");
            let result: serde_json::Value = serde_json::from_slice(&out).unwrap();
            for (bar, own) in bars.iter().enumerate() {
                let quarter = ((bar + 1) / 3 * 3).checked_sub(1);
                let label = format!("{zone}, {session}, month {bar}");
                assert_eq!(result["plots"][0][bar].as_f64(), Some(own.close), "{label}");
                assert_eq!(
                    result["plots"][1][bar].as_f64(),
                    quarter.map(|end| bars[end].close),
                    "{label}"
                );
            }
            assert_matches_interpreter_on(SOURCE, &wasm, &bars, "M", zone, session);
        }
    }
}

#[test]
fn malformed_timeframe_options_never_become_daily_values() {
    for read in [
        "timeframe.in_seconds(tf)",
        "request.security(syminfo.tickerid, tf, close)",
    ] {
        let source = format!(
            "strategy(\"Clock\")\ntf=input.timeframe(\"240\", \"Clock\", options=[\"240\", \"4H\"])\nplot({read})\n"
        );
        let wasm = build(&source).expect("valid default");
        let input = request(
            &walk(16, JAN_2024, HOUR),
            "\"timeframe\":\"60\",\"include_results\":true,",
        );
        let selected = input.replacen("\"params\":{}", "\"params\":{\"clock\":1}", 1);
        let first = evaluate(&wasm, input.as_bytes()).expect("240 is four hours");
        let result = evaluate(&wasm, selected.as_bytes());
        assert!(
            result.is_err_and(|error| error.contains("timeframe is not available")),
            "{read} used an invalid choice"
        );
        assert_eq!(evaluate(&wasm, input.as_bytes()).unwrap(), first);
    }
}
