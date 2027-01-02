//! A calculation period changes both the feed and when results appear.
use pinewasm_aot::{
    chart_runtime_linked, compile_chart_wasm_program, compile_program, compile_program_to_wasm,
    compile_standalone_program, compile_standalone_wasm_program, ExecutionMode,
    StandaloneWasmModuleType, StandaloneWasmOptions,
};
use pinewasm_compiler::{compile, CompileOptions};

#[test]
fn indicator_period_cannot_run_a_native_chart_bar_loop() {
    let src = "//@version=6\nindicator('Other period', timeframe='120')\nplot(close)\n";
    let mut p = compile(src, CompileOptions::default()).program.unwrap();
    let portable = compile_program_to_wasm(&p).unwrap();
    assert_eq!(
        portable.layout.execution_mode,
        ExecutionMode::InterpreterHosted
    );
    assert!(compile_program(&p).is_err());
    assert!(compile_standalone_program(&p).is_err());
    if chart_runtime_linked() {
        assert!(compile_chart_wasm_program(&p).is_err());
    }
    for module_type in [
        StandaloneWasmModuleType::Indicator,
        StandaloneWasmModuleType::Strategy,
    ] {
        let options = StandaloneWasmOptions {
            module_type,
            signal_plot: None,
        };
        let e = compile_standalone_wasm_program(&p, &options).unwrap_err();
        assert!(e.to_string().contains("indicator timeframe"), "{e}");
    }
    p.header.runtime_abi_version = 0;
    assert!(compile_program_to_wasm(&p).is_err());
}

#[test]
fn a_later_feature_does_not_hide_the_indicator_period() {
    for body in [
        "n = input.int(2)\nplot(ta.stdev(close, 1 + n / 2))",
        "type T\n    varip int n = 0\nvar t = T.new()\nt.n += 1\nplot(t.n)",
    ] {
        let src = format!("//@version=6\nindicator('Other period', timeframe='120')\n{body}\n");
        let p = compile(&src, CompileOptions::default()).program.unwrap();
        let portable = compile_program_to_wasm(&p).unwrap();
        assert_eq!(
            portable.layout.execution_mode,
            ExecutionMode::InterpreterHosted,
            "{body}"
        );
        assert!(compile_program(&p).is_err(), "{body}");
        assert!(compile_standalone_program(&p).is_err(), "{body}");
        if chart_runtime_linked() {
            assert!(compile_chart_wasm_program(&p).is_err(), "{body}");
        }
    }
}
