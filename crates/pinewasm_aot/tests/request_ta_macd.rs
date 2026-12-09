//! `ta.macd` in a `request.security` expression, in the standalone module.
//!
//! The front end rewrites `[m, s, h] = request.security(..., ta.macd(...))`
//! into the `ta.ema` trees that define MACD, so the module needs no new
//! runtime node. These tests run one script in the interpreter and in its
//! standalone module over the same bars, with and without bars whose prices
//! are `na`, and require, bit for bit:
//!
//! - the module's requested MACD equals its hand-written `ta.ema` form;
//! - on the chart's own timeframe, it equals the module's chart `ta.macd`;
//! - every plot lane equals the interpreter's, warm-up `na` included.
//!
//! The interpreter-only cases and the refused forms are in
//! `pinewasm_compiler/tests/request_ta_macd.rs`.

use pinewasm_aot::{
    compile_standalone_wasm_program_with_config, StandaloneWasmBuildConfig,
    StandaloneWasmModuleType, StandaloneWasmOptions,
};
use pinewasm_compiler::{compile, CompileOptions};
use pinewasm_mir::Value;
use pinewasm_vm::{run, MarketData, RunOptions};

const HOUR: i64 = 3_600_000;
const START: i64 = 1_700_006_400_000;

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

/// The build the JavaScript binding makes: a strategy module with the signal
/// slice on. A strategy module reports every plot lane on request.
fn build(program: &pinewasm_csil::CsilProgram) -> Vec<u8> {
    compile_standalone_wasm_program_with_config(
        program,
        &StandaloneWasmOptions {
            signal_plot: None,
            module_type: StandaloneWasmModuleType::Strategy,
        },
        &StandaloneWasmBuildConfig {
            signal_slice: true,
            ..StandaloneWasmBuildConfig::default()
        },
    )
    .expect("the module builds")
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

/// Hourly closes from a deterministic walk.
fn closes(n: usize) -> Vec<f64> {
    let mut state = 0x2545_F491_4F6C_DD1D_u64;
    let mut price = 100.0_f64;
    (0..n)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            price = (price + ((state % 2001) as f64 - 1000.0) / 500.0).max(1.0);
            price
        })
        .collect()
}

/// The request over `close` as a `PWSWBIN1` packet: the JSON metadata, then
/// the six bar lanes. Unlike the JSON form, a binary lane can carry `NaN`,
/// which is how a feed with `na` holes reaches the module.
fn packet(data: &MarketData) -> Vec<u8> {
    let metadata: &[u8] = b"{\"version\":1,\"params\":{},\"include_results\":true,\
        \"timeframe\":\"60\",\"timezone\":\"UTC\",\"session_hours\":\"\"}";
    let start = (16 + metadata.len() + 7) & !7;
    let mut packet = vec![0u8; start];
    packet[..8].copy_from_slice(b"PWSWBIN1");
    packet[8..12].copy_from_slice(&(data.close.len() as u32).to_le_bytes());
    packet[12..16].copy_from_slice(&(metadata.len() as u32).to_le_bytes());
    packet[16..16 + metadata.len()].copy_from_slice(metadata);
    for lane in [&data.open, &data.high, &data.low, &data.close, &data.volume] {
        for value in lane {
            packet.extend_from_slice(&value.to_le_bytes());
        }
    }
    for time in &data.time {
        packet.extend_from_slice(&(*time as f64).to_le_bytes());
    }
    packet
}

/// The JSON request over the same bars (no holes: JSON bar fields are numbers).
fn json_request(data: &MarketData) -> String {
    let mut out = String::from(
        "{\"version\":1,\"params\":{},\"include_results\":true,\"timeframe\":\"60\",\
         \"timezone\":\"UTC\",\"session_hours\":\"\",\"bars\":[",
    );
    for i in 0..data.close.len() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"time\":{},\"open\":{:?},\"high\":{:?},\"low\":{:?},\"close\":{:?},\"volume\":1.0}}",
            data.time[i], data.open[i], data.high[i], data.low[i], data.close[i]
        ));
    }
    out.push_str("]}");
    out
}

/// Hourly bars over `close`; with `holes`, every 31st bar from bar 7 is a
/// bar whose prices are all `na`.
fn market_data(close: &[f64], holes: bool) -> MarketData {
    let close: Vec<f64> = close
        .iter()
        .enumerate()
        .map(|(i, c)| if holes && i % 31 == 7 { f64::NAN } else { *c })
        .collect();
    let close = close.as_slice();
    MarketData {
        open: close.to_vec(),
        high: close.iter().map(|c| c + 1.0).collect(),
        low: close.iter().map(|c| c - 1.0).collect(),
        close: close.to_vec(),
        volume: vec![1.0; close.len()],
        time: (0..close.len() as i64).map(|i| START + i * HOUR).collect(),
        timeframe: "60".into(),
        ..MarketData::default()
    }
}

/// Nine plots: the requested `ta.macd`, the requested hand-written `ta.ema`
/// form, and the chart's own `ta.macd`, each as line, signal, histogram.
fn comparison_script(timeframe: &str, (fast, slow, signal): (u32, u32, u32)) -> String {
    let line = format!("(ta.ema(close, {fast}) - ta.ema(close, {slow}))");
    format!(
        concat!(
            "//@version=6\nstrategy(\"M\")\n",
            "[m, s, h] = request.security(syminfo.tickerid, \"{tf}\", ta.macd(close, {f}, {sl}, {sg}))\n",
            "em = request.security(syminfo.tickerid, \"{tf}\", {line})\n",
            "es = request.security(syminfo.tickerid, \"{tf}\", ta.ema({line}, {sg}))\n",
            "eh = request.security(syminfo.tickerid, \"{tf}\", {line} - ta.ema({line}, {sg}))\n",
            "[cm, cs, ch] = ta.macd(close, {f}, {sl}, {sg})\n",
            "plot(m)\nplot(s)\nplot(h)\nplot(em)\nplot(es)\nplot(eh)\nplot(cm)\nplot(cs)\nplot(ch)\n",
        ),
        tf = timeframe,
        f = fast,
        sl = slow,
        sg = signal,
        line = line,
    )
}

/// A plot cell's exact bits, or `None` for `na`.
fn vm_bits(value: &Value) -> Option<u64> {
    match value {
        Value::Float(x) if !x.is_nan() => Some(x.to_bits()),
        Value::Int(x) => Some((*x as f64).to_bits()),
        _ => None,
    }
}

#[test]
fn the_module_gives_the_rewrite_the_bits_of_the_ema_form_the_chart_macd_and_the_interpreter() {
    let close = closes(1_500);
    for (holes, binary) in [(false, false), (false, true), (true, true)] {
        let data = market_data(&close, holes);
        assert_eq!(data.close.iter().any(|c| c.is_nan()), holes);
        let input = if binary {
            packet(&data)
        } else {
            json_request(&data).into_bytes()
        };
        for lengths in [(12, 26, 9), (5, 35, 5), (3, 10, 16)] {
            for timeframe in ["60", "240", "D"] {
                let what = format!("{lengths:?} on {timeframe}, holes={holes}, binary={binary}");
                let program = compile_csil(&comparison_script(timeframe, lengths));
                let out =
                    evaluate(&build(&program), &input).unwrap_or_else(|e| panic!("{what}: {e}"));
                let out: serde_json::Value = serde_json::from_slice(&out).expect("output JSON");
                let module: Vec<Vec<Option<u64>>> = out["plots"]
                    .as_array()
                    .expect("plots")
                    .iter()
                    .map(|lane| {
                        lane.as_array()
                            .expect("plot lane")
                            .iter()
                            .map(|cell| cell.as_f64().map(f64::to_bits))
                            .collect()
                    })
                    .collect();
                assert_eq!(module.len(), 9, "{what}: plot count");

                let expected = run(&program, &data, &RunOptions::default());
                assert!(expected.errors.is_empty(), "{what}: {:?}", expected.errors);
                for (plot, lane) in module.iter().enumerate() {
                    let vm: Vec<Option<u64>> =
                        expected.plots[plot].values.iter().map(vm_bits).collect();
                    assert_eq!(lane, &vm, "{what}: plot {plot} vs interpreter");
                }

                for (component, name) in ["line", "signal", "histogram"].iter().enumerate() {
                    let requested = &module[component];
                    assert_eq!(
                        requested,
                        &module[component + 3],
                        "{what}: {name} vs ta.ema form"
                    );
                    if timeframe == "60" {
                        assert_eq!(
                            requested,
                            &module[component + 6],
                            "{what}: {name} vs chart ta.macd"
                        );
                    }
                    // Warm-up `na`, then values.
                    assert_eq!(requested[0], None, "{what}: {name} at bar 0");
                    assert!(
                        requested.iter().any(Option::is_some),
                        "{what}: {name} must carry values"
                    );
                }
            }
        }
    }
}
