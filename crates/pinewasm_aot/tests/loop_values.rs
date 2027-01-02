//! A loop used as a value lowers to hidden slots and ordinary loops. These
//! scripts check that the Native WebAssembly route gives the values that the
//! Bytecode Interpreter gives, or refuses the script by name.
//! `loop_values.rs` in `pinewasm_compiler` covers the rules themselves.
use pinewasm_aot::{
    compile_standalone_wasm_program, AotError, StandaloneWasmModuleType, StandaloneWasmOptions,
};
use pinewasm_compiler::{compile, run_program, CompileOptions, RunOptions, Value};

#[allow(dead_code)]
mod support;
use support::{standalone_wasm_wire, synthetic_data, StandaloneWasmHost};

const BARS: usize = 12;

fn options() -> StandaloneWasmOptions {
    StandaloneWasmOptions {
        signal_plot: None,
        module_type: StandaloneWasmModuleType::Indicator,
    }
}

fn compiled(body: &str) -> pinewasm_compiler::CompileResult {
    let source = format!("//@version=6\nindicator(\"Loop values\")\n{body}\n");
    let compiled = compile(&source, CompileOptions::default());
    assert!(compiled.success, "{body}\n{:?}", compiled.diagnostics);
    compiled
}

#[test]
fn standalone_loops_give_the_interpreters_values() {
    for body in [
        "x = for i = 0 to 2\n    close * i\nplot(x)",
        "i = 0\nx = while i < 3\n    i += 1\n    close * i\nplot(x)",
        "x = for [i, v] in array.from(close, open)\n    i + v\nplot(x)",
        "[a, b] = for i = 0 to 4\n    if i == 3\n        break\n    [i, close * i]\nplot(a)\nplot(b)",
        "x = for i = 0 to (close > open ? 3 : -1)\n    if close[i] < open\n        continue\n    close[i]\nplot(x)",
        "x = for i = 0 to 2\n    if close > open\n        close - i\n    else\n        i\nplot(x)",
        "x = for i = 1 to 3\n    for j = 1 to 2\n        i * 10 + j + close\nplot(x)",
        "x = while close < 0\n    close\nplot(na(x) ? 1 : 0)",
        "b = for i = 0 to 3\n    if i >= 0\n        break\n    close > open\nplot(b == false ? 1 : 0)",
        "var x = for i = 1.0 to 5\n    if i == 9\n        continue\n    i + close\nplot(x)",
        "f(n) =>\n    i = 0\n    while i < n\n        i += 1\n        close / i\nplot(f(4))\nplot(f(2))",
        "x = for i = 0 to 2\n    close * i\nplot(ta.sma(x, 3))\nplot(x[1])",
    ] {
        let program = compiled(body).program.unwrap();
        let market = synthetic_data(BARS);
        let interpreted = run_program(&program, &market, &RunOptions::default());
        assert!(interpreted.runtime_errors.is_empty(), "{body}");
        let wasm = compile_standalone_wasm_program(&program, &options())
            .unwrap_or_else(|refusal| panic!("{body}\n{refusal:?}"));
        wasmparser::validate(&wasm).expect("valid emitted WebAssembly");
        let mut host = StandaloneWasmHost::new(&wasm);
        host.evaluate(&standalone_wasm_wire(&market, None))
            .unwrap_or_else(|error| panic!("{body}: {error}"));
        for (index, plot) in interpreted.plots.iter().enumerate() {
            let expected: Vec<f64> = plot
                .values
                .iter()
                .map(|value| match value {
                    Value::Float(value) => *value,
                    Value::Int(value) => *value as f64,
                    _ => f64::NAN,
                })
                .collect();
            let lane = host.plot_lane(index);
            let bits = |values: &[f64]| {
                values
                    .iter()
                    .map(|v| if v.is_nan() { None } else { Some(v.to_bits()) })
                    .collect::<Vec<_>>()
            };
            assert_eq!(bits(&lane), bits(&expected), "{body}: plot {index}");
        }
    }
}

/// An `int` counter that later bars skip has no value there, which this route
/// cannot hold. It refuses the script, and the interpreter runs it.
#[test]
fn standalone_refuses_an_integer_counter_that_only_the_first_bar_writes() {
    let program = compiled("var x = for i = 1 to 5\n    i + close\nplot(x)")
        .program
        .unwrap();
    assert!(matches!(
        compile_standalone_wasm_program(&program, &options()),
        Err(AotError::UnsupportedIntegerNaEncoding { .. })
    ));
}
