//! Every length of the engine functions, and the `occurrence` of
//! `ta.valuewhen`, takes any `simple int`, read when the call runs. So a length
//! calculated from an input follows the selected input. The published
//! reference gives these lengths the qualifier `simple` or `series`
//! (<https://www.tradingview.com/pine-script-reference/v6/>).

use pinewasm_compiler::{
    compile, compile_with_libraries, run_program, CompileOptions, InputValue, MarketData, Program,
    RealtimeSim, RunOptions, RunResult, RuntimeErrorKind, Tick, Value,
};
use pinewasm_csil::CsilInstr;

/// A call with `{}` in place of one length, and the name of that length. Every
/// call plots all its results.
const CALLS: &[(&str, &str)] = &[
    ("a = ta.rma(s, {})", "length"),
    ("a = ta.rsi(s, {})", "length"),
    ("a = ta.atr({})", "length"),
    ("a = ta.hma(s, {})", "length"),
    ("a = ta.wma(s, {})", "length"),
    ("a = ta.stdev(s, {})", "length"),
    ("a = ta.stdev(s, {}, false)", "length"),
    ("a = ta.variance(s, {})", "length"),
    ("a = ta.dev(s, {})", "length"),
    ("a = math.sum(s, {})", "length"),
    ("a = ta.mom(s, {})", "length"),
    ("a = ta.roc(s, {})", "length"),
    ("a = ta.cci(s, {})", "length"),
    ("a = ta.cmo(s, {})", "length"),
    ("a = ta.cog(s, {})", "length"),
    ("a = ta.correlation(s, high * low, {})", "length"),
    ("a = ta.linreg(s, {}, 1)", "length"),
    ("a = ta.mfi(s, {})", "length"),
    ("a = ta.wpr({})", "length"),
    ("a = ta.stoch(s, high, low, {})", "length"),
    (
        "a = ta.stoch(close, s, bar_index % 7 == 3 ? na : low, {})",
        "length",
    ),
    ("a = ta.percentrank(s, {})", "length"),
    (
        "a = ta.percentile_linear_interpolation(s, {}, 40)",
        "length",
    ),
    ("a = ta.percentile_nearest_rank(s, {}, 40)", "length"),
    ("a = ta.rising(s, {}) ? 1 : 0", "length"),
    ("a = ta.falling(s, {}) ? 1 : 0", "length"),
    ("a = ta.highestbars(s, {})", "length"),
    ("a = ta.highestbars({})", "length"),
    ("a = ta.lowestbars(s, {})", "length"),
    ("a = ta.lowestbars({})", "length"),
    ("a = ta.bbw(s, {}, 2)", "length"),
    ("a = ta.kcw(s, {}, 2)", "length"),
    ("a = ta.alma(s, {}, 0.8, 6)", "length"),
    ("a = ta.alma(s, {}, 0.8, 6, true)", "length"),
    ("a = ta.rci(s, {})", "length"),
    ("a = ta.tsi(s, {}, 7)", "short_length"),
    ("a = ta.tsi(s, 3, {})", "long_length"),
    ("[a, b, c] = ta.macd(s, {}, 9, 4)", "fastlen"),
    ("[a, b, c] = ta.macd(s, 3, {}, 4)", "slowlen"),
    ("[a, b, c] = ta.macd(s, 3, 7, {})", "siglen"),
    ("[a, b, c] = ta.bb(s, {}, 2)", "length"),
    ("[a, b, c] = ta.kc(s, {}, 2)", "length"),
    ("[a, b, c] = ta.kc(s, {}, 2, false)", "length"),
    ("[a, b, c] = ta.dmi({}, 4)", "diLength"),
    ("[a, b, c] = ta.dmi(5, {})", "adxSmoothing"),
    ("[a, b] = ta.supertrend(2, {})", "atrPeriod"),
    ("a = ta.valuewhen(close > open, s, {})", "occurrence"),
    (
        "a = ta.valuewhen(close > open, bar_index, {})",
        "occurrence",
    ),
    (
        "a = ta.valuewhen(close > open, high > 110, {}) ? 1 : 0",
        "occurrence",
    ),
    (
        "a = color.r(ta.valuewhen(close > open, color.rgb(bar_index, 1, 2), {}))",
        "occurrence",
    ),
];

/// Whether the function has a run-time window, which takes every length that is
/// not fixed before the run, also one that changes between bars.
fn takes_a_changing_length(call: &str) -> bool {
    ["ta.wma(", "ta.mom(", "ta.roc("]
        .iter()
        .any(|function| call.contains(function))
}

/// A source with missing values.
const SOURCE: &str = "s = bar_index % 11 == 7 ? na : close\n";

fn market() -> MarketData {
    let close: Vec<f64> = (0..80)
        .map(|i| 100.0 + ((i * 7) % 13) as f64 + ((i * i) % 17) as f64 * 0.73)
        .collect();
    let lane = |offset: &dyn Fn(usize) -> f64| -> Vec<f64> {
        close
            .iter()
            .enumerate()
            .map(|(bar, close)| close + offset(bar))
            .collect()
    };
    MarketData {
        open: lane(&|bar| if bar % 3 == 0 { 0.7 } else { -0.5 }),
        high: lane(&|bar| 1.0 + (bar % 4) as f64 * 0.3),
        low: lane(&|bar| -1.2 - (bar % 5) as f64 * 0.2),
        volume: (0..80).map(|bar| 1.0 + (bar % 7) as f64).collect(),
        time: (0..80).map(|bar| bar * 1_800_000).collect(),
        timeframe: "30".to_owned(),
        close,
        ..MarketData::default()
    }
}

/// Twelve bars for values worked out by hand.
fn small_market() -> MarketData {
    let close = [
        10.0, 12.0, 11.0, 14.0, 13.0, 17.0, 15.0, 18.0, 16.0, 21.0, 19.0, 20.0,
    ];
    MarketData {
        open: close.to_vec(),
        high: close.iter().map(|close| close + 1.0).collect(),
        low: close.iter().map(|close| close - 2.0).collect(),
        close: close.to_vec(),
        volume: vec![1.0; close.len()],
        time: (0..12).map(|bar| bar * 60_000).collect(),
        ..MarketData::default()
    }
}

fn script(setup: &str, call: &str, length: &str) -> String {
    let count = match call.split_once(']') {
        Some((names, _)) if names.starts_with('[') => names.split(',').count(),
        _ => 1,
    };
    let outputs: String = ["a", "b", "c"][..count]
        .iter()
        .map(|name| format!("plot({name})\n"))
        .collect();
    format!(
        "//@version=6\nindicator(\"L\")\n{SOURCE}{setup}\n{}\n{outputs}",
        call.replace("{}", length)
    )
}

fn program(source: &str) -> Program {
    let result = compile(source, CompileOptions::default());
    assert!(
        result.diagnostics.is_empty(),
        "{source}\n{:?}",
        result.diagnostics
    );
    result.program.expect("compiles")
}

/// The code and message of each diagnostic.
fn reports(source: &str) -> Vec<(String, String)> {
    compile(source, CompileOptions::default())
        .diagnostics
        .iter()
        .map(|diagnostic| (diagnostic.code.clone().unwrap(), diagnostic.message.clone()))
        .collect()
}

fn selected(value: i64) -> RunOptions {
    RunOptions {
        inputs: [(0, InputValue::Int(value))].into(),
        ..RunOptions::default()
    }
}

fn plots(run: &RunResult) -> Vec<Vec<Option<f64>>> {
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    run.plots
        .iter()
        .map(|plot| {
            plot.values
                .iter()
                .map(|value| match value {
                    Value::Float(value) => Some(*value),
                    Value::Int(value) => Some(*value as f64),
                    Value::Na => None,
                    other => panic!("{other:?}"),
                })
                .collect()
        })
        .collect()
}

fn values(source: &str, options: &RunOptions) -> Vec<Vec<Option<f64>>> {
    plots(&run_program(&program(source), &market(), options))
}

fn reads_a_length(program: &Program) -> bool {
    program
        .ta_states
        .iter()
        .any(|call| call.runtime_params != 0)
}

fn has_a_window(program: &Program) -> bool {
    let mut code = program.functions[0].code.iter();
    code.any(|instr| matches!(instr, CsilInstr::WindowStatisticDynamic { .. }))
}

/// The last three values of `expression` over [`small_market`].
fn last_values(expression: &str, length: i64) -> Vec<Option<f64>> {
    let source = format!("//@version=6\nindicator(\"H\")\nn = input.int(4)\nplot({expression})\n");
    let run = run_program(&program(&source), &small_market(), &selected(length));
    plots(&run)[0][9..].to_vec()
}

/// The expected values come from the published formulas, worked out apart from
/// this repository.
#[test]
fn an_input_calculation_follows_the_selected_length() {
    let rsi_3 = [77.90024021478028, 59.50993091537132, 65.60056858564322];
    let cases: &[(&str, i64, [f64; 3])] = &[
        ("ta.rsi(close, n / 2)", 6, rsi_3),
        // The call uses the whole part of 3.5.
        ("ta.rsi(close, n / 2)", 7, rsi_3),
        (
            "ta.rsi(close, n / 2)",
            4,
            [82.4654622741764, 53.40674466620784, 65.5470737913486],
        ),
        (
            "ta.rma(close, n / 2)",
            6,
            [17.447187928669408, 17.964791952446273, 18.643194634964182],
        ),
        (
            "ta.atr(n / 2)",
            8,
            [4.38629150390625, 4.2897186279296875, 3.9672889709472656],
        ),
        (
            "ta.stdev(close, n / 2)",
            6,
            [2.0548046676563256, 2.0548046676563256, 0.816496580927726],
        ),
        ("math.sum(close, n / 2)", 8, [70.0, 74.0, 76.0]),
        ("ta.mom(close, n / 2)", 6, [6.0, 1.0, 4.0]),
        (
            "ta.wma(close, n / 2)",
            6,
            [18.833333333333332, 19.166666666666668, 19.833333333333332],
        ),
        (
            "ta.hma(close, n / 2)",
            8,
            [19.188888888888886, 20.41111111111111, 20.033333333333335],
        ),
    ];
    for (expression, length, expected) in cases {
        for (value, expected) in last_values(expression, *length).iter().zip(expected) {
            let value = value.expect("a value");
            assert!(
                (value - expected).abs() < 1e-9,
                "{expression} with {length}: {value} is not {expected}"
            );
        }
    }
    let hull = "ta.wma(2 * ta.wma(close, n / 2) - ta.wma(close, n), math.round(math.sqrt(n)))";
    let values = last_values(hull, 9);
    assert_eq!(values[0], None);
    assert!((values[1].unwrap() - 19.877777777777776).abs() < 1e-9);
    assert!((values[2].unwrap() - 20.59259259259259).abs() < 1e-9);
}

/// The literal form of each call is a separate route, with its own window.
#[test]
fn every_length_equals_its_literal() {
    for (call, _) in CALLS {
        // 30 is above the length from which the extrema keep a queue.
        for length in [2_i64, 3, 7, 30] {
            let expected = values(
                &script("", call, &length.to_string()),
                &RunOptions::default(),
            );
            let doubled = selected(length * 2);
            let input = "n = input.int(4)";
            for (setup, argument, options) in [
                (input, "n / 2".to_owned(), &doubled),
                (input, "math.round(n / 2)".to_owned(), &doubled),
                (input, "n > 3 ? n / 2 : 1".to_owned(), &doubled),
                (
                    "n = input.int(0)",
                    format!("{} / n", length * 4),
                    &selected(4),
                ),
                (
                    "g(a, b) => a + b",
                    format!("g(1, {})", length - 1),
                    &RunOptions::default(),
                ),
                (
                    "",
                    format!("timeframe.multiplier - {}", 30 - length),
                    &RunOptions::default(),
                ),
            ] {
                let source = script(setup, call, &argument);
                assert_eq!(values(&source, options), expected, "{source}");
                let program = program(&source);
                let windows = takes_a_changing_length(call);
                assert_eq!(reads_a_length(&program), !windows, "{source}");
                assert_eq!(has_a_window(&program), windows, "{source}");
                // Only a call that reads its length needs the newest number.
                let abi = program.header.runtime_abi_version;
                assert_eq!(abi, if windows { 0 } else { 9 }, "{source}");
            }
        }
    }
}

#[test]
fn constants_inputs_and_carried_calculations_keep_the_fixed_call() {
    for (call, _) in CALLS {
        let literal = program(&script("", call, "3"));
        for (setup, argument) in [
            ("", "(3)"),
            ("k = 3", "k"),
            ("k = 9", "k / 3"),
            ("k = input.int(3)", "k"),
            ("k = input.int(-3)", "-k"),
            ("k = input.int(1)", "k + 2"),
            ("k = input.int(3)", "math.max(k, 2)"),
        ] {
            let fixed = program(&script(setup, call, argument));
            assert!(!reads_a_length(&fixed), "{call} {setup} {argument}");
            assert_eq!(fixed.ta_states, literal.ta_states, "{call} {setup}");
            assert!(fixed.header.runtime_abi_version < 8);
            assert!(!fixed.to_json().contains("runtime_params"));
        }
    }
}

#[test]
fn every_constant_form_of_the_reference_is_a_length() {
    let expected = values(
        &script("", "a = ta.rsi(s, {})", "3"),
        &RunOptions::default(),
    );
    for (setup, argument) in [
        ("add(a, b) => a + b\nconst int k = add(1, 2)", "k"),
        ("", "true ? 3 : 2"),
        (
            "m = input.string(\"x\")\nk = switch m\n    \"x\" => 3\n    => 5",
            "k",
        ),
        ("m = input.bool(true)", "m ? 3 : 9"),
        ("", "str.length(\"abc\")"),
        ("", "input.int(6) / 2"),
        ("n = input.int(6)", "nz(n) / 2"),
    ] {
        let source = script(setup, "a = ta.rsi(s, {})", argument);
        assert_eq!(
            values(&source, &RunOptions::default()),
            expected,
            "{source}"
        );
    }
}

#[test]
fn a_call_reads_two_numbers() {
    let options = RunOptions {
        inputs: [(0, InputValue::Int(8)), (1, InputValue::Int(6))].into(),
        ..RunOptions::default()
    };
    let setup = "n = input.int(4)\nk = input.int(2)";
    for (call, literal) in [
        (
            "[a, b, c] = ta.bb(s, n / 2, k * 0.5)",
            "[a, b, c] = ta.bb(s, 4, 3.0)",
        ),
        (
            "a = ta.percentile_linear_interpolation(s, n / 2, k * 10.0)",
            "a = ta.percentile_linear_interpolation(s, 4, 60.0)",
        ),
        ("a = ta.linreg(s, n / 2, k / 2)", "a = ta.linreg(s, 4, 3)"),
        (
            "[a, b, c] = ta.macd(s, k, n * 2, n / 2)",
            "[a, b, c] = ta.macd(s, 6, 16, 4)",
        ),
        ("a = ta.tsi(s, n / 2, k / 2)", "a = ta.tsi(s, 4, 3)"),
        (
            "a = ta.stdev(length = n / 2, source = s)",
            "a = ta.stdev(s, 4)",
        ),
    ] {
        assert_eq!(
            values(&script(setup, call, ""), &options),
            values(&script("", literal, ""), &RunOptions::default()),
            "{call}"
        );
    }
}

#[test]
fn functions_methods_and_libraries_pass_the_length_on() {
    let expected = values(
        &script("", "a = ta.stdev(s, {})", "3"),
        &RunOptions::default(),
    );
    let input = "n = input.int(4)";
    for declaration in ["f(x, l)", "f(float x, int l)", "f(float x, simple int l)"] {
        let setup = format!("{input}\n{declaration} => ta.stdev(x, l)");
        for length in ["n / 2", "n > 1 ? n / 2 : 1"] {
            let source = script(&setup, "a = f(s, {})", length);
            assert_eq!(values(&source, &selected(6)), expected, "{source}");
        }
    }
    // A `series` parameter that holds a calculation of inputs.
    let setup = format!("{input}\nf(float x, series int l) => ta.stdev(x, l)");
    for (length, selection) in [("n / 2", 6), ("n - 1", 4), ("n * 3", 1)] {
        let source = script(&setup, "a = f(s, {})", length);
        assert_eq!(values(&source, &selected(selection)), expected, "{source}");
    }
    let setup = format!("{input}\nmethod f(float x, int l) => ta.stdev(x, l)");
    let source = script(&setup, "a = s.f({})", "n / 2");
    assert_eq!(values(&source, &selected(6)), expected, "{source}");

    let library = "//@version=6\nlibrary(\"Lib\")\nexport dev(float x, simple int l) =>\n    ta.stdev(x, l)\n";
    let source = script(
        &format!("import User/Lib/1 as lib\n{input}"),
        "a = lib.dev(s, {})",
        "n / 2",
    );
    let compiled = compile_with_libraries(
        &source,
        &[("User/Lib/1".to_owned(), library.to_owned())],
        CompileOptions::default(),
    );
    assert!(
        compiled.diagnostics.is_empty(),
        "{:?}",
        compiled.diagnostics
    );
    let run = run_program(&compiled.program.unwrap(), &market(), &selected(6));
    assert_eq!(plots(&run), expected);

    // An expression with an effect runs once for each call.
    let source = "//@version=6\nindicator(\"E\")\nvar runs = array.new_int()\nf() =>\n    runs.push(1)\n    3\nplot(ta.stdev(close, f()))\nplot(runs.size())\n";
    let run = values(source, &RunOptions::default());
    assert_eq!(run[1][4], Some(5.0));
}

/// `ta.sma` reads a calculation that the program cannot carry when it runs. The
/// expected values are plain averages, worked out here.
#[test]
fn an_average_follows_a_calculation_that_the_program_cannot_carry() {
    let average = |length: usize| -> Vec<Option<f64>> {
        let close = market().close;
        (1..=close.len())
            .map(|end| {
                let start = end.checked_sub(length)?;
                Some(close[start..end].iter().sum::<f64>() / length as f64)
            })
            .collect()
    };
    let helper = "f(series int l) => ta.sma(close, l)";
    let long = format!("ta.sma(close, n{})", " - 1 + 1".repeat(20));
    for (setup, call, length) in [
        (helper, "f(n * 2)", 12),
        (helper, "f(n + 1)", 7),
        ("f(series int l) => ta.sma(close, -l)", "f(-n - 1)", 7),
        ("", long.as_str(), 6),
        (
            "",
            "ta.sma(close, n + 9007199254740993 - 9007199254740993)",
            6,
        ),
    ] {
        for body in ["plot(X)", "plot(<<X>>)", "r = X\nplot(<<r>>)"] {
            let source = request(setup, "", "syminfo.tickerid", &body.replace('X', call));
            let (warnings, plots) = run_warned(&source, &selected(6));
            assert!(
                warnings.iter().all(|warning| !warning.starts_with("W0010")),
                "{source}: {warnings:?}"
            );
            for (bar, (found, expected)) in plots[0].iter().zip(average(length)).enumerate() {
                assert_eq!(found.is_some(), expected.is_some(), "{source} {bar}");
                let difference = found.unwrap_or(0.0) - expected.unwrap_or(0.0);
                assert!(difference.abs() < 1e-9, "{source} {bar}");
            }
        }
        // For another symbol the host is asked for the length of the defaults.
        let default = match length {
            12 => 8,
            7 => 5,
            _ => 4,
        };
        let body = format!("r = {call}\nplot(<<r>>)");
        let compiled = compile(
            &request(setup, "", "\"AAA:B\"", &body),
            CompileOptions::default(),
        );
        let warned = compiled.diagnostics.iter().filter(|diagnostic| {
            diagnostic.code.as_deref() == Some("W0010")
                && diagnostic.message.starts_with("`ta.sma` argument `length`")
                && diagnostic.message.ends_with(&format!("({default})"))
        });
        assert_eq!(warned.count(), 1, "{call}: {:?}", compiled.diagnostics);
        let host = format!("ta.sma:{default}(");
        assert!(
            compiled.program.unwrap().to_json().contains(&host),
            "{call}"
        );
    }
    // An illegal default is checked where the call runs.
    let source = request(
        "f(series int l) => ta.sma(close, l)",
        "",
        "",
        "plot(f(n - 4))",
    );
    let run = run_program(&program(&source), &market(), &RunOptions::default());
    assert_eq!(
        run.runtime_errors[0].kind,
        RuntimeErrorKind::InvalidTaLength
    );
    assert_eq!(values(&source, &selected(7))[0], average(3));
}

/// `ta.change` reads such a calculation too, for every type of its source. A
/// request for another symbol that names the call keeps the default.
#[test]
fn a_change_follows_a_calculation_that_the_program_cannot_carry() {
    let helper = "f(series int l) => ta.change(SOURCE, l)";
    let long = format!("ta.change(SOURCE, n{})", " - 1 + 1".repeat(20));
    for source in ["close", "bar_index * bar_index", "close > open"] {
        let shown = |call: &str| match source {
            "close > open" => format!("r = {call}\nplot(r ? 1 : 0)"),
            _ => format!("r = {call}\nplot(r)"),
        };
        for (setup, call, default, length) in [
            (helper, "f(n - 1)", 3, 5),
            (helper, "f(n * 2)", 8, 12),
            ("", long.as_str(), 4, 6),
        ] {
            let setup = setup.replace("SOURCE", source);
            let call = call.replace("SOURCE", source);
            let literal = |length: i64| {
                let call = format!("ta.change({source}, {length})");
                values(&request("", "", "", &shown(&call)), &RunOptions::default())
            };
            let chart = request(&setup, "", "", &shown(&call));
            assert_eq!(values(&chart, &RunOptions::default()), literal(default));
            assert_eq!(values(&chart, &selected(6)), literal(length), "{chart}");

            let both = format!("{}\nplot(<<r>>)", shown(&call));
            let both = request(&setup, "D", "\"AAA:B\"", &both);
            let compiled = compile(&both, CompileOptions::default());
            if source != "close" {
                // A request for another symbol holds no bool, and no int that
                // can be too large for a float.
                assert!(!compiled.success, "{both}");
                continue;
            }
            assert_eq!(
                reports(&both),
                [(
                    "W0010".to_owned(),
                    format!("`ta.change` argument `length` is calculated from an input, so inside this `request.*()` call it keeps the value the input defaults give ({default})")
                )]
            );
            let program = compiled.program.unwrap();
            let host = format!("ta.change:{default}(");
            assert!(program.to_json().contains(&host), "{both}");
            for (options, length) in [(RunOptions::default(), default), (selected(6), length)] {
                let run = run_program(&program, &market(), &options);
                assert_eq!(plots(&run)[0], literal(length)[0], "{both}");
            }
        }
    }
}

/// A constant that the compiler does not work out is checked at the call.
#[test]
fn a_constant_that_is_not_calculated_is_checked_at_the_call() {
    for (setup, length, found) in [
        ("int k = na", "k", "found na"),
        ("", "int(na)", "found na"),
        ("", "true ? -1 : 3", "found -1"),
        ("g() => 0", "g()", "found 0"),
    ] {
        let source = script(setup, "a = ta.rsi(s, {})", length);
        let run = run_program(&program(&source), &market(), &RunOptions::default());
        let error = &run.runtime_errors[0];
        assert_eq!(error.kind, RuntimeErrorKind::InvalidTaLength, "{source}");
        assert!(error.message.ends_with(found), "{}", error.message);
    }
    for (length, reason) in [
        ("20 / 0", "must be an int, found na"),
        ("nz(-1)", "must be at least 1, found -1"),
        ("3.0", "must be an int, found a float literal"),
    ] {
        let found = reports(&script("", "a = ta.rsi(s, {})", length));
        assert_eq!(found.len(), 1, "{length}: {found:?}");
        assert_eq!(found[0].0, "E0219");
        assert!(found[0].1.ends_with(reason), "{found:?}");
    }
}

#[test]
fn a_length_that_changes_is_refused() {
    for (call, name) in CALLS {
        if takes_a_changing_length(call) {
            continue;
        }
        let function = call.split_once("= ").unwrap().1.split('(').next().unwrap();
        let function = if function == "color.r" {
            "ta.valuewhen"
        } else {
            function
        };
        for (argument, reason) in [
            (
                "bar_index % 3 + 2",
                "must be a simple int, found series int",
            ),
            (
                "close > open ? 2 : 3",
                "must be a simple int, found series int",
            ),
            ("k * 0.5", "must be an int, found "),
            ("1 / 0", "must be an int, found na"),
            ("100001", "must be at most 100000, found 100001"),
        ] {
            let found = reports(&script("k = 6", call, argument));
            assert!(
                found.iter().any(|(code, message)| code == "E0219"
                    && message
                        .starts_with(&format!("invalid `{function}` argument `{name}`: {reason}"))),
                "{call} {argument}: {found:?}"
            );
        }
    }
    for length in ["l", "l + 1"] {
        let source = script(
            "var l = 3\nif bar_index == 20\n    l := 5",
            "a = ta.stdev(s, {})",
            length,
        );
        assert!(reports(&source)
            .iter()
            .all(|(code, _)| code == "E0219" || code == "E0252"));
        assert!(!reports(&source).is_empty());
    }
}

#[test]
fn an_illegal_length_stops_the_run_where_the_call_runs() {
    for (call, name) in CALLS {
        let minimum = match *name {
            "occurrence" => 0,
            _ if call.contains("ta.hma") => 2,
            _ => 1,
        };
        for illegal in [minimum - 1, -4, 100_001] {
            let source = script("n = input.int(8)", call, "n / 2");
            let run = run_program(&program(&source), &market(), &selected(illegal * 2));
            let error = &run.runtime_errors[0];
            assert_eq!(error.kind, RuntimeErrorKind::InvalidTaLength, "{call}");
            assert_eq!(error.bar_index, Some(0));
            if takes_a_changing_length(call) {
                assert_eq!(
                    error.message,
                    "dynamic TA length must be an int from 1 to 100000"
                );
                continue;
            }
            assert!(error.message.contains(name), "{}", error.message);
            assert!(
                error.message.ends_with(&format!(
                    "must be between {minimum} and 100000, found {illegal}"
                )),
                "{}",
                error.message
            );
        }
        // A missing length.
        let source = script("n = input.int(0)", call, "8 / n");
        let run = run_program(&program(&source), &market(), &RunOptions::default());
        let error = &run.runtime_errors[0];
        assert_eq!(error.kind, RuntimeErrorKind::InvalidTaLength, "{call}");
        assert!(
            takes_a_changing_length(call) || error.message.ends_with("found na"),
            "{}",
            error.message
        );
    }
    // A call that does not run reads nothing.
    for expression in [
        "ta.rsi(close, n / 2)",
        "ta.stdev(close, n / 2)",
        "ta.wma(close, n / 2)",
        "ta.mom(close, n / 2)",
    ] {
        let source = format!(
            "//@version=6\nindicator(\"G\")\nn = input.int(0)\nx = 0.0\nif n > 1 or bar_index == 30\n    x := {expression}\nplot(x)\n"
        );
        let compiled = compile(&source, CompileOptions::default());
        assert!(compiled.success, "{:?}", compiled.diagnostics);
        let run = run_program(
            &compiled.program.unwrap(),
            &market(),
            &RunOptions::default(),
        );
        assert_eq!(run.runtime_errors[0].bar_index, Some(30));
    }
}

/// A site that is first reached on a later bar starts its window there, as the
/// literal form does.
#[test]
fn conditional_and_repeated_calls_equal_the_literal_form() {
    let run = |body: &str, length: &str| {
        let source = format!(
            "//@version=6\nindicator(\"C\")\nn = input.int(4)\n{}",
            body.replace("{}", length)
        );
        let compiled = compile(&source, CompileOptions::default());
        assert!(compiled.success, "{source}\n{:?}", compiled.diagnostics);
        plots(&run_program(
            &compiled.program.unwrap(),
            &market(),
            &selected(6),
        ))
    };
    for body in [
        "float x = na\nif bar_index >= 30 and bar_index % 2 == 0\n    x := ta.stdev(close, {})\nplot(x)\n",
        "plot(close > open ? ta.mom(close, {}) : na)\n",
        "plot(close > open ? ta.wma(close, {}) : na)\n",
        "f(x) => ta.wma(x, {}) - ta.roc(x, {})\nplot(f(close))\nplot(f(close > open ? high : na))\n",
        "float x = na\nfor i = 0 to 2\n    x := ta.wma(close + i, {})\nplot(x)\n",
        "x = 0\nwhile x < ta.stdev(close, {})\n    x += 1\nplot(x)\n",
        "x = 0\nfor i = 0 to ta.stdev(close, {})\n    x += 1\nplot(x)\n",
        "var x = ta.stdev(close, {})\nplot(x)\n",
    ] {
        assert_eq!(run(body, "n / 2"), run(body, "3"), "{body}");
    }
}

fn units(source: &str, options: &RunOptions) -> u64 {
    // The smallest budget for the whole run, found by halving.
    let program = program(source);
    let (mut low, mut high) = (0_u64, 1 << 32);
    while low + 1 < high {
        let middle = low + (high - low) / 2;
        let run = run_program(
            &program,
            &market(),
            &RunOptions {
                max_instructions_per_run: middle,
                ..options.clone()
            },
        );
        if run.runtime_errors.is_empty() {
            high = middle;
        } else {
            assert_eq!(
                run.runtime_errors[0].kind,
                RuntimeErrorKind::RunInstructionLimitExceeded
            );
            low = middle;
        }
    }
    high
}

/// A call costs what the literal call costs, and once one unit for each value
/// of the window that it allocates. A run-time window is there before the run,
/// so it costs only the literal call.
#[test]
fn a_window_costs_its_real_length() {
    const BARS: u64 = 80;
    let read = |call: &str| {
        let source = script("n = input.int(4)", call, "n / 2");
        units(&source, &selected(6)) - units(&source, &selected(4))
    };
    let literal = |call: &str| {
        units(&script("n = input.int(4)", call, "3"), &selected(4))
            - units(&script("n = input.int(4)", call, "2"), &selected(4))
    };
    // One value more in the window, and in the copy that the percentile sorts.
    assert_eq!(literal("a = ta.stdev(s, {})"), BARS);
    assert_eq!(read("a = ta.stdev(s, {})"), BARS + 1);
    for call in ["a = ta.mom(s, {})", "a = ta.roc(s, {})"] {
        assert_eq!((literal(call), read(call)), (0, 0), "{call}");
    }
    let average = "a = ta.wma(s, {})";
    assert_eq!((literal(average), read(average)), (BARS, BARS));
    let percentile = "a = ta.percentile_nearest_rank(s, {}, 40)";
    assert_eq!(read(percentile), literal(percentile) + 2);
    // The placeholder of the program is not what a long window costs.
    let long = script("n = input.int(4)", "a = ta.stdev(s, {})", "n / 2");
    let extra = units(&long, &selected(2000)) - units(&long, &selected(2));
    assert_eq!(extra, 999 * BARS + 999);
}

#[test]
fn memory_follows_the_real_length() {
    let source = script("n = input.int(6)", "a = ta.stdev(s, {})", "n / 2");
    let program = program(&source);
    let run = |length: i64, limit: usize| {
        run_program(
            &program,
            &market(),
            &RunOptions {
                max_vm_bytes_per_run: limit,
                ..selected(length)
            },
        )
    };
    // 100000 values of 8 bytes do not fit.
    let limit = 400_000;
    assert!(run(6, limit).runtime_errors.is_empty());
    let error = &run(200_000, limit).runtime_errors[0];
    assert_eq!(error.kind, RuntimeErrorKind::VmMemoryLimitExceeded);
    assert_eq!(error.bar_index, Some(0));
    // The window is charged once, as the literal's is.
    assert!(!run(200_000, 800_000).runtime_errors.is_empty());
    let literal = self::program(&script("", "a = ta.stdev(s, {})", "100000"));
    let options = RunOptions {
        max_vm_bytes_per_run: 850_000,
        ..RunOptions::default()
    };
    assert!(run_program(&literal, &market(), &options)
        .runtime_errors
        .is_empty());
    assert!(run(200_000, 850_000).runtime_errors.is_empty());
}

/// Live ticks: `ticks` for each bar from `history` on, the last with the final
/// prices.
fn live(whole: &MarketData, history: usize, ticks: usize) -> (MarketData, RunOptions) {
    let mut data = whole.clone();
    for lane in [
        &mut data.open,
        &mut data.high,
        &mut data.low,
        &mut data.close,
        &mut data.volume,
    ] {
        lane.truncate(history);
    }
    data.time.truncate(history);
    let ticks = (history..whole.close.len())
        .flat_map(|bar| (1..=ticks).map(move |tick| (bar, tick == ticks, tick as f64)))
        .map(|(bar, last, tick)| {
            let moved = if last { 0.0 } else { tick };
            Tick {
                bar_index: bar,
                open: whole.open[bar],
                high: whole.high[bar] + moved,
                low: whole.low[bar] - moved,
                close: whole.close[bar] - moved,
                volume: whole.volume[bar],
                time: whole.time[bar],
                trading_day: None,
                time_now: None,
                is_bar_close: last,
                standard_ohlc: None,
            }
        })
        .collect();
    let options = RunOptions {
        realtime: Some(RealtimeSim { ticks }),
        ..RunOptions::default()
    };
    (data, options)
}

#[test]
fn ticks_of_an_open_bar_are_rolled_back() {
    let (data, options) = live(&market(), 60, 3);
    let options = RunOptions {
        inputs: selected(6).inputs,
        ..options
    };
    for (call, _) in CALLS {
        let source = script("n = input.int(4)", call, "n / 2");
        let run = run_program(&program(&source), &data, &options);
        assert_eq!(plots(&run), values(&source, &selected(6)), "{call}");
    }
}

/// Each tick of the bar on which a call first runs makes its window again. The
/// memory of it is charged once: 400 windows would be over the limit.
#[test]
fn a_window_made_again_on_every_tick_is_charged_once() {
    let mut whole = market();
    for lane in [
        &mut whole.open,
        &mut whole.high,
        &mut whole.low,
        &mut whole.close,
        &mut whole.volume,
    ] {
        lane.truncate(22);
    }
    whole.time.truncate(22);
    let (data, options) = live(&whole, 20, 400);
    for (call, cells) in [
        ("ta.stdev(close, n / 2)", 100_000_u64),
        ("ta.valuewhen(close > 0, close, n / 2)", 100_001),
    ] {
        let source = format!(
            "//@version=6\nindicator(\"T\")\nn = input.int(200000)\nfloat x = na\nif barstate.isrealtime\n    x := {call}\nplot(x)\nplot(close)\n"
        );
        let compiled = compile(&source, CompileOptions::default());
        assert!(compiled.success, "{:?}", compiled.diagnostics);
        let program = compiled.program.unwrap();
        let run = run_program(&program, &data, &options);
        assert_eq!(plots(&run)[1].len(), 22, "{call}");
        // Its instructions are charged each time: 400 ticks of the first live
        // bar make the window.
        let run = run_program(
            &program,
            &data,
            &RunOptions {
                max_instructions_per_run: 400 * cells,
                ..options.clone()
            },
        );
        assert_eq!(
            run.runtime_errors[0].kind,
            RuntimeErrorKind::RunInstructionLimitExceeded,
            "{call}"
        );
    }
}

/// The run-time window of `ta.wma`, `ta.mom` and `ta.roc` is as long as the
/// run and is reserved before it. A window that the call sizes, and that of a
/// calculation that the program carries, take only what the length needs.
#[test]
fn a_run_time_window_is_as_long_as_the_run() {
    let calls = |function: &str, length: &str| {
        let calls: String = (0..130)
            .map(|index| format!("x += {function}(close + {index}, {length})\n"))
            .collect();
        program(&format!(
            "//@version=6\nindicator(\"M\")\nn = input.int(4)\nfloat x = 0\n{calls}plot(x)\n"
        ))
    };
    let close = vec![1.0; 2_000];
    let data = MarketData {
        open: close.clone(),
        high: close.clone(),
        low: close.clone(),
        volume: close.clone(),
        close,
        ..MarketData::default()
    };
    let options = RunOptions {
        max_vm_bytes_per_run: 3_000_000,
        ..selected(6)
    };
    for fits in [
        calls("ta.wma", "n * 2"),
        calls("ta.wma", "3"),
        calls("ta.stdev", "n / 2"),
    ] {
        let run = run_program(&fits, &data, &options);
        assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    }
    for function in ["ta.wma", "ta.mom", "ta.roc"] {
        for length in ["n / 2", "bar_index % 3 + 2"] {
            let program = calls(function, length);
            let run = run_program(&program, &data, &options);
            assert_eq!(
                run.runtime_errors[0].kind,
                RuntimeErrorKind::VmMemoryLimitExceeded,
                "{function} {length}"
            );
            // The default limit has room for them.
            let run = run_program(&program, &data, &selected(6));
            assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
        }
    }
}

/// A Hull average written by hand. Each part follows the selected input, on
/// live ticks too.
#[test]
fn a_hull_average_equals_its_literal_form() {
    let hull = |setup: &str, half: &str, whole: &str, root: &str| {
        format!(
            "//@version=6\nindicator(\"H\")\n{SOURCE}{setup}\nplot(ta.wma(2 * ta.wma(s, {half}) - ta.wma(s, {whole}), {root}))\n"
        )
    };
    let read = hull("n = input.int(4)", "n / 2", "n", "math.round(math.sqrt(n))");
    let literal = |n: i64, root: i64| {
        let source = hull("", &(n / 2).to_string(), &n.to_string(), &root.to_string());
        values(&source, &RunOptions::default())
    };
    assert_eq!(values(&read, &RunOptions::default()), literal(4, 2));
    let (data, options) = live(&market(), 60, 3);
    for (n, root) in [(9, 3), (21, 5), (55, 7)] {
        assert_eq!(values(&read, &selected(n)), literal(n, root), "{n}");
        let options = RunOptions {
            inputs: selected(n).inputs,
            ..options.clone()
        };
        let run = run_program(&program(&read), &data, &options);
        assert_eq!(plots(&run), literal(n, root), "{n}");
    }
}

// ---- requests -------------------------------------------------------------

fn request(setup: &str, timeframe: &str, symbol: &str, body: &str) -> String {
    let call =
        |expression: &str| format!("request.security({symbol}, \"{timeframe}\", {expression})");
    let mut text = body.to_owned();
    while let Some((before, rest)) = text.split_once("<<") {
        let (expression, after) = rest.split_once(">>").unwrap();
        text = format!("{before}{}{after}", call(expression));
    }
    format!("//@version=6\nindicator(\"R\")\nn = input.int(4)\n{setup}\n{text}\n")
}

/// Run a script that may warn. Returns its warnings and plots.
fn run_warned(source: &str, options: &RunOptions) -> (Vec<String>, Vec<Vec<Option<f64>>>) {
    let compiled = compile(source, CompileOptions::default());
    assert!(compiled.success, "{source}\n{:?}", compiled.diagnostics);
    let warnings = compiled
        .diagnostics
        .iter()
        .map(|diagnostic| {
            format!(
                "{}: {}",
                diagnostic.code.as_deref().unwrap_or(""),
                diagnostic.message
            )
        })
        .collect();
    let run = run_program(&compiled.program.unwrap(), &market(), options);
    (warnings, plots(&run))
}

/// The calls that a request can hold as a tree, and others.
const REQUESTED: &[&str] = &[
    "ta.rsi(close, {})",
    "ta.atr({})",
    "ta.wma(close, {})",
    "ta.hma(close, {})",
    "ta.ema(close, {})",
    "ta.stdev(close, {})",
];

#[test]
fn a_request_for_the_charts_symbol_follows_the_input() {
    for call in REQUESTED {
        for timeframe in ["", "120"] {
            for body in [
                "plot(<<X>>)",
                "r = X\nplot(<<r>>)",
                "r = X\nplot(r)\nplot(<<r * 2 + close[1]>>)",
                "[a, b] = <<[X, close]>>\nplot(a)",
                "x = 0.0\nfor i = 0 to 2\n    x += <<X>>\nplot(x)",
                "var x = <<X>>\nplot(x)",
                "plot(close > open ? <<X>> : 0)",
            ] {
                let source = |length: &str| {
                    let body = body.replace('X', &call.replace("{}", length));
                    request("", timeframe, "syminfo.tickerid", &body)
                };
                let (warnings, read) = run_warned(&source("n / 2"), &selected(6));
                assert!(
                    warnings.iter().all(|warning| !warning.starts_with("W0010")),
                    "{call} {body}: {warnings:?}"
                );
                assert_eq!(
                    read,
                    run_warned(&source("3"), &selected(6)).1,
                    "{call} {body}"
                );
            }
        }
    }
    for call in [
        "ta.macd(close, n / 2, n * 3, 4)",
        "ta.bb(close, n / 2, 2)",
        "ta.kc(close, n / 2, 2)",
    ] {
        let body = |call: &str| format!("[a, b, c] = <<{call}>>\nplot(a)\nplot(b)\nplot(c)");
        let literal = call.replace("n / 2", "3").replace("n * 3", "18");
        let source = |call: &str| request("", "120", "syminfo.tickerid", &body(call));
        assert_eq!(
            run_warned(&source(call), &selected(6)),
            run_warned(&source(&literal), &selected(6)),
            "{call}"
        );
    }
}

/// The end of a `for`, and a loop that changes what the expression reads, take
/// only an expression that is no program of its own. Those requests keep the
/// value of the input defaults, and say so.
#[test]
fn a_request_that_a_loop_repeats_keeps_the_default() {
    for call in &REQUESTED[..4] {
        for body in [
            "x = 0\nfor i = 0 to <<X>> / 50\n    x += 1\nplot(x)",
            "r = X\nx = 0\nfor i = 0 to <<r>> / 50\n    x += 1\nplot(x)",
            "q() => <<X>>\ny = q()\nx = 0\nfor i = 0 to q() / 50\n    x += 1\nplot(x)",
            "r = X\nx = 1.0\nfor i = 0 to 2\n    x += <<r * x>>\nplot(x)",
        ] {
            let source = |length: &str| {
                let body = body.replace('X', &call.replace("{}", length));
                request("", "", "syminfo.tickerid", &body)
            };
            let (warnings, kept) = run_warned(&source("n / 2"), &selected(6));
            assert!(
                warnings
                    .iter()
                    .any(|warning| warning.starts_with("W0010") && warning.contains("(2)")),
                "{call} {body}: {warnings:?}"
            );
            assert_eq!(
                kept,
                run_warned(&source("2"), &selected(6)).1,
                "{call} {body}"
            );
        }
    }
}

/// A host series for another symbol is chosen before the run. A length written
/// in such a request keeps the default, and the program is the one that older
/// readers take.
#[test]
fn a_request_for_another_symbol_keeps_the_default() {
    for symbol in ["\"AAA:B\"", "input.symbol(\"\")"] {
        for call in &REQUESTED[..4] {
            let function = call.split('(').next().unwrap();
            let source = request(
                "",
                "",
                symbol,
                &format!("plot(<<{}>>)", call.replace("{}", "n / 2")),
            );
            let compiled = compile(&source, CompileOptions::default());
            assert_eq!(
                reports(&source),
                [(
                    "W0010".to_owned(),
                    format!("`{function}` argument `length` is calculated from an input, so this call keeps the value the input defaults give (2)")
                )]
            );
            let kept = compiled.program.unwrap();
            let literal = request(
                "",
                "",
                symbol,
                &format!("plot(<<{}>>)", call.replace("{}", "2")),
            );
            let literal = program(&literal);
            assert!(!reads_a_length(&kept));
            assert_eq!(
                kept.header.runtime_abi_version,
                literal.header.runtime_abi_version
            );
            assert_eq!(kept.functions[0].code, literal.functions[0].code);
            assert_eq!(kept.ta_states, literal.ta_states);

            // An illegal default has no value to keep.
            let source = request(
                "",
                "",
                symbol,
                &format!("plot(<<{}>>)", call.replace("{}", "n / 8")),
            );
            assert!(reports(&source)[0].1.contains("found 0"), "{source}");
            // Neither has a value that only the chart gives.
            for body in ["plot(<<X>>)", "r = X\nplot(<<r>>)"] {
                let length = "timeframe.multiplier + 2";
                let body = body.replace('X', &call.replace("{}", length));
                let found = reports(&request("", "", symbol, &body));
                assert!(
                    found
                        .iter()
                        .any(|(code, _)| code == "E0219" || code == "E0244"),
                    "{symbol} {body}: {found:?}"
                );
            }
        }
    }
}

/// One call of the chart that is also requested by name for another symbol:
/// the plot follows the input and the request keeps the default.
#[test]
fn a_shared_call_follows_only_on_the_chart() {
    for call in &REQUESTED[..4] {
        let body = |length: &str| {
            let call = call.replace("{}", length);
            format!("r = {call}\nplot(r)\nplot(<<r>>)")
        };
        let shared = request("", "", "\"AAA:B\"", &body("n / 2"));
        let function = call.split('(').next().unwrap();
        assert_eq!(
            reports(&shared),
            [(
                "W0010".to_owned(),
                format!("`{function}` argument `length` is calculated from an input, so inside this `request.*()` call it keeps the value the input defaults give (2)")
            )]
        );
        let compiled = compile(&shared, CompileOptions::default());
        // The host is asked for the length of the defaults.
        let reads = |program: &Program| -> Vec<CsilInstr> {
            let code = program.functions[0].code.iter();
            code.filter(|instr| matches!(instr, CsilInstr::ReadRequest { .. }))
                .cloned()
                .collect()
        };
        let shared = compiled.program.unwrap();
        assert_eq!(reads(&shared).len(), 1);
        let literal = program(&request("", "", "\"AAA:B\"", &body("2")));
        assert_eq!(reads(&shared), reads(&literal));
        let run = run_program(&shared, &market(), &selected(6));
        let literal = script("", &format!("a = {}", call.replace("{}", "3")), "");
        assert_eq!(plots(&run)[0], values(&literal, &RunOptions::default())[0]);
    }
}

// ---- damaged programs -----------------------------------------------------

#[test]
fn a_damaged_program_is_refused() {
    let good = program(&script("n = input.int(4)", "a = ta.stdev(s, {})", "n / 2"));
    let restored = Program::from_json(&good.to_json()).expect("round trip");
    assert_eq!(restored, good);
    assert_eq!(good.header.runtime_abi_version, 9);
    let refused = |good: &Program, change: &dyn Fn(&mut Program)| {
        let mut damaged = good.clone();
        change(&mut damaged);
        let run = run_program(&damaged, &market(), &RunOptions::default());
        assert_eq!(run.runtime_errors[0].kind, RuntimeErrorKind::InvalidProgram);
    };
    refused(&good, &|program| program.header.runtime_abi_version = 7);
    refused(&good, &|program| program.header.runtime_abi_version = 8);
    // A number that is no length keeps the older number, which older readers
    // take, and so does a program that reads nothing on a call.
    let factor = program(&script(
        "n = input.int(4)",
        "[a, b, c] = ta.bb(s, 3, {})",
        "n * 0.5",
    ));
    assert_eq!(factor.header.runtime_abi_version, 8);
    refused(&factor, &|program| program.header.runtime_abi_version = 9);
    refused(&good, &|program| program.ta_states[0].runtime_params = 0);
    refused(&good, &|program| program.ta_states[0].params[0] = 0);
    // The stack does not hold a length for a fixed call.
    let fixed = program(&script("", "a = ta.stdev(s, {})", "3"));
    refused(&fixed, &|program| {
        program.ta_states[0].runtime_params = 1;
        program.header.runtime_abi_version = 9;
    });
    // The width of a pivot has an instruction of its own.
    let pivot = program(&script("", "a = ta.pivothigh(s, {}, 2)", "2"));
    refused(&pivot, &|program| {
        program.ta_states[0].runtime_params = 1;
        program.header.runtime_abi_version = 9;
    });
    // An input cannot size a window that the call sizes.
    let bound = program(&script("n = input.int(4)", "a = ta.stdev(s, {})", "n"));
    refused(&bound, &|program| {
        program.ta_states[0].runtime_params = 1;
        program.header.runtime_abi_version = 9;
    });
}

/// The compiler gives a window only a length that is the same on every bar. A
/// program that changes it is stopped, and does not read past its window.
#[test]
fn a_length_that_a_program_changes_stops_the_run() {
    for (call, name) in [
        ("a = ta.stdev(s, {})", "ta.stdev length"),
        (
            "a = ta.valuewhen(close > open, s, {})",
            "ta.valuewhen occurrence",
        ),
    ] {
        let mut changed = program(&script("n = input.int(4)", call, "math.abs(n) + 2"));
        let reads: Vec<_> = changed.functions[0]
            .code
            .iter_mut()
            .filter(|instr| matches!(instr, CsilInstr::ReadInput { .. }))
            .collect();
        assert_eq!(reads.len(), 1);
        for read in reads {
            *read = CsilInstr::ReadBuiltin {
                source: pinewasm_hir::BuiltinSeries::BarIndex,
                offset: 0,
            };
        }
        // The edit no longer matches the stored budget reference.
        changed.functions[0].budget_reference = None;
        let run = run_program(&changed, &market(), &RunOptions::default());
        let error = &run.runtime_errors[0];
        assert_eq!(error.kind, RuntimeErrorKind::InvalidTaLength, "{error:?}");
        assert_eq!(error.message, format!("{name} changed during the run"));
        assert_eq!(error.bar_index, Some(1));
    }
}
