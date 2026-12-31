//! `timeframe.period` and `timeframe.main_period` compared with strings the
//! module knows when it is built.
//!
//! The interpreter's period is the request's `timeframe` text, trimmed and
//! otherwise unchanged, and `==` / `!=` compare raw bytes: `"D"` is not
//! `"1D"`, and a comparison with `na` is false either way. A standalone
//! module answers such a comparison by matching the request's timeframe to
//! the strings it can be compared with. Every test here runs the
//! `pinewasm_vm` interpreter over the same bars, timeframe and inputs and
//! compares bar for bar: the plot lanes, the trades and the net profit, and
//! where the per-bar budget runs out. Every other use of the period keeps
//! the build refused, with the message it had before.

use pinewasm_aot::{
    compile_standalone_wasm_program_with_config, AotError, StandaloneWasmBuildConfig,
    StandaloneWasmModuleType, StandaloneWasmOptions,
};
use pinewasm_compiler::{compile, CompileOptions};
use pinewasm_mir::Value;
use pinewasm_vm::{run, MarketData, RunOptions, RunOutcome, RuntimeErrorKind};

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

/// The build the JavaScript binding makes, with `held` text inputs.
fn build_with(
    source: &str,
    module_type: StandaloneWasmModuleType,
    held: &[(u32, &str)],
) -> Result<Vec<u8>, AotError> {
    compile_standalone_wasm_program_with_config(
        &compile_csil(source),
        &StandaloneWasmOptions {
            signal_plot: None,
            module_type,
        },
        &StandaloneWasmBuildConfig {
            signal_slice: true,
            held_text_inputs: held
                .iter()
                .map(|&(id, text)| (id, text.to_string()))
                .collect(),
            ..StandaloneWasmBuildConfig::default()
        },
    )
}

fn build(source: &str) -> Result<Vec<u8>, AotError> {
    build_with(source, StandaloneWasmModuleType::Strategy, &[])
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

/// One instance of a module, kept across evaluations as a host keeps it.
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

fn evaluate(wasm: &[u8], input: &[u8]) -> Result<Vec<u8>, String> {
    Instance::new(wasm).evaluate(input)
}

struct Bar {
    time: i64,
    open: f64,
    high: f64,
    low: f64,
    close: f64,
}

/// `count` hourly bars from 2024-01-01 with a walk that trends both ways.
fn walk(count: usize) -> Vec<Bar> {
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut price = 1000.0_f64;
    (0..count)
        .map(|i| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let drift = [0.004, -0.003, 0.002][(i / 40) % 3];
            let noise = ((state % 1001) as f64 - 500.0) / 50_000.0;
            let open = price;
            price *= 1.0 + drift + noise;
            Bar {
                time: 1_704_067_200_000 + i as i64 * 3_600_000,
                open,
                high: open.max(price) * 1.002,
                low: open.min(price) * 0.998,
                close: price,
            }
        })
        .collect()
}

/// What the interpreter does over `bars` on chart `timeframe`, with the
/// text inputs in `inputs` set.
fn interpreter(
    program: &pinewasm_csil::CsilProgram,
    bars: &[Bar],
    timeframe: &str,
    inputs: &[(u32, &str)],
) -> RunOutcome {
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
    data.syminfo.timezone = "UTC".to_string();
    let mut options = RunOptions::default();
    for &(id, text) in inputs {
        options
            .inputs
            .insert(id, pinewasm_hir::InputValue::String(text.to_string()));
    }
    run(program, &data, &options)
}

/// The request's metadata fields: the timeframe, the exchange, and the
/// option indexes in `params`.
fn metadata(timeframe: Option<&str>, params: &[(&str, usize)]) -> serde_json::Value {
    let mut metadata = serde_json::json!({
        "version": 1,
        "params": params
            .iter()
            .map(|&(name, index)| (name.to_string(), serde_json::Value::from(index)))
            .collect::<serde_json::Map<_, _>>(),
        "timezone": "UTC",
        "session_hours": "",
        "include_results": true,
        "mincontract": 0.001,
    });
    if let Some(timeframe) = timeframe {
        metadata["timeframe"] = timeframe.into();
    }
    metadata
}

/// A JSON request over `bars` with `metadata`.
fn json_request(bars: &[Bar], metadata: &serde_json::Value) -> Vec<u8> {
    let mut request = metadata.clone();
    request["bars"] = bars
        .iter()
        .map(|bar| {
            serde_json::json!({
                "time": bar.time,
                "open": bar.open,
                "high": bar.high,
                "low": bar.low,
                "close": bar.close,
                "volume": 100.0,
            })
        })
        .collect();
    request.to_string().into_bytes()
}

/// A `PWSWBIN1` packet, or with `resident` a `PWSWBIN2` upload of dataset
/// `id` (`Some(false)`) or a `PWSWREF1` reference to it (`Some(true)`).
fn binary_request(bars: &[Bar], metadata: &serde_json::Value, resident: Option<bool>) -> Vec<u8> {
    let metadata = metadata.to_string().into_bytes();
    let head = if resident.is_some() { 24 } else { 16 };
    let start = (head + metadata.len() + 7) & !7;
    let mut packet = vec![0u8; start];
    packet[..8].copy_from_slice(match resident {
        None => b"PWSWBIN1",
        Some(false) => b"PWSWBIN2",
        Some(true) => b"PWSWREF1",
    });
    packet[8..12].copy_from_slice(&(bars.len() as u32).to_le_bytes());
    packet[12..16].copy_from_slice(&(metadata.len() as u32).to_le_bytes());
    if resident.is_some() {
        packet[16..24].copy_from_slice(&7u64.to_le_bytes());
    }
    packet[head..head + metadata.len()].copy_from_slice(&metadata);
    if resident != Some(true) {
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
    packet
}

/// A plot cell as the module serializes it: a number, or `null` for `na`.
fn cell(value: &Value) -> Option<f64> {
    match value {
        Value::Float(f) if f.is_finite() => Some(*f),
        Value::Int(i) => Some(*i as f64),
        _ => None,
    }
}

/// Require the module's output `out` to be the interpreter's `expected`:
/// every plot lane and, from a strategy module, the trades and the net
/// profit. Returns the number of trades.
fn assert_same(expected: &RunOutcome, out: &[u8], what: &str) -> usize {
    assert!(expected.errors.is_empty(), "{what}: {:?}", expected.errors);
    let actual: serde_json::Value = serde_json::from_slice(out).expect("output JSON");
    let plots = actual["plots"].as_array().expect("plots");
    assert_eq!(plots.len(), expected.plots.len(), "{what}: plot count");
    for (lane, series) in plots.iter().zip(&expected.plots) {
        let lane = lane.as_array().expect("plot lane");
        assert_eq!(lane.len(), series.values.len(), "{what}");
        for (bar, (actual, expected)) in lane.iter().zip(&series.values).enumerate() {
            assert_eq!(
                actual.as_f64(),
                cell(expected),
                "{what}: plot {:?} at bar {bar}",
                series.title
            );
        }
    }
    let Some(trades) = actual["strategy"]["trades"].as_array() else {
        return 0;
    };
    let strategy = expected.strategy.as_ref().expect("strategy outcome");
    assert_eq!(trades.len(), strategy.trades.len(), "{what}: trades");
    for (row, trade) in trades.iter().zip(&strategy.trades) {
        assert_eq!(row["entryBar"].as_f64(), Some(f64::from(trade.entry_bar)));
        assert_eq!(row["exitBar"].as_f64(), Some(f64::from(trade.exit_bar)));
        assert_eq!(row["entryPrice"].as_f64(), Some(trade.entry_price));
        assert_eq!(row["exitPrice"].as_f64(), Some(trade.exit_price));
        assert_eq!(row["pnl"].as_f64(), Some(trade.pnl));
    }
    assert_eq!(
        actual["strategy"]["netProfit"].as_f64(),
        Some(strategy.net_profit),
        "{what}: net profit"
    );
    strategy.trades.len()
}

/// Chart timeframes: the spellings a host sends, the bare-letter and
/// lower-case forms, padding the module trims as the interpreter does,
/// blank text, signs, zero and an unknown unit.
const CHARTS: [&str; 22] = [
    "60", "240", "1D", "D", "1W", "W", "1M", "M", "15", "30S", "1d", " 1D ", "  60", "", "   ",
    "0W", "-5", "+2D", "2h", "12M", "1D1", "x",
];

/// Every comparison form: with literals, `na`, itself, `main_period`, a
/// choice of literals, a choice of the period or a literal (which the
/// compiler lowers through a slot), a `switch`, a slot and its history, and
/// a slot that holds a literal or the period.
const COMPARISONS: &str = concat!(
    "strategy(\"Period\", initial_capital = 100000)\n",
    "plot(timeframe.period == \"1D\" ? 1 : 0, \"== 1D\")\n",
    "plot(timeframe.period != \"1D\" ? 1 : 0, \"!= 1D\")\n",
    "plot(timeframe.period == \"D\" ? 1 : 0, \"== D\")\n",
    "plot(timeframe.period == \"60\" ? 1 : 0, \"== 60\")\n",
    "plot(\"240\" == timeframe.period ? 1 : 0, \"240 ==\")\n",
    "plot(timeframe.period == \"1W\" ? 1 : 0, \"== 1W\")\n",
    "plot(timeframe.period == \"1M\" ? 1 : 0, \"== 1M\")\n",
    "plot(timeframe.period == \"\" ? 1 : 0, \"== blank\")\n",
    "plot(timeframe.period == \" 1D \" ? 1 : 0, \"== padded\")\n",
    "plot(timeframe.period == \"1d\" ? 1 : 0, \"== 1d\")\n",
    "plot(timeframe.period == timeframe.period ? 1 : 0, \"== itself\")\n",
    "plot(timeframe.period != timeframe.main_period ? 1 : 0, \"!= main\")\n",
    "plot(timeframe.main_period == \"60\" ? 1 : 0, \"main == 60\")\n",
    "string missing = false ? \"\" : na\n",
    "plot(timeframe.period == missing ? 1 : 0, \"== na\")\n",
    "plot(timeframe.period != missing ? 1 : 0, \"!= na\")\n",
    "plot(timeframe.period == (close > open ? \"60\" : \"1D\") ? 1 : 0, \"== choice\")\n",
    "plot((close > open ? timeframe.period : \"60\") == \"60\" ? 1 : 0, \"choice of the period\")\n",
    "plot((bar_index % 2 == 0 ? timeframe.period : timeframe.main_period) != \"1D\" ? 1 : 0, \"choice of periods\")\n",
    "int chosen = switch timeframe.period\n",
    "    \"60\" => 1\n",
    "    \"240\" => 2\n",
    "    \"1D\" => 3\n",
    "    => 0\n",
    "plot(chosen, \"switch\")\n",
    "string p = timeframe.period\n",
    "plot(p == \"60\" ? 1 : 0, \"slot\")\n",
    "plot(p[1] == \"60\" ? 1 : 0, \"slot history\")\n",
    "plot(p[1] != \"60\" ? 1 : 0, \"slot history !=\")\n",
    "var string kept = \"x\"\n",
    "if bar_index % 3 == 1\n",
    "    kept := timeframe.period\n",
    "else if bar_index % 3 == 2\n",
    "    kept := \"60\"\n",
    "plot(kept == timeframe.period ? 1 : 0, \"kept == period\")\n",
    "plot(kept == \"x\" ? 1 : 0, \"kept == x\")\n",
    "if (timeframe.period == \"60\" or timeframe.period == \"1D\") and close > open\n",
    "    strategy.entry(\"L\", strategy.long)\n",
    "if timeframe.period != \"60\" and close < open or bar_index % 5 == 0\n",
    "    strategy.close(\"L\")\n",
);

#[test]
fn period_comparisons_match_the_interpreter_on_every_chart() {
    let program = compile_csil(COMPARISONS);
    let bars = walk(160);
    for module_type in [
        StandaloneWasmModuleType::Strategy,
        StandaloneWasmModuleType::Indicator,
    ] {
        let wasm = build_with(COMPARISONS, module_type, &[])
            .unwrap_or_else(|error| panic!("{module_type:?}: {error:?}"));
        let capabilities = custom_section(&wasm, "pinewasm_capabilities").expect("capabilities");
        assert_eq!(
            capabilities["required_fields"],
            serde_json::json!(["timeframe"])
        );
        let mut traded = 0;
        for chart in CHARTS {
            let expected = interpreter(&program, &bars, chart, &[]);
            let out = evaluate(&wasm, &json_request(&bars, &metadata(Some(chart), &[])))
                .unwrap_or_else(|error| panic!("{chart:?}: {error}"));
            traded += assert_same(&expected, &out, &format!("{module_type:?} on {chart:?}"));
        }
        if module_type == StandaloneWasmModuleType::Strategy {
            assert!(traded > 50, "the fixture must trade: {traded}");
        }
    }
}

#[test]
fn a_period_compared_with_v5_daily_spelling_is_false_on_a_daily_feed() {
    // A daily feed that sends "1D": the interpreter, like Pine v6, does not
    // read "D" as "1D".
    let source = "strategy(\"D\")\nplot(timeframe.period == \"D\" ? 1 : 0)\n";
    let wasm = build(source).expect("served");
    let bars = walk(3);
    let out = evaluate(&wasm, &json_request(&bars, &metadata(Some("1D"), &[]))).expect("runs");
    let actual: serde_json::Value = serde_json::from_slice(&out).expect("output JSON");
    assert_eq!(
        actual["plots"],
        serde_json::json!([[0.0, 0.0, 0.0]]),
        "{actual}"
    );
    assert_same(
        &interpreter(&compile_csil(source), &bars, "1D", &[]),
        &out,
        "D on 1D",
    );
}

/// A timeframe input with an options list compared with the period, both
/// ways, directly and through a choice with a literal.
const OPTIONS: &str = concat!(
    "strategy(\"Options\", initial_capital = 100000)\n",
    "tf = input.timeframe(\"60\", \"Timeframe\", options = [\"60\", \"240\", \"D\", \"1D\", \"1W\", \"\", \"1M\"])\n",
    "plot(tf == timeframe.period ? 1 : 0, \"==\")\n",
    "plot(timeframe.period != tf ? 1 : 0, \"!=\")\n",
    "plot(timeframe.period == (bar_index % 2 == 0 ? tf : \"240\") ? 1 : 0, \"choice\")\n",
    "if tf == timeframe.period and close > open\n",
    "    strategy.entry(\"L\", strategy.long)\n",
    "if close < open\n",
    "    strategy.close(\"L\")\n",
);

const OPTION_TEXTS: [&str; 7] = ["60", "240", "D", "1D", "1W", "", "1M"];

#[test]
fn an_options_input_compared_with_the_period_matches_for_every_option() {
    let program = compile_csil(OPTIONS);
    let wasm = build(OPTIONS).expect("served");
    let bars = walk(120);
    let mut traded = 0;
    for chart in ["60", "240", "D", "1D", "1W", "", " 1D ", "1M", "15"] {
        for (index, text) in OPTION_TEXTS.into_iter().enumerate() {
            let expected = interpreter(&program, &bars, chart, &[(0, text)]);
            let request = json_request(&bars, &metadata(Some(chart), &[("timeframe", index)]));
            let out = evaluate(&wasm, &request)
                .unwrap_or_else(|error| panic!("{text:?} on {chart:?}: {error}"));
            traded += assert_same(&expected, &out, &format!("{text:?} on {chart:?}"));
        }
    }
    assert!(traded > 20, "the fixture must trade: {traded}");
}

#[test]
fn the_input_and_the_timeframe_change_between_evaluations_of_one_instance() {
    // One instance, as a host keeps it: each evaluation picks another option
    // and names another timeframe, and each reply is the interpreter's.
    let program = compile_csil(OPTIONS);
    let wasm = build(OPTIONS).expect("served");
    let bars = walk(80);
    let mut instance = Instance::new(&wasm);
    let charts = ["60", "1D", "240", "", "D", "60", "1W", "1D"];
    for (step, chart) in charts.into_iter().enumerate() {
        for index in [
            step % OPTION_TEXTS.len(),
            (step * 3 + 1) % OPTION_TEXTS.len(),
        ] {
            let text = OPTION_TEXTS[index];
            let expected = interpreter(&program, &bars, chart, &[(0, text)]);
            let request = json_request(&bars, &metadata(Some(chart), &[("timeframe", index)]));
            let out = instance
                .evaluate(&request)
                .unwrap_or_else(|error| panic!("step {step}: {error}"));
            assert_same(
                &expected,
                &out,
                &format!("step {step}: {text:?} on {chart:?}"),
            );
        }
    }
}

#[test]
fn a_held_input_compared_with_the_period_matches_the_interpreter() {
    let source = concat!(
        "strategy(\"Held\", initial_capital = 100000)\n",
        "tf = input.timeframe(\"60\", \"Timeframe\")\n",
        "plot(tf == timeframe.period ? 1 : 0, \"==\")\n",
        "plot(timeframe.period != tf ? 1 : 0, \"!=\")\n",
        "if tf == timeframe.period and close > open\n",
        "    strategy.entry(\"L\", strategy.long)\n",
        "if close < open\n",
        "    strategy.close(\"L\")\n",
    );
    let program = compile_csil(source);
    let bars = walk(80);
    for held in ["60", "1D", "D", "", " 1D ", "x"] {
        let wasm = build_with(source, StandaloneWasmModuleType::Strategy, &[(0, held)])
            .unwrap_or_else(|error| panic!("{held:?}: {error:?}"));
        for chart in ["60", "1D", "D", "", " 1D ", "240"] {
            let expected = interpreter(&program, &bars, chart, &[(0, held)]);
            let out = evaluate(&wasm, &json_request(&bars, &metadata(Some(chart), &[])))
                .unwrap_or_else(|error| panic!("{held:?} on {chart:?}: {error}"));
            assert_same(&expected, &out, &format!("{held:?} on {chart:?}"));
        }
    }
}

#[test]
fn binary_and_resident_requests_carry_the_period() {
    let program = compile_csil(OPTIONS);
    let wasm = build(OPTIONS).expect("served");
    let bars = walk(60);
    for chart in ["60", "1D", "D", ""] {
        let fields = metadata(Some(chart), &[("timeframe", 3)]);
        let expected = interpreter(&program, &bars, chart, &[(0, "1D")]);
        let json = evaluate(&wasm, &json_request(&bars, &fields)).expect("JSON");
        assert_same(&expected, &json, chart);
        assert_eq!(
            evaluate(&wasm, &binary_request(&bars, &fields, None)).as_ref(),
            Ok(&json),
            "binary on {chart:?}"
        );
    }
    // A resident dataset, then references to it that each name their own
    // timeframe.
    let mut resident = Instance::new(&wasm);
    let upload = metadata(Some("60"), &[("timeframe", 0)]);
    let out = resident
        .evaluate(&binary_request(&bars, &upload, Some(false)))
        .expect("upload");
    assert_same(
        &interpreter(&program, &bars, "60", &[(0, "60")]),
        &out,
        "upload",
    );
    for (chart, index) in [("1D", 3), ("D", 2), ("60", 3), ("1D", 3)] {
        let reference = metadata(Some(chart), &[("timeframe", index)]);
        let out = resident
            .evaluate(&binary_request(&bars, &reference, Some(true)))
            .unwrap_or_else(|error| panic!("{chart:?}: {error}"));
        assert_same(
            &interpreter(&program, &bars, chart, &[(0, OPTION_TEXTS[index])]),
            &out,
            &format!("reference on {chart:?}"),
        );
    }
    assert_eq!(
        evaluate(&wasm, &binary_request(&bars, &metadata(None, &[]), None))
            .err()
            .as_deref(),
        Some("missing required field: timeframe")
    );
}

/// The calendar buckets are written into a lane before the resampler reads
/// them back, so an instance must not carry either pass's state over.
#[test]
fn one_instance_switches_between_calendar_and_fixed_requests() {
    let source = concat!(
        "strategy(\"S\", initial_capital = 100000)\n",
        "tf = input.string(\"D\", \"Timeframe\", options = [\"D\", \"W\", \"240\", \"M\", \"\", \"2W\", \"+2W\"])\n",
        "c = request.security(syminfo.tickerid, tf, close)\n",
        "plot(c, \"close\")\n",
        "plot(request.security(syminfo.tickerid, tf, ta.sma(close, 3), lookahead = barmerge.lookahead_on), \"sma\")\n",
        "plot(request.security(syminfo.tickerid, tf, high - low, gaps = barmerge.gaps_on), \"range\")\n",
        "plot(request.security(syminfo.tickerid, \"W\", open), \"week\")\n",
        "plot(request.security(syminfo.tickerid, \"D\", low), \"day\")\n",
        "plot(timeframe.period == \"60\" ? 1 : 0, \"period\")\n",
        "if close > c\n    strategy.entry(\"L\", strategy.long)\n",
        "if close < c\n    strategy.close(\"L\")\n",
    );
    let options = ["D", "W", "240", "M", "", "2W", "+2W"];
    let unread = options.len() - 1;
    let bars = walk(1_000);
    let program = compile_csil(source);
    for module_type in [
        StandaloneWasmModuleType::Strategy,
        StandaloneWasmModuleType::Indicator,
    ] {
        let wasm = build_with(source, module_type, &[]).expect("served");
        let fields = |index| metadata(Some("60"), &[("timeframe", index)]);
        let expected: Vec<_> = options[..unread]
            .iter()
            .map(|text| interpreter(&program, &bars, "60", &[(0, text)]))
            .collect();
        let mut kept = Instance::new(&wasm);
        // `None` is JSON or a lone packet, `Some(false)` a resident upload
        // and `Some(true)` a reference to it. The unread option fails, and
        // the next request must not see what it left behind.
        let steps = [
            (1, Some(false)),
            (0, Some(true)),
            (3, Some(true)),
            (3, Some(true)),
            (4, Some(true)),
            (5, Some(true)),
            (2, Some(true)),
            (1, Some(true)),
            (unread, Some(true)),
            (2, Some(false)),
            (3, Some(true)),
            (unread, None),
            (0, None),
            (1, None),
            (4, None),
            (3, None),
        ];
        for (step, (index, resident)) in steps.into_iter().enumerate() {
            let what = format!("{module_type:?} step {step}: {:?}", options[index]);
            let request = binary_request(&bars, &fields(index), resident);
            let fresh = evaluate(&wasm, &binary_request(&bars, &fields(index), None));
            let out = kept.evaluate(&request);
            assert_eq!(out, fresh, "{what}: a kept instance");
            if index == unread {
                assert!(out.is_err(), "{what}");
                continue;
            }
            let out = out.unwrap_or_else(|error| panic!("{what}: {error}"));
            assert_same(&expected[index], &out, &what);
            if resident.is_none() {
                let json = kept.evaluate(&json_request(&bars, &fields(index)));
                assert_eq!(json.as_ref(), Ok(&out), "{what}: JSON");
            }
        }
    }
}

#[test]
fn the_request_must_carry_a_valid_timeframe() {
    let wasm = build(OPTIONS).expect("served");
    let bars = walk(5);
    let base = String::from_utf8(json_request(&bars, &metadata(None, &[]))).expect("UTF-8");
    for (field, error) in [
        ("", "missing required field: timeframe"),
        ("\"timeframe\":60,", "timeframe must be a string"),
        (
            "\"timeframe\":\"\\u0031D\",",
            "timeframe must be ASCII text without escapes",
        ),
        (
            "\"timeframe\":\"１D\",",
            "timeframe must be ASCII text without escapes",
        ),
        (
            "\"timeframe\":\"1D\",\"timeframe\":\"1D\",",
            "duplicate top-level key: timeframe",
        ),
    ] {
        let request = base.replacen('{', &format!("{{{field}"), 1);
        assert_eq!(
            evaluate(&wasm, request.as_bytes()).err().as_deref(),
            Some(error),
            "{field}"
        );
    }
}

/// `calls` iterations a bar, each comparing the period twice.
const BUDGET: &str = concat!(
    "strategy(\"Budget\")\n",
    "calls = input.int(900, \"Calls\")\n",
    "int s = 0\n",
    "for i = 1 to calls\n",
    "    s += timeframe.period == \"60\" ? 1 : 0\n",
    "    s += timeframe.period != \"1D\" ? 2 : 0\n",
    "plot(s)\n",
);

#[test]
fn a_served_period_read_is_charged_as_the_interpreter_charges_it() {
    // The first count of iterations at which the interpreter stops on the
    // first bar for the per-bar budget: the module must give the
    // interpreter's plot one iteration below it and stop at it. A read or a
    // comparison charged one unit off moves the boundary.
    let program = compile_csil(BUDGET);
    let wasm = build(BUDGET).expect("served");
    let bars = walk(2);
    let interpreter = |calls: i64| {
        let mut data = MarketData::default();
        for bar in &bars {
            data.open.push(bar.open);
            data.high.push(bar.high);
            data.low.push(bar.low);
            data.close.push(bar.close);
            data.volume.push(100.0);
            data.time.push(bar.time);
        }
        data.timeframe = "60".to_string();
        let mut options = RunOptions::default();
        options
            .inputs
            .insert(0, pinewasm_hir::InputValue::Int(calls));
        run(&program, &data, &options)
    };
    let module = |calls: i64| {
        let mut fields = metadata(Some("60"), &[]);
        fields["params"]["calls"] = calls.into();
        evaluate(&wasm, &json_request(&bars, &fields))
    };
    let stops = |calls: i64| {
        let errors = interpreter(calls).errors;
        assert!(
            errors.is_empty()
                || errors.iter().any(|e| {
                    e.kind == RuntimeErrorKind::InstructionLimitExceeded && e.bar_index == Some(0)
                }),
            "{calls}: {errors:?}"
        );
        !errors.is_empty()
    };
    let (mut fits, mut over) = (1_i64, 16_000_000_i64);
    assert!(!stops(fits) && stops(over));
    while over - fits > 1 {
        let middle = (fits + over) / 2;
        if stops(middle) {
            over = middle;
        } else {
            fits = middle;
        }
    }
    assert_same(
        &interpreter(fits),
        &module(fits).expect("fits"),
        &format!("{fits}"),
    );
    let got = module(over);
    assert!(
        got.as_ref()
            .is_err_and(|e| e.contains("per-bar instruction budget exceeded")),
        "{over}: {got:?}"
    );
}

#[test]
fn every_other_use_of_the_period_still_needs_a_host() {
    // The module has the period only as a match against known strings, so
    // anything else keeps the build refused, with the features it named
    // before the comparison was served.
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
            "timeframe.period + \"x\" == \"60x\"",
            "string comparison (== / !=), string concatenation (+), timeframe.period",
        ),
        (
            "timeframe.period[1] == \"60\"",
            "string comparison (== / !=), timeframe.period",
        ),
        (
            "timeframe.period[bar_index % 2] == \"60\"",
            "string comparison (== / !=), timeframe.period",
        ),
        (
            "timeframe.period == syminfo.ticker",
            "string comparison (== / !=), syminfo.ticker, timeframe.period",
        ),
        (
            "str.length(timeframe.period) > 1",
            "str.length, timeframe.period",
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
    // A read compared and also used another way, and a slot that is
    // sometimes given unknown text.
    for (source, features) in [
        (
            "strategy(\"Period\")\nstring p = timeframe.period\nif p == \"60\" and str.contains(p, \"6\")\n    strategy.entry(\"L\", strategy.long)\n",
            "str.contains, string comparison (== / !=), timeframe.period",
        ),
        (
            "strategy(\"Period\")\nvar string kept = \"60\"\nif close > open\n    kept := syminfo.ticker\nif kept == timeframe.period\n    strategy.entry(\"L\", strategy.long)\n",
            "string comparison (== / !=), syminfo.ticker, timeframe.period",
        ),
    ] {
        match build(source) {
            Err(AotError::StrategyFeatureUnsupported { feature, .. }) => {
                assert_eq!(feature, features, "{source}");
            }
            other => panic!("{source}: {other:?}"),
        }
    }
}

#[test]
fn the_period_beside_in_seconds_of_the_period_still_matches() {
    // `timeframe.in_seconds()` and `timeframe.in_seconds(timeframe.period)`
    // keep their own lowering beside a served comparison.
    let source = concat!(
        "strategy(\"Both\", initial_capital = 100000)\n",
        "plot(timeframe.in_seconds(), \"seconds\")\n",
        "plot(timeframe.in_seconds(timeframe.period), \"seconds, written\")\n",
        "plot(timeframe.period == \"60\" ? timeframe.in_seconds() : -1, \"compared\")\n",
        "if timeframe.period == \"60\" and close > open\n",
        "    strategy.entry(\"L\", strategy.long)\n",
        "if close < open\n",
        "    strategy.close(\"L\")\n",
    );
    let program = compile_csil(source);
    let wasm = build(source).expect("served");
    let bars = walk(80);
    for chart in ["60", "1D", "240", " 60 ", "", "W"] {
        let out = evaluate(&wasm, &json_request(&bars, &metadata(Some(chart), &[])))
            .unwrap_or_else(|error| panic!("{chart:?}: {error}"));
        assert_same(&interpreter(&program, &bars, chart, &[]), &out, chart);
    }
}

/// On a monthly chart `timeframe.in_seconds()` counts 2,628,003 seconds a
/// month, as the interpreter does; a month string known when the module is
/// built counts the same.
#[test]
fn in_seconds_of_a_monthly_chart_matches_the_interpreter() {
    let source = concat!(
        "strategy(\"Months\", initial_capital = 100000)\n",
        "plot(timeframe.in_seconds(), \"seconds\")\n",
        "plot(timeframe.in_seconds(\"3M\"), \"three months\")\n",
        "if timeframe.in_seconds() > 2600000 and close > open\n",
        "    strategy.entry(\"L\", strategy.long)\n",
        "if close < open\n",
        "    strategy.close(\"L\")\n",
    );
    let program = compile_csil(source);
    let wasm = build(source).expect("served");
    let bars = walk(80);
    for (chart, seconds) in [
        ("1M", 2_628_003.0),
        ("M", 2_628_003.0),
        ("1m", 2_628_003.0),
        ("3M", 7_884_009.0),
        ("12M", 31_536_036.0),
        ("1000M", 2_628_003_000.0),
        ("30D", 2_592_000.0),
    ] {
        let expected = interpreter(&program, &bars, chart, &[]);
        assert!(expected.errors.is_empty(), "{chart}: {:?}", expected.errors);
        assert_eq!(cell(&expected.plots[0].values[0]), Some(seconds), "{chart}");
        assert_eq!(
            cell(&expected.plots[1].values[0]),
            Some(7_884_009.0),
            "{chart}"
        );
        let out = evaluate(&wasm, &json_request(&bars, &metadata(Some(chart), &[])))
            .unwrap_or_else(|error| panic!("{chart:?}: {error}"));
        assert_same(&expected, &out, chart);
    }
}
