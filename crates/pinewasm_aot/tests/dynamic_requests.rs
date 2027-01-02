//! Per-execution feed discovery needs the interpreter.
use pinewasm_aot::{
    chart_runtime_linked, compile_chart_wasm_program, compile_program,
    compile_standalone_wasm_program, AotError, StandaloneWasmModuleType, StandaloneWasmOptions,
};
use pinewasm_compiler::{compile, CompileOptions};

#[test]
fn dynamic_prices_have_a_named_blocker_on_each_route() {
    refused_by_name(
        "request.security(syminfo.tickerid, bar_index == 0 ? '1D' : '1W', close)",
        ["request.security", "symbol or timeframe"],
    );
}

#[test]
fn changing_identifiers_have_a_named_blocker_on_each_route() {
    let id = "bar_index == 0 ? 'A' : 'B'";
    for (call, function) in [
        (format!("financial({id}, 'F', 'FQ')"), "request.financial"),
        (format!("dividends({id})"), "request.dividends"),
        (format!("splits({id}, splits.numerator)"), "request.splits"),
        (format!("earnings({id})"), "request.earnings"),
        (format!("economic({id}, 'GDP')"), "request.economic"),
        (
            format!("currency_rate({id}, 'USD')"),
            "request.currency_rate",
        ),
        (format!("seed('s', {id}, close)"), "request.seed"),
    ] {
        refused_by_name(&format!("request.{call}"), [function, "identifiers"]);
    }
}

/// Each compiled route refuses a plot of `value` with the `parts` in its reason.
fn refused_by_name(value: &str, parts: [&str; 2]) {
    let source = format!("//@version=6\nindicator('Dynamic')\nplot({value})\n");
    assert_blocked(&source, parts);
}

/// Each compiled route refuses `source` with the `parts` in its reason.
fn assert_blocked(source: &str, parts: [&str; 2]) {
    let program = compile(source, CompileOptions::all()).program.unwrap();
    let check = |error: AotError| {
        assert!(
            matches!(&error, AotError::UnsupportedOpcode(message) if parts.iter().all(|part| message.contains(part))),
            "{source}: {error:?}"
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
