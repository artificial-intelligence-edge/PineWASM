//! Per-execution feed discovery needs the interpreter.
use pinewasm_aot::{
    chart_runtime_linked, compile_chart_wasm_program, compile_program,
    compile_standalone_wasm_program, AotError, StandaloneWasmModuleType, StandaloneWasmOptions,
};
use pinewasm_compiler::{compile, CompileOptions};

#[test]
fn dynamic_prices_have_a_named_blocker_on_each_route() {
    let source = "//@version=6\nindicator('Dynamic')\nplot(request.security(syminfo.tickerid, bar_index == 0 ? '1D' : '1W', close))\n";
    let program = compile(source, CompileOptions::all()).program.unwrap();
    let check = |error: AotError| {
        assert!(
            matches!(&error,AotError::UnsupportedOpcode(message) if message.contains("request.security") && message.contains("symbol or timeframe")),
            "{error:?}"
        );
    };
    check(compile_program(&program).err().unwrap());
    if chart_runtime_linked() {
        check(compile_chart_wasm_program(&program).err().unwrap());
    }
    check(
        compile_standalone_wasm_program(
            &program,
            &StandaloneWasmOptions {
                signal_plot: None,
                module_type: StandaloneWasmModuleType::Indicator,
            },
        )
        .err()
        .unwrap(),
    );
}
