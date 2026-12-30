//! Unsupported realtime and request capabilities need the interpreter.
use pinewasm_aot::{
    chart_runtime_linked, compile_chart_wasm_program, compile_program,
    compile_standalone_wasm_program, AotError, StandaloneWasmModuleType, StandaloneWasmOptions,
};
use pinewasm_compiler::{compile, CompileOptions};

#[test]
fn dynamic_prices_have_a_named_blocker_on_each_route() {
    let source = "//@version=6\nindicator('Dynamic')\nplot(request.security(syminfo.tickerid, bar_index == 0 ? '1D' : '1W', close))\n";
    assert_blocked(source, "request.security", "symbol or timeframe");
}

#[test]
fn user_field_rollback_is_never_silently_dropped() {
    let source = "//@version=6\nindicator('Fields')\ntype Pair\n    varip int ticks = 0\nvar p = Pair.new()\np.ticks += 1\nplot(p.ticks)\n";
    assert_blocked(source, "per-field rollback", "interpreter");
}

fn assert_blocked(source: &str, feature: &str, detail: &str) {
    let program = compile(source, CompileOptions::all()).program.unwrap();
    let check = |error: AotError| {
        assert!(
            matches!(&error,AotError::UnsupportedOpcode(message) if message.contains(feature) && message.contains(detail)),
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
