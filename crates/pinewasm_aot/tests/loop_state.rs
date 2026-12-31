//! Window calls and expression history that a loop repeats on a bar. The Native
//! WebAssembly route gives the Bytecode Interpreter's values. `loop_state.rs`
//! in `pinewasm_compiler` checks those values.
use pinewasm_aot::{
    compile_standalone_wasm_program, StandaloneWasmModuleType, StandaloneWasmOptions,
};
use pinewasm_compiler::{compile, run_program, CompileOptions, RunOptions, Value};

#[allow(dead_code)]
mod support;
use support::{standalone_wasm_wire, synthetic_data, StandaloneWasmHost};

const BARS: usize = 40;

#[test]
fn standalone_loops_repeat_a_window_like_the_interpreter() {
    for call in [
        "ta.sma(close + i, 3)",
        "ta.sma(i == 1 ? na : close, 3)",
        "ta.sma(close + i, i + 1)",
        "ta.wma(close + i, 4)",
        "ta.wma(close + i, i + 2)",
        "ta.change(close + i, 2)",
        "ta.highest(close - i, 5)",
        "ta.highest(i == 2 ? na : close, i + 2)",
        "ta.sma(close, n)",
        "ta.highest(close, n)",
        "ta.lowest(3)",
        "ta.lowest(close + i, i + 1)",
        "(close + i)[1]",
        "(close * i)[i]",
        "f(close + i)",
    ] {
        for guard in ["", "    if bar_index % 3 == i\n        break\n"] {
            let source = format!(
                "//@version=6\nindicator(\"Loop state\")\nf(x) => ta.sma(x, 2) - (x + 1)[1]\nint n = 1\nfloat x = na\nfloat t = 0\nfor i = 0 to 2\n{guard}    x := {call}\n    t += nz(x)\n    n += 2\nplot(x)\nplot(t)\n"
            );
            let compiled = compile(&source, CompileOptions::default());
            assert!(compiled.success, "{source}\n{:?}", compiled.diagnostics);
            let program = compiled.program.unwrap();
            let market = synthetic_data(BARS);
            let interpreted = run_program(&program, &market, &RunOptions::default());
            assert!(interpreted.runtime_errors.is_empty(), "{source}");
            let wasm = compile_standalone_wasm_program(
                &program,
                &StandaloneWasmOptions {
                    signal_plot: None,
                    module_type: StandaloneWasmModuleType::Indicator,
                },
            )
            .unwrap_or_else(|refusal| panic!("{source}\n{refusal:?}"));
            wasmparser::validate(&wasm).expect("valid emitted WebAssembly");
            let mut host = StandaloneWasmHost::new(&wasm);
            host.evaluate(&standalone_wasm_wire(&market, None))
                .unwrap_or_else(|error| panic!("{source}: {error}"));
            for (index, plot) in interpreted.plots.iter().enumerate() {
                let expected: Vec<Option<u64>> = plot
                    .values
                    .iter()
                    .map(|value| match value {
                        Value::Float(value) => Some(value.to_bits()),
                        _ => None,
                    })
                    .collect();
                let lane: Vec<Option<u64>> = host
                    .plot_lane(index)
                    .iter()
                    .map(|v| (!v.is_nan()).then(|| v.to_bits()))
                    .collect();
                assert_eq!(lane, expected, "{source}: plot {index}");
            }
        }
    }
}
