//! Arguments of `ta.*` calls that take every value of the type that the
//! [Pine reference](https://www.tradingview.com/pine-script-reference/v6/)
//! gives them: `biased` is a `series bool`, the other flags are `simple bool`,
//! and the `ta.linreg` offset is a `simple int` of either sign. The expected
//! numbers are calculated here from the bars.

use pinewasm_compiler::{
    compile, compile_with_libraries, run_program, CompileOptions, InputValue, MarketData, Program,
    RealtimeSim, RunOptions, RunResult, RuntimeErrorKind, Tick, Value,
};
use pinewasm_csil::CsilInstr;

const BARS: usize = 60;

fn market() -> MarketData {
    let close: Vec<f64> = (0..BARS)
        .map(|i| 100.0 + ((i * 7) % 13) as f64 + ((i * i) % 17) as f64 * 0.73)
        .collect();
    MarketData {
        open: close
            .iter()
            .enumerate()
            .map(|(i, c)| c + if i % 3 == 0 { 0.5 } else { -0.25 })
            .collect(),
        high: close.iter().map(|c| c + 1.5).collect(),
        low: close.iter().map(|c| c - 1.75).collect(),
        volume: vec![1.0; BARS],
        time: (0..BARS).map(|bar| bar as i64 * 1_800_000).collect(),
        timeframe: "30".to_owned(),
        close,
        ..MarketData::default()
    }
}

fn script(body: &str) -> String {
    format!("//@version=6\nindicator(\"T\")\n{body}\n")
}

fn program(body: &str) -> Program {
    let result = compile(&script(body), CompileOptions::default());
    assert!(
        result.diagnostics.is_empty(),
        "{body}\n{:?}",
        result.diagnostics
    );
    result.program.expect("compiles")
}

/// The codes and messages of the errors of `body`.
fn errors(body: &str) -> Vec<(String, String)> {
    compile(&script(body), CompileOptions::default())
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.is_error())
        .map(|diagnostic| (diagnostic.code.clone().unwrap(), diagnostic.message.clone()))
        .collect()
}

fn select(inputs: &[(u32, InputValue)]) -> RunOptions {
    RunOptions {
        inputs: inputs.iter().cloned().collect(),
        ..RunOptions::default()
    }
}

fn run(body: &str, options: &RunOptions) -> RunResult {
    run_program(&program(body), &market(), options)
}

/// The plotted values. `na` is `None`.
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

fn values(body: &str, options: &RunOptions) -> Vec<Vec<Option<f64>>> {
    plots(&run(body, options))
}

fn assert_close(found: &[Option<f64>], expected: &[Option<f64>], context: &str) {
    assert_eq!(found.len(), expected.len(), "{context}");
    for (bar, (found, expected)) in found.iter().zip(expected).enumerate() {
        match (found, expected) {
            (None, None) => {}
            (Some(found), Some(expected)) => assert!(
                (found - expected).abs() <= 1e-9 * expected.abs().max(1.0),
                "{context}, bar {bar}: {found} is not {expected}"
            ),
            _ => panic!("{context}, bar {bar}: {found:?} is not {expected:?}"),
        }
    }
}

/// The variance of the last `length` closes, over `length` or `length - 1`.
fn variance(bar: usize, length: usize, biased: bool) -> Option<f64> {
    let window = &market().close[(bar + 1).checked_sub(length)?..=bar];
    let mean = window.iter().sum::<f64>() / length as f64;
    let squares: f64 = window.iter().map(|x| (x - mean).powi(2)).sum();
    let count = length - usize::from(!biased);
    (count > 0).then(|| squares / count as f64)
}

fn variances(length: usize, biased: impl Fn(usize) -> bool) -> Vec<Option<f64>> {
    (0..BARS)
        .map(|bar| variance(bar, length, biased(bar)))
        .collect()
}

fn roots(values: &[Option<f64>]) -> Vec<Option<f64>> {
    values.iter().map(|value| value.map(f64::sqrt)).collect()
}

fn rising(bar: usize) -> bool {
    market().close[bar] > market().open[bar]
}

/// The least-squares line over the last `length` closes, `offset` bars back
/// from the newest one.
fn regression(bar: usize, length: usize, offset: i64) -> Option<f64> {
    let window = &market().close[(bar + 1).checked_sub(length)?..=bar];
    let n = length as f64;
    let mean_x = (n - 1.0) / 2.0;
    let mean_y = window.iter().sum::<f64>() / n;
    let (mut products, mut squares) = (0.0, 0.0);
    for (x, y) in window.iter().enumerate() {
        products += (x as f64 - mean_x) * (y - mean_y);
        squares += (x as f64 - mean_x).powi(2);
    }
    let slope = products / squares;
    let intercept = mean_y - slope * mean_x;
    Some(intercept + slope * (n - 1.0 - offset as f64))
}

fn regressions(length: usize, offset: i64) -> Vec<Option<f64>> {
    (0..BARS)
        .map(|bar| regression(bar, length, offset))
        .collect()
}

#[test]
fn biased_takes_a_value_of_every_qualifier() {
    type Case = (&'static str, &'static str, fn(usize) -> bool);
    let cases: &[Case] = &[
        ("", "true", |_| true),
        ("", "(false)", |_| false),
        ("b = false", "b", |_| false),
        ("const bool b = false", "not b", |_| true),
        ("b = input.bool(false)", "b", |_| false),
        ("b = input.bool(true)", "not b", |_| false),
        ("", "input.bool(true)", |_| true),
        ("", "timeframe.isdaily", |_| false),
        ("", "timeframe.isintraday", |_| true),
        ("", "close > open", rising),
        ("bool b = close > open", "b", rising),
        ("bool b = close > open", "b[1]", |bar| {
            bar > 0 && rising(bar - 1)
        }),
        // The value of the bar counts, and not the first one.
        (
            "var b = true\nif bar_index == 30\n    b := false",
            "b",
            |bar| bar < 30,
        ),
        ("b = true\nif close > open\n    b := false", "b", |bar| {
            !rising(bar)
        }),
        ("b = bar_index % 2 == 0 ? true : false", "b", |bar| {
            bar % 2 == 0
        }),
    ];
    for (setup, argument, biased) in cases {
        for (length, named) in [(5, ""), (2, "biased = "), (1, "")] {
            let body = format!(
                "{setup}\nplot(ta.variance(close, {length}, {named}{argument}))\nplot(ta.stdev(close, {length}, {named}{argument}))"
            );
            let found = values(&body, &RunOptions::default());
            let expected = variances(length, biased);
            assert_close(&found[0], &expected, &body);
            assert_close(&found[1], &roots(&expected), &body);
        }
    }
}

#[test]
fn a_change_after_the_call_counts_from_the_next_bar() {
    let body = "var b = true\nplot(ta.variance(close, 5, b))\nif bar_index == 30\n    b := false";
    let found = values(body, &RunOptions::default());
    assert_close(&found[0], &variances(5, |bar| bar <= 30), body);
}

#[test]
fn biased_follows_the_selected_input() {
    for body in [
        "b = input.bool(true)\nplot(ta.variance(close, 5, b))",
        "b = input.bool(true)\nc = b\nplot(ta.variance(biased = c, length = 5, source = close))",
        "b = input.bool(true)\nf(bool x) => ta.variance(close, 5, x)\nplot(f(b))",
        "b = input.bool(true)\nf(simple bool x) => ta.variance(close, 5, x)\nplot(f(b))",
        "b = input.bool(true)\nf(series bool x) => ta.variance(close, 5, x)\nplot(f(b))",
        "b = input.bool(true)\nmethod f(float s, bool x) => ta.variance(s, 5, x)\nplot(close.f(b))",
        "plot(ta.variance(close, 5, input.bool(true)))",
    ] {
        for selected in [true, false] {
            let found = values(body, &select(&[(0, InputValue::Bool(selected))]));
            assert_close(&found[0], &variances(5, |_| selected), body);
        }
    }
}

#[test]
fn a_function_and_a_library_pass_a_changing_flag_on() {
    let body = "f(bool x) => ta.variance(close, 5, x)\nplot(f(close > open))\nplot(f(true))\nplot(f(false))";
    let found = values(body, &RunOptions::default());
    assert_close(&found[0], &variances(5, rising), body);
    assert_close(&found[1], &variances(5, |_| true), body);
    assert_close(&found[2], &variances(5, |_| false), body);

    let library =
        "//@version=6\nlibrary(\"L\")\nexport f(series float s, series bool x) => ta.variance(s, 5, x)\n";
    let compiled = compile_with_libraries(
        &script("import user/L/1 as l\nplot(l.f(close, close > open))"),
        &[("user/L/1".to_owned(), library.to_owned())],
        CompileOptions::default(),
    );
    assert!(
        compiled.diagnostics.is_empty(),
        "{:?}",
        compiled.diagnostics
    );
    let run = run_program(
        &compiled.program.unwrap(),
        &market(),
        &RunOptions::default(),
    );
    assert_close(&plots(&run)[0], &variances(5, rising), "library");
}

#[test]
fn a_known_flag_keeps_the_fixed_call() {
    for (call, literal) in [
        ("ta.stdev(close, 5, {})", "false"),
        ("ta.variance(close, 5, {})", "true"),
        ("ta.kcw(close, 5, 2, {})", "false"),
        ("ta.alma(close, 6, 0.8, 4, {})", "true"),
        ("ta.tr({})", "true"),
    ] {
        let body = |setup: &str, flag: &str| format!("{setup}\nplot({})", call.replace("{}", flag));
        let expected = program(&body("", literal));
        for (setup, flag) in [
            (format!("b = {literal}"), "b"),
            (format!("const bool b = {literal}"), "(b)"),
            (format!("b = not {literal}"), "not b"),
        ] {
            let found = program(&body(&setup, flag));
            assert_eq!(found.ta_states, expected.ta_states, "{call} {setup}");
            assert!(found.header.runtime_abi_version < 8, "{call} {setup}");
        }
        let input = program(&body(&format!("b = input.bool({literal})"), "b"));
        assert_ne!(input.ta_states[0].runtime_params, 0, "{call}");
        assert_eq!(input.header.runtime_abi_version, 8, "{call}");
    }
}

/// The `simple bool` flags: a call, and the flag that `{}` stands for.
const SIMPLE: &[(&str, &str)] = &[
    (
        "[a, b, c] = ta.kc(close, 5, 1.5, {})\nplot(a)\nplot(b)\nplot(c)",
        "useTrueRange",
    ),
    (
        "[a, b, c] = ta.kc(series = close, length = 5, useTrueRange = {}, mult = 1.5)\nplot(a)\nplot(b)\nplot(c)",
        "useTrueRange",
    ),
    ("plot(ta.kcw(close, 5, 1.5, {}))", "useTrueRange"),
    ("plot(ta.alma(close, 6, 0.55, 4, {}))", "floor"),
    ("plot(ta.tr({}))", "handle_na"),
];

#[test]
fn a_simple_flag_follows_the_selected_input() {
    for (call, name) in SIMPLE {
        let literal = |flag: bool| {
            values(
                &call.replace("{}", &flag.to_string()),
                &RunOptions::default(),
            )
        };
        assert_ne!(literal(true), literal(false), "{name} has an effect");
        for (setup, argument) in [
            ("x = input.bool(true)", "x"),
            ("x = input.bool(true)\nvar y = x", "y"),
            ("x = input.bool(true)", "x and timeframe.isintraday"),
            ("x = input.string(\"true\")", "x == \"true\""),
            (
                "x = input.bool(true)\nf(simple bool z) => not z",
                "not f(x)",
            ),
        ] {
            let body = format!("{setup}\n{}", call.replace("{}", argument));
            for selected in [true, false] {
                let value = if setup.contains("input.string") {
                    InputValue::String(selected.to_string())
                } else {
                    InputValue::Bool(selected)
                };
                assert_eq!(
                    values(&body, &select(&[(0, value)])),
                    literal(selected),
                    "{body}"
                );
            }
            assert_eq!(values(&body, &RunOptions::default()), literal(true));
        }
    }
}

/// `ta.kc` from its definition: two averages over the range that is chosen.
#[test]
fn the_channel_uses_the_range_that_the_input_selects() {
    let data = market();
    let average = |source: &dyn Fn(usize) -> Option<f64>| -> Vec<Option<f64>> {
        // The first value is the mean of the first `length` values.
        let (length, mut seen, mut current) = (5_usize, Vec::new(), None::<f64>);
        (0..BARS)
            .map(|bar| {
                let value = source(bar)?;
                seen.push(value);
                current = match current {
                    Some(last) => Some(last + (value - last) * 2.0 / (length as f64 + 1.0)),
                    None if seen.len() == length => Some(seen.iter().sum::<f64>() / length as f64),
                    None => None,
                };
                current
            })
            .collect()
    };
    let middle = average(&|bar| Some(data.close[bar]));
    let body =
        "u = input.bool(true)\n[m, up, lo] = ta.kc(close, 5, 1.5, u)\nplot(m)\nplot(up)\nplot(lo)";
    for selected in [true, false] {
        let range = average(&|bar| {
            let span = data.high[bar] - data.low[bar];
            if !selected {
                return Some(span);
            }
            let before = *data.close.get(bar.checked_sub(1)?)?;
            Some(
                span.max((data.high[bar] - before).abs())
                    .max((data.low[bar] - before).abs()),
            )
        });
        let band = |side: f64| -> Vec<Option<f64>> {
            middle
                .iter()
                .zip(&range)
                .map(|(middle, range)| Some((*middle)? + side * 1.5 * (*range)?))
                .collect()
        };
        let found = values(body, &select(&[(0, InputValue::Bool(selected))]));
        assert_close(&found[0], &middle, "middle");
        assert_close(&found[1], &band(1.0), "upper");
        assert_close(&found[2], &band(-1.0), "lower");
    }
}

#[test]
fn a_simple_flag_refuses_a_series() {
    for (call, name) in SIMPLE {
        for (setup, argument) in [
            ("", "close > open"),
            ("x = close > open", "x"),
            ("x = input.bool(true)", "x and close > open"),
            ("f(series bool z) => z\nx = input.bool(true)", "f(x)"),
        ] {
            let body = format!("{setup}\n{}", call.replace("{}", argument));
            let found = errors(&body);
            assert_eq!(found.len(), 1, "{body}\n{found:?}");
            assert_eq!(found[0].0, "E0219", "{body}");
            assert!(
                found[0].1.ends_with(&format!(
                    "argument `{name}`: must be a simple bool, found series bool"
                )),
                "{found:?}"
            );
        }
        // A variable that changes later has no value for the whole run.
        for setup in ["var x = true", "var x = input.bool(true)"] {
            let body = format!(
                "{setup}\n{}\nif bar_index == 9\n    x := false",
                call.replace("{}", "x")
            );
            assert_eq!(errors(&body).len(), 1, "{body}");
        }
    }
}

#[test]
fn a_flag_refuses_every_other_type() {
    for (call, name) in SIMPLE
        .iter()
        .chain(&[("plot(ta.stdev(close, 5, {}))", "biased")])
    {
        for (argument, found_type) in [("1", "int"), ("close", "float"), ("\"true\"", "string")] {
            let found = errors(&call.replace("{}", argument));
            assert_eq!(found.len(), 1, "{call} {argument} {found:?}");
            assert_eq!(found[0].0, "E0219");
            assert!(
                found[0].1.ends_with(&format!(
                    "argument `{name}`: must be a bool, found {found_type}"
                )),
                "{found:?}"
            );
        }
        for argument in ["na", "-true", "missing"] {
            let found = errors(&call.replace("{}", argument));
            assert_eq!(found.len(), 1, "{call} {argument} {found:?}");
        }
    }
}

#[test]
fn a_linreg_offset_can_be_negative() {
    for offset in [-1_i64, -3, -250, -100_000, 0, 4, 12, 100_000] {
        let expected = regressions(10, offset);
        for body in [
            format!("plot(ta.linreg(close, 10, {offset}))"),
            format!("plot(ta.linreg(offset = {offset}, source = close, length = 10))"),
            format!("n = {offset}\nplot(ta.linreg(close, 10, n))"),
            format!("plot(ta.linreg(close, 10, input.int({offset})))"),
            format!("n = input.int({offset})\nplot(ta.linreg(close, 10, n * 2 / 2))"),
            format!("n = input.int({})\nplot(ta.linreg(close, 10, -n))", -offset),
            format!("plot(ta.linreg(close, 10, timeframe.isintraday ? {offset} : 1))"),
            format!("f(simple int n) => ta.linreg(close, 10, n)\nplot(f({offset}))"),
            format!("plot(bar_index >= 0 ? ta.linreg(close, 10, input.int({offset})) : na)"),
        ] {
            let result = compile(&script(&body), CompileOptions::default());
            let run = run_program(
                &result
                    .program
                    .unwrap_or_else(|| panic!("{body}\n{:?}", result.diagnostics)),
                &market(),
                &RunOptions::default(),
            );
            assert_close(&plots(&run)[0], &expected, &body);
        }
    }
}

#[test]
fn a_linreg_offset_follows_the_selected_input() {
    for (argument, selected, offset) in [
        ("n", -1, -1),
        ("n", 6, 6),
        ("-n", 2, -2),
        ("n - 5", 3, -2),
        ("math.min(n, 2)", -7, -7),
        ("math.round(n * 1.0)", -4, -4),
    ] {
        for place in ["plot({})", "plot(bar_index > -1 ? {} : na)"] {
            let call = place.replace("{}", &format!("ta.linreg(close, 10, {argument})"));
            let body = format!("n = input.int(1)\n{call}");
            let compiled = compile(&script(&body), CompileOptions::default());
            let run = run_program(
                &compiled.program.expect("compiles"),
                &market(),
                &select(&[(0, InputValue::Int(selected))]),
            );
            assert_close(&plots(&run)[0], &regressions(10, offset), &body);
        }
    }
}

#[test]
fn a_linreg_offset_keeps_a_limit_on_both_sides() {
    for (offset, message) in [
        ("-100001", "must be at least -100000, found -100001"),
        ("100001", "must be at most 100000, found 100001"),
    ] {
        let found = errors(&format!("plot(ta.linreg(close, 10, {offset}))"));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, "E0219");
        assert!(found[0].1.ends_with(message), "{found:?}");
        for argument in [
            "n".to_owned(),
            "n + 0".to_owned(),
            "math.round(n * 1.0)".to_owned(),
        ] {
            // Out of range from the host, and already by default.
            for (default, selected) in [("1", Some(offset)), (offset, None)] {
                let body =
                    format!("n = input.int({default})\nplot(ta.linreg(close, 10, {argument}))");
                let options = select(
                    &selected
                        .map(|value| (0, InputValue::Int(value.parse().unwrap())))
                        .into_iter()
                        .collect::<Vec<_>>(),
                );
                let run = run(&body, &options);
                assert_eq!(
                    run.runtime_errors[0].kind,
                    RuntimeErrorKind::InvalidTaLength,
                    "{body}"
                );
            }
            // A legal selection replaces a default that is out of range.
            let body = format!("n = input.int({offset})\nplot(ta.linreg(close, 10, {argument}))");
            assert_close(
                &values(&body, &select(&[(0, InputValue::Int(-2))]))[0],
                &regressions(10, -2),
                &body,
            );
        }
    }
    let found = errors("plot(ta.linreg(close, 10, bar_index > 3 ? -1 : 0))");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].0, "E0219");
}

/// Without an argument, `timeframe.change()` is the one of the chart: every
/// bar but the first opens a new one.
#[test]
fn a_timeframe_change_without_an_argument_is_the_charts() {
    let expected: Vec<Option<f64>> = (0..BARS)
        .map(|bar| Some(f64::from(u8::from(bar > 0))))
        .collect();
    for body in [
        "plot(timeframe.change() ? 1 : 0)",
        "f() => timeframe.change()\nplot(f() ? 1 : 0)",
        "plot(timeframe.change(timeframe.period) ? 1 : 0)",
    ] {
        assert_eq!(values(body, &RunOptions::default())[0], expected, "{body}");
    }
    let found = errors("plot(timeframe.change(\"60\", \"30\") ? 1 : 0)");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].0, "E0204");
    // In a request, it is the timeframe of the requested bars.
    let request = |call: &str| {
        values(
            &format!("plot(request.security(syminfo.tickerid, \"120\", {call} ? 1 : 0))"),
            &RunOptions::default(),
        )
    };
    assert_eq!(
        request("timeframe.change()"),
        request("timeframe.change(\"120\")")
    );
}

#[test]
fn a_request_reads_the_arguments_on_its_own_bars() {
    for (expression, chart) in [
        (
            "ta.variance(close, 5, close > open)",
            "ta.variance(close, 5, close > open)",
        ),
        ("ta.stdev(close, 5, b)", "ta.stdev(close, 5, false)"),
        ("ta.kcw(close, 5, 2, b)", "ta.kcw(close, 5, 2, false)"),
        (
            "ta.alma(close, 6, 0.55, 4, b)",
            "ta.alma(close, 6, 0.55, 4, false)",
        ),
        ("ta.tr(b)", "ta.tr(false)"),
        ("ta.linreg(close, 10, -1)", "ta.linreg(close, 10, -1)"),
        ("ta.linreg(close, 10, n)", "ta.linreg(close, 10, -3)"),
    ] {
        let options = select(&[(0, InputValue::Bool(false)), (1, InputValue::Int(-3))]);
        let setup = "b = input.bool(true)\nn = input.int(2)\n";
        for timeframe in ["30", "120"] {
            let request = |argument: &str| {
                format!("plot(request.security(syminfo.tickerid, \"{timeframe}\", {argument}))")
            };
            let found = values(
                &format!("{setup}{}\nplot(b ? n : 0)", request(expression)),
                &options,
            );
            let literal = values(&request(chart), &RunOptions::default());
            assert_eq!(found[0], literal[0], "{expression} {timeframe}");
            assert!(found[0].iter().any(Option::is_some), "{expression}");
        }
        // On the chart's own timeframe the request gives the chart's values.
        let same = format!("{setup}plot({expression})\nplot(b ? n : 0)");
        let request = format!(
            "{setup}plot(request.security(syminfo.tickerid, \"30\", {expression}))\nplot(b ? n : 0)"
        );
        assert_eq!(values(&same, &options), values(&request, &options));
    }
}

/// Each tick of an open bar uses its own flag over the same window.
#[test]
fn a_tick_reads_its_own_flag() {
    const HISTORY: usize = 40;
    let whole = market();
    let mut data = whole.clone();
    for lane in [
        &mut data.open,
        &mut data.high,
        &mut data.low,
        &mut data.close,
        &mut data.volume,
    ] {
        lane.truncate(HISTORY);
    }
    data.time.truncate(HISTORY);
    let ticks = (HISTORY..BARS)
        .flat_map(|bar| {
            [
                whole.open[bar] - 1.0,
                whole.open[bar] + 1.0,
                whole.close[bar],
            ]
            .into_iter()
            .enumerate()
            .map(move |(index, close)| (bar, index == 2, close))
        })
        .map(|(bar, last, close)| Tick {
            bar_index: bar,
            open: whole.open[bar],
            high: whole.high[bar] + if last { 0.0 } else { 2.0 },
            low: whole.low[bar] - if last { 0.0 } else { 2.0 },
            close,
            volume: 1.0,
            time: whole.time[bar],
            trading_day: None,
            is_bar_close: last,
            time_now: None,
            standard_ohlc: None,
        })
        .collect();
    let options = RunOptions {
        realtime: Some(RealtimeSim { ticks }),
        ..RunOptions::default()
    };
    let body = "plot(ta.variance(close, 5, close > open))";
    let live = run_program(&program(body), &data, &options);
    assert_close(&plots(&live)[0], &variances(5, rising), body);
}

#[test]
fn a_saved_program_keeps_its_arguments() {
    let body = "b = input.bool(true)\nplot(ta.variance(close, 5, b))\nplot(ta.linreg(close, 10, input.int(-1)))\nplot(ta.tr(b))";
    let fresh = program(body);
    let saved = Program::from_json(&fresh.to_json()).expect("reads back");
    for selected in [true, false] {
        let options = select(&[(0, InputValue::Bool(selected)), (1, InputValue::Int(-2))]);
        let found = plots(&run_program(&saved, &market(), &options));
        assert_eq!(found, plots(&run_program(&fresh, &market(), &options)));
        assert_close(&found[0], &variances(5, |_| selected), body);
        assert_close(&found[1], &regressions(10, -2), body);
        assert_eq!(found[2][0].is_some(), selected);
    }
    // No script puts another number than 0 or 1 on the stack for a flag.
    let mut damaged = fresh.clone();
    for instr in &mut damaged.functions[0].code {
        if *instr == CsilInstr::PushF64(1.0.into()) {
            *instr = CsilInstr::PushF64(0.5.into());
        }
    }
    let run = run_program(&damaged, &market(), &RunOptions::default());
    assert_eq!(
        run.runtime_errors[0].message,
        "ta.variance biased must be 0 or 1, found 0.5"
    );
    // A length is never read there.
    let refused = |mask: u8| {
        let mut damaged = fresh.clone();
        damaged.ta_states[0].runtime_params = mask;
        let run = run_program(&damaged, &market(), &RunOptions::default());
        assert_eq!(run.runtime_errors[0].kind, RuntimeErrorKind::InvalidProgram);
    };
    refused(0b01);
    refused(0b11);
    refused(0b00);
}
