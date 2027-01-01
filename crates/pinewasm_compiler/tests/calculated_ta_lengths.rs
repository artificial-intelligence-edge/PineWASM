//! TA lengths calculated from int inputs (`n + 1`, `n * 2`,
//! `math.max(n, 1)`, `nz(n)`, an alias, a helper or library parameter)
//! follow the selected input values, on the chart and inside
//! `request.security()` on the chart's own symbol. A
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
    Form {
        name: "math.max(nz(n, 0), 1)",
        prelude: "",
        length: "math.max(nz(n, 0), 1)",
        helper: false,
        default: 10,
        selected: 20,
    },
    Form {
        name: "math.max(n, 12)",
        prelude: "",
        length: "math.max(n, 12)",
        helper: false,
        default: 12,
        selected: 20,
    },
    Form {
        name: "math.min(n, 15)",
        prelude: "",
        length: "math.min(n, 15)",
        helper: false,
        default: 10,
        selected: 15,
    },
    Form {
        name: "nz(n) + 1",
        prelude: "",
        length: "nz(n) + 1",
        helper: false,
        default: 11,
        selected: 21,
    },
    Form {
        name: "guarded alias",
        prelude: "int m = math.max(nz(n, 0), 1)\n",
        length: "m",
        helper: false,
        default: 10,
        selected: 20,
    },
    Form {
        name: "guarded helper",
        prelude: "",
        length: "math.max(n, 1)",
        helper: true,
        default: 10,
        selected: 20,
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
        assert_follows(call, ToString::to_string);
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

#[test]
fn request_atr_of_a_negated_input_keeps_the_default_and_warns() {
    let source = "//@version=6\nindicator(\"negated\")\nn = input.int(-14)\nplot(request.security(syminfo.tickerid, \"1D\", ta.atr(-n)))\n";
    let literal = |length: i64| {
        format!(
            "//@version=6\nindicator(\"negated\")\nplot(request.security(syminfo.tickerid, \"1D\", ta.atr({length})))\n"
        )
    };
    let result = compiled(source);
    assert!(result.success, "{:?}", result.diagnostics);
    assert_eq!(codes(&result), vec!["W0010"]);
    let warning = &result.diagnostics[0];
    assert!(
        warning
            .labels
            .iter()
            .all(|label| !label.message.contains("another symbol")),
        "{warning:?}"
    );
    let program = result.program.as_ref().unwrap();
    assert!(program.ta_input_formulas.is_empty());
    assert!(inline_formulas(program).is_empty());
    let default = plots(&run(&literal(14), &[]));
    assert_eq!(plots(&run(source, &[])), default);
    assert_eq!(plots(&run(source, &[(0, -20)])), default);
}

fn compiled(source: &str) -> pinewasm_compiler::CompileResult {
    compile(
        source,
        CompileOptions {
            emit_csil: true,
            ..CompileOptions::default()
        },
    )
}

fn codes(result: &pinewasm_compiler::CompileResult) -> Vec<String> {
    result
        .diagnostics
        .iter()
        .filter_map(|diagnostic| diagnostic.code.clone())
        .collect()
}

/// The host series selectors of every `request.security` expression the
/// program reads from another symbol.
fn selectors(result: &pinewasm_compiler::CompileResult) -> Vec<String> {
    let text = result.csil_text.as_deref().expect("CSIL text");
    text.split(|c: char| c.is_whitespace() || c == '"')
        .filter(|word| word.starts_with("security_expression") && word.contains('/'))
        .map(|word| word.trim_end_matches(',').to_string())
        .collect()
}

fn abi(program: &Program) -> u32 {
    program.header.runtime_abi_version
}

/// Every inline request formula in the program's serialized code.
fn inline_formulas(program: &Program) -> Vec<serde_json::Value> {
    fn walk(value: &serde_json::Value, out: &mut Vec<serde_json::Value>) {
        match value {
            serde_json::Value::Object(map) => {
                if let Some(formula) = map.get("TaFormula") {
                    out.push(formula.clone());
                }
                for value in map.values() {
                    walk(value, out);
                }
            }
            serde_json::Value::Array(items) => items.iter().for_each(|item| walk(item, out)),
            _ => {}
        }
    }
    // `code` only: a function's pre-optimization budget reference holds a
    // second copy of the same request trees.
    let mut out = Vec::new();
    for function in &program.functions {
        walk(
            &serde_json::to_value(&function.code).expect("code serializes"),
            &mut out,
        );
    }
    out
}

fn runtime_error(result: &RunResult) -> String {
    assert!(
        result
            .compile
            .as_ref()
            .is_some_and(|compile| compile.success),
        "{:?}",
        result.diagnostics
    );
    let error = result
        .runtime_errors
        .first()
        .unwrap_or_else(|| panic!("expected a run error"));
    assert_eq!(
        error.kind,
        pinewasm_compiler::RuntimeErrorKind::InvalidTaLength,
        "{error:?}"
    );
    error.message.clone()
}

const EXTERNAL_PRELUDE: &str = "t = input.timeframe(\"1D\")\nk = input.int(-14)\n";

#[test]
fn external_symbol_calculated_lengths_keep_the_default_and_warn() {
    const SEL: &str = "security_expression/MARKET:ACME/1D/gaps_off/lookahead_off/";
    // (request, expected codes, expected selector, expected runtime ABI)
    let rows: &[(&str, &[&str], Option<String>, u32)] = &[
        (
            "request.security(\"MARKET:ACME\", \"1D\", ta.sma(close, n + 1))",
            &["W0010"],
            Some(format!("{SEL}t6:ta.sma:11(s5:close)")),
            0,
        ),
        (
            "request.security(\"MARKET:ACME\", \"1D\", ta.sma(close, n * 2))",
            &["W0010"],
            Some(format!("{SEL}t6:ta.sma:20(s5:close)")),
            0,
        ),
        (
            "request.security(\"MARKET:ACME\", \"1D\", ta.rsi(close, n + 1))",
            &["W0010"],
            Some(format!("{SEL}t6:ta.rsi:11(s5:close)")),
            0,
        ),
        (
            "request.security(\"MARKET:ACME\", \"1D\", ta.sma(close, +n))",
            &["W0010"],
            Some(format!("{SEL}t6:ta.sma:10(s5:close)")),
            0,
        ),
        (
            "request.security(\"MARKET:ACME\", \"1D\", ta.change(close, +n))",
            &["W0010"],
            Some(format!("{SEL}t9:ta.change:10(s5:close)")),
            0,
        ),
        (
            "request.security(\"MARKET:ACME\", timeframe.period, ta.sma(close, n + 1))",
            &["W0010"],
            Some(
                "security_expression_chart/MARKET:ACME/gaps_off/lookahead_off/t6:ta.sma:11(s5:close)"
                    .to_string(),
            ),
            0,
        ),
        (
            "request.security(\"MARKET:ACME\", t, ta.sma(close, n + 1))",
            &["W0010"],
            Some(
                "security_expression_input/1/MARKET:ACME/gaps_off/lookahead_off/t6:ta.sma:11(s5:close)"
                    .to_string(),
            ),
            0,
        ),
        (
            "request.security(\"MARKET:ACME\", t, ta.sma(close, +n))",
            &["W0010"],
            Some(
                "security_expression_input/1/MARKET:ACME/gaps_off/lookahead_off/t6:ta.sma:10(s5:close)"
                    .to_string(),
            ),
            0,
        ),
        // A direct ATR input keeps its binding row and its selector as
        // before, and now reports that the request keeps the default.
        (
            "request.security(\"MARKET:ACME\", \"1D\", ta.atr(n))",
            &["W0010"],
            Some(format!("{SEL}t6:ta.atr:10(c0000000000000000)")),
            1,
        ),
        // A negated direct ATR input keeps its default as before, and now
        // reports it.
        (
            "request.security(\"MARKET:ACME\", \"1D\", ta.atr(-k))",
            &["W0010"],
            Some(format!("{SEL}t6:ta.atr:14(c0000000000000000)")),
            1,
        ),
        // Direct inputs on another symbol stay errors.
        (
            "request.security(\"MARKET:ACME\", \"1D\", ta.sma(close, n))",
            &["E0244"],
            None,
            0,
        ),
        (
            "request.security(\"MARKET:ACME\", \"1D\", ta.sma(close, -(-n)))",
            &["E0244"],
            None,
            0,
        ),
        (
            "request.security(\"MARKET:ACME\", \"1D\", ta.rsi(close, +n))",
            &["E0244"],
            None,
            0,
        ),
    ];
    for (request, expected_codes, selector, expected_abi) in rows {
        let source = script(EXTERNAL_PRELUDE, &format!("plot({request})"));
        let result = compiled(&source);
        assert_eq!(&codes(&result), expected_codes, "{request}");
        match selector {
            Some(selector) => {
                assert!(result.success, "{request}: {:?}", result.diagnostics);
                assert_eq!(selectors(&result), vec![selector.clone()], "{request}");
                let program = result.program.as_ref().expect("program");
                assert!(program.ta_input_formulas.is_empty(), "{request}");
                assert!(inline_formulas(program).is_empty(), "{request}");
                assert_eq!(abi(program), *expected_abi, "{request}");
                if *expected_abi == 0 {
                    assert!(program.ta_input_bindings.is_empty(), "{request}");
                }
                if expected_codes.contains(&"W0010") {
                    let warning = result
                        .diagnostics
                        .iter()
                        .find(|diagnostic| diagnostic.code.as_deref() == Some("W0010"))
                        .unwrap();
                    assert!(
                        warning
                            .labels
                            .iter()
                            .any(|label| label.message.contains("another symbol")),
                        "{request}: {}",
                        warning.message
                    );
                }
            }
            None => assert!(!result.success, "{request}"),
        }
    }
}

/// The symbol that an input selects can be the chart's or another one. The host's
/// series of another one keeps the default, with `W0010`. On the chart's bars the
/// length follows the selected input.
#[test]
fn a_request_for_a_symbol_input_follows_on_the_charts_bars() {
    let source = |symbol: &str| {
        script(
            "s = input.symbol(\"\")\n",
            &format!("plot(request.security({symbol}, \"1D\", ta.sma(close, n + 1)))"),
        )
    };
    let result = compiled(&source("s"));
    assert!(result.success, "{:?}", result.diagnostics);
    assert_eq!(codes(&result), vec!["W0010"]);
    assert_eq!(
        selectors(&result),
        vec!["security_expression//1D/gaps_off/lookahead_off/t6:ta.sma:11(s5:close)"]
    );
    let program = result.program.as_ref().unwrap();
    assert_eq!(inline_formulas(program).len(), 1);
    assert_eq!(abi(program), 6);
    let selected = |selected: &[(u32, i64)]| {
        let own = plots(&run(&source("s"), selected));
        assert_eq!(own, plots(&run(&source("syminfo.tickerid"), selected)));
        assert!(has_values(&own[0]));
        own
    };
    assert_ne!(selected(&[]), selected(&[(0, 3)]));
}

#[test]
fn external_symbol_helper_prefix_formula_is_dropped_and_warns() {
    let source = script(
        "f() =>\n    m = n + 1\n    ta.sma(close, m)\n",
        "plot(request.security(\"MARKET:ACME\", \"1D\", f()))",
    );
    let result = compiled(&source);
    assert!(result.success, "{:?}", result.diagnostics);
    assert_eq!(codes(&result), vec!["W0010"]);
    assert_eq!(
        selectors(&result),
        vec!["security_expression/MARKET:ACME/1D/gaps_off/lookahead_off/t6:ta.sma:11(s5:close)"]
    );
    let program = result.program.as_ref().unwrap();
    assert!(program.ta_input_bindings.is_empty());
    assert!(program.ta_input_formulas.is_empty());
    assert_eq!(abi(program), 0);
    pinewasm_csil::validate(program).expect("valid program");
}

/// A request leaves out what its result does not read. A call that it leaves
/// out needs no length, so it must not hold the program to one.
#[test]
fn a_requested_helper_may_have_an_unused_call_with_an_input_length() {
    for call in [
        "ta.sma(p, n)",
        "ta.sma(p, n + 1)",
        "ta.change(p, n)",
        "ta.change(p, math.max(n, 2))",
        "ta.ema(p, n)",
        "g(p)",
    ] {
        for (result, request) in [
            ("p + 1", "plot(request.security(SYMBOL, \"1D\", f(close)))"),
            (
                "ta.sma(p, n)",
                "plot(request.security(SYMBOL, \"1D\", f(close)))",
            ),
            (
                "[p, p * 2]",
                "[a, b] = request.security(SYMBOL, \"1D\", f(close))\nplot(a + b)",
            ),
        ] {
            let source = |line: &str, symbol: &str| {
                script(
                    &format!("g(p) =>\n    ta.sma(p, n)\nf(p) =>\n{line}    {result}\n"),
                    &request.replace("SYMBOL", symbol),
                )
            };
            let line = format!("    unused = {call}\n");
            let own = "syminfo.tickerid";
            for selected in [&[][..], &[(0, 20)][..]] {
                let values = plots(&run(&source(&line, own), selected));
                assert!(has_values(&values[0]), "{call}, {result}");
                let without = plots(&run(&source("", own), selected));
                assert_eq!(values, without, "{call}, {result}");
            }
            // A request for another symbol cannot use an input length, but a call
            // that it leaves out does not count as a use. A symbol that the run works
            // out can be another one. Here it turns out to be the chart's.
            let worked_out = "input.symbol(\"\")";
            for symbol in ["\"MARKET:ACME\"", worked_out] {
                let other = compiled(&source(&line, symbol));
                let without = compiled(&source("", symbol));
                let accepted = result != "ta.sma(p, n)";
                assert_eq!(other.success, accepted, "{symbol}, {call}, {result}");
                assert_eq!(without.success, accepted, "{symbol}, {result}");
                if accepted {
                    assert_eq!(selectors(&other), selectors(&without), "{call}, {result}");
                }
                if accepted && symbol == worked_out {
                    let values = plots(&run(&source(&line, symbol), &[]));
                    assert!(has_values(&values[0]), "{call}, {result}");
                    assert_eq!(values, plots(&run(&source("", own), &[])), "{call}");
                }
            }
        }
    }
}

/// The same holds for a request that reads its symbol or timeframe each time that
/// it runs, and that can only give a price.
#[test]
fn a_price_of_a_changing_feed_may_come_from_a_helper_with_an_unused_input_length() {
    let day = "close > open ? \"1D\" : \"1W\"";
    let feed = "bar_index % 2 == 0 ? \"MARKET:ACME\" : syminfo.tickerid";
    for call in ["ta.sma(p, n)", "ta.sma(p, n + 1)", "ta.change(p, n)"] {
        for (symbol, timeframe) in [("syminfo.tickerid", day), (feed, "\"1D\""), (feed, day)] {
            let source = |line: &str| {
                script(
                    &format!("f(p) =>\n{line}    p\n"),
                    &format!("plot(request.security({symbol}, {timeframe}, f(close)))"),
                )
            };
            let result = plots(&run(&source(&format!("    unused = {call}\n")), &[]));
            // The market has no bars of the other symbol.
            assert!(has_values(&result[0]) || symbol == feed, "{call}");
            let without = plots(&run(&source(""), &[]));
            assert_eq!(result, without, "{call}, {symbol}, {timeframe}");
        }
    }
}

/// The variables of a library are the chart's own code. A request that is the
/// first to use the library leaves out no call of theirs.
#[test]
fn a_library_that_a_request_uses_first_keeps_its_input_lengths() {
    let library = "//@version=6\nlibrary(\"CalcLib\")\nn = input.int(3, minval=1)\nfloat mean = ta.sma(close, n)\nexport level() => mean\nexport twice(float p) =>\n    unused = ta.sma(p, n)\n    p * 2\n";
    let libraries = vec![("me/CalcLib/1".to_string(), library.to_string())];
    let source = |first: &str| {
        format!(
            "//@version=6\nindicator(\"library first\")\nimport me/CalcLib/1 as L\nx = {first}\nplot(L.level())\n"
        )
    };
    let requested = source("request.security(syminfo.tickerid, \"1D\", L.twice(close))");
    let mut found = Vec::new();
    for selected in [&[][..], &[(0, 9)][..]] {
        let values = plots(&run_with(&requested, &libraries, selected));
        let expected = plots(&run_with(&source("0"), &libraries, selected));
        assert_eq!(values, expected);
        found.push(values);
    }
    assert_ne!(found[0], found[1]);
}

/// A chart call and a request for another symbol reach one target through
/// an alias or a helper parameter: the chart call follows the selected
/// input, the request keeps the default, its selector and `W0010`.
#[test]
fn a_chart_site_shared_with_an_external_request_follows() {
    const SEL: &str = "security_expression/MARKET:ACME/1D/gaps_off/lookahead_off/";
    for (prelude, body, call, func) in [
        (
            "x = ta.sma(close, n + 1)\n",
            "plot(x)\nplot(request.security(\"MARKET:ACME\", \"1D\", x))",
            "ta.sma(close, LEN)",
            "ta.sma",
        ),
        (
            "h(float v) => v + request.security(\"MARKET:ACME\", \"1D\", v)\n",
            "plot(h(ta.sma(close, n + 1)))",
            "ta.sma(close, LEN)",
            "ta.sma",
        ),
        (
            "x = ta.rsi(close, n + 1)\n",
            "plot(x)\nplot(request.security(\"MARKET:ACME\", \"1D\", x))",
            "ta.rsi(close, LEN)",
            "ta.rsi",
        ),
        (
            "h(float v) => v + request.security(\"MARKET:ACME\", \"1D\", v)\n",
            "plot(h(ta.rsi(close, n + 1)))",
            "ta.rsi(close, LEN)",
            "ta.rsi",
        ),
    ] {
        let source = script(prelude, body);
        let result = compiled(&source);
        assert!(result.success, "{source}: {:?}", result.diagnostics);
        assert_eq!(codes(&result), vec!["W0010"], "{source}");
        let warning = &result.diagnostics[0];
        assert!(
            warning
                .labels
                .iter()
                .any(|label| label.message.contains("another symbol")),
            "{source}: {warning:?}"
        );
        assert_eq!(
            selectors(&result),
            vec![format!("{SEL}t6:{func}:11(s5:close)")],
            "{source}"
        );
        let program = result.program.as_ref().unwrap();
        assert_eq!(program.ta_input_bindings.len(), 1, "{source}");
        assert_eq!(program.ta_input_formulas.len(), 1, "{source}");
        assert_eq!(
            program.ta_input_bindings[0].target,
            program.ta_input_formulas[0].target
        );
        assert_eq!(abi(program), 3, "{source}");
        pinewasm_csil::validate(program).expect("valid program");
        if prelude.starts_with("x =") {
            // The chart plot follows; the request plot reads a host series
            // that this harness does not supply.
            let literal = |length: i64| {
                let reference = script(
                    "",
                    &format!("plot({})", call.replace("LEN", &length.to_string())),
                );
                plots(&run(&reference, &[]))[0].clone()
            };
            let at_default = run(&source, &[]);
            let at_selected = run(&source, &[(0, 20)]);
            assert_eq!(at_default.plots[0].values, literal(11), "{source}");
            assert_eq!(at_selected.plots[0].values, literal(21), "{source}");
            assert_ne!(literal(11), literal(21));
        }
    }
}

#[test]
fn a_chart_site_shared_with_a_same_feed_request_follows() {
    let source = script(
        "x = ta.sma(close, n + 1)\n",
        "plot(x)\nplot(request.security(syminfo.tickerid, \"1D\", x))",
    );
    let literal = |length: i64| {
        script(
            &format!("x = ta.sma(close, {length})\n"),
            "plot(x)\nplot(request.security(syminfo.tickerid, \"1D\", x))",
        )
    };
    let result = compiled(&source);
    assert!(result.success, "{:?}", result.diagnostics);
    assert!(codes(&result).is_empty(), "{:?}", result.diagnostics);
    let program = result.program.clone().unwrap();
    assert_eq!(program.ta_input_bindings.len(), 1);
    assert_eq!(program.ta_input_formulas.len(), 1);
    let target = serde_json::to_value(program.ta_input_formulas[0].target).unwrap();
    let ops = serde_json::to_value(&program.ta_input_formulas[0].ops).unwrap();
    let inline = inline_formulas(&program);
    assert_eq!(inline.len(), 1);
    assert_eq!(inline[0]["binding_target"], target);
    assert_eq!(inline[0]["ops"], ops);
    assert_eq!(abi(&program), 3);
    pinewasm_csil::validate(&program).expect("valid program");
    assert_eq!(plots(&run(&source, &[])), plots(&run(&literal(11), &[])));
    assert_eq!(
        plots(&run(&source, &[(0, 20)])),
        plots(&run(&literal(21), &[]))
    );

    // Inline ops that differ from the table row are rejected.
    let mut json = serde_json::to_value(&program).unwrap();
    fn mutate(value: &mut serde_json::Value) -> bool {
        match value {
            serde_json::Value::Object(map) => {
                if let Some(formula) = map.get_mut("TaFormula") {
                    formula["ops"][1] = serde_json::json!({ "Const": 2 });
                    return true;
                }
                map.values_mut().any(mutate)
            }
            serde_json::Value::Array(items) => items.iter_mut().any(mutate),
            _ => false,
        }
    }
    assert!(mutate(&mut json["functions"]));
    let mutated: Program = serde_json::from_value(json).unwrap();
    assert!(pinewasm_csil::validate(&mutated).is_err());
}

#[test]
fn a_direct_atr_shared_with_an_external_request_keeps_its_binding() {
    let source = script(
        "a = ta.atr(n)\n",
        "plot(a)\nplot(request.security(\"MARKET:ACME\", \"1D\", a))",
    );
    let result = compiled(&source);
    assert!(result.success, "{:?}", result.diagnostics);
    assert_eq!(codes(&result), vec!["W0010"]);
    assert_eq!(
        selectors(&result),
        vec![
            "security_expression/MARKET:ACME/1D/gaps_off/lookahead_off/t6:ta.atr:10(c0000000000000000)"
        ]
    );
    let program = result.program.as_ref().unwrap();
    assert_eq!(program.ta_input_bindings.len(), 1);
    assert!(program.ta_input_formulas.is_empty());
    assert_eq!(abi(program), 1);
    let literal =
        |length: i64| plots(&run(&script("", &format!("plot(ta.atr({length}))")), &[]))[0].clone();
    assert_eq!(run(&source, &[(0, 20)]).plots[0].values, literal(20));
    assert_ne!(literal(10), literal(20));
}

#[test]
fn unary_plus_on_a_state_target_keeps_its_direct_binding() {
    let program = program(&script("", "plot(ta.rsi(close, +n))"));
    assert_eq!(program.ta_input_bindings.len(), 1);
    assert!(program.ta_input_formulas.is_empty());
    assert_eq!(abi(&program), 1);
    // `ta.sma(close, +n)` takes the one-input formula route.
    let program = self::program(&script("", "plot(ta.sma(close, +n))"));
    assert_eq!(program.ta_input_formulas.len(), 1);
    assert_eq!(
        program.ta_input_formulas[0].ops,
        vec![pinewasm_compiler::TaFormulaOp::Input(0)]
    );
    assert_eq!(abi(&program), 3);
}

#[test]
fn formula_programs_pass_validation() {
    for body in [
        "plot(ta.sma(close, n + 1))",
        "plot(ta.rsi(close, n * 2))",
        "plot(request.security(syminfo.tickerid, \"1D\", ta.sma(close, n * 2)))",
        "plot(request.security(syminfo.tickerid, \"1D\", ta.ema(close, n + 1)))",
        "plot(request.security(syminfo.tickerid, \"1D\", ta.atr(n + 1)))",
    ] {
        let program = program(&script("", body));
        assert_eq!(abi(&program), 3, "{body}");
        pinewasm_csil::validate(&program).unwrap_or_else(|errors| panic!("{body}: {errors:?}"));
    }
}

/// Lowering under per-pass translation validation (what
/// `PINEWASM_VALIDATE_PASSES=1` turns on) accepts every optimization pass on
/// programs with calculated lengths and gives the same program as ordinary
/// lowering: chart sites, same-symbol request sites (with and without a binding
/// target), an alias and a helper parameter.
#[test]
fn formula_programs_pass_translation_validation() {
    let cases = [
        script("", "plot(ta.sma(close, n + 1))"),
        script("", "plot(ta.rsi(close, n * 2))\nplot(ta.atr(n % 7 + 1))"),
        script(
            "",
            "plot(request.security(syminfo.tickerid, \"1D\", ta.sma(close, n * 2)))",
        ),
        script(
            "",
            "plot(request.security(syminfo.tickerid, \"1D\", ta.ema(close, n + 1)))",
        ),
        script(
            "",
            "plot(request.security(syminfo.tickerid, \"1D\", ta.atr(n + 1)))",
        ),
        script("m = n + 1\n", "plot(ta.sma(close, m))"),
        script(
            "m = n * 2\n",
            "plot(request.security(syminfo.tickerid, \"1D\", ta.wma(close, m)))",
        ),
        script(
            "h(simple int l) => ta.sma(close, l)\n",
            "plot(h(n + 1))\nplot(h(n * 2))",
        ),
        script(
            "h(simple int l) => request.security(syminfo.tickerid, \"1D\", ta.sma(close, l))\n",
            "plot(h(n + 1))",
        ),
    ];
    for source in &cases {
        let validated = compile(
            source,
            CompileOptions {
                validate_passes: true,
                ..CompileOptions::default()
            },
        );
        assert!(validated.success, "{source}: {:?}", validated.diagnostics);
        let validated = validated.program.expect("program");
        assert_eq!(abi(&validated), 3, "{source}");
        assert_eq!(validated, program(source), "{source}");
    }
}

#[test]
fn request_formula_needs_abi_3() {
    // The requested dynamic EMA has no binding target: its formula lives
    // only in the request expression.
    let program = program(&script(
        "",
        "plot(request.security(syminfo.tickerid, \"1D\", ta.ema(close, n + 1)))",
    ));
    assert!(program.ta_input_formulas.is_empty());
    let inline = inline_formulas(&program);
    assert_eq!(inline.len(), 1);
    assert!(inline[0]["binding_target"].is_null());
    assert_eq!(abi(&program), 3);
    pinewasm_csil::validate(&program).expect("valid program");
    for lower in [0, 1, 2] {
        let mut forced = program.clone();
        forced.header.runtime_abi_version = lower;
        assert!(pinewasm_csil::validate(&forced).is_err(), "ABI {lower}");
    }
}

#[test]
fn calculated_lengths_from_two_inputs_follow_both() {
    let source = |length: &str| {
        format!(
            "//@version=6\nindicator(\"two inputs\")\na = input.int(10)\nb = input.int(3)\nplot(ta.sma(close, {length}))\n"
        )
    };
    for (formula, value) in [
        ("a + b", (|a: i64, b: i64| a + b) as fn(i64, i64) -> i64),
        ("a * b - 1", |a, b| a * b - 1),
    ] {
        let calculated = source(formula);
        let result = run(&calculated, &[]);
        assert_eq!(warnings(&result, "W0010"), 0, "{:?}", result.diagnostics);
        for (selected, a, b) in [
            (&[][..], 10, 3),
            (&[(0, 20)][..], 20, 3),
            (&[(1, 7)][..], 10, 7),
        ] {
            assert_eq!(
                plots(&run(&calculated, selected)),
                plots(&run(&source(&value(a, b).to_string()), &[])),
                "{formula} at a = {a}, b = {b}"
            );
        }
    }
    let message = runtime_error(&run(&source("a + b"), &[(0, 0), (1, 0)]));
    assert!(message.contains("inputs {0, 1}"), "{message}");
}

#[test]
fn a_reassigned_alias_is_not_frozen() {
    for reassign in [
        "if bar_index >= 0\n    m := m + 1\n",
        "for i = 0 to 0\n    m := m + 1\n",
    ] {
        let source = script(&format!("m = n + 1\n{reassign}"), "plot(ta.sma(close, m))");
        let result = run(&source, &[(0, 20)]);
        assert_eq!(warnings(&result, "W0010"), 0, "{:?}", result.diagnostics);
        assert!(program(&source).ta_input_formulas.is_empty());
        assert_eq!(
            plots(&result),
            plots(&run(&script("", "plot(ta.sma(close, 22))"), &[]))
        );
        let rsi = compiled(&script(
            &format!("m = n + 1\n{reassign}"),
            "plot(ta.rsi(close, m))",
        ));
        assert!(!rsi.success);
        assert!(
            codes(&rsi).contains(&"E0219".to_string()),
            "{:?}",
            rsi.diagnostics
        );
    }
}

#[test]
fn a_shadowed_name_uses_the_inner_binding() {
    let source = script("g(simple int n) => ta.sma(close, n + 1)\n", "plot(g(5))");
    let result = run(&source, &[(0, 20)]);
    assert_eq!(warnings(&result, "W0010"), 0, "{:?}", result.diagnostics);
    let program = program(&source);
    assert!(program.ta_input_bindings.is_empty());
    assert!(program.ta_input_formulas.is_empty());
    assert_eq!(
        plots(&result),
        plots(&run(&script("", "plot(ta.sma(close, 6))"), &[]))
    );
}

#[test]
fn one_alias_feeds_two_targets() {
    let source = script(
        "m = n + 1\n",
        "plot(ta.sma(close, m))\nplot(ta.rsi(close, m))",
    );
    let program = program(&source);
    assert_eq!(program.ta_input_bindings.len(), 2);
    assert_eq!(program.ta_input_formulas.len(), 2);
    assert_ne!(
        program.ta_input_formulas[0].target,
        program.ta_input_formulas[1].target
    );
    pinewasm_csil::validate(&program).expect("valid program");
    assert_eq!(
        plots(&run(&source, &[(0, 20)])),
        plots(&run(
            &script("", "plot(ta.sma(close, 21))\nplot(ta.rsi(close, 21))"),
            &[]
        ))
    );
}

#[test]
fn one_helper_two_call_sites() {
    let source = script(
        "h(simple int l) => ta.sma(close, l)\n",
        "plot(h(n + 1))\nplot(h(n * 2))",
    );
    assert_eq!(
        plots(&run(&source, &[(0, 20)])),
        plots(&run(
            &script("", "plot(ta.sma(close, 21))\nplot(ta.sma(close, 40))"),
            &[]
        ))
    );
    assert_eq!(
        plots(&run(&source, &[])),
        plots(&run(
            &script("", "plot(ta.sma(close, 11))\nplot(ta.sma(close, 20))"),
            &[]
        ))
    );
}

#[test]
fn a_float_input_in_int_arithmetic_is_not_frozen() {
    let float_script = |body: &str| {
        format!("//@version=6\nindicator(\"float input\")\nf = input.float(10.0)\n{body}\n")
    };
    let source = float_script("plot(ta.sma(close, int(f) * 2))");
    let result = compiled(&source);
    assert!(result.success, "{:?}", result.diagnostics);
    assert!(codes(&result).is_empty(), "{:?}", result.diagnostics);
    assert!(result.program.unwrap().ta_input_formulas.is_empty());
    let rejected = compiled(&float_script("plot(ta.rsi(close, f * 2))"));
    assert!(codes(&rejected).contains(&"E0219".to_string()));
}

#[test]
fn a_series_parameter_forwarding_a_direct_input_preserves_the_length_guard() {
    for func in ["wma", "ema", "hma", "rma"] {
        let source = format!(
            "//@version=6\nindicator('Guarded length')\nn = input.int(0)\n\
             f(series int len) => len >= 2 ? ta.{func}(close, len) : close\nplot(f(n))\n"
        );
        let reference = plots(&run(
            &script("", &format!("plot(close)\nplot(ta.{func}(close, 3))")),
            &[],
        ));
        assert_eq!(plots(&run(&source, &[]))[0], reference[0], "{func}");
        assert_eq!(plots(&run(&source, &[(0, 3)]))[0], reference[1], "{func}");
        let enabled = source.replace("input.int(0)", "input.int(3)");
        assert_eq!(plots(&run(&enabled, &[(0, 0)]))[0], reference[0], "{func}");
        let inline = source
            .replace("n = input.int(0)\n", "")
            .replace("f(n)", "f(input.int(0))");
        assert_eq!(plots(&run(&inline, &[]))[0], reference[0], "{func}");
        assert_eq!(plots(&run(&inline, &[(0, 3)]))[0], reference[1], "{func}");
    }
}

#[test]
fn a_macd_request_restores_chart_length_checks_for_the_next_call() {
    let source = r#"//@version=6
indicator("request then chart")
n = input.int(0, minval=0)
[m, s, h] = request.security(syminfo.tickerid, "D", ta.macd(close, 3, 10, 5))
plot(h)
plot(n > 0 ? ta.wma(close, n) : close)
"#;
    let skipped = plots(&run(source, &[]));
    assert!(has_values(&skipped[0]));
    let selected = plots(&run(source, &[(0, 3)]));
    assert_eq!(selected[0], skipped[0]);
    let reference = plots(&run(
        &script("", "plot(close)\nplot(ta.wma(close, 3))"),
        &[],
    ));
    assert_eq!(skipped[1], reference[0]);
    assert_eq!(selected[1], reference[1]);
}

/// Both extrema follow a normalized length even through an alias. The
/// previous-bar read must retain its warm-up NA and the selected window.
#[test]
fn normalized_extrema_match_literal_windows_across_selections() {
    let source = r#"//@version=6
indicator("normalized extrema")
n = input.int(20, minval=0)
int len = math.max(nz(replacement = -1, source = n), 1)
plot(ta.lowest(low, len)[1])
plot(ta.highest(high, math.min(len, 10, 15)))
"#;
    assert!(program(source).ta_input_formulas.is_empty());
    for selection in [0_i64, 3, 20] {
        let length = selection.max(1);
        let reference = script(
            "",
            &format!(
                "plot(ta.lowest(low, {length})[1])\nplot(ta.highest(high, {}))",
                length.min(10),
            ),
        );
        let actual = run(source, &[(0, selection)]);
        assert_eq!(warnings(&actual, "W0010"), 0);
        assert_eq!(plots(&actual), plots(&run(&reference, &[])));
    }
}

#[test]
fn normalized_extremum_in_a_library_export_follows_its_caller_input() {
    let libraries = [(
        "me/Norm/1".into(),
        "//@version=6\nlibrary(\"Norm\")\nexport f(float src, simple int len) =>\n    length = math.max(nz(len, 0), 1)\n    ta.highest(src, length)\n".into(),
    )];
    let source = "//@version=6\nindicator(\"Library extremum\")\nimport me/Norm/1 as L\nn = input.int(20, minval=0)\nplot(L.f(high, n))\n";
    assert!(program_with(source, &libraries)
        .ta_input_formulas
        .is_empty());
    for selection in [0_i64, 3, 20] {
        let reference = script("", &format!("plot(ta.highest(high, {}))", selection.max(1)));
        assert_eq!(
            plots(&run_with(source, &libraries, &[(0, selection)])),
            plots(&run(&reference, &[]))
        );
    }
}

#[test]
fn nz_with_a_series_source_preserves_missing_values_and_reads_its_replacement() {
    let source = script("", "plot(ta.highest(high, nz(n[1], 3)))");
    assert!(program(&source).ta_input_formulas.is_empty());
    let result = run(&source, &[(0, 4)]);
    let expected = script("", "plot(ta.highest(high, bar_index == 0 ? 3 : 4))");
    assert_eq!(plots(&result), plots(&run(&expected, &[])));
}

/// Folding an input default here would reject the unreachable zero-length
/// call; the reached call must still validate the selected length.
#[test]
fn a_skipped_wrapped_extremum_does_not_validate_the_zero_default() {
    let source = "//@version=6\nindicator(\"guarded extremum\")\nn = input.int(0)\nplot(n > 0 ? ta.highest(high, math.min(n, 10)) : close)";
    assert_eq!(
        plots(&run(source, &[])),
        plots(&run(&script("", "plot(close)"), &[]))
    );
    for n in [3_i64, 20] {
        let literal = script("", &format!("plot(ta.highest(high, {}))", n.min(10)));
        assert_eq!(plots(&run(source, &[(0, n)])), plots(&run(&literal, &[])));
    }
}

#[test]
fn a_wrapped_extremum_exceeding_the_formula_budget_still_follows_its_input() {
    // 33 postfix operations, one beyond the limit for a run-constant formula.
    let length = format!("math.min(n, 10){}", " + 1".repeat(15));
    let source = script("", &format!("plot(ta.lowest(low, {length}))"));
    for n in [2_i64, 9] {
        let literal = script("", &format!("plot(ta.lowest(low, {}))", n + 15));
        let result = run(&source, &[(0, n)]);
        assert_eq!(warnings(&result, "W0010"), 0);
        assert_eq!(plots(&result), plots(&run(&literal, &[])));
    }
}

/// Lengths that no formula can express keep their existing route: a run-time
/// length where the function has one, in a request as well. Where it has none, a
/// calculation that folds at compile time keeps the value the input defaults
/// give (`W0010`), and any other form is an error.
#[test]
fn calculated_lengths_that_do_not_fold_keep_their_existing_route() {
    for (length, rsi_codes) in [
        ("n / 2", ["W0010"]),
        ("int(n / 2)", ["W0010"]),
        ("n > 5 ? n : 5", ["E0219"]),
    ] {
        let source = script("", &format!("plot(ta.sma(close, {length}))"));
        let result = compiled(&source);
        assert!(result.success, "{length}: {:?}", result.diagnostics);
        assert!(codes(&result).is_empty(), "{length}");
        assert!(
            result.program.unwrap().ta_input_formulas.is_empty(),
            "{length}"
        );
        let rsi = compiled(&script("", &format!("plot(ta.rsi(close, {length}))")));
        assert_eq!(codes(&rsi), rsi_codes, "{length}");
        if let Some(program) = rsi.program {
            assert!(program.ta_input_formulas.is_empty(), "{length}");
        }
        // A request of the chart's own timeframe reads the chart's bars.
        let both = format!(
            "plot(request.security(syminfo.tickerid, timeframe.period, ta.sma(close, {length})))\nplot(ta.sma(close, {length}))"
        );
        let result = run(&script("", &both), &[(0, 9)]);
        assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
        assert!(
            result.runtime_errors.is_empty(),
            "{:?}",
            result.runtime_errors
        );
        assert_eq!(result.plots[0].values, result.plots[1].values, "{length}");
    }
}

/// Only the built-in `math.max`, `math.min` and `nz` over values known as
/// ints give a length a formula, and `nz` only where no selection can make
/// its value `na`.
#[test]
fn only_builtin_max_min_and_nz_of_known_ints_fold() {
    for (prelude, call, formulas) in [
        ("", "ta.sma(close, math.max(nz(n, 0), 1))", 1),
        // The product overflows for a large input. `nz` then gives the
        // replacement, which a formula cannot express.
        ("", "ta.rsi(close, nz(n * 9007199254740991 % 97 + 1, 5))", 0),
        (
            "m = n * 9007199254740991 % 97 + 1\n",
            "ta.rsi(close, nz(m) + 2)",
            0,
        ),
        // A float operand and a per-bar operand are not known ints.
        ("", "ta.sma(close, int(math.max(n, 1.5)))", 0),
        ("", "ta.sma(close, math.max(n, bar_index % 5 + 1))", 0),
        // Named arguments, and a variable that takes the name `math`.
        ("", "ta.sma(close, nz(source = n, replacement = 1))", 0),
        ("math = 5\n", "ta.sma(close, math.max(n, 3))", 0),
    ] {
        let source = script(prelude, &format!("plot({call})"));
        assert_eq!(
            program(&source).ta_input_formulas.len(),
            formulas,
            "{prelude}{call}"
        );
    }
}

/// A call behind a condition that the input's default turns off. Its length
/// is out of range at the default, so it keeps the run-time route and is
/// checked only when the call runs.
#[test]
fn a_guarded_length_that_the_default_puts_out_of_range_still_compiles() {
    for (call, lengths) in [
        ("ta.sma(close, LEN)", &["nz(n)", "math.min(n, 10)"][..]),
        ("ta.highest(close, LEN)", &["nz(n)", "math.min(n, 10)"]),
        ("ta.vwma(close, LEN)", &["nz(n)", "math.min(n, 10)"]),
        ("ta.median(close, LEN)", &["nz(n)", "math.min(n, 10)"]),
        ("ta.ema(close, LEN)", &["nz(n)", "math.min(n, 10)"]),
        ("ta.wma(close, LEN)", &["nz(n)"]),
        // In range where the call folds, out of range after it.
        ("ta.sma(close, LEN - 5)", &["math.max(n, 5)"]),
    ] {
        for length in lengths {
            for (prelude, written) in [
                (String::new(), *length),
                (format!("m = {length}\n"), "m"),
                (
                    format!("f(simple int m) => {}\n", call.replace("LEN", "m")),
                    "",
                ),
            ] {
                let guarded = if written.is_empty() {
                    format!("f({length})")
                } else {
                    call.replace("LEN", written)
                };
                let source = format!(
                    "//@version=6\nindicator(\"guarded\")\nn = input.int(0)\n{prelude}plot(n > 0 ? {guarded} : close)\n"
                );
                assert!(program(&source).ta_input_formulas.is_empty(), "{source}");
                assert_eq!(
                    plots(&run(&source, &[])),
                    plots(&run(&script("", "plot(close)"), &[])),
                    "{source}"
                );
                let literal = script("", &format!("plot({})", call.replace("LEN", "8")));
                assert_eq!(
                    plots(&run(&source, &[(0, 8)])),
                    plots(&run(&literal, &[])),
                    "{source}"
                );
            }
        }
    }
}

/// The same default is no compile error where the call runs on every bar. Only
/// the run that uses it fails, and a selection in range works.
#[test]
fn a_guarded_default_out_of_range_fails_only_its_own_run() {
    for call in [
        "ta.sma(close, LEN)",
        "ta.vwma(close, LEN)",
        "ta.wma(close, LEN)",
        "ta.ema(close, LEN)",
        "ta.highest(close, LEN)",
        "ta.median(close, LEN)",
    ] {
        for default in ["0", "200000"] {
            let source = format!(
                "//@version=6\nindicator(\"default\")\nn = input.int({default})\nplot({})\n",
                call.replace("LEN", "nz(n)")
            );
            assert!(
                runtime_error(&run(&source, &[])).contains("length"),
                "{source}"
            );
            let literal = script("", &format!("plot({})", call.replace("LEN", "8")));
            assert_eq!(
                plots(&run(&source, &[(0, 8)])),
                plots(&run(&literal, &[])),
                "{source}"
            );
        }
    }
}

/// A request has no run-time window. A guarded length there is always fixed:
/// it follows the input through its formula, or keeps the default and warns.
#[test]
fn a_guarded_length_in_a_request_is_always_fixed() {
    for call in [
        "ta.sma(close, LEN)",
        "ta.wma(close, LEN)",
        "ta.vwma(close, LEN)",
        "ta.ema(close, LEN)",
        "ta.rsi(close, LEN)",
    ] {
        let source = |length: &str| {
            let request = format!(
                "request.security(syminfo.tickerid, \"1D\", {})",
                call.replace("LEN", length)
            );
            script("", &format!("plot({request})"))
        };
        for (length, warned, at_20) in [
            ("nz(n)", 0, 20),
            ("math.max(nz(n, 0), 2)", 0, 20),
            ("nz(n + 1)", 1, 11),
        ] {
            let result = run(&source(length), &[(0, 20)]);
            assert_eq!(warnings(&result, "W0010"), warned, "{call} {length}");
            assert_eq!(
                plots(&result),
                plots(&run(&source(&at_20.to_string()), &[])),
                "{call} {length}"
            );
        }
    }
}

/// A chart `ta.ema` that the default puts out of range runs in a request that
/// reads it through a name: the request runs the expression as a program of
/// its own, which checks the length only where the call runs, as the chart
/// does.
#[test]
fn a_guarded_average_with_a_zero_default_runs_in_a_request() {
    let source = "//@version=6\nindicator(\"shared\")\nn = input.int(0)\ne = n > 0 ? ta.ema(close, nz(n)) : close\nplot(request.security(syminfo.tickerid, timeframe.period, e))\nplot(e)\n";
    for n in [0, 5] {
        let result = run(source, &[(0, n)]);
        assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
        assert!(
            result.runtime_errors.is_empty(),
            "{:?}",
            result.runtime_errors
        );
        assert_eq!(result.plots[0].values, result.plots[1].values, "n = {n}");
    }
    let daily = "//@version=6\nindicator(\"shared\")\nn = input.int(0)\ne = n > 0 ? ta.ema(close, nz(n)) : close\nplot(request.security(syminfo.tickerid, \"1D\", e))\n";
    assert!(codes(&compiled(daily)).is_empty());
}

/// The fold is for `ta.*` lengths. A precision written with the same calls
/// still reaches the run-time clamp, and only a written-out one is checked.
#[test]
fn a_guarded_precision_still_compiles() {
    let rounded = |precision: &str| script("", &format!("plot(math.round(close, {precision}))"));
    for (guarded, clamped) in [("math.max(101, 1)", "100"), ("math.min(0, -1)", "0")] {
        assert_eq!(
            plots(&run(&rounded(guarded), &[])),
            plots(&run(&rounded(clamped), &[])),
            "{guarded}"
        );
    }
    assert_eq!(codes(&compiled(&rounded("101"))), vec!["E0248"]);
}

/// `math.max` is not folded where an import takes the name `math`.
#[test]
fn an_import_named_math_is_not_folded() {
    let libraries = [(
        "me/Own/1".into(),
        "//@version=6\nlibrary(\"Own\")\nexport half(int a) => a / 2\n".into(),
    )];
    let source = "//@version=6\nindicator(\"alias\")\nimport me/Own/1 as math\nn = input.int(10)\nplot(ta.sma(close, math.max(n, 3)))\n";
    assert!(program_with(source, &libraries)
        .ta_input_formulas
        .is_empty());
    assert_eq!(
        plots(&run_with(source, &libraries, &[(0, 20)])),
        plots(&run(&script("", "plot(ta.sma(close, 20))"), &[]))
    );
}

/// The ways a script can skip a call, with `CALL` where the call goes.
const SKIPS: &[(&str, &str)] = &[
    ("", "n > 0 ? CALL : close"),
    ("float x = close\nif n > 0\n    x := CALL\n", "x"),
    ("x = switch\n    n > 0 => CALL\n    => close\n", "x"),
    ("", "n > 0 and close > CALL ? 1 : 0"),
    (
        "x = switch\n    n == 0 => 1\n    close > CALL => 2\n    => 3\n",
        "x",
    ),
    (
        "x = 0\nswitch\n    n == 0 =>\n        x := 1\n    close > CALL =>\n        x := 2\n    =>\n        x := 3\n",
        "x",
    ),
    ("f(simple int l) => WRAPPED\n", "n > 0 ? f(LEN) : close"),
];

/// A script that skips `call` while `n` is 0.
fn skipped(skip: (&str, &str), input: &str, call: &str, length: &str) -> String {
    let fill = |text: &str| {
        text.replace("CALL", &call.replace("LEN", length))
            .replace("WRAPPED", &call.replace("LEN", "l"))
            .replace("LEN", length)
    };
    format!(
        "//@version=6\nindicator(\"skipped\")\nn = {input}\n{}plot({})\n",
        fill(skip.0),
        fill(skip.1)
    )
}

/// Selecting 0 turns the call off, so a length that can reach 0 keeps the
/// run-time route, which never sees it. A formula would reject the run.
#[test]
fn a_selection_that_turns_off_a_guarded_call_still_runs() {
    for call in [
        "ta.sma(close, LEN)",
        "ta.highest(close, LEN)",
        "ta.vwma(close, LEN)",
        "ta.median(close, LEN)",
        "ta.wma(close, LEN)",
        "ta.ema(close, LEN)",
    ] {
        for length in ["nz(n)", "math.min(nz(n), 50)"] {
            for &skip in SKIPS {
                let source = skipped(skip, "input.int(10)", call, length);
                let twin = |literal: &str| skipped(skip, "input.int(10)", call, literal);
                for n in [0_i64, 1, 20] {
                    assert_eq!(
                        plots(&run(&source, &[(0, n)])),
                        plots(&run(&twin(&n.max(1).to_string()), &[(0, n)])),
                        "n = {n}\n{source}"
                    );
                }
            }
        }
    }
}

/// No selection reaches 0 where the input's own limits or the guard exclude
/// it, so a call that can be skipped has a fixed length like any other.
#[test]
fn a_guarded_call_whose_length_stays_positive_has_a_fixed_length() {
    for (input, length) in [
        ("input.int(10, minval=1)", "nz(n)"),
        ("input.int(10, options=[5, 10, 20])", "math.min(n, 50)"),
        ("input.int(10, minval=0)", "nz(n) + 1"),
        ("input.int(10, minval=0)", "nz(n) % 7 + 1"),
        ("input.int(10)", "math.max(n, 1)"),
        ("input.int(10)", "math.max(nz(n, 0), 2)"),
    ] {
        for &skip in SKIPS {
            for call in ["ta.sma(close, LEN)", "ta.wma(close, LEN)"] {
                let source = skipped(skip, input, call, length);
                assert_eq!(program(&source).ta_input_formulas.len(), 1, "{source}");
            }
        }
    }
    // A selection can reach 0 here, or the compiler cannot tell. The formula
    // would reject it.
    for (input, length) in [
        ("input.int(10)", "nz(n)"),
        ("input.int(10)", "math.min(n, 50)"),
        ("input.int(10)", "nz(n) + 1"),
        ("input.int(10)", "nz(n) % 7 + 1"),
        ("input.int(10, minval=1)", "nz(n) % 7"),
        ("input.int(10, minval=1)", "nz(n) - 5"),
        ("input.int(10, minval=1)", "20 - nz(n)"),
        ("input.int(10, minval=1)", "-nz(n) + 20"),
        ("input.int(10, options=[0, 10])", "nz(n)"),
    ] {
        let source = skipped(SKIPS[0], input, "ta.sma(close, LEN)", length);
        assert!(program(&source).ta_input_formulas.is_empty(), "{source}");
    }
}

/// Without `nz`, `ta.wma` has a fixed length here, as `ta.rsi` does. It follows
/// the input, and the call checks it: a selection out of range stops only a run
/// that reaches the call.
#[test]
fn a_skipped_wma_without_nz_has_a_fixed_length() {
    for call in ["ta.wma(close, LEN)", "ta.rsi(close, LEN)"] {
        let source = skipped(SKIPS[0], "input.int(10)", call, "math.min(n, 50)");
        assert_eq!(program(&source).ta_input_formulas.len(), 1, "{call}");
        let literal = skipped(SKIPS[0], "input.int(10)", call, "20");
        assert_eq!(
            plots(&run(&source, &[(0, 0)])),
            plots(&run(&literal, &[(0, 0)])),
            "{call}"
        );
        let reached = source.replace("n > 0 ?", "bar_index >= 5 ?");
        assert_ne!(reached, source, "{call}: the guard is replaced");
        let result = run(&reached, &[(0, 0)]);
        assert!(runtime_error(&result).contains("length"), "{call}");
        assert_eq!(result.runtime_errors[0].bar_index, Some(5), "{call}");
        assert_eq!(
            plots(&run(&source, &[(0, 20)])),
            plots(&run(&literal, &[(0, 20)])),
            "{call}"
        );
    }
}

/// A remainder fails for a selected divisor of 0, and `math.max` does not
/// hide that: the formula would reject a run whose call is skipped.
#[test]
fn a_skipped_call_whose_length_can_divide_by_zero_still_runs() {
    let source = |length: &str| {
        format!(
            "//@version=6\nindicator(\"divisor\")\na = input.int(10)\nb = input.int(3, minval=0)\nplot(b > 0 ? ta.sma(close, {length}) : close)\n"
        )
    };
    let guarded = source("math.max(a % b, 2)");
    assert!(program(&guarded).ta_input_formulas.is_empty());
    for b in [0_i64, 3, 7] {
        let literal = source(&10_i64.checked_rem(b).unwrap_or(2).max(2).to_string());
        assert_eq!(
            plots(&run(&guarded, &[(1, b)])),
            plots(&run(&literal, &[(1, b)])),
            "b = {b}"
        );
    }
    // A divisor that no selection sets to 0 leaves the length fixed.
    for length in ["math.max(a % 7, 2)", "math.max(a % (b + 1), 2)"] {
        assert_eq!(
            program(&source(length)).ta_input_formulas.len(),
            1,
            "{length}"
        );
    }
}

/// Windows retain present observations across skipped calls. A repeated `while`
/// check can replace the current observation in a run-time window.
#[test]
fn guarded_windows_preserve_their_history_rules() {
    const BRANCH: &str = "float x = na\nif close > close[1]\n    x := CALL\n";
    for (function, place) in [
        ("highest", BRANCH),
        ("lowest", BRANCH),
        ("median", BRANCH),
        ("mode", BRANCH),
        ("range", "x = close > close[1] ? CALL : na\n"),
        (
            "highest",
            "x = switch\n    close > close[1] => 1\n    CALL > close + 0.2 => 2\n    => 3\n",
        ),
        (
            "highest",
            "x = 0\nwhile CALL > close - 1 + x and x < 5\n    x += 1\n",
        ),
        (
            "vwma",
            "x = 0\nwhile CALL > close - 1 + x and x < 5\n    x += 1\n",
        ),
    ] {
        let source = |length: &str| {
            let call = format!("ta.{function}(close, {length})");
            script(&place.replace("CALL", &call), "plot(x)")
        };
        let guarded = run(&source("math.max(n, 2)"), &[]);
        assert_eq!(
            plots(&guarded),
            plots(&run(&source("bar_index < 0 ? 1 : 10"), &[])),
            "{}",
            source("math.max(n, 2)")
        );
        let fixed = plots(&run(&source("10"), &[]));
        if !place.contains("while") {
            assert_eq!(plots(&guarded), fixed, "{function}: {place}");
            let selected = run(&source("math.max(n, 2)"), &[(0, 20)]);
            assert_eq!(plots(&selected), plots(&run(&source("20"), &[])));
            assert_ne!(plots(&selected), fixed, "{function}: {place}");
        } else {
            assert_ne!(
                plots(&guarded),
                fixed,
                "{function}: the two forms differ here\n{place}"
            );
        }
    }
}

/// A guarded length follows its input. It must agree with a literal and
/// a bar-varying length even when the window reaches past a gap.
#[test]
fn a_guarded_statistic_keeps_its_values_over_gaps() {
    for function in ["median", "mode", "range"] {
        let source = |length: &str| {
            script(
                "s = bar_index % 20 == 10 ? na : close\n",
                &format!("plot(ta.{function}(s, {length}))"),
            )
        };
        for (guarded, length) in [
            ("math.max(n, 2)", (|n| n) as fn(i64) -> i64),
            ("nz(n)", |n| n),
            ("math.min(n, 12)", |n| n.min(12)),
            ("math.max(7, 3)", |_| 7),
        ] {
            assert!(
                program(&source(guarded)).ta_input_formulas.is_empty(),
                "{function} {guarded}"
            );
            for n in [10_i64, 14] {
                let result = run(&source(guarded), &[(0, n)]);
                let reference = format!("bar_index < 0 ? 1 : {}", length(n));
                assert_eq!(warnings(&result, "W0010"), 0);
                assert_eq!(
                    plots(&result),
                    plots(&run(&source(&reference), &[])),
                    "{function} {guarded} with n = {n}"
                );
            }
        }
        assert_eq!(
            plots(&run(&source("math.max(n, 2)"), &[])),
            plots(&run(&source("10"), &[])),
            "{function}: both forms count present values"
        );
    }
}

/// `len = len` in a block reads the outer name and declares a new one. The
/// new name still knows that its value came through a call.
#[test]
fn a_guarded_length_redeclared_in_a_block_keeps_its_route() {
    let source = |call: &str, length: &str| {
        script(
            &format!(
                "len = {length}\nfloat x = close\nif n > 0 and close > open\n    len = len\n    x := {call}\n"
            ),
            "plot(x)",
        )
        .replace("input.int(10, minval=1)", "input.int(10)")
    };
    for call in ["ta.highest(close, len)", "ta.sma(close, len)"] {
        for n in [0_i64, 10, 20] {
            let result = run(&source(call, "nz(n)"), &[(0, n)]);
            let reference = format!("bar_index < 0 ? 1 : {}", n.max(1));
            assert_eq!(
                plots(&result),
                plots(&run(&source(call, &reference), &[(0, n)])),
                "{call} with n = {n}"
            );
        }
    }
}

/// A helper's `var` still has its first value where the call reads it, and a
/// later `:=` changes it. Only the run-time route can follow that.
#[test]
fn a_guarded_length_held_in_a_reassigned_var_keeps_its_route() {
    let source = |call: &str, held: &str, read: &str, update: &str| {
        let call = call.replace("LEN", read);
        script(
            &format!("f(simple int l) =>\n    var m = {held}\n    j = m\n    x = {call}\n{update}    x\n"),
            "plot(f(n))",
        )
    };
    let update = "    if bar_index % 20 == 19\n        m := m + 1\n";
    for call in [
        "ta.sma(close, LEN)",
        "ta.vwma(close, LEN)",
        "ta.highest(close, LEN)",
        "ta.median(close, LEN)",
    ] {
        for (held, read) in [
            ("math.max(l, 2)", "m"),
            ("nz(l)", "j"),
            ("l", "math.max(m, 2)"),
            ("math.max(10, 3)", "m"),
        ] {
            let moving = source(call, held, read, update);
            let twin = script(
                "",
                &format!("plot({})", call.replace("LEN", "n + int(bar_index / 20)")),
            );
            assert_eq!(
                plots(&run(&moving, &[])),
                plots(&run(&twin, &[])),
                "{moving}"
            );
        }
        // Without a later write the `var` is as fixed as a plain name.
        let still = program(&source(call, "math.max(l, 2)", "j", ""));
        let follows = ["sma", "vwma"].iter().any(|name| call.contains(name));
        assert_eq!(
            still.ta_input_formulas.len(),
            usize::from(follows),
            "{call}"
        );
    }
    let wma = source("ta.wma(close, LEN)", "nz(l)", "m", update);
    assert!(compiled(&wma).success, "{wma}");
}

/// A pivot width that inputs decide keeps the fixed form, which a standalone
/// module can run, also in a call that some selections skip. The call checks
/// the width, so only a run that reaches it with an illegal one stops.
#[test]
fn a_skipped_pivot_width_has_a_fixed_length() {
    for call in ["ta.pivothigh(high, LEN, 2)", "ta.pivotlow(low, 1, LEN)"] {
        for length in [
            "nz(n)",
            "math.min(n, 50)",
            "math.min(nz(n), 50)",
            "nz(n) + 0",
        ] {
            for input in ["input.int(3)", "input.int(-1)", "input.int(200000)"] {
                for &skip in SKIPS {
                    let source = skipped(skip, input, call, length);
                    assert_eq!(program(&source).ta_input_formulas.len(), 1, "{source}");
                    for n in [0_i64, 1, 5] {
                        let literal = skipped(skip, input, call, &n.to_string());
                        assert_eq!(
                            plots(&run(&source, &[(0, n)])),
                            plots(&run(&literal, &[(0, n)])),
                            "n = {n}\n{source}"
                        );
                    }
                }
                let source = skipped(SKIPS[0], input, call, length);
                let literal = skipped(SKIPS[0], input, call, "2");
                assert_eq!(
                    plots(&run(&source, &[(0, -1)])),
                    plots(&run(&literal, &[(0, -1)])),
                    "{source}"
                );
                let reached = source.replace("n > 0 ?", "bar_index >= 5 ?");
                assert_ne!(reached, source, "the guard is replaced");
                let result = run(&reached, &[(0, -1)]);
                assert!(runtime_error(&result).contains("length"), "{reached}");
                assert_eq!(result.runtime_errors[0].bar_index, Some(5), "{reached}");
            }
        }
    }
}

/// A width that reads a function's `var` follows a later `:=` of it, also
/// where the variable starts at an input: the pivot is the one that the same
/// code finds outside a function.
#[test]
fn a_pivot_width_follows_a_variable_that_the_function_changes() {
    for (names, width) in [
        ("", "v"),
        ("", "v + 1"),
        ("", "math.max(v, 1)"),
        ("", "nz(v)"),
        ("w = v", "w"),
        ("w = v", "math.min(w, 9)"),
    ] {
        let body = |indent: &str, start: &str, step: i64| {
            [
                format!("var v = {start}"),
                names.to_string(),
                format!("x = ta.pivothigh(high + bar_index * 7 % 11, {width}, 1)"),
                "if bar_index % 40 == 39".to_string(),
                format!("    v := v + {step}"),
            ]
            .iter()
            .filter(|line| !line.is_empty())
            .fold(String::new(), |text, line| {
                format!("{text}{indent}{line}\n")
            })
        };
        let inside = script(
            &format!("f(series int l) =>\n{}    x\n", body("    ", "l", 1)),
            "plot(f(n))",
        );
        let outside = |step| script(&body("", "n", step), "plot(x)");
        for n in [1_i64, 4] {
            let result = run(&inside, &[(0, n)]);
            assert_eq!(warnings(&result, "W0010"), 0, "{inside}");
            let followed = plots(&result);
            assert_eq!(followed, plots(&run(&outside(1), &[(0, n)])), "{inside}");
            let frozen = plots(&run(&outside(0), &[(0, n)]));
            assert_ne!(followed, frozen, "{inside}");
        }
    }
}

/// Each way a variable's value can reach a pivot width, in a function, a
/// method, a library function and a library's own top level. The width starts
/// at 2 and grows after every 40th bar, so the pivots are those of a width
/// worked out from the bar.
#[test]
fn a_pivot_width_follows_a_variable_through_every_name() {
    const SOURCE: &str = "high + bar_index * 7 % 11";
    const HELPERS: &str = "g(series int q) => ta.pivothigh(high + bar_index * 7 % 11, q, 1)\nh(q) => g(q)\nmethod grow(int q) => ta.pivothigh(high + bar_index * 7 % 11, q, 1)\nk(series float q) => ta.pivothigh(high + bar_index * 7 % 11, int(q), 1)\n";
    let function = |declaration: &str, call: &str| {
        format!(
            "f(int l) =>\n    {declaration}\n    x = {}\n    if bar_index % 40 == 39\n        v := v + 1\n    x\n",
            call.replace("SOURCE", SOURCE)
        )
    };
    let expected = |start: &str| {
        plots(&run(
            &script("", &format!("plot(ta.pivothigh({SOURCE}, {start}, 1))")),
            &[],
        ))
    };
    let grown = expected("2 + int(bar_index / 40)");
    assert_ne!(grown, expected("2 + 0 * bar_index"), "the width matters");
    let follows = |source: &str, libraries: &[(String, String)]| {
        let result = run_with(source, libraries, &[]);
        assert_eq!(plots(&result), grown, "{source}\n{libraries:?}");
        assert_eq!(result.diagnostics, [], "{source}\n{libraries:?}");
    };
    for declaration in [
        "var v = l",
        "var int v = 2",
        "var series int v = l",
        "varip v = l",
        "var float v = l",
        "var series float v = 2.0",
    ] {
        for call in [
            "ta.pivothigh(SOURCE, int(v), 1)",
            "ta.pivothigh(SOURCE, math.round(v), 1)",
            "g(int(v))",
            "h(int(v))",
            "int(v).grow()",
            "k(v)",
        ] {
            let body = function(declaration, call);
            follows(&script(&format!("{HELPERS}{body}"), "plot(f(2))"), &[]);
        }
    }
    // A guard that starts false says nothing about a later bar.
    follows(
        &script(
            HELPERS,
            "f() =>\n    var series bool go = false\n    var v = 2\n    x = g(v)\n    if go and bar_index % 40 == 39\n        v := v + 1\n    go := true\n    x\nplot(f())",
        ),
        &[],
    );
    let library = |body: &str| {
        [(
            "me/L/1".to_string(),
            format!("//@version=6\nlibrary(\"L\")\n{HELPERS}{body}"),
        )]
    };
    let import = script("import me/L/1 as lib\n", "plot(lib.f(2))");
    for body in [
        function("var v = l", "ta.pivothigh(SOURCE, v, 1)"),
        function("var v = l", "h(v)"),
    ] {
        follows(&import, &library(&format!("export {body}")));
    }
    // The library's own variable, read before the `:=` that follows it, and
    // behind a guard of the library that starts false.
    for write in [
        "if bar_index % 40 == 39\n    v := v + 1\n",
        "if go and bar_index % 40 == 39\n    v := v + 1\ngo := true\n",
    ] {
        follows(
            &import,
            &library(&format!(
                "var go = false\nvar v = 2\nx = ta.pivothigh({SOURCE}, v, 1)\n{write}export f(int l) => x\n"
            )),
        );
    }
    // The variable is the script's and the pivot the library's.
    let passes = script(
        "import me/L/1 as lib\n",
        &format!("{}plot(f(2))", function("var v = l", "lib.pivot(v)")),
    );
    follows(
        &passes,
        &library(&format!(
            "export pivot(series int q) => ta.pivothigh({SOURCE}, q, 1)\n"
        )),
    );
}

/// Two calls of one function keep their own widths, and a width that nothing
/// changes keeps the fixed form beside one that changes.
#[test]
fn each_call_keeps_the_width_of_its_own_variable() {
    let source = script(
        "g(series int q) => ta.pivothigh(high + bar_index * 7 % 11, q, 1)\nf(start, step) =>\n    var v = start\n    x = g(v)\n    if bar_index % 40 == 39\n        v := v + step\n    x\n",
        "plot(f(2, 1))\nplot(f(5, -1))\nplot(g(3))",
    );
    let twin = script(
        "",
        "plot(ta.pivothigh(high + bar_index * 7 % 11, 2 + int(bar_index / 40), 1))\nplot(ta.pivothigh(high + bar_index * 7 % 11, math.max(5 - int(bar_index / 40), 0), 1))\nplot(ta.pivothigh(high + bar_index * 7 % 11, 3, 1))",
    );
    // The second width is -1 from bar 240 on, and the run stops there.
    let legal = |result: &RunResult| -> Vec<Vec<Value>> {
        result
            .plots
            .iter()
            .map(|plot| plot.values.iter().take(240).cloned().collect())
            .collect()
    };
    let followed = run(&source, &[]);
    assert_eq!(
        followed.runtime_errors.len(),
        1,
        "{:?}",
        followed.runtime_errors
    );
    assert_eq!(followed.runtime_errors[0].bar_index, Some(240));
    assert_eq!(legal(&followed), legal(&run(&twin, &[])));
    let program = format!("{:?}", program(&source).main().code);
    assert_eq!(program.matches("WindowPivotDynamic").count(), 2);
    assert_eq!(program.matches("CallTa {").count(), 1);
}

/// A function with only a fixed window follows a guarded length wherever the
/// call is, with no warning: pivots, offsets and averages alike.
#[test]
fn guarded_fixed_arguments_follow_in_a_call_that_can_be_skipped() {
    for (call, length) in [
        ("ta.pivothigh(high, LEN, 4)", "math.max(n, 3)"),
        ("ta.pivothigh(high, 4, LEN)", "nz(n)"),
        ("ta.pivotlow(low, LEN, LEN)", "math.min(nz(n), 30)"),
        ("ta.rsi(close, LEN)", "nz(n)"),
        ("ta.hma(close, LEN)", "math.max(nz(n, 2), 2)"),
        ("ta.stdev(close, LEN)", "math.max(n, 2)"),
        ("ta.change(close, LEN)", "nz(n)"),
        ("ta.linreg(close, 20, LEN)", "math.min(n, 15)"),
    ] {
        for place in ["plot(CALL)", "plot(n > 0 ? CALL : close)"] {
            let source =
                |length: &str| script("", &place.replace("CALL", &call.replace("LEN", length)));
            let formulas = program(&source(length)).ta_input_formulas.len();
            assert_eq!(formulas, call.matches("LEN").count(), "{call} {length}");
            for n in [10_i64, 6] {
                let result = run(&source(length), &[(0, n)]);
                assert_eq!(warnings(&result, "W0010"), 0, "{call} {length}");
                assert_eq!(
                    plots(&result),
                    plots(&run(&source(&n.to_string()), &[(0, n)])),
                    "{call} {length} in {place} with n = {n}"
                );
            }
        }
    }
}

/// A guarded length that stays fixed as the loop runs can supply the
/// window of a call in its end.
#[test]
fn a_guarded_length_in_a_for_end_bound_still_compiles() {
    for function in [
        "sma", "highest", "lowest", "vwma", "median", "mode", "range", "ema",
    ] {
        for length in ["math.max(n, 2)", "nz(n)", "math.max(9, 2)"] {
            let source = script(
                "x = 0\n",
                &format!(
                    "for i = 0 to (close > ta.{function}(close, {length}) ? 1 : 2)\n    x += 1\nplot(x)"
                ),
            );
            let result = run(&source, &[(0, 4)]);
            assert!(has_values(&plots(&result)[0]), "{source}");
        }
    }
}

/// Where no formula can follow the input, a function with a run-time route
/// reads the length on each bar and still follows it. One without such a
/// route keeps the default and warns.
#[test]
fn a_folded_length_without_a_formula_follows_on_the_run_time_route() {
    for call in [
        "ta.sma(close, LEN)",
        "ta.highest(close, LEN)",
        "ta.wma(close, LEN)",
        "ta.vwma(close, LEN)",
        "ta.median(close, LEN)",
        "ta.ema(close, LEN)",
    ] {
        for (prelude, length) in [("", "nz(n + 1)"), ("m = nz(n + 1)\n", "m")] {
            let source = script(prelude, &format!("plot({})", call.replace("LEN", length)));
            assert!(program(&source).ta_input_formulas.is_empty(), "{source}");
            for n in [10_i64, 20] {
                let result = run(&source, &[(0, n)]);
                assert_eq!(warnings(&result, "W0010"), 0, "{source}");
                let literal = call.replace("LEN", &(n + 1).to_string());
                assert_eq!(
                    plots(&result),
                    plots(&run(&script("", &format!("plot({literal})")), &[])),
                    "{source} with n = {n}"
                );
            }
        }
    }
    // A `series` parameter is not run-constant, so it has no formula either.
    let series = script(
        "f(series int l) => ta.sma(close, math.max(l, 2))\n",
        "plot(f(n))",
    );
    let result = run(&series, &[(0, 20)]);
    assert_eq!(warnings(&result, "W0010"), 0);
    assert_eq!(
        plots(&result),
        plots(&run(&script("", "plot(ta.sma(close, 20))"), &[]))
    );

    let fixed = run(&script("", "plot(ta.rsi(close, nz(n + 1)))"), &[(0, 20)]);
    assert_eq!(warnings(&fixed, "W0010"), 1, "{:?}", fixed.diagnostics);
    assert_eq!(
        plots(&fixed),
        plots(&run(&script("", "plot(ta.rsi(close, 11))"), &[]))
    );
}

#[test]
fn a_calculated_length_without_a_formula_keeps_the_default_and_warns() {
    // More operations than a formula may hold.
    let long = format!("n{}", " + 1".repeat(17));
    // A constant a JSON number cannot carry exactly.
    let wide = "n + 9007199254740992 - 9007199254740991";
    for (length, default) in [(long.as_str(), 27), (wide, 11)] {
        let source = script("", &format!("plot(ta.sma(close, {length}))"));
        let result = run(&source, &[(0, 20)]);
        assert_eq!(
            warnings(&result, "W0010"),
            1,
            "{length}: {:?}",
            result.diagnostics
        );
        assert!(program(&source).ta_input_formulas.is_empty(), "{length}");
        assert_eq!(
            plots(&result),
            plots(&run(
                &script("", &format!("plot(ta.sma(close, {default}))")),
                &[]
            )),
            "{length}"
        );
    }
}

#[test]
fn a_calculated_length_whose_default_overflows_is_not_folded() {
    let length = "n * 4611686018427387904";
    let rsi = compiled(&script("", &format!("plot(ta.rsi(close, {length}))")));
    assert_eq!(codes(&rsi), vec!["E0219"]);
    for expression in [
        format!("ta.sma(close, {length})"),
        format!("request.security(syminfo.tickerid, \"1D\", ta.sma(close, {length}))"),
    ] {
        let sma = run(&script("", &format!("plot({expression})")), &[]);
        assert!(sma.compile.as_ref().unwrap().success);
        // The product is `na` where the call runs, so there is no length.
        assert!(sma.runtime_errors.is_empty(), "{expression}");
        let values = plots(&sma).remove(0);
        assert!(!values.is_empty(), "{expression}");
        assert!(
            values.iter().all(|value| *value == Value::Na),
            "{expression}: {values:?}"
        );
    }
}

#[test]
fn a_selected_input_that_overflows_or_leaves_the_range_rejects_the_run() {
    let source = |length: &str| {
        format!(
            "//@version=6\nindicator(\"rejected\")\na = input.int(10)\nb = input.int(3)\nplot(ta.sma(close, {length}))\nplot(request.security(syminfo.tickerid, \"1D\", ta.sma(close, {length})))\n"
        )
    };
    // An intermediate overflow whose wrapped result would be in range.
    let wrapped = 3_037_000_500_i64;
    for (length, selected) in [
        ("a * b - b", vec![(0, wrapped), (1, wrapped)]),
        ("a % b", vec![(1, 0)]),
        ("a - b", vec![(1, 10)]),
        ("a * b", vec![(0, i64::MIN), (1, -1)]),
        ("a % b + 10", vec![(0, i64::MIN), (1, -1)]),
    ] {
        let message = runtime_error(&run(&source(length), &selected));
        assert!(message.contains("inputs {0, 1}"), "{length}: {message}");
    }
    // The request site alone rejects the run the same way.
    let request_only = "//@version=6\nindicator(\"rejected\")\na = input.int(10)\nb = input.int(3)\nplot(request.security(syminfo.tickerid, \"1D\", ta.sma(close, a % b)))\n";
    let message = runtime_error(&run(request_only, &[(1, 0)]));
    assert!(message.contains("inputs {0, 1}"), "{message}");
}

/// A library export is inlined like a local helper, so a length calculated
/// from inputs through an export follows the selected inputs too.
#[test]
fn library_export_calculated_lengths_follow_the_selected_inputs() {
    const FUNCTIONS: &[&str] = &[
        "ta.ema(SRC, LEN)",
        "ta.sma(SRC, LEN)",
        "ta.rma(SRC, LEN)",
        "ta.wma(SRC, LEN)",
        "ta.hma(SRC, LEN)",
        "ta.vwma(SRC, LEN)",
        "ta.linreg(SRC, LEN, 0)",
        "ta.rsi(SRC, LEN)",
        "ta.stdev(SRC, LEN)",
    ];
    // (form, export bodies, importer call, length from (len, k))
    type Length = fn(i64, i64) -> i64;
    let forms: &[(&str, &str, &str, Length)] = &[
        (
            "pass-through",
            "export f(float src, simple int n) => CALL(n)",
            "L.f(close, len)",
            |len, _| len,
        ),
        (
            "n * 2 inside the export",
            "export f(float src, simple int n) => CALL(n * 2)",
            "L.f(close, len)",
            |len, _| len * 2,
        ),
        (
            "alias inside the export",
            "export f(float src, simple int n) =>\n    m = n * 2\n    CALL(m)",
            "L.f(close, len)",
            |len, _| len * 2,
        ),
        (
            "len * 2 at the importer call",
            "export f(float src, simple int n) => CALL(n)",
            "L.f(close, len * 2)",
            |len, _| len * 2,
        ),
        (
            "len + k from two inputs",
            "export f(float src, simple int n) => CALL(n)",
            "L.f(close, len + k)",
            |len, k| len + k,
        ),
        (
            "forwarded to a private helper",
            "g(float src, simple int n) => CALL(n)\nexport f(float src, simple int n) => g(src, n + 1)",
            "L.f(close, len)",
            |len, _| len + 1,
        ),
        (
            "len * 2 written in the indicator",
            "export f(float src, simple int n) => CALL(n)",
            "DIRECT(len * 2)",
            |len, _| len * 2,
        ),
    ];
    let indicator = |plot: &str| {
        format!(
            "//@version=6\nindicator(\"library length\")\nimport me/CalcLib/1 as L\nlen = input.int(5, minval=1)\nk = input.int(3, minval=1)\nplot({plot})\n"
        )
    };
    for function in FUNCTIONS {
        let call = |src: &str, length: &str| function.replace("SRC", src).replace("LEN", length);
        for (form, exports, importer, length) in forms {
            let exports = exports.replace("CALL(", "CALL[").replace(')', "]");
            // Expand `CALL[x]` into the function call over `src`.
            let mut library = String::from("//@version=6\nlibrary(\"CalcLib\")\n");
            let mut rest = exports.as_str();
            while let Some(start) = rest.find("CALL[") {
                library.push_str(&rest[..start].replace('[', "(").replace(']', ")"));
                let end = start + rest[start..].find(']').unwrap();
                library.push_str(&call("src", &rest[start + 5..end]));
                rest = &rest[end + 1..];
            }
            library.push_str(&rest.replace('[', "(").replace(']', ")"));
            library.push('\n');
            let libraries = vec![("me/CalcLib/1".to_string(), library.clone())];
            let importer = if importer.starts_with("DIRECT(") {
                call("close", &importer["DIRECT(".len()..importer.len() - 1])
            } else {
                importer.to_string()
            };
            let source = indicator(&importer);
            for (selected, len, k) in [
                (&[][..], 5, 3),
                (&[(0, 9)][..], 9, 3),
                (&[(1, 7)][..], 5, 7),
            ] {
                let result = run_with(&source, &libraries, selected);
                assert_eq!(
                    warnings(&result, "W0010"),
                    0,
                    "{function} {form}: {:?}\n{library}",
                    result.diagnostics
                );
                let reference = format!(
                    "//@version=6\nindicator(\"library length\")\nplot({})\n",
                    call("close", &length(len, k).to_string())
                );
                assert_eq!(
                    plots(&result),
                    plots(&run(&reference, &[])),
                    "{function} {form} at len = {len}, k = {k}\n{library}"
                );
            }
        }
    }
}

/// A run-time EMA length through an export reads its input through ordinary
/// code: no binding, no formula, runtime ABI 0.
#[test]
fn a_library_ema_length_needs_no_formula() {
    let library = "//@version=6\nlibrary(\"CalcLib\")\nexport g(float src, simple int n) => ta.ema(src, n * 2)\n".to_string();
    let libraries = vec![("me/CalcLib/1".to_string(), library)];
    let source = "//@version=6\nindicator(\"library ema\")\nimport me/CalcLib/1 as L\nlen = input.int(5, minval=1)\nplot(L.g(close, len))\n";
    let program = program_with(source, &libraries);
    assert!(program.ta_input_bindings.is_empty());
    assert!(program.ta_input_formulas.is_empty());
    assert_eq!(abi(&program), 0);
    assert_eq!(
        plots(&run_with(source, &libraries, &[(0, 9)])),
        plots(&run(&script("", "plot(ta.ema(close, 18))"), &[]))
    );
}

/// A formula evaluated at the inputs' defaults gives the length the
/// compiler folds from them, over a grid of forms and defaults (signs,
/// remainders of negative operands, nesting, an alias and a helper
/// parameter).
#[test]
fn a_formula_at_the_defaults_equals_the_compile_time_fold() {
    type Expected = fn(i64, i64) -> i64;
    let forms: &[(&str, &str, Expected)] = &[
        ("", "a + b", |a, b| a + b),
        ("", "a - b", |a, b| a - b),
        ("", "a * b", |a, b| a * b),
        ("", "a % b + 40", |a, b| a % b + 40),
        ("", "-(a - b) * 2 + 60", |a, b| -(a - b) * 2 + 60),
        ("", "(a + 3) % b + 1", |a, b| (a + 3) % b + 1),
        ("", "-a % b + 30", |a, b| -a % b + 30),
        ("", "a * 2 - b * 3 + 50", |a, b| a * 2 - b * 3 + 50),
        ("", "math.max(a, b, 4)", |a, b| a.max(b).max(4)),
        ("", "math.min(a, b) + 30", |a, b| a.min(b) + 30),
        ("", "nz(math.max(a, 2), b) * 3", |a, _| a.max(2) * 3),
        ("m = a - b\n", "m * m + 1", |a, b| (a - b) * (a - b) + 1),
        (
            "f(simple int x) => ta.sma(close, x * 3 - b + 20)\n",
            "f(a + 1)",
            |a, b| (a + 1) * 3 - b + 20,
        ),
    ];
    let defaults: &[(i64, i64)] = &[(10, 3), (7, -4), (-9, 5), (13, -13), (2, 1)];
    let mut checked = 0;
    for (prelude, length, expected) in forms {
        for &(a, b) in defaults {
            let value = expected(a, b);
            if !(1..=300).contains(&value) || (length.contains('%') && b == 0) {
                continue;
            }
            let source = |prelude: &str, plotted: &str| {
                format!(
                    "//@version=6\nindicator(\"grid\")\na = input.int({a})\nb = input.int({b})\n{prelude}plot({plotted})\n"
                )
            };
            let context = format!("{length} at a={a}, b={b}");
            let plotted = if length.starts_with("f(") {
                length.to_string()
            } else {
                format!("ta.sma(close, {length})")
            };
            let formula_source = source(prelude, &plotted);
            let program = program(&formula_source);
            assert_eq!(program.ta_input_formulas.len(), 1, "{context}");
            let at_defaults = pinewasm_hir::eval_ta_formula(
                &program.ta_input_formulas[0].ops,
                |input| match input {
                    0 => Some(a),
                    1 => Some(b),
                    _ => None,
                },
            );
            assert_eq!(at_defaults, Some(value), "{context}");
            assert_eq!(
                plots(&run(&formula_source, &[])),
                plots(&run(&source("", &format!("ta.sma(close, {value})")), &[])),
                "{context}"
            );
            checked += 1;
        }
    }
    assert!(checked >= 30, "{checked} grid points");
}

/// A `series int` helper parameter is not run-constant, so a calculated
/// argument there keeps the length its defaults give, reports `W0010`, and
/// adds no binding or formula row.
#[test]
fn a_series_helper_parameter_keeps_the_default_and_warns() {
    for (call, default) in [
        ("ta.sma(close, len)", 11),
        ("ta.rsi(close, len)", 11),
        ("ta.ema(close, math.max(len, 2))", 11),
    ] {
        let source = script(&format!("f(series int len) => {call}\n"), "plot(f(n + 1))");
        let program = program(&source);
        assert_eq!(abi(&program), 0, "{call}");
        assert!(program.ta_input_formulas.is_empty(), "{call}");
        assert!(program.ta_input_bindings.is_empty(), "{call}");
        let literal = plots(&run(
            &script(
                "",
                &format!("plot({})", call.replace("len", &default.to_string())),
            ),
            &[],
        ));
        for selected in [&[][..], &[(0, 20)][..]] {
            let result = run(&source, selected);
            assert_eq!(
                warnings(&result, "W0010"),
                1,
                "{call}: {:?}",
                result.diagnostics
            );
            assert_eq!(plots(&result), literal, "{call} {selected:?}");
        }
    }
}
