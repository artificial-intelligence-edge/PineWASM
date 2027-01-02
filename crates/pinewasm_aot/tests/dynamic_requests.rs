//! Unsupported realtime and request capabilities need the interpreter.
use pinewasm_aot::{
    chart_runtime_linked, compile_chart_wasm_program, compile_program,
    compile_standalone_wasm_program, compile_standalone_wasm_program_with_config, AotError,
    StandaloneWasmBuildConfig, StandaloneWasmModuleType, StandaloneWasmOptions,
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
fn user_field_rollback_is_never_silently_dropped() {
    let source = "//@version=6\nindicator('Fields')\ntype Pair\n    varip int ticks = 0\nvar p = Pair.new()\np.ticks += 1\nplot(p.ticks)\n";
    assert_blocked(source, ["per-field rollback", "interpreter"]);
    // The same beside a parameter that the call reads, which compiled code runs.
    let source = source.replace(
        "plot(p.ticks)",
        "n = input.int(2)\nplot(p.ticks)\nplot(ta.bbw(close, 2, 1 + n * 0.5))",
    );
    assert_blocked(&source, ["per-field rollback", "interpreter"]);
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
        ["per-field rollback", "interpreter"],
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

#[test]
fn a_changing_currency_has_a_named_blocker_on_each_route() {
    for (identifiers, reason) in [
        ("'A', 'F', 'FQ'", ": its currency is read"),
        (
            "input.string('A'), 'F', 'FQ'",
            ": its identifiers or its currency are read",
        ),
    ] {
        for currency in ["input.string('EUR')", "bar_index == 0 ? 'EUR' : 'JPY'"] {
            refused_by_name(
                &format!("request.financial({identifiers}, currency = {currency})"),
                ["request.financial", reason],
            );
        }
    }
    let id = "bar_index == 0 ? 'A' : 'B'";
    refused_by_name(
        &format!("request.dividends({id}, currency = currency.EUR)"),
        ["request.dividends", "identifiers or its currency"],
    );
}

/// A fixed currency is a part of the selector, which the host of a chart module reads.
/// The standalone module has no host.
#[test]
fn a_fixed_currency_keeps_the_chart_routes() {
    let compiled = |body: &str| {
        let source = format!("//@version=6\nindicator('Fixed')\n{body}\n");
        compile(&source, CompileOptions::all()).program.unwrap()
    };
    let standalone = |program: &pinewasm_compiler::Program, signal_plot: Option<usize>| {
        compile_standalone_wasm_program_with_config(
            program,
            &StandaloneWasmOptions {
                signal_plot,
                module_type: StandaloneWasmModuleType::Strategy,
            },
            &StandaloneWasmBuildConfig {
                signal_slice: true,
                ..StandaloneWasmBuildConfig::default()
            },
        )
    };
    for currency in ["currency.NONE", "currency.EUR", "syminfo.currency"] {
        let call = format!("plot(request.financial('A', 'F', 'FQ', currency = {currency}))");
        let program = compiled(&call);
        compile_program(&program).unwrap();
        if chart_runtime_linked() {
            compile_chart_wasm_program(&program).unwrap();
        }
        assert!(standalone(&program, Some(0)).is_err());
        // The signal of another plot does not need the request, nor its runtime
        // version.
        let program = compiled(&format!("plot(close)\n{call}"));
        standalone(&program, Some(0)).unwrap_or_else(|error| panic!("{call}: {error}"));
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
