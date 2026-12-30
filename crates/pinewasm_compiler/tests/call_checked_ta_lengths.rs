//! An int TA parameter that follows an input is checked when its call runs,
//! if the input defaults give an illegal value or a selection may turn the
//! call off. A call that never runs then never stops the script.
//!
//! The first tests walk the builtin registry, so a new `ta.*` function with
//! an int parameter is covered without an edit here.

use pinewasm_compiler::{
    compile_and_run_with_libraries, compile_with_libraries, CompileOptions, InputValue, MarketData,
    Program, RunOptions, RunResult, RuntimeErrorKind, Value,
};
use pinewasm_semantics::{BuiltinFunctionKind, BuiltinRegistry, TaParamKind};

fn market() -> MarketData {
    let close: Vec<f64> = (0..160)
        .map(|i| {
            100.0 + (f64::from(i) / 9.0).sin() * 8.0 + (f64::from(i) / 4.0).cos() * 3.0
                - f64::from(i % 5)
        })
        .collect();
    MarketData {
        open: close.iter().map(|x| x - (x * 3.0).sin()).collect(),
        high: close.iter().map(|x| x + 2.0 + (x / 3.0).sin()).collect(),
        low: close.iter().map(|x| x - 2.0 - (x / 5.0).cos()).collect(),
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

type Libraries = Vec<(String, String)>;

fn run_with(source: &str, libraries: &Libraries, selected: &[(u32, i64)]) -> RunResult {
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
    run_with(source, &Vec::new(), selected)
}

fn plots(source: &str, result: &RunResult) -> Vec<Vec<Value>> {
    let compile = result.compile.as_ref().expect("compiled");
    assert!(compile.success, "{:?}\n{source}", result.diagnostics);
    assert!(
        result.runtime_errors.is_empty(),
        "{:?}\n{source}",
        result.runtime_errors
    );
    result
        .plots
        .iter()
        .map(|plot| plot.values.clone())
        .collect()
}

fn codes(source: &str, libraries: &Libraries) -> Vec<String> {
    compile_with_libraries(source, libraries, CompileOptions::default())
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.is_error())
        .filter_map(|diagnostic| diagnostic.code.clone())
        .collect()
}

fn program(source: &str) -> Program {
    let compiled = compile_with_libraries(source, &[], CompileOptions::default());
    assert!(compiled.success, "{:?}\n{source}", compiled.diagnostics);
    compiled.program.expect("program")
}

/// One int parameter of one function: a call with `LEN` in its place.
struct Site {
    name: String,
    call: String,
    /// The number of values the call returns.
    results: usize,
    /// The smallest legal value of the parameter.
    min: i64,
}

impl Site {
    /// Statements that store the call's value in the float `x`.
    fn assign(&self, length: &str, indent: &str) -> String {
        let call = self.call.replace("LEN", length);
        if self.results == 1 {
            return format!("{indent}x := {call}\n");
        }
        let names: Vec<String> = (0..self.results).map(|i| format!("v{i}")).collect();
        format!("{indent}[{}] = {call}\n{indent}x := v1\n", names.join(", "))
    }
}

/// Every int parameter of every stateful builtin.
fn sites() -> Vec<Site> {
    let mut sites = Vec::new();
    for function in BuiltinRegistry::standard_ref().functions() {
        let BuiltinFunctionKind::Ta(ta) = &function.kind else {
            continue;
        };
        let wrap = |call: String| match format!("{:?}", function.ret).as_str() {
            "Bool" => format!("({call} ? 1.0 : 0.0)"),
            _ => call,
        };
        let Some(params) = &function.ta_engine else {
            let (min, _) = function.params[1].int_literal_range.expect("a length");
            sites.push(Site {
                name: format!("{}.{}", function.name, function.params[1].name),
                call: format!("{}(close, LEN)", function.name),
                results: 1,
                min,
            });
            continue;
        };
        for (index, param) in params.iter().enumerate() {
            let TaParamKind::ConstInt { min, .. } = param.kind else {
                continue;
            };
            let args: Vec<&str> = params
                .iter()
                .enumerate()
                .map(|(other, param)| match param.kind {
                    _ if other == index => "LEN",
                    TaParamKind::Source | TaParamKind::SourceDefaulted(_) => "close",
                    TaParamKind::Condition => "close > open",
                    TaParamKind::ConstInt { .. } => "4",
                    TaParamKind::ConstFloat { .. } => "2.0",
                    TaParamKind::ConstPercent => "60",
                    TaParamKind::ConstBool { .. } => "true",
                    TaParamKind::ConstTimeframe { .. } => "\"1D\"",
                })
                .collect();
            sites.push(Site {
                name: format!("{}.{}", function.name, param.name),
                call: wrap(format!("{}({})", function.name, args.join(", "))),
                results: if ta.is_tuple() {
                    ta.engine_result_arity() as usize
                } else {
                    1
                },
                min,
            });
        }
    }
    assert!(sites.len() >= 50, "{} int parameters", sites.len());
    sites
}

fn header(default: i64) -> String {
    format!("//@version=6\nindicator(\"call checked\")\nn = input.int({default}, \"N\")\n")
}

/// How a script passes the length to a call that `n >= 5` guards.
struct Form {
    name: &'static str,
    /// The length as the script writes it, over `n`.
    length: &'static str,
    /// Selections, with the length each one gives. The first is the default.
    selected: [(i64, i64); 3],
    guard: &'static str,
}

const FORMS: &[Form] = &[
    Form {
        name: "direct, illegal default",
        length: "n",
        selected: [(-1, -1), (9, 9), (0, 0)],
        guard: "n >= 5",
    },
    Form {
        name: "direct, legal default",
        length: "n",
        selected: [(20, 20), (-1, -1), (9, 9)],
        guard: "n >= 5",
    },
    Form {
        name: "calculated, illegal default",
        length: "n * 2",
        selected: [(-1, -2), (9, 18), (0, 0)],
        guard: "n >= 5",
    },
    Form {
        name: "calculated, legal default",
        length: "n * 2",
        selected: [(20, 40), (-1, -2), (9, 18)],
        guard: "n >= 5",
    },
    Form {
        name: "negated, illegal default",
        length: "-n",
        selected: [(1, -1), (-9, 9), (0, 0)],
        guard: "-n >= 5",
    },
];

/// `wrap(length)` is a script whose guarded call uses `length`.
fn assert_skips_and_follows(
    label: &str,
    form: &Form,
    wrap: impl Fn(&str, i64) -> (String, Libraries),
) {
    let default = form.selected[0].0;
    let (source, libraries) = wrap(form.length, default);
    for (n, length) in form.selected {
        // A guard that is false skips the call whatever its length is.
        let literal = length.max(5).to_string();
        let (twin, twin_libraries) = wrap(&literal, default);
        let expected = plots(&twin, &run_with(&twin, &twin_libraries, &[(0, n)]));
        let actual = plots(&source, &run_with(&source, &libraries, &[(0, n)]));
        assert_eq!(
            actual, expected,
            "{label}, {}: n = {n}\n{source}",
            form.name
        );
        if n == default {
            let unset = plots(&source, &run_with(&source, &libraries, &[]));
            assert_eq!(unset, expected, "{label}, {}: default\n{source}", form.name);
        }
        if length < 5 {
            let close: Vec<Value> = market().close.into_iter().map(Value::Float).collect();
            assert_eq!(actual, vec![close], "{label}, {}: skipped", form.name);
        }
    }
}

/// Inside a block of the script.
#[test]
fn every_guarded_length_skips_and_follows_in_a_block() {
    for site in sites() {
        for form in FORMS {
            assert_skips_and_follows(&site.name, form, |length, default| {
                let source = format!(
                    "{}float x = close\nif {}\n{}plot(x)\n",
                    header(default),
                    form.guard,
                    site.assign(length, "    ")
                );
                (source, Vec::new())
            });
        }
    }
}

/// Inside a helper that the script calls behind the guard, for a `simple int`
/// and a `series int` parameter. A calculation reaches the `simple` one only:
/// a `series` parameter keeps a calculated length at the default (`W0010`).
/// A simple-only argument rejects a series even behind a false guard.
#[test]
fn every_guarded_length_skips_and_follows_in_a_helper() {
    for site in sites() {
        for form in FORMS {
            for qualifier in ["simple int", "series int"] {
                if qualifier == "series int"
                    && matches!(
                        site.name.as_str(),
                        "ta.ema.length"
                            | "ta.rma.length"
                            | "ta.rsi.length"
                            | "ta.hma.length"
                            | "ta.atr.length"
                            | "ta.rci.length"
                            | "ta.kc.length"
                            | "ta.kcw.length"
                            | "ta.linreg.offset"
                            | "ta.valuewhen.occurrence"
                            | "ta.supertrend.atrPeriod"
                            | "ta.tsi.short_length"
                            | "ta.tsi.long_length"
                            | "ta.macd.fastlen"
                            | "ta.macd.slowlen"
                            | "ta.macd.siglen"
                            | "ta.dmi.diLength"
                            | "ta.dmi.adxSmoothing"
                    )
                {
                    let source = format!(
                        "{}f(series int l) =>\n    float x = close\n{}    x\nplot({} ? f({}) : close)\n",
                        header(form.selected[0].0),
                        site.assign("l", "    "),
                        form.guard,
                        form.length,
                    );
                    assert_eq!(codes(&source, &Vec::new()), ["E0219"], "{source}");
                    continue;
                }
                if qualifier == "series int" && form.length == "n * 2" {
                    continue;
                }
                assert_skips_and_follows(
                    &format!("{} {qualifier}", site.name),
                    form,
                    |length, default| {
                        let source = format!(
                            "{}f({qualifier} l) =>\n    float x = close\n{}    x\nplot({} ? f({length}) : close)\n",
                            header(default),
                            site.assign("l", "    "),
                            form.guard,
                        );
                        (source, Vec::new())
                    },
                );
            }
        }
    }
}

#[test]
fn ema_rejects_forwarded_series_lengths_before_folding_or_binding_inputs() {
    for body in [
        "f(series int l) => ta.ema(close, math.max(l, 2))\nplot(f(n + 1))",
        "f(series int l) => ta.ema(length = l, source = close)\nplot(f(l = n))",
        "f(series int l = 2) => ta.ema(close, l)\nplot(f())",
        "g(x) => ta.ema(close, x)\nf(series int l) => g(l)\nplot(f(2))",
        "method avg(series int l) => ta.ema(close, l)\nplot(n.avg())",
        "f(series int l) => ta.ema(close, l)\nplot(request.security(syminfo.tickerid, \"D\", f(2)))",
    ] {
        let source = format!("{}{body}\n", header(2));
        assert_eq!(codes(&source, &Vec::new()), ["E0219"], "{source}");
        let simple = source.replace("series int", "simple int");
        assert!(codes(&simple, &Vec::new()).is_empty(), "{simple}");
    }

    let library =
        "//@version=6\nlibrary(\"lengths\")\nexport avg(series int l) => ta.ema(close, l)\n";
    let source = "//@version=6\nindicator(\"EMA\")\nimport u/lengths/1 as m\nplot(m.avg(2))\n";
    let libraries = vec![("u/lengths/1".into(), library.into())];
    assert_eq!(codes(source, &libraries), ["E0219"]);
}

/// Inside an exported library function that holds the guard.
#[test]
fn every_guarded_length_skips_and_follows_in_a_library() {
    for site in sites() {
        for form in FORMS {
            assert_skips_and_follows(&site.name, form, |length, default| {
                let library = format!(
                    "//@version=6\nlibrary(\"lengths\")\nexport f(simple int l, simple bool on) =>\n    float x = close\n    if on\n{}    x\n",
                    site.assign("l", "        ")
                );
                let source = format!(
                    "//@version=6\nindicator(\"call checked\")\nimport u/lengths/1 as m\nn = input.int({default}, \"N\")\nplot(m.f({length}, {}))\n",
                    form.guard
                );
                (source, vec![("u/lengths/1".to_string(), library)])
            });
        }
    }
}

/// One library function whose `switch` picks the average: an arm that the
/// selected kind does not take never checks the length.
#[test]
fn a_library_switch_over_averages_compiles_with_a_zero_default() {
    let library = "//@version=6\nlibrary(\"kinds\")\nexport ma(string kind, simple int length) =>\n    length < 1 ? close : switch kind\n        \"EMA\" => ta.ema(close, length)\n        \"RMA\" => ta.rma(close, length)\n        \"WMA\" => ta.wma(close, length)\n        \"HMA\" => ta.hma(close, length)\n        \"SMA\" => ta.sma(close, length)\n        \"ALMA\" => ta.alma(close, length, 0.85, 6)\n        => close\n";
    let libraries: Libraries = vec![("u/kinds/1".to_string(), library.to_string())];
    for (kind, call) in [
        ("EMA", "ta.ema(close, 9)"),
        ("RMA", "ta.rma(close, 9)"),
        ("WMA", "ta.wma(close, 9)"),
        ("HMA", "ta.hma(close, 9)"),
        ("SMA", "ta.sma(close, 9)"),
        ("ALMA", "ta.alma(close, 9, 0.85, 6)"),
    ] {
        let source = format!(
            "//@version=6\nindicator(\"kinds\")\nimport u/kinds/1 as m\nn = input.int(0)\nplot(m.ma(\"{kind}\", n))\n"
        );
        let plain = |call: &str| format!("//@version=6\nindicator(\"kinds\")\nplot({call})\n");
        for (selected, call) in [(vec![], "close"), (vec![(0, 9)], call)] {
            let twin = plain(call);
            assert_eq!(
                plots(&source, &run_with(&source, &libraries, &selected)),
                plots(&twin, &run(&twin, &[])),
                "{kind} {selected:?}"
            );
        }
    }
}

/// A length the script fixes itself is still an error where it is written,
/// behind a guard and through a library parameter too.
#[test]
fn an_illegal_literal_is_refused_for_every_function() {
    for site in sites() {
        for literal in [site.min - 1, 100_001] {
            let block = format!(
                "{}float x = close\nif n >= 5\n{}plot(x)\n",
                header(0),
                site.assign(&literal.to_string(), "    ")
            );
            assert!(
                codes(&block, &Vec::new()).contains(&"E0219".to_string()),
                "{}\n{block}",
                site.name
            );
            let library = format!(
                "//@version=6\nlibrary(\"lengths\")\nexport f(simple int l) =>\n    float x = close\n    if l > 5\n{}    x\n",
                site.assign("l", "        ")
            );
            let source = format!(
                "//@version=6\nindicator(\"literal\")\nimport u/lengths/1 as m\nplot(m.f({literal}))\n"
            );
            assert!(
                codes(&source, &vec![("u/lengths/1".to_string(), library)])
                    .contains(&"E0219".to_string()),
                "{} {literal}",
                site.name
            );
        }
    }
}

/// A calculation that the program cannot carry is checked at the input
/// defaults, so the guard does not help an illegal one. The same forms
/// compile where the function reads its length when the call runs.
#[test]
fn an_illegal_default_without_a_carried_calculation_is_refused() {
    const EVERY: &[&str] = &[
        "rsi", "wma", "sma", "ema", "rma", "hma", "vwma", "highest", "median", "change",
    ];
    const FIXED: &[&str] = &["rsi", "wma", "rma", "hma", "change"];
    let long = format!("ta.F(close, n{})", " + n".repeat(20));
    let helper = "f(series int l) =>\n    ta.F(close, l)\n";
    for (prelude, call, refused) in [
        (helper, "f(n * 2)", EVERY.to_vec()),
        (helper, "f(n)", vec!["ema", "rsi", "rma", "hma"]),
        (
            "",
            long.as_str(),
            EVERY.iter().copied().filter(|f| *f != "ema").collect(),
        ),
        ("", "ta.F(close, n / 2)", FIXED.to_vec()),
        ("", "ta.F(close, math.round(n * 0.5))", FIXED.to_vec()),
        ("", "ta.F(close, int(n * 1.0))", FIXED.to_vec()),
        ("", "ta.F(close, math.abs(n))", FIXED.to_vec()),
        (
            "series int l = n\n",
            "ta.F(close, l)",
            [FIXED, &["ema"]].concat(),
        ),
    ] {
        for function in EVERY {
            let source = format!("{}{prelude}plot(n > 0 ? {call} : close)\n", header(0))
                .replace("ta.F(", &format!("ta.{function}("));
            let expected: &[&str] = if refused.contains(function) {
                &["E0219"]
            } else {
                &[]
            };
            assert_eq!(codes(&source, &Vec::new()), expected, "{source}");
        }
    }
}

/// An illegal default that a reached call uses stops the run at that call's
/// first bar, with the place of the call and the trades made before it.
#[test]
fn a_reached_illegal_length_stops_at_the_call() {
    for site in sites() {
        for (default, length) in [
            (site.min - 1, "n"),
            (200_000, "n"),
            (-3, "n * 2"),
            (60_000, "n * 2"),
        ] {
            let source = format!(
                "//@version=6\nstrategy(\"reached\")\nn = input.int({default}, \"N\")\nif bar_index == 1\n    strategy.entry(\"L\", strategy.long)\nif bar_index == 2\n    strategy.close(\"L\")\nfloat x = close\nif bar_index >= 5\n{}plot(x)\n",
                site.assign(length, "    ")
            );
            let result = run(&source, &[]);
            assert!(
                result.compile.as_ref().is_some_and(|c| c.success),
                "{:?}\n{source}",
                result.diagnostics
            );
            let error = result
                .runtime_errors
                .first()
                .unwrap_or_else(|| panic!("no error\n{source}"));
            assert_eq!(error.kind, RuntimeErrorKind::InvalidTaLength, "{source}");
            assert_eq!(error.bar_index, Some(5), "{error:?}\n{source}");
            assert!(error.span.is_some(), "{error:?}\n{source}");
            assert_eq!(
                result.strategy.as_ref().map(|s| s.trades.len()),
                Some(1),
                "{source}"
            );
            // The same call follows a legal selection.
            let twin = source.replace("n * 2", "18");
            let expected = if length == "n" {
                source.replace(&site.assign("n", "    "), &site.assign("9", "    "))
            } else {
                twin
            };
            assert_eq!(
                plots(&source, &run(&source, &[(0, 9)])),
                plots(&expected, &run(&expected, &[(0, 9)])),
                "{source}"
            );
        }
    }
}

/// An unguarded `ta.ema` whose calculated length is illegal at the defaults
/// stops at the first bar. A legal selection gives the literal length.
#[test]
fn a_calculated_average_stops_at_the_first_bar() {
    for (length, legal, literal) in [("n - 20", 29, 9), ("n * 10001", 2, 20_002)] {
        let source = |length: &str| format!("{}plot(ta.ema(close, {length}))\n", header(10));
        let calculated = source(length);
        let result = run(&calculated, &[]);
        assert_eq!(
            result.runtime_errors[0].kind,
            RuntimeErrorKind::InvalidTaLength,
            "{length}"
        );
        assert_eq!(result.runtime_errors[0].bar_index, Some(0), "{length}");
        let twin = source(&literal.to_string());
        assert_eq!(
            plots(&calculated, &run(&calculated, &[(0, legal)])),
            plots(&twin, &run(&twin, &[])),
            "{length}"
        );
    }
}

/// The error names the inputs a calculated length reads.
#[test]
fn a_reached_calculated_length_names_its_inputs() {
    let source = format!(
        "{}m = input.int(1)\nplot(bar_index >= 5 ? ta.wma(close, n * m) : close)\n",
        header(0)
    );
    let result = run(&source, &[]);
    assert_eq!(
        result.runtime_errors[0].message,
        "calculated length from inputs {0, 1} is outside the legal TA parameter range 1..=100000 or overflows"
    );
}

const ABI_BEFORE_CALL_CHECKS: u32 = 3;

/// Which programs carry a call check, by their runtime ABI.
#[test]
fn only_a_call_that_needs_it_is_checked_when_it_runs() {
    let abi = |input: &str, call: &str| {
        program(&format!(
            "//@version=6\nindicator(\"abi\")\non = input.bool(true)\nlen = {input}\nplot({call})\n"
        ))
        .header
        .runtime_abi_version
    };
    for (input, call, checked) in [
        ("input.int(20)", "ta.sma(close, len)", false),
        ("input.int(20)", "ta.sma(close, len * 2)", false),
        (
            "input.int(20, minval=1)",
            "on ? ta.sma(close, len) : na",
            false,
        ),
        (
            "input.int(20, minval=1)",
            "on ? ta.rsi(close, len + 1) : na",
            false,
        ),
        (
            "input.int(20, options=[5, 20])",
            "on ? ta.rsi(close, len) : na",
            false,
        ),
        (
            "input.int(3, minval=0)",
            "on ? ta.linreg(close, 10, len) : na",
            false,
        ),
        ("input.int(20)", "on ? ta.sma(close, len) : na", true),
        (
            "input.int(20, minval=0)",
            "on ? ta.sma(close, len) : na",
            true,
        ),
        (
            "input.int(20, minval=1)",
            "on ? ta.hma(close, len) : na",
            true,
        ),
        ("input.int(0)", "ta.sma(close, len)", true),
        ("input.int(0)", "ta.rsi(close, len * 2)", true),
    ] {
        assert_eq!(
            abi(input, call) > ABI_BEFORE_CALL_CHECKS,
            checked,
            "{input}: {call}"
        );
    }
}

/// A guard on another input: the check moves from the start of the run to the
/// call, and no result changes.
#[test]
fn a_separate_switch_turns_the_check_off_with_the_call() {
    let source = "//@version=6\nindicator(\"switch\")\non = input.bool(true)\nlen = input.int(20)\nplot(on ? ta.sma(close, len) : na)\n";
    let run_at = |source: &str, on: bool, len: Option<i64>| {
        let mut options = RunOptions::default();
        options.inputs.insert(0, InputValue::Bool(on));
        if let Some(len) = len {
            options.inputs.insert(1, InputValue::Int(len));
        }
        compile_and_run_with_libraries(source, &[], &market(), CompileOptions::default(), &options)
    };
    for (len, literal) in [(None, "20"), (Some(9), "9")] {
        let twin = source.replace("close, len", &format!("close, {literal}"));
        assert_eq!(
            plots(source, &run_at(source, true, len)),
            plots(&twin, &run_at(&twin, true, None))
        );
    }
    let off = plots(source, &run_at(source, false, Some(0)));
    assert!(off[0].iter().all(|value| matches!(value, Value::Na)));
    let reached = run_at(source, true, Some(0));
    assert_eq!(
        reached.runtime_errors[0].kind,
        RuntimeErrorKind::InvalidTaLength
    );
    assert_eq!(reached.runtime_errors[0].bar_index, Some(0));
}

/// Documented limit: a call whose length cannot go below the minimum keeps
/// the check at the start of the run, so a guard does not hide a selection
/// above the maximum.
#[test]
fn a_selection_above_the_maximum_still_stops_before_the_run() {
    let source = "//@version=6\nindicator(\"maximum\")\nlen = input.int(20, minval=1)\nplot(len <= 100 ? ta.sma(close, len) : close)\n";
    let result = run(source, &[(0, 200_000)]);
    assert_eq!(
        result.runtime_errors[0].kind,
        RuntimeErrorKind::InvalidTaLength
    );
    assert_eq!(result.runtime_errors[0].bar_index, None);
}

/// Inside a requested expression, for the chart's own symbol: written in the
/// request's function, read through a name, and forwarded through a helper.
#[test]
fn every_guarded_length_skips_and_follows_in_a_request() {
    for site in sites() {
        for form in FORMS {
            for spelling in ["inside", "through a name", "through a helper"] {
                let label = format!("{} requested {spelling}", site.name);
                assert_skips_and_follows(&label, form, |length, default| {
                    let request = |what: &str| {
                        format!(
                            "plot(request.security(syminfo.tickerid, timeframe.period, {what}))\n"
                        )
                    };
                    let guard = form.guard;
                    let body = match spelling {
                        "inside" => format!(
                            "f() =>\n    float x = close\n    if {guard}\n{}    x\n{}",
                            site.assign(length, "        "),
                            request("f()")
                        ),
                        "through a name" => format!(
                            "float x = close\nif {guard}\n{}{}",
                            site.assign(length, "    "),
                            request("x")
                        ),
                        _ => format!(
                            "f(simple int l, simple bool on) =>\n    float x = close\n    if on\n{}    x\n{}",
                            site.assign("l", "        "),
                            request(&format!("f({length}, {guard})"))
                        ),
                    };
                    (format!("{}{body}", header(default)), Vec::new())
                });
            }
        }
    }
}

/// Calls whose length the input defaults put out of range, with a selection
/// that gives length 9.
const ILLEGAL_DEFAULTS: &[(i64, &str, i64)] = &[
    (0, "ta.atr(LEN)", 9),
    (0, "ta.atr(-LEN)", -9),
    (0, "ta.atr(LEN * 3)", 3),
    (0, "ta.sma(close, LEN)", 9),
    (0, "ta.sma(close, LEN * 3)", 3),
    (0, "ta.change(close, LEN)", 9),
    (0, "ta.change(close, LEN * 3)", 3),
    (0, "ta.rsi(close, LEN)", 9),
    (0, "ta.rsi(close, LEN * 3)", 3),
    (0, "ta.wma(close, LEN * 3)", 3),
    (0, "ta.vwma(close, LEN)", 9),
    (0, "ta.hma(close, LEN)", 9),
    (0, "ta.ema(close, LEN)", 9),
    (0, "ta.ema(close, LEN * 3)", 3),
    // The input's own default equals the placeholder here.
    (1, "ta.rsi(close, LEN - 1)", 10),
    (1, "ta.sma(close, LEN - 1)", 10),
    (1, "ta.atr(LEN - 1)", 10),
];

/// The call of `ILLEGAL_DEFAULTS` with length 9.
fn nine(call: &str) -> String {
    ["-LEN", "LEN * 3", "LEN - 1", "LEN"]
        .iter()
        .fold(call.to_owned(), |call, length| call.replace(length, "9"))
}

/// A request never takes the legal length that a chart call with an illegal
/// default only starts its state with. For the chart's own symbol the requested
/// call checks the run's own length when it runs, as the chart's does. For
/// another symbol the host needs a length before the run, so there is none.
#[test]
fn a_request_never_reads_a_placeholder_length() {
    for &(default, call, selected) in ILLEGAL_DEFAULTS {
        for symbol in ["syminfo.tickerid", "\"MARKET:ACME\""] {
            // The last ones do not run the call on the chart.
            for (prelude, read, on_chart) in [
                (format!("s = {}\n", call.replace("LEN", "n")), "s", true),
                (
                    format!("s = {}\nt = s\n", call.replace("LEN", "n")),
                    "t",
                    true,
                ),
                (
                    format!(
                        "f(simple int l) =>\n    {}\ns = f(n)\n",
                        call.replace("LEN", "l")
                    ),
                    "s",
                    true,
                ),
                (
                    format!("f() =>\n    {}\n", call.replace("LEN", "n")),
                    "f()",
                    false,
                ),
                (String::new(), &*call.replace("LEN", "n"), false),
            ] {
                let source = format!(
                    "{}{prelude}plot(request.security({symbol}, \"1D\", {read}))\n",
                    header(default)
                );
                if symbol != "syminfo.tickerid" {
                    let code = if on_chart { "E0244" } else { "E0219" };
                    assert_eq!(codes(&source, &Vec::new()), [code], "{source}");
                    continue;
                }
                let stopped = run(&source, &[]);
                assert!(
                    stopped.compile.as_ref().is_some_and(|c| c.success),
                    "{source}"
                );
                let error = stopped.runtime_errors.first().expect("an illegal length");
                assert_eq!(error.kind, RuntimeErrorKind::InvalidTaLength, "{source}");
                assert_eq!(error.bar_index, Some(0), "{source}");
                assert_eq!(
                    error
                        .message
                        .starts_with("`request.security` on timeframe `1D`, bar 0: "),
                    !on_chart,
                    "{error:?}\n{source}"
                );
                let twin = format!(
                    "{}plot(request.security(syminfo.tickerid, \"1D\", {}))\n",
                    header(default),
                    nine(call)
                );
                assert_eq!(
                    plots(&source, &run(&source, &[(0, selected)])),
                    plots(&twin, &run(&twin, &[])),
                    "{source}"
                );
            }
        }
    }
}

/// A guarded chart call with a legal default that a request shares: the
/// request still follows a selection, or keeps the default for another symbol.
#[test]
fn a_request_still_shares_a_guarded_call_with_a_legal_default() {
    for call in [
        "ta.hma(close, LEN)",
        "ta.wma(close, LEN)",
        "ta.vwma(close, LEN)",
        "ta.rsi(close, LEN)",
        "ta.sma(close, LEN)",
        "ta.change(close, LEN)",
        "ta.atr(LEN)",
    ] {
        for (symbol, follows) in [("syminfo.tickerid", true), ("\"MARKET:ACME\"", false)] {
            let source = |length: &str| {
                format!(
                    "{}on = input.bool(true)\nfloat e = close\nif on\n    s = {}\n    e := request.security({symbol}, \"1D\", s)\nplot(e)\n",
                    header(20),
                    call.replace("LEN", length)
                )
            };
            let calculated = source("n * 2");
            assert!(codes(&calculated, &Vec::new()).is_empty(), "{calculated}");
            if follows {
                for (selected, literal) in [(vec![], "40"), (vec![(0, 9)], "18")] {
                    let twin = source(literal);
                    assert_eq!(
                        plots(&calculated, &run(&calculated, &selected)),
                        plots(&twin, &run(&twin, &[])),
                        "{calculated}"
                    );
                }
            }
        }
    }
}
