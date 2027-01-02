//! Native loops that can still read the full feed must never run a window.
use pinewasm_aot::{
    chart_runtime_linked, compile_chart_wasm_program, compile_program, compile_program_to_wasm,
    compile_standalone_program, compile_standalone_wasm_program, ExecutionMode,
    StandaloneWasmModuleType, StandaloneWasmOptions,
};
use pinewasm_compiler::{compile, CompileOptions};

#[test]
fn calculated_bars_require_the_hosted_interpreter() {
    for declaration in ["indicator", "strategy"] {
        let build = |count| {
            let src = format!(
                "//@version=6\n{declaration}('Window',calc_bars_count={count})\nplot(bar_index)\n"
            );
            compile(&src, CompileOptions::default()).program.unwrap()
        };
        let mut program = build(3);
        assert_eq!(
            compile_program_to_wasm(&program)
                .unwrap()
                .layout
                .execution_mode,
            ExecutionMode::InterpreterHosted
        );
        assert!(compile_program(&program).is_err());
        assert!(compile_standalone_program(&program).is_err());
        if chart_runtime_linked() {
            assert!(compile_chart_wasm_program(&program).is_err());
        }
        for module_type in [
            StandaloneWasmModuleType::Indicator,
            StandaloneWasmModuleType::Strategy,
        ] {
            let options = StandaloneWasmOptions {
                signal_plot: None,
                module_type,
            };
            let error = compile_standalone_wasm_program(&program, &options).unwrap_err();
            assert!(error.to_string().contains("calc_bars_count"), "{error}");
        }
        program.header.runtime_abi_version = 0;
        assert!(compile_program_to_wasm(&program).is_err());
        let zero = build(0);
        if declaration == "indicator" {
            assert_eq!(
                compile_program_to_wasm(&zero)
                    .unwrap()
                    .layout
                    .execution_mode,
                ExecutionMode::Native
            );
        }
        // A strategy without any host call always needs its hosted broker.
        // The standalone strategy instead links one and accepts this control.
        let options = StandaloneWasmOptions {
            signal_plot: None,
            module_type: StandaloneWasmModuleType::Strategy,
        };
        compile_standalone_wasm_program(&zero, &options).unwrap();
    }
}
