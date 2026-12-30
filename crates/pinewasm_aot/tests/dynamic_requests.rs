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

#[test]
fn persistent_values_without_user_objects_keep_every_route() {
    for held in [
        "varip int n = 0\nn += 1",
        "varip counts = array.new_int(1)\ncounts.set(0, counts.get(0) + 1)\nn = counts.get(0)",
        "varip at = chart.point.now(0)\nn = at.index",
        "var kept = P.new(1)\nvarip int n = 0\nn += 1",
    ] {
        let source = format!(
            "//@version=6\nstrategy(\"R2\")\ntype P\n    float x\n{held}\np = P.new(close)\nif p.x > open and n > 1\n    strategy.entry(\"L\", strategy.long)\n"
        );
        let program = compile(&source, CompileOptions::all()).program.unwrap();
        let options = StandaloneWasmOptions {
            signal_plot: None,
            module_type: StandaloneWasmModuleType::Strategy,
        };
        if let Err(error) = compile_standalone_wasm_program(&program, &options) {
            // A chart point has no standalone form with or without a user type.
            assert!(
                held.contains("chart.point") && !error.to_string().contains("rollback"),
                "{source}\n{error:?}"
            );
        }
    }
    assert_blocked(
        "//@version=6\nindicator('Held')\ntype P\n    float x\nvarip held = array.new<P>()\nplot(held.size())\n",
        "per-field rollback",
        "interpreter",
    );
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
