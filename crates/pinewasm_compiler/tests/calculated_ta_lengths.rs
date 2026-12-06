#![allow(dead_code, unused_imports)]
//! TA lengths calculated from int inputs (`n + 1`, `n * 2`, an alias, a
//! helper or library parameter) follow the selected input values, on the
//! chart and inside `request.security()` on the chart's own symbol. A
//! request for another symbol keeps the defaults, its host selector and
//! `W0010`.

use pinewasm_compiler::{
    compile, compile_and_run_with_libraries, compile_with_libraries, CompileOptions, InputValue,
    MarketData, Program, RunOptions, RunResult, Value,
};

fn market() -> MarketData {
    let close: Vec<f64> = (0..360)
        .map(|i| {
            100.0 + (i as f64 / 24.0).sin() * 8.0 + (i as f64 / 7.0).cos() * 3.0 + i as f64 * 0.01
        })
        .collect();
    MarketData {
        open: close.iter().map(|x| x - 0.5).collect(),
        high: close
            .iter()
            .map(|x| x + 1.0 + (x / 3.0).sin().abs())
            .collect(),
        low: close
            .iter()
            .map(|x| x - 1.0 - (x / 5.0).cos().abs())
            .collect(),
        volume: (0..close.len())
            .map(|i| 1000.0 + (i % 17) as f64 * 10.0)
            .collect(),
        time: (0..close.len())
            .map(|i| 1_704_067_200_000 + i as i64 * 14_400_000)
            .collect(),
        timeframe: "240".into(),
        close,
        ..MarketData::default()
    }
}

fn run_with(source: &str, libraries: &[(String, String)], selected: &[(u32, i64)]) -> RunResult {
    let mut options = RunOptions::default();
    for (input, value) in selected {
        options.inputs.insert(*input, InputValue::Int(*value));
    }
    compile_and_run_with_libraries(
        source,
        libraries,
        &market(),
        CompileOptions::default(),
        &options,
    )
}

fn run(source: &str, selected: &[(u32, i64)]) -> RunResult {
    run_with(source, &[], selected)
}

fn warnings(result: &RunResult, code: &str) -> usize {
    result
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code.as_deref() == Some(code))
        .count()
}

/// The values of every plot of a successful run.
fn plots(result: &RunResult) -> Vec<Vec<Value>> {
    let compile = result.compile.as_ref().expect("compiled");
    assert!(compile.success, "{:?}", result.diagnostics);
    assert!(
        result.runtime_errors.is_empty(),
        "{:?}",
        result.runtime_errors
    );
    result
        .plots
        .iter()
        .map(|plot| plot.values.clone())
        .collect()
}

fn has_values(values: &[Value]) -> bool {
    values
        .iter()
        .any(|value| !matches!(value, Value::Na) && *value != Value::Float(0.0))
}

fn program(source: &str) -> Program {
    program_with(source, &[])
}

fn program_with(source: &str, libraries: &[(String, String)]) -> Program {
    let compiled = compile_with_libraries(source, libraries, CompileOptions::default());
    assert!(compiled.success, "{:?}", compiled.diagnostics);
    compiled.program.expect("program")
}

fn script(prelude: &str, body: &str) -> String {
    format!("//@version=6\nindicator(\"calculated length\")\nn = input.int(10, minval=1)\n{prelude}{body}\n")
}

/// A length form: how the script writes the length, plus the length it
/// gives at `n = 10` and at `n = 20`.
struct Form {
    name: &'static str,
    prelude: &'static str,
    length: &'static str,
    helper: bool,
    default: i64,
    selected: i64,
}

const FORMS: &[Form] = &[
    Form {
        name: "n + 1",
        prelude: "",
        length: "n + 1",
        helper: false,
        default: 11,
        selected: 21,
    },
    Form {
        name: "n * 2",
        prelude: "",
        length: "n * 2",
        helper: false,
        default: 20,
        selected: 40,
    },
    Form {
        name: "n % 7 + 1",
        prelude: "",
        length: "n % 7 + 1",
        helper: false,
        default: 4,
        selected: 7,
    },
    Form {
        name: "+n",
        prelude: "",
        length: "+n",
        helper: false,
        default: 10,
        selected: 20,
    },
    Form {
        name: "alias",
        prelude: "m = n + 1\n",
        length: "m",
        helper: false,
        default: 11,
        selected: 21,
    },
    Form {
        name: "helper",
        prelude: "",
        length: "n + 1",
        helper: true,
        default: 11,
        selected: 21,
    },
];

/// Check one call template (`LEN` marks the length) in every form: the
/// default run equals the literal default length, the selected run equals
/// the literal selected length and differs from the default, and no
/// `W0010` is reported.
fn assert_follows(template: &str, wrap: impl Fn(&str) -> String) {
    for form in FORMS {
        let call = template.replace("LEN", if form.helper { "l" } else { form.length });
        let (prelude, body) = if form.helper {
            (
                format!("{}h(simple int l) => {}\n", form.prelude, wrap(&call)),
                format!("plot(h({}))", form.length),
            )
        } else {
            (form.prelude.to_string(), format!("plot({})", wrap(&call)))
        };
        let source = script(&prelude, &body);
        let literal = |length: i64| {
            script(
                "",
                &format!(
                    "plot({})",
                    wrap(&template.replace("LEN", &length.to_string()))
                ),
            )
        };
        let at_default = run(&source, &[]);
        let at_selected = run(&source, &[(0, 20)]);
        assert_eq!(
            warnings(&at_default, "W0010"),
            0,
            "{template} {}: {:?}",
            form.name,
            at_default.diagnostics
        );
        let default_literal = plots(&run(&literal(form.default), &[]));
        let selected_literal = plots(&run(&literal(form.selected), &[]));
        assert!(
            has_values(&selected_literal[0]),
            "{template} {}: the reference has values",
            form.name
        );
        assert_ne!(
            default_literal, selected_literal,
            "{template} {}: the lengths must give different results",
            form.name
        );
        assert_eq!(
            plots(&at_default),
            default_literal,
            "{template} {} at the default",
            form.name
        );
        assert_eq!(
            plots(&at_selected),
            selected_literal,
            "{template} {} with n = 20",
            form.name
        );
    }
}

const CHART_CALLS: &[&str] = &[
    "ta.sma(close, LEN)",
    "ta.rsi(close, LEN)",
    "ta.wma(close, LEN)",
    "ta.highest(high, LEN)",
    "ta.lowest(low, LEN)",
    "ta.change(close, LEN)",
    "ta.atr(LEN)",
    "ta.stdev(close, LEN)",
    "math.sum(close, LEN)",
];

#[test]
fn calculated_lengths_follow_the_selected_input() {
    for call in CHART_CALLS {
        assert_follows(call, |call| call.to_string());
    }
}

#[test]
fn request_security_calculated_lengths_follow_the_selected_input() {
    for call in [
        "ta.sma(close, LEN)",
        "ta.ema(close, LEN)",
        "ta.rsi(close, LEN)",
        "ta.atr(LEN)",
    ] {
        assert_follows(call, |call| {
            format!("request.security(syminfo.tickerid, \"1D\", {call})")
        });
    }
}

#[test]
fn request_atr_follows_a_direct_input() {
    let source = script(
        "",
        "plot(request.security(syminfo.tickerid, \"1D\", ta.atr(n)))",
    );
    let literal = |length: i64| {
        script(
            "",
            &format!("plot(request.security(syminfo.tickerid, \"1D\", ta.atr({length})))"),
        )
    };
    let default = run(&source, &[]);
    assert_eq!(warnings(&default, "W0010"), 0, "{:?}", default.diagnostics);
    assert_eq!(plots(&default), plots(&run(&literal(10), &[])));
    let selected = plots(&run(&source, &[(0, 20)]));
    assert_eq!(selected, plots(&run(&literal(20), &[])));
    assert_ne!(selected, plots(&run(&literal(10), &[])));
}
