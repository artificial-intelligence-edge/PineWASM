//! `request.security` with an expression that runs as a program of its own.
//!
//! The requested values must be the ones that the same code plots on a chart of
//! the requested timeframe, so most tests run it both ways and compare.

use pinewasm_compiler::{
    compile, compile_with_libraries, run_program, CompileOptions, IncrementalSession, InputValue,
    MarketData, Program, RunOptions, RunResult, RuntimeError, RuntimeErrorKind, Tick, Value,
};
use pinewasm_csil::CsilInstr;

const FIVE_MINUTES: i64 = 300_000;
/// Monday, January 1, 2024, 00:00 UTC.
const START: i64 = 1_704_067_200_000;
/// Five-minute bars in an hour.
const HOUR: usize = 12;

/// 40 hours of five-minute bars, with rises, falls and a few empty prices.
fn chart() -> MarketData {
    let n = 40 * HOUR;
    let close: Vec<f64> = (0..n)
        .map(|i| {
            let x = i as f64;
            100.0 + (x / 17.0).sin() * 9.0 + (x / 5.0).cos() * 2.5 + (i * 7 % 11) as f64 * 0.25
        })
        .collect();
    let open: Vec<f64> = (0..n)
        .map(|i| close[i.saturating_sub(1)] + (i * 5 % 7) as f64 * 0.125 - 0.375)
        .collect();
    MarketData {
        high: (0..n).map(|i| open[i].max(close[i]) + 0.5).collect(),
        low: (0..n).map(|i| open[i].min(close[i]) - 0.5).collect(),
        volume: (0..n).map(|i| 1000.0 + (i * 37 % 101) as f64).collect(),
        time: (0..n).map(|i| START + i as i64 * FIVE_MINUTES).collect(),
        timeframe: "5".into(),
        open,
        close,
        ..MarketData::default()
    }
}

/// The hourly bars of [`chart`].
fn hours(data: &MarketData) -> MarketData {
    let group = |lane: &[f64], of: fn(&[f64]) -> f64| lane.chunks(HOUR).map(of).collect();
    MarketData {
        open: group(&data.open, |bars| bars[0]),
        high: group(&data.high, |bars| {
            bars.iter().copied().fold(f64::MIN, f64::max)
        }),
        low: group(&data.low, |bars| {
            bars.iter().copied().fold(f64::MAX, f64::min)
        }),
        close: group(&data.close, |bars| bars[bars.len() - 1]),
        volume: group(&data.volume, |bars| bars.iter().sum()),
        time: data.time.iter().step_by(HOUR).copied().collect(),
        timeframe: "60".into(),
        ..MarketData::default()
    }
}

fn program(source: &str) -> Program {
    let result = compile(source, CompileOptions::default());
    assert!(result.success, "{source}\n{:?}", result.diagnostics);
    result.program.expect("a compiled program")
}

fn run(source: &str, data: &MarketData) -> RunResult {
    run_with(source, data, &RunOptions::default())
}

fn run_with(source: &str, data: &MarketData, options: &RunOptions) -> RunResult {
    let outcome = run_program(&program(source), data, options);
    assert!(
        outcome.runtime_errors.is_empty(),
        "{source}\n{:?}",
        outcome.runtime_errors
    );
    outcome
}

fn script(code: &str, plots: &[String]) -> String {
    let plots: Vec<String> = plots.iter().map(|plot| format!("plot({plot})\n")).collect();
    format!("//@version=6\nindicator(\"t\")\n{code}\n{}", plots.concat())
}

fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Float(value) => Some(*value),
        Value::Int(value) => Some(*value as f64),
        Value::Na => None,
        other => panic!("a plot of {other:?}"),
    }
}

/// Pivots whose widths change from bar to bar run in a request with the values
/// of the hourly chart, which has pivots for them to find.
#[test]
fn pivots_with_widths_that_change_run_in_a_request() {
    let follows = "f() =>\n    var int len = 1\n    x = ta.pivotlow(low, len, 1)\n    if bar_index % 5 == 4\n        len := 3 - len\n    x";
    for (code, expression) in [
        ("", "ta.pivothigh(high, bar_index % 3, 1)"),
        ("", "ta.pivotlow(2, bar_index % 2 + 1)"),
        (follows, "f()"),
    ] {
        let direct = run(&script(code, &[expression.to_owned()]), &hours(&chart()));
        let mut pivots = direct.plots[0].values.iter().map(number);
        assert!(
            pivots.any(|value| value.is_some()),
            "{expression} finds no pivot"
        );
        matches_the_hourly_chart(code, expression);
    }
}

/// A width that is fixed for the run keeps the fixed form in a request as well,
/// although the compiler analyzes a requested expression twice.
#[test]
fn a_fixed_pivot_width_stays_fixed_in_a_request() {
    let code =
        "n = input.int(3)\nf(len) =>\n    p = ta.pivothigh(high, len, 1)\n    na(p) ? 0.0 : p";
    for (expression, fixed) in [
        ("f(2)", true),
        ("f(n)", true),
        ("f(bar_index % 2 + 1)", false),
    ] {
        let request = format!("request.security(syminfo.tickerid, \"60\", {expression})");
        let program = program(&script(code, &[request]));
        let run_time = |instr: &CsilInstr| matches!(instr, CsilInstr::WindowPivotDynamic { .. });
        let requested = &program.request_programs[0].program.main().code;
        assert_eq!(!requested.iter().any(run_time), fixed, "{expression}");
        matches_the_hourly_chart(code, expression);
    }
}

/// `expression` after `code`, requested hourly on five-minute bars, against the
/// same code on the hourly bars themselves.
fn matches_the_hourly_chart(code: &str, expression: &str) {
    let chart = chart();
    let direct = run(&script(code, &[expression.to_owned()]), &hours(&chart));
    let direct: Vec<_> = direct.plots[0].values.iter().map(number).collect();
    let request =
        |modes: &str| format!("request.security(syminfo.tickerid, \"60\", {expression}{modes})");
    let requested = run(
        &script(
            code,
            &[
                request(""),
                request(", barmerge.gaps_on"),
                request(", lookahead = barmerge.lookahead_on"),
                request(", barmerge.gaps_on, barmerge.lookahead_on"),
            ],
        ),
        &chart,
    );
    for bar in 0..chart.close.len() {
        let (hour, last) = (bar / HOUR, bar % HOUR == HOUR - 1);
        let closed = if last {
            Some(hour)
        } else {
            hour.checked_sub(1)
        };
        let expected = [
            closed.and_then(|hour| direct[hour]),
            if last { direct[hour] } else { None },
            direct[hour],
            if bar % HOUR == 0 { direct[hour] } else { None },
        ];
        for (plot, expected) in requested.plots.iter().zip(expected) {
            assert_eq!(
                number(&plot.values[bar]).map(f64::to_bits),
                expected.map(f64::to_bits),
                "bar {bar} of {expression}\n{code}\nhourly: {direct:?}"
            );
        }
    }
}

#[test]
fn every_expression_has_the_values_of_the_requested_chart() {
    for expression in [
        "close > open ? high : low",
        "close > open and volume > 0 ? 1 : 0",
        "close > open or close[1] > open[1] ? 1 : 0",
        "not (close > open) ? 1 : 0",
        "math.max(close, open)",
        "math.abs(close - open)",
        "math.round(close * 10) / 10",
        "nz(close[1])",
        "nz(close[1], open)",
        "na(close[3]) ? 1 : 0",
        "fixnan(close > 100 ? close : na)",
        "ta.stdev(close, 5)",
        "ta.highest(high, 3)",
        "ta.lowest(3)",
        "ta.pivothigh(high, 2, 2)",
        "ta.valuewhen(close > open, close, 1)",
        "ta.barssince(close > open)",
        "ta.cum(volume)",
        "ta.linreg(close, 5, 0)",
        "ta.percentrank(close, 5)",
        "ta.crossover(close, ta.sma(close, 3)) ? 1 : 0",
        "bar_index",
        "last_bar_index",
        "time",
        "time(\"240\")",
        "timeframe.change(\"240\") ? 1 : 0",
        "hour",
        "last_bar_time",
        "timeframe.isintraday and timeframe.multiplier == 60 ? 1 : 0",
        "barstate.isfirst ? 1 : barstate.islast ? 2 : 0",
        "barstate.isnew and barstate.ishistory and not barstate.isrealtime ? 1 : 0",
        "str.length(str.tostring(bar_index))",
    ] {
        matches_the_hourly_chart("", expression);
    }
}

#[test]
fn functions_with_statements_have_the_values_of_the_requested_chart() {
    for (code, expression) in [
        (
            "f() =>\n    float r = na\n    if close > open\n        r := high\n    else\n        r := low\n    r",
            "f()",
        ),
        (
            "f() =>\n    switch\n        close > open and volume > 1000 => high\n        close > open => close\n        => low",
            "f()",
        ),
        ("f() =>\n    var float total = 0.0\n    total += close\n    total", "f()"),
        (
            "f(n) =>\n    float total = 0.0\n    for i = 0 to n\n        if i == 2\n            continue\n        total += nz(close[i])\n        if total > 450\n            break\n    total",
            "f(6)",
        ),
        (
            "f() =>\n    int n = 0\n    float x = close\n    while x > 90 and n < 50\n        x -= 1\n        n += 1\n    n",
            "f()",
        ),
        (
            "f() =>\n    a = array.new_float(0)\n    for i = 0 to 4\n        a.push(nz(high[i]))\n    a.sort()\n    a.get(2)",
            "f()",
        ),
        (
            "f() =>\n    var a = array.new_float(0)\n    if close > open\n        a.push(close)\n    a.size() > 2 ? a.avg() : na",
            "f()",
        ),
        (
            "type P\n    float x = 0\n    int n = 0\nf() =>\n    var p = P.new()\n    p.x += close\n    p.n += 1\n    p.x / p.n",
            "f()",
        ),
        (
            "f() =>\n    var m = map.new<int, float>()\n    m.put(bar_index % 4, close)\n    float total = 0.0\n    for [key, value] in m\n        total += key * value\n    total",
            "f()",
        ),
        ("f(x) =>\n    y = x * 2\n    y[1] + y", "f(close > open ? close : open)"),
        ("f() =>\n    var float t = 0.0\n    t += close\n    t", "f()[1]"),
        ("f() =>\n    var float t = 0.0\n    t += close\n    t", "f() - f()[2]"),
        ("f(x) =>\n    ta.ema(x, 5)\ng() =>\n    float r = f(close)\n    if close > open\n        r := f(open)\n    r", "g()"),
    ] {
        matches_the_hourly_chart(code, expression);
    }
}

#[test]
fn the_code_before_the_call_runs_on_the_requested_bars() {
    for (code, expression) in [
        ("x = ta.sma(close, 5)\ny = x > close ? x : close", "y"),
        ("var float total = 0.0\ntotal += close", "total"),
        (
            "float x = close\nx := x * 2\nif close > open\n    x := x + 1",
            "x",
        ),
        (
            "float x = close\nx := x * 2\nif close > open\n    x := x + 1",
            "x[2]",
        ),
        (
            "up = close > open\nint run = 0\nrun := up ? nz(run[1]) + 1 : 0",
            "run",
        ),
        ("[m, s, h] = ta.macd(close, 3, 6, 4)", "m > s ? h : m"),
        (
            "var a = array.new_float(0)\na.push(close)\nif a.size() > 5\n    a.shift()",
            "a.sum()",
        ),
        ("len = input.int(4)", "ta.highest(high, len)"),
        (
            "n = input.int(4)\nsrc = input.source(hl2)",
            "ta.stdev(src, n)",
        ),
        ("float s = 0.0\nfor i = 0 to 3\n    s += nz(close[i])", "s"),
        (
            "float s = 0.0\nfor i = 0 to 9\n    if i == 1\n        continue\n    if i > 3\n        break\n    s += nz(close[i])",
            "s",
        ),
    ] {
        matches_the_hourly_chart(code, expression);
    }
}

/// `R(x)` in `requesting` stands for an hourly request of `x`. On the last bar
/// of each hour its first plot must be the first plot of `direct` on the hourly
/// bars.
fn gives(requesting: &str, direct: &str) {
    let chart = chart();
    let expected = run(&script(direct, &[]), &hours(&chart));
    let requesting = requesting.replace("R(", "request.security(syminfo.tickerid, \"60\", ");
    let requested = run(&script(&requesting, &[]), &chart);
    for (hour, expected) in expected.plots[0].values.iter().enumerate() {
        let value = &requested.plots[0].values[hour * HOUR + HOUR - 1];
        assert_eq!(
            number(value),
            number(expected),
            "hour {hour} of\n{requesting}"
        );
    }
}

#[test]
fn only_the_code_before_the_call_runs_on_the_requested_bars() {
    // A later change does not count, not even through the history.
    gives(
        "var float s = 0.0\nx = R(s)\ns += close\nplot(x)",
        "var float s = 0.0\nplot(s)",
    );
    gives(
        "float y = close\nx = R(y[1])\ny := open\nplot(x)",
        "plot(close[1])",
    );
    let change = "var float u = 0.0\nif close > open\n    u += 1\nelse\n    u -= 0.5\n";
    gives(
        &format!("{change}x = R(u)\nu += 100\nplot(x)"),
        &format!("{change}plot(u)"),
    );
    let pushes = "var a = array.new_float(0)\nif close > open\n    a.push(close)\n";
    gives(
        &format!("{pushes}x = R(a.size())\na.push(-1)\nplot(x)"),
        &format!("{pushes}plot(a.size())"),
    );
}

#[test]
fn the_blocks_around_the_call_run_without_their_conditions() {
    // The last bar of each hour takes the branch with the call.
    gives(
        "var float count = 0.0\nfloat x = na\nif bar_index % 3 == 2\n    count += 1\n    x := R(count)\nplot(x)",
        "plot(bar_index + 1)",
    );
    gives(
        "var float count = 0.0\nfloat x = na\nif bar_index % 2 == 0\n    count += 1\nelse\n    x := R(count)\nplot(x)",
        "plot(0.0)",
    );
    gives(
        "var float count = 0.0\nfloat x = na\nif bar_index % 2 == 1\n    x := R(count)\nelse\n    count += 1\nplot(x)",
        "plot(0.0)",
    );
    gives(
        "float x = 0\nfor i = 1 to 3\n    x += R(ta.sma(close, 5))\nplot(x)",
        "s = ta.sma(close, 5)\nplot(0 + s + s + s)",
    );
    gives(
        "float x = 0\nfor i = 1 to 2\n    half = close / 2\n    x += R(nz(half))\nplot(x)",
        "half = close / 2\nplot(0 + half + half)",
    );
}

/// What the compiler says that `code` uses, where `R(x)` requests `x`.
fn refusal(code: &str) -> String {
    let code = code.replace("R(", "request.security(syminfo.tickerid, \"60\", ");
    let source = if code.contains("strategy.") {
        format!("//@version=6\nstrategy(\"t\")\n{code}\n")
    } else {
        format!("//@version=6\nindicator(\"t\")\n{code}\n")
    };
    let result = compile(&source, CompileOptions::default());
    assert!(!result.success, "{source} must be refused");
    let errors: Vec<_> = result
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code.as_deref() == Some("E0244"))
        .collect();
    assert_eq!(errors.len(), 1, "{source}\n{:?}", result.diagnostics);
    let message = &errors[0].message;
    let start = "`request.security` cannot evaluate this expression on the requested bars: it ";
    message
        .strip_prefix(start)
        .unwrap_or_else(|| panic!("{source}\n{message}"))
        .to_owned()
}

#[test]
fn a_refusal_names_what_the_expression_uses() {
    for (code, uses) in [
        (
            "float x = 0\nfor i = 1 to 3\n    x += R(close * i)\nplot(x)",
            "`i`, which changes in the loop around the call",
        ),
        (
            "float x = 0\nfloat m = 0\nfor i = 1 to 3\n    m += 1\n    x += R(m)\nplot(x)",
            "`m`, which changes in the loop around the call",
        ),
        (
            "float x = 0\nwhile x < 10\n    float m = 1\n    m += close\n    x += R(m)\nplot(x)",
            "`m`, which changes in the loop around the call",
        ),
        (
            "int n = 0\nwhile R(nz(close) + n) > 100 and n < 5\n    n += 1\nplot(n)",
            "`n`, which changes in the loop around the call",
        ),
        (
            "float x = 0\na = array.from(1.0, 2.0)\nfor v in a\n    x += R(close * v)\nplot(x)",
            "`v`, which changes in the loop around the call",
        ),
        (
            "float x = 0\na = array.from(1.0, 2.0)\nfor [k, v] in a\n    w = v * 2\n    x += R(close * w)\nplot(x)",
            "`v`, which changes in the loop around the call",
        ),
        (
            "var a = array.from(1.0, 2.0)\nfloat x = na\nif a.pop() > 0 and R(close) > 0\n    a.push(1)\n    x := R(a.size())\nplot(x)",
            "another request",
        ),
        (
            "float x = 0\na = array.new_float(0)\nfor i = 1 to 3\n    a.push(i)\n    x += R(a.size())\nplot(x)",
            "a value of type `array<float>` that may change in the loop around the call",
        ),
        (
            "float x = 0\na = array.new_float(0)\nb = a\nfor i = 1 to 3\n    b.push(i)\n    x += R(a.size())\nplot(x)",
            "a value of type `array<float>` that may change in the loop around the call",
        ),
        (
            "f() =>\n    varip int n = 0\n    n += 1\n    n\nplot(R(f()))",
            "the `varip` variable `n`",
        ),
        (
            "f() =>\n    if close > open\n        log.info(\"up\")\n    close\nplot(R(f()))",
            "`log.info`",
        ),
        (
            "f() =>\n    alert(\"up\")\n    close\nplot(R(f()))",
            "`alert`",
        ),
        (
            "f() =>\n    label.new(bar_index, close)\n    close\nplot(R(f()))",
            "a `label` drawing",
        ),
        (
            "f() => request.security(syminfo.tickerid, \"D\", close)\nplot(R(nz(f())))",
            "another request",
        ),
        ("w = R(close)\nplot(R(nz(w)))", "another request"),
        ("plot(R(math.random(0, 1)))", "`math.random`"),
        ("x = R(str.tostring(close))\nplot(close)", "a result of type `string`"),
        ("x = R(close > open ? color.red : color.blue)\nplot(close)", "a result of type `color`"),
        ("plot(R(nz(bid)))", "`bid`"),
        ("plot(R(nz(strategy.equity)))", "`strategy.equity`"),
    ] {
        assert_eq!(refusal(code), format!("uses {uses}"), "{code}");
    }
}

/// `code` with `R(x)` for an hourly request of `x`.
fn requesting(code: &str) -> String {
    code.replace("R(", "request.security(syminfo.tickerid, \"60\", ")
}

/// `code` in a loop that runs twice, with `total` for what it works out. `after` stands
/// below it in the loop.
fn twice(before: &str, code: &str, after: &str) -> String {
    let line = |code: &str| format!("    {}\n", code.replace('\n', "\n    "));
    let (code, after) = (line(code), line(after));
    format!("{before}\nfloat total = 0\nfor i = 0 to 1\n{code}{after}plot(total)")
}

/// The errors of `code`, by code and message.
fn errors(code: &str) -> Vec<(String, String)> {
    let result = compile(&script(&requesting(code), &[]), CompileOptions::default());
    let errors = result.diagnostics.into_iter();
    let errors = errors.filter(pinewasm_compiler::Diagnostic::is_error);
    errors
        .map(|error| (error.code.unwrap_or_default(), error.message))
        .collect()
}

/// `code` has one error: the request in it uses `name`, which a loop changes.
fn changes_in_a_loop(code: &str, name: &str) {
    let message = format!("`request.security` cannot evaluate this expression on the requested bars: it uses `{name}`, which changes in the loop around the call");
    assert_eq!(errors(code), [("E0244".to_owned(), message)], "{code}");
}

/// The compiler works lengths, sources and other fixed arguments out where it reads the
/// call. A `:=` further down in the loop changes them for the next pass, so the request
/// is refused, whatever became of the variable.
#[test]
fn a_request_cannot_depend_on_what_a_loop_changes_after_it() {
    for (before, requested, name, change) in [
        // Lengths, of a tree and of a program, plain, calculated and from an input.
        ("int n = 1", "ta.sma(close, n)", "n", "n := 3"),
        ("int n = 1", "ta.ema(close, n * 2 + 1)", "n", "n += 5"),
        ("int n = 1", "nz(ta.wma(close, n))", "n", "n := 3"),
        ("int n = 1", "ta.pivothigh(high, n, 1)", "n", "n := 3"),
        ("n = input.int(5)", "ta.rsi(close, n)", "n", "n := 3"),
        ("int k = 5\nn = k + 1", "ta.sma(close, n)", "k", "k := 3"),
        ("var int n = 5", "ta.ema(close, n)", "n", "n := 3"),
        ("varip int n = 5", "ta.sma(close, n)", "n", "n := 3"),
        // Sources, and other arguments that are fixed.
        ("float s = close", "ta.sma(s, 3)", "s", "s := open"),
        ("float s = close * 2", "ta.ema(s, 3)", "s", "s := open"),
        ("s = input.source(close)", "ta.sma(s, 3)", "s", "s := open"),
        ("float m = 1.0", "ta.bbw(close, 5, m)", "m", "m := 3.0"),
        ("float m = 0.5", "ta.alma(close, 5, m, 6)", "m", "m := 0.9"),
        ("bool b = true", "ta.stdev(close, 5, b)", "b", "b := false"),
        ("int n = 1", "(close + open)[n]", "n", "n := 2"),
        ("int n = 1", "n / 2", "n", "n := 3"),
        ("int k = 1\nn = k * 2", "bar_index + n", "k", "k := 3"),
        (
            "string t = \"60\"",
            "timeframe.change(t) ? 1.0 : 0.0",
            "t",
            "t := \"D\"",
        ),
        (
            "enum E\n    a = \"60\"\n    b = \"D\"\nE e = E.a",
            "timeframe.change(str.tostring(e)) ? 1.0 : 0.0",
            "e",
            "e := E.b",
        ),
        // Through functions, methods and their defaults.
        ("int n = 1\nf() => ta.sma(close, n)", "f()", "n", "n := 3"),
        (
            "f(int l) => ta.sma(close, l)\nint n = 1",
            "f(n)",
            "n",
            "n := 3",
        ),
        (
            "method f(int l, int m = 2) => ta.sma(close, l * m)\nint n = 1",
            "n.f()",
            "n",
            "n := 3",
        ),
        (
            "type T\n    int v\no = T.new(2)",
            "nz(close) * o.v",
            "o",
            "o.v := 3",
        ),
        // What is not fixed at all has the same error, not one of its own.
        ("", "ta.ema(close, i + 1)", "i", ""),
        ("", "ta.pivothigh(high, i + 1, 1)", "i", ""),
        ("f(simple int l) => ta.ema(close, l)", "f(i + 1)", "i", ""),
    ] {
        changes_in_a_loop(
            &twice(before, &format!("total := nz(R({requested}))"), change),
            name,
        );
    }
    // In whatever block the change stands.
    for block in [
        "if close > open\n    CHANGE",
        "if close > open\n    x = 1\nelse if close > 1\n    x = 2\nelse\n    CHANGE",
        "for j = 0 to 1\n    CHANGE",
        "for v in array.from(1, 2)\n    CHANGE",
        "int k = 0\nwhile k < 1\n    k += 1\n    CHANGE",
        "switch\n    close > open => x = 1\n    =>\n        CHANGE",
        "once\n    CHANGE",
        "x = if close > open\n    1\nelse\n    y = if close > 0\n        CHANGE\n        1\n    else\n        2\n    y",
        "x = switch\n    close > open =>\n        CHANGE\n        1\n    => 2",
        "float x = 0\nx := if close > open\n    CHANGE\n    1",
        "[x, y] = if close > open\n    CHANGE\n    [1, 2]\nelse\n    [3, 4]",
    ] {
        let block = block.replace("CHANGE", "n := 3");
        let code = twice("int n = 1", "total := nz(R(ta.sma(close, n)))", &block);
        changes_in_a_loop(&code, "n");
    }
    // The change stands above the call, and in the other kinds of loops.
    for (code, name) in [
        ("int n = 0\nfloat x = 0\nfor i = 1 to 3\n    n += 5\n    x := nz(R(ta.ema(close, n)))\nplot(x)", "n"),
        ("int n = 1\nfloat x = 0\nwhile n < 9\n    x := nz(R(ta.ema(close, n)))\n    n += 5\nplot(x)", "n"),
        ("int n = 1\nwhile nz(R(ta.pivothigh(high, n, 1))) > 0 and n < 9\n    n += 5\nplot(n)", "n"),
        ("float x = 0\nfor n in array.from(5, 10)\n    x := nz(R(ta.ema(close, n)))\nplot(x)", "n"),
        ("int n = 1\nfloat x = 0\nfor v in array.from(5, 10)\n    x := nz(R(ta.ema(close, n)))\n    n := v\nplot(x)", "n"),
        ("int n = 1\nfloat x = 0\nfor i = 0 to 1\n    for j = 0 to 1\n        x := nz(R(ta.sma(close, n)))\n    n := 4\nplot(x)", "n"),
        ("f() =>\n    int n = 1\n    float x = 0\n    for i = 0 to 1\n        x := nz(R(ta.sma(close, n)))\n        n := 4\n    x\nplot(f())", "n"),
        // A name that the loop declares hands the change on, whatever is known of it.
        ("int n = 1\nfloat x = 0\nfor i = 0 to 1\n    m = n * 2\n    x := nz(R(ta.sma(close, m)))\n    n := 4\nplot(x)", "n"),
        ("enum E\n    a = \"60\"\n    b = \"D\"\nE e = E.a\nfloat x = 0\nfor i = 0 to 1\n    t = str.tostring(e)\n    x := R(timeframe.change(t) ? 1.0 : 0.0)\n    e := E.b\nplot(x)", "e"),
        ("g(int l) => [l, l + 1]\nint n = 1\nfloat x = 0\nfor i = 0 to 1\n    [p, q] = g(n)\n    x := nz(R(ta.sma(close, q)))\n    n := 4\nplot(x)", "n"),
        ("f(int l) =>\n    int m = l + 1\n    R(ta.sma(close, m))\nint n = 1\nfloat x = 0\nfor i = 0 to 1\n    x := nz(f(n))\n    n := 4\nplot(x)", "n"),
        ("f(int l) =>\n    int m = 1\n    m := l\n    R(nz(close) * m)\nint n = 1\nfloat x = 0\nfor i = 0 to 1\n    x := nz(f(n))\n    n := 4\nplot(x)", "n"),
        // A variable of the loop itself, although every pass declares it anew.
        ("float x = 0\nfor i = 0 to 1\n    int m = 2\n    x := nz(R(ta.sma(close, m)))\n    m := 3\nplot(x)", "m"),
        // A `var` of a function keeps its value from one pass to the next.
        ("f() =>\n    var int n = 0\n    n += 1\n    n\nfloat x = 0\nfor i = 0 to 1\n    m = f()\n    x := nz(R(ta.sma(close, m)))\nplot(x)", "n"),
        ("f() =>\n    var string t = \"60\"\n    x = R(timeframe.change(t) ? 1.0 : 0.0)\n    t := \"D\"\n    x\nfloat x = 0\nfor i = 0 to 1\n    x := f()\nplot(x)", "t"),
        // A parameter, in the function with the request and in the one with the loop.
        ("type T\n    float v = 1\nf(T it) =>\n    float x = 0\n    for i = 0 to 1\n        x := R(nz(it.v))\n        it.v += 1\n    x\nplot(f(T.new()))", "it"),
        ("type T\n    float v = 1\ng(T one) => R(nz(one.v))\nf(T it) =>\n    float x = 0\n    for i = 0 to 1\n        x := g(it)\n        it.v += 1\n    x\nplot(f(T.new()))", "it"),
        // Tuples.
        ("int n = 3\nfloat x = 0\nfor i = 0 to 1\n    [p, q] = R([ta.sma(close, n), close])\n    x := nz(p)\n    n := 4\nplot(x)", "n"),
        ("int n = 3\nfloat x = 0\nfor i = 0 to 1\n    [p, q, r] = R(ta.macd(close, n, 8, 3))\n    x := nz(p)\n    n := 4\nplot(x)", "n"),
    ] {
        changes_in_a_loop(code, name);
    }
    // Another symbol, whose series the host would look up with the old length.
    let other = |requested: &str| {
        let request = format!("total := nz(request.security(\"X:Y\", \"60\", {requested}))");
        twice("int n = 1", &request, "n := 3")
    };
    changes_in_a_loop(&other("ta.sma(close, n)"), "n");
    changes_in_a_loop(&other("ta.rsi(close, n * 2)"), "n");
    changes_in_a_loop(&other("ta.ema(close, i + 1)"), "i");
    // An error that the change does not explain stays.
    let unknown = errors(&twice("", "total := nz(R(ta.sma(clse, i)))", ""));
    let codes: Vec<_> = unknown.iter().map(|(code, _)| code.as_str()).collect();
    assert_eq!(codes, ["E0201", "E0244"], "{unknown:?}");
}

#[test]
fn a_request_in_a_library_cannot_depend_on_what_a_loop_changes() {
    let library = "//@version=6\nlibrary(\"lib\")\nexport f(simple int l) => request.security(syminfo.tickerid, \"60\", ta.sma(close, l))\nexport g() =>\n    int n = 1\n    float x = 0\n    for i = 0 to 1\n        x := nz(request.security(syminfo.tickerid, \"60\", ta.sma(close, n)))\n        n := 4\n    x\n";
    let libraries = [("user/lib/1".to_owned(), library.to_owned())];
    for code in [
        twice("int n = 1", "total := nz(lib.f(n))", "n := 3"),
        "plot(lib.g())".to_owned(),
    ] {
        let source = format!("//@version=6\nindicator(\"t\")\nimport user/lib/1 as lib\n{code}\n");
        let result = compile_with_libraries(&source, &libraries, CompileOptions::default());
        let errors: Vec<_> = result.diagnostics.iter().filter(|d| d.is_error()).collect();
        assert_eq!(errors.len(), 1, "{errors:?}");
        let end = "it uses `n`, which changes in the loop around the call";
        assert!(errors[0].message.ends_with(end), "{errors:?}");
    }
    // The variables of a library are worked out ahead of the script, so a loop that is
    // the first to use one is not around the request in it.
    let library = "//@version=6\nlibrary(\"lib\")\nf() =>\n    var float n = 0\n    n += close\n    n\nfloat level = f()\nfloat daily = request.security(syminfo.tickerid, \"60\", math.max(level, 0))\nexport g() => daily\n";
    let libraries = [("user/lib/1".to_owned(), library.to_owned())];
    let code = twice("", "total := lib.g()", "");
    let source = format!("//@version=6\nindicator(\"t\")\nimport user/lib/1 as lib\n{code}\n");
    let result = compile_with_libraries(&source, &libraries, CompileOptions::default());
    assert!(result.success, "{:?}", result.diagnostics);
    // Nor does an indicator that such a variable holds stand in the loop. Published versions
    // accept these requests with their values from before the loop.
    let library = "//@version=6\nlibrary(\"lib\")\nfloat average = ta.sma(close, 2)\nexport scaled(float k) => close * k\nexport mean(float k) => average * k\n";
    let libraries = [("user/lib/1".to_owned(), library.to_owned())];
    let values = |code: &str| -> Vec<Option<f64>> {
        let source = format!("//@version=6\nindicator(\"t\")\nimport user/lib/1 as lib\n{code}\n");
        let result = compile_with_libraries(&source, &libraries, CompileOptions::default());
        assert!(result.success, "{code}\n{:?}", result.diagnostics);
        let program = result.program.expect("a compiled program");
        let run = run_program(&program, &chart(), &RunOptions::default());
        run.plots[0].values.iter().map(number).collect()
    };
    for (function, first) in [
        ("scaled", "close * 1.5"),
        ("mean", "ta.sma(close, 2) * 1.5"),
    ] {
        let hourly = |requested: &str| {
            format!("nz(request.security(syminfo.tickerid, \"60\", {requested}))")
        };
        let request = format!("total := {}", hourly(&format!("lib.{function}(k)")));
        assert_eq!(
            values(&twice("float k = 1.5", &request, "k := 2.5")),
            values(&format!("plot({})", hourly(first))),
            "{function}"
        );
    }
    // The loops of the library are around the requests in them, also where a request of the
    // script is the first to use it.
    let looped = "    int n = 1\n    float x = 0\n    for i = 0 to 1\n        x := nz(request.security(syminfo.tickerid, \"60\", nz(ta.sma(close, n))))\n        n := 4\n    x\n";
    let ended = "    bool on = true\n    float x = 0\n    for i = 0 to (on ? (mean() >= 0 ? 2 : 1) : 5)\n        on := false\n        x += 1\n    x\n";
    let changes = "`request.security` cannot evaluate this expression on the requested bars: it uses `n`, which changes in the loop around the call";
    for (steps, error) in [
        (looped, ("E0244".to_owned(), changes.to_owned())),
        (ended, newer_in_end()),
    ] {
        let library = format!("//@version=6\nlibrary(\"lib\")\nmean() =>\n    float s = 0\n    for j = 0 to 1\n        s += nz(request.security(syminfo.tickerid, \"60\", ta.sma(close, 2)))\n    s\nf() =>\n{steps}float level = f()\nexport last() => level\nexport scaled(float k) => close * k\n");
        let libraries = [("user/lib/1".to_owned(), library)];
        let first = "plot(request.security(syminfo.tickerid, \"60\", lib.scaled(2)))";
        let source = format!("//@version=6\nindicator(\"t\")\nimport user/lib/1 as lib\n{first}\n");
        let result = compile_with_libraries(&source, &libraries, CompileOptions::default());
        let errors = result.diagnostics.into_iter();
        let errors = errors.filter(pinewasm_compiler::Diagnostic::is_error);
        let errors = errors.map(|error| (error.code.unwrap_or_default(), error.message));
        assert_eq!(errors.collect::<Vec<_>>(), [error]);
    }
}

/// The variables of a library are worked out ahead of the script, as the chart's own code.
/// It makes no difference where the script first uses the library: in a requested
/// expression, in the end of a loop or beside a change to an array.
#[test]
fn a_library_that_a_request_uses_first_keeps_its_own_code() {
    // A growing array would keep the counter in range forever. Limit the
    // end to three so it rises from two, then stays still.
    const GROWING: &str =
        "for i = 0 to math.min(3, int(a.copy().size() + lib.twice(0)))\n    a.push(1)\n    n += 1";
    let library = "//@version=6
library(\"lib\")
last(array<float> x) =>
    v = x.pop()
    v
count(array<float> x) => x.size() + last(x) * 0
averaged() =>
    float s = 0
    for j = 0 to 1
        s += nz(request.security(syminfo.tickerid, \"60\", ta.sma(close, 2)))
    s
length = 3
float size = request.security(syminfo.tickerid, \"60\", count(array.from(1.0, 2.0)))
float mean = request.security(syminfo.tickerid, \"60\", nz(ta.sma(close, length)))
float own = ta.sma(close, length)
float looped = averaged()
export sum(bool enabled) => size * 100 + (enabled ? mean : 7) * 10 + (enabled ? own : 8) + looped * 0
export twice(float x) => x * 2
export grow(array<float> levels) =>
    levels.push(1)
    1
";
    let libraries = [("user/lib/1".to_owned(), library.to_owned())];
    // Keep the input in the caller. The library's global requests and
    // calculations must work for the default and the overridden value.
    let values = |first: &str, selected: i64| -> Vec<Option<f64>> {
        let source = format!(
            "//@version=6\nindicator(\"t\")\nimport user/lib/1 as lib\na = array.from(1.0, 2.0)\nint n = 0\nselected = input.int(3)\n{}\nplot(lib.sum(selected > 0))\nplot(n)\n",
            requesting(first)
        );
        let result = compile_with_libraries(&source, &libraries, CompileOptions::default());
        assert!(result.success, "{first}\n{:?}", result.diagnostics);
        let program = result.program.expect("a compiled program");
        let mut options = RunOptions::default();
        options.inputs.insert(0, InputValue::Int(selected));
        let run = run_program(&program, &chart(), &options);
        assert!(
            run.runtime_errors.is_empty(),
            "{first}\n{:?}",
            run.runtime_errors
        );
        if first == GROWING {
            let passes = &run.plots.last().unwrap().values;
            assert_eq!(passes, &vec![Value::Float(4.0); 40 * HOUR]);
        }
        run.plots[run.plots.len() - 2]
            .values
            .iter()
            .map(number)
            .collect()
    };
    let expected = values("", 0);
    let active = values("", 3);
    assert_ne!(active.last(), expected.last());
    assert_eq!(expected.last(), Some(&Some(278.0)));
    for first in [
        "plot(R(lib.twice(close)))",
        "plot(R(nz(lib.twice(close))))",
        "plot(request.security(\"X:Y\", \"60\", lib.twice(close)))",
        GROWING,
        "n := int(nz(a.pop()) + lib.twice(1))",
        "for i = 0 to 1\n    n += int(nz(R(lib.twice(close))))",
        // The chart works out what stands to the left of an offset first.
        "n := int((lib.grow(a) + close)[int(lib.twice(0))])",
    ] {
        assert_eq!(values(first, 0), expected, "{first}");
        assert_eq!(values(first, 3), active, "{first}");
    }
}

#[test]
fn an_export_cannot_read_a_library_input_through_a_requested_average() {
    let library = r#"//@version=6
library("lib")
length = input.int(3)
float mean = request.security(syminfo.tickerid, "60", nz(length > 0 ? ta.sma(close, length) : 7))
export sum() => mean * 10
export twice(float x) => x * 2
"#;
    let libraries = [("user/lib/1".to_owned(), library.to_owned())];
    for first in ["", "plot(R(lib.twice(close)))"] {
        let source = format!(
            "//@version=6\nindicator(\"t\")\nimport user/lib/1 as lib\n{}\nplot(lib.sum())\n",
            requesting(first)
        );
        let result = compile_with_libraries(&source, &libraries, CompileOptions::default());
        assert!(!result.success && result.program.is_none(), "{first}");
        assert!(
            result
                .diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some("E0243") && d.message.contains("library input")),
            "{first}: {:?}",
            result.diagnostics
        );
    }
}

#[test]
fn a_library_export_cannot_read_its_global_array_through_a_requested_value() {
    let library = r#"//@version=6
library("lib")
last(array<float> x) =>
    v = x.pop()
    v
count(array<float> x) => x.size() + last(x) * 0
levels = array.from(1.0, 2.0)
float size = request.security(syminfo.tickerid, "60", count(levels.copy()))
export sum() => size * 100
export grow() =>
    levels.push(1)
    1
"#;
    let libraries = [("user/lib/1".to_owned(), library.to_owned())];
    for function in ["sum", "grow"] {
        let source = format!(
            "//@version=6\nindicator(\"t\")\nimport user/lib/1 as lib\nplot(lib.{function}())\n"
        );
        let result = compile_with_libraries(&source, &libraries, CompileOptions::default());
        assert!(!result.success, "{function}");
        assert!(
            result.diagnostics.iter().any(|d| {
                d.code.as_deref() == Some("E0243")
                    && d.message.contains(function)
                    && d.message.contains("levels")
            }),
            "{function}: {:?}",
            result.diagnostics
        );
    }
}

/// A library is analyzed where it is first used, here in what the library before it requests.
/// Each requested expression is analyzed twice, so without care the last library would be
/// analyzed 2^30 times.
#[test]
fn a_long_chain_of_libraries_that_request_one_another_compiles() {
    const LIBRARIES: usize = 30;
    let library = |number: usize| {
        let (import, value) = match number {
            LIBRARIES => (String::new(), "nz(close)".to_owned()),
            _ => (
                format!("import user/lib{}/1 as next\n", number + 1),
                "nz(next.twice(close))".to_owned(),
            ),
        };
        let text = format!(
            "//@version=6\nlibrary(\"lib{number}\")\n{import}float value = request.security(syminfo.tickerid, \"60\", {value})\nexport twice(float x) => x * 2\nexport last() => value\n"
        );
        (format!("user/lib{number}/1"), text)
    };
    let libraries: Vec<_> = (1..=LIBRARIES).map(library).collect();
    let source = script(
        &requesting("import user/lib1/1 as lib\nplot(R(nz(lib.twice(close))))"),
        &[],
    );
    // An unoptimized build nests deeply for this.
    let compiling = std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(move || compile_with_libraries(&source, &libraries, CompileOptions::default()));
    let result = compiling.expect("a thread").join().expect("a result");
    assert!(result.success, "{:?}", result.diagnostics);
    let program = result.program.expect("a compiled program");
    assert_eq!(program.request_programs.len(), LIBRARIES + 1);
}

/// The error of a request in the end of a `for` that published versions do not take there.
fn newer_in_end() -> (String, String) {
    let message = "`request.security` cannot evaluate this expression in the end of a `for`";
    ("E0244".to_owned(), message.to_owned())
}

fn passes(code: &str) -> Vec<Option<f64>> {
    plots(&script(code, &[]), &chart(), &RunOptions::default()).swap_remove(0)
}

/// A loop works its end out again before every pass. Requests in that end
/// retain their earlier restrictions and use the same value on every pass.
/// Moving the request ahead of the loop preserves that value.
#[test]
fn the_end_of_a_for_holds_no_newer_request() {
    const BEFORE: &str = "on = true
int length = 2
price = open - 1
top() => nz(R(math.max(close, open)))
read(float x) =>
    y = nz(R(nz(close)))
    y + x * 0
method above(float x) => x < nz(R(nz(close)))
averaged() =>
    float s = 0
    for j = 0 to 1
        s += nz(R(ta.sma(close, 2)))
    s
ranged() =>
    float s = 0
    for j = 0 to 1
        s += nz(R((high - low)[1]))
    s
foreign() =>
    float s = 0
    for j = 0 to 1
        s += nz(request.security(\"X:Y\", \"60\", ta.sma(close, 2)))
    s
int passes = 0
";
    let counted = |ahead: &str, end: &str| {
        requesting(&format!("{BEFORE}{ahead}for i = 0 to {end}\n    on := false\n    length := 9\n    passes += 1\nplot(passes)"))
    };
    for (request, end) in [
        (
            "nz(R(math.max(close, open)))",
            "(on ? (REQUEST > 0 ? 2 : 1) : 5)",
        ),
        ("top()", "(on ? (REQUEST > 0 ? 2 : 1) : 5)"),
        ("read(1)", "(on and REQUEST > 0 ? 2 : 5)"),
        ("price.above()", "(on ? (REQUEST ? 2 : 1) : 5)"),
        ("averaged()", "(on ? (REQUEST >= 0 ? 2 : 1) : 5)"),
        ("ranged()", "(on ? (REQUEST >= 0 ? 2 : 1) : 5)"),
        ("foreign()", "(on ? (REQUEST == 0 ? 2 : 1) : 5)"),
        // Published versions take an int only in some places.
        ("nz(R(3))", "(on ? (REQUEST >= 0 ? 2 : 1) : 5)"),
        ("nz(R(7 / 2))", "(on ? (REQUEST >= 0 ? 2 : 1) : 5)"),
        // A constant that the loop changes is folded where the end is read.
        (
            "nz(R(math.max(close, open)))",
            "(ta.sma(close, length) + REQUEST * 0 > 0 ? length : 1)",
        ),
    ] {
        let direct = end.replace("REQUEST", request);
        assert_eq!(errors(&counted("", &direct)), [newer_in_end()], "{direct}");
        let ahead = counted(
            &format!("ahead = {request}\n"),
            &end.replace("REQUEST", "ahead"),
        );
        let written =
            format!("while passes <= {direct}\n    on := false\n    length := 9\n    passes += 1");
        let written = requesting(&format!("{BEFORE}{written}\nplot(passes)"));
        if !direct.contains("ta.sma(close, length)") {
            assert_eq!(passes(&ahead), passes(&written), "{direct}");
        }
    }
    // An indicator in the end of a loop inside another one.
    let inner = "int n = 0\nfor j = 0 to 1\n    for i = 0 to (nz(R(ta.sma(close, 2))) > 0 ? 2 : 1)\n        n += 1\nplot(n)";
    assert_eq!(errors(inner), [newer_in_end()]);
    // The error marks the requested expression, and the end that holds it. That is the inner
    // one where a function in an end has such a loop itself. Then there is no second error.
    let library = "//@version=6\nlibrary(\"lib\")\nexport top() => request.security(syminfo.tickerid, \"60\", math.max(close, open))\n";
    let libraries = [("user/lib/1".to_owned(), library.to_owned())];
    let passes = |ahead: &str, end: &str| {
        format!("f() =>\n    int n = 0\n{ahead}        n += 1\n    n\nint p = 0\nfor i = 0 to {end}\n    p += 1\nplot(p)")
    };
    let direct = "    for j = 0 to (R(nz(close)) > 0 ? 2 : 1)\n";
    let stored = "    level = R(nz(close))\n    for j = 0 to (level > 0 ? 2 : 1)\n";
    for (code, expression, end) in [
        (
            passes(direct, "f()"),
            "nz(close)",
            "(R(nz(close)) > 0 ? 2 : 1)",
        ),
        (passes(stored, "f()"), "nz(close)", "f()"),
        (
            passes(stored, "int(lib.top())"),
            "math.max(close, open)",
            "int(lib.top())",
        ),
    ] {
        let code = requesting(&code);
        let source = script(&format!("import user/lib/1 as lib\n{code}"), &[]);
        let result = compile_with_libraries(&source, &libraries, CompileOptions::default());
        let errors: Vec<_> = result
            .diagnostics
            .iter()
            .filter(|it| it.is_error())
            .collect();
        let [error] = errors[..] else {
            panic!("{code}\n{errors:?}");
        };
        let marked = error.labels.iter().map(|label| {
            let text = if label.span.source.0 == 0 {
                source.as_str()
            } else {
                library
            };
            &text[label.span.start as usize..label.span.end as usize]
        });
        let expected = [expression, end].map(requesting);
        assert_eq!(marked.collect::<Vec<_>>(), expected, "{code}");
    }
    // The start, the step, the body and the condition of a `while` hold any request.
    gives("int n = 0\nfor i = int(nz(R(nz(close))) * 0) to 3 by int(nz(R(nz(close))) * 0 + 1)\n    n += int(nz(R(nz(close))) * 0 + 1)\nplot(n)", "plot(4)");
    gives(
        "int n = 0\nwhile n < 3 and nz(R(math.max(close, open))) > 0\n    n += 1\nplot(n)",
        "plot(3)",
    );
}

/// A loop at the end of a function or of a branch evaluates its header where it stands:
/// after the statements above it.
#[test]
fn a_request_in_the_header_of_a_loop_that_ends_a_block_sees_the_statements_above_it() {
    let before = "a = array.from(1.0)\nint n = 0\n";
    let looped = "    z.push(2.0)\n    for i = START to END STEP\n        i\n";
    let function = format!("{before}f(array<float> z) =>\n{looped}n := f(a)\nplot(n)");
    let branch = format!(
        "{before}n := if close > 0\n{}else\n    7\nplot(n)",
        looped.replace("z.", "a.")
    );
    for code in [function, branch] {
        let with = |start: &str, end: &str, step: &str| {
            let code = code.replace("START", start).replace("END", end);
            code.replace("STEP", step)
        };
        let size = "int(nz(R(a.size() * 1.0)))";
        gives(&with(size, "3", ""), "plot(3)");
        gives(
            &with("0", "3", &format!("by math.max({size}, 1)")),
            "plot(2)",
        );
    }
}

/// What the loop does not change has the values of the loop written out. Neither the
/// rest of the statement counts nor a variable of a function with the same name.
#[test]
fn a_loop_can_request_what_it_does_not_change() {
    let sum = "s = ta.sma(close, 10)\nplot(0 + s + s)";
    for code in [
        "float x = 0\nfor i = 0 to 1\n    x += R(ta.sma(close, 10))\nplot(x)",
        "int w = 5\nfloat x = 0\nfor i = 0 to 1\n    m = w * 2\n    x += R(ta.sma(close, m))\nplot(x)",
        "float x = 0\nfor i = 0 to 1\n    var int m = 10\n    x += R(ta.sma(close, m))\nplot(x)",
        "f(float s, int n) =>\n    int m = n\n    R(ta.sma(s, m))\nint n = 5\nint m = 1\nfloat x = 0\nfor i = 0 to 1\n    x += f(close, 10)\n    n += 1\n    m += 1\nplot(x)",
        "x = 0.0\nint k = 0\nwhile k < 2\n    x += R(ta.sma(close, 10))\n    k += 1\nplot(x)",
        "x = 0.0\nfor v in array.from(1, 2)\n    x += R(ta.sma(close, 10)) * (v > 0 ? 1 : 0)\nplot(x)",
    ] {
        gives(code, sum);
    }
    // A `var` of the expression itself belongs to the requested bars.
    gives(
        "f() =>\n    var float s = 0\n    s += close\n    s\nfloat x = 0\nfor i = 0 to 1\n    x += R(f())\nplot(x)",
        "var float s = 0\ns += close\nplot(0 + s + s)",
    );
    // The start, the step and the collection are worked out once, before the loop.
    gives(
        "int w = 1\nint n = 0\nfor i = int(R(nz(close) * w) * 0) to 3 by (R(nz(close) * w) > 0 ? 1 : 1)\n    w := 3\n    n += 1\nplot(n)",
        "plot(4)",
    );
    gives(
        "int w = 1\nfloat x = 0\nfor v in array.from(nz(R(nz(close) * w)), 1.0)\n    w := 3\n    x += v\nplot(x)",
        "plot(nz(close) + 1)",
    );
}

/// The compiler goes by names, so it refuses some requests that have the same values on
/// every pass. Each has a form with these values that is accepted: ahead of the loop, or
/// with the calculation in the function that is requested.
#[test]
fn what_a_loop_refuses_without_need_has_another_form() {
    let sum = "    float s = 0\n    for j = 0 to 2\n        s += nz(close[j])\n";
    let list = "    a = array.new_float(0)\n    a.push(close)\n    a.push(open)\n";
    let outdent = |code: &str| code.trim_end().replace("\n    ", "\n")[4..].to_owned();
    let array = "uses a value of type `array<float>` that may change in the loop around the call";
    let named = |name: &str| format!("uses `{name}`, which changes in the loop around the call");
    let fixture = "type T\n    float f = 1.5\n    int n = 0\no = T.new()";
    // The loop changes something that the values do not need.
    let either = "a = array.from(1.0, 2.0)\nb = array.from(3.0)\nc = close > open ? a : b";
    for (before, requested, change, refused, values) in [
        (
            "int n = 2",
            "nz(close) + 0 * n",
            "n += 1",
            named("n"),
            "nz(close)",
        ),
        ("float n = hl2", "nz(n)", "n := hl2", named("n"), "nz(hl2)"),
        (
            "int n = 2\nd = n * 2",
            "nz(ta.sma(close, d))",
            "n += 1",
            named("n"),
            "nz(ta.sma(close, 4))",
        ),
        (
            "int n = 2",
            "nz(ta.sma(close, n))",
            "if close > open\n    n = 1\n    n += 1",
            named("n"),
            "nz(ta.sma(close, 2))",
        ),
        (
            fixture,
            "nz(close) * o.f",
            "o.n += 1",
            named("o"),
            "close * 1.5",
        ),
        (either, "a.size() * 1.0", "b.push(1)", array.to_owned(), "2"),
    ] {
        let within = twice(before, &format!("total += nz(R({requested}))"), change);
        assert_eq!(refusal(&within), refused, "{within}");
        let ahead = format!("{before}\nr = nz(R({requested}))");
        let direct = format!("v = {values}\nplot(0 + v + v)");
        gives(&twice(&ahead, "total += r", change), &direct);
    }
    // A `var` that the loop itself declares, although it never changes.
    let own = twice("", "var float n = 7\ntotal += nz(R(nz(n)))", "");
    assert_eq!(refusal(&own), named("n"), "{own}");
    // The loop, or a function that it calls, works something out in more than one step.
    let kept = "    var int w = 3\n";
    for (steps, result, refused, values) in [
        (
            sum,
            "s",
            named("s"),
            "nz(close) + nz(close[1]) + nz(close[2])",
        ),
        (list, "a.sum()", array.to_owned(), "close + open"),
        (kept, "ta.sma(close, w)", named("w"), "ta.sma(close, 3)"),
    ] {
        let direct = format!("v = nz({values})\nplot(0 + v + v)");
        if steps != kept {
            let in_loop = twice(
                "",
                &format!("{}\ntotal += nz(R(nz({result})))", outdent(steps)),
                "",
            );
            assert_eq!(refusal(&in_loop), refused, "{in_loop}");
        }
        let called = format!("f() =>\n{steps}    nz(R(nz({result})))");
        let called = twice(&called, "total += f()", "");
        assert_eq!(refusal(&called), refused, "{called}");
        let inside = format!("f() =>\n{steps}    nz({result})");
        gives(&twice(&inside, "total += nz(R(f()))", ""), &direct);
    }
}

/// Published versions take an int that is made of constants only where nothing needs it as
/// one. So a loop may not change what it depends on, for the chart's symbol and for others.
#[test]
fn a_loop_cannot_change_an_int_that_it_requests() {
    let settings = "enum E\n    a\n    b\ne = input.enum(E.b)\nint k = 2\nd = k * 2\n";
    for (requested, name) in [
        ("k", "k"),
        ("k + 1", "k"),
        ("1 - d % 3", "k"),
        ("e == E.a ? 1 : k", "k"),
    ] {
        for used in [
            "total += #",
            "total += nz(#) * 2",
            "float q = #\n    total += nz(q)",
            "total += # > 2 ? 1 : 0",
            "total += na(#) ? 1 : 0",
        ] {
            for symbol in ["syminfo.tickerid", "\"X:Y\""] {
                let request = format!("request.security({symbol}, \"60\", {requested})");
                let used = used.replace('#', &request);
                let code = format!("{settings}float total = 0\nfor i = 0 to 1\n    {used}\n    k := 5\nplot(total)");
                changes_in_a_loop(&code, name);
            }
        }
    }
    // Where the loop leaves it alone, every pass has it.
    let kept = "int k = 2\nfloat total = 0\nfor i = 0 to 1\n    m = 1\n    total += nz(R(k + 1))\n    m := 5\nplot(total)";
    gives(kept, "plot(6)");
}

/// Published versions accept these requests in a loop and read the values from before
/// it, so they keep doing that: prices, arithmetic, comparisons and history of a
/// variable in the body, and in the end of a `for` also the functions of the tree.
#[test]
fn older_requests_keep_the_values_from_before_the_loop() {
    for (before, requested, change, first) in [
        ("float k = 1.5", "close * k", "k := 2.5", "close * 1.5"),
        ("float s = close", "s", "s := open", "close"),
        (
            "float s = close",
            "s[1] + open",
            "s := open",
            "close[1] + open",
        ),
        ("int k = 1", "close[k]", "k := 3", "close[1]"),
        (
            "g(float z) => close * z\nfloat k = 1.5",
            "g(k)",
            "k := 2.5",
            "close * 1.5",
        ),
        ("k = 2\nd = k * 2", "close * d", "k := 3", "close * 4"),
        ("k = 2", "k * 1.0", "k := 3", "2"),
    ] {
        let code = twice(before, &format!("total := nz(R({requested}))"), change);
        gives(&code, &format!("plot(nz({first}))"));
    }
    let bound = "int w = 1\nint n = 0\nfor i = 0 to (nz(R(ta.sma(close, w))) > 100 ? 2 : 0)\n    w := 3\n    n += 1\nplot(n)";
    gives(bound, "plot(close > 100 ? 3 : 1)");
    // The request has the same value on every pass, but its surrounding
    // condition runs again and selects the other arm after the first pass.
    let changing = "f(string tf) => nz(request.security(syminfo.tickerid, tf, close))\nbool first = true\nint n = 0\nfor i = 0 to (first ? (f(\"60\") >= 0 ? 2 : 1) : 5)\n    first := false\n    n += 1\nplot(n)";
    gives(changing, "plot(6)");
    // An indicator in the request makes no difference there, and neither does another loop
    // around this one without it.
    gives(
        &changing.replace("tf, close", "tf, ta.sma(close, 2)"),
        "plot(6)",
    );
    let (before, looped) = changing.split_once("for ").expect("a loop");
    let looped = looped
        .replace('\n', "\n    ")
        .replace("\n    plot", "\nplot");
    let inner = format!("{before}for j = 0 to 0\n    for {looped}");
    gives(&inner, "plot(6)");
    // The timeframe and the symbol of every request do the same in a body and in an end.
    for (before, call, change) in [
        ("string tf = \"60\"", "syminfo.tickerid, tf", "tf := \"15\""),
        (
            "string of = syminfo.tickerid",
            "of, \"60\"",
            "of := \"X:Y\"",
        ),
    ] {
        let request = format!("request.security({call}, nz(ta.sma(close, 3)))");
        gives(
            &twice(before, &format!("total += {request}"), change),
            "v = nz(ta.sma(close, 3))\nplot(0 + v + v)",
        );
        let looped = |header: &str| {
            format!("{before}\nint n = 0\n{header}\n    {change}\n    n += 1\nplot(n)")
        };
        let older = request.replace("nz(ta.sma(close, 3))", "ta.sma(close, 3)");
        gives(
            &looped(&format!("for i = 0 to (nz({older}) > 100 ? 2 : 1)")),
            "plot(nz(ta.sma(close, 3)) > 100 ? 3 : 2)",
        );
        // A while condition reads the selector again after the body. The
        // selector can change, but the request must read a single price.
        let condition = |call: &str| looped(&format!("while n < 3 and nz({call}) > 100"));
        let price = request.replace("nz(ta.sma(close, 3))", "close");
        assert!(errors(&condition(&price)).is_empty());
        let tested = errors(&condition(&request));
        assert_eq!(tested.len(), 1, "{tested:?}");
        assert_eq!(tested[0].0, "E0244", "{tested:?}");
        let average = errors(&condition(&older));
        assert_eq!(
            average,
            [(
                "E0244".to_owned(),
                "`request.security` can only read a price when its symbol or timeframe is read each time the call runs".to_owned()
            )]
        );
    }
    // For another symbol the host is asked for the series that it is asked for ahead of
    // the loop.
    let asked = |code: &str| {
        let options = CompileOptions {
            emit_csil: true,
            ..CompileOptions::default()
        };
        let result = compile(&script(code, &[]), options);
        assert!(result.success, "{code}\n{:?}", result.diagnostics);
        let text = result.csil_text.expect("the text of the program");
        let words = text.split(char::is_whitespace);
        let series = words.filter(|word| word.contains("security_expression/"));
        series.map(str::to_owned).collect::<Vec<_>>()
    };
    let other =
        |requested: &str| format!("total := nz(request.security(\"X:Y\", \"60\", {requested}))");
    for (before, requested, change, first) in [
        ("float k = 1.5", "close * k", "k := 2.5", "close * 1.5"),
        ("int k = 2", "k * 3.0", "k := 5", "2 * 3.0"),
    ] {
        let series = asked(&twice(before, &other(requested), change));
        assert_eq!(series.len(), 1, "{series:?}");
        assert_eq!(series, asked(&twice("", &other(first), "")));
    }
    // In a loop around the loop this one is refused as well.
    let around = |bound: &str| {
        let inner = bound.trim_start_matches("int w = 1\nint n = 0\n");
        let inner = inner.trim_end_matches("\nplot(n)").replace('\n', "\n    ");
        format!("int w = 1\nint n = 0\nfor j = 0 to 1\n    {inner}\nplot(n)")
    };
    changes_in_a_loop(&around(bound), "w");
}

/// What a refusal says of `name`, which depends on when a requested bar ends.
/// `what_a_refusal_advises_is_right_on_every_bar` in `request_live_ticks.rs` runs the
/// advice.
fn bar_end(name: &str) -> String {
    let instead = match name {
        "time_close" => "For an intraday timeframe, `time_close(timeframe)` on the chart tells it",
        "time_tradingday" => "On the chart, `time_tradingday` is the trading day of the chart's bar",
        _ => "The bar before the one in progress is over: request `close[1]` with `lookahead = barmerge.lookahead_on`",
    };
    format!("uses `{name}`, and PineWASM does not settle when a requested bar closes. {instead}")
}

/// Reads that depend on when a bar ends, each with what it reads.
const BAR_ENDS: [(&str, &str); 7] = [
    ("time_close", "time_close(\"D\")"),
    ("time_close", "time_close(timeframe.period, \"0930-1600\")"),
    ("time_tradingday", "time_tradingday"),
    ("barstate.isconfirmed", "(barstate.isconfirmed ? 1 : 0)"),
    ("barstate.isconfirmed", "(barstate.isconfirmed[1] ? 1 : 0)"),
    (
        "barstate.isconfirmed",
        "close[barstate.isconfirmed ? 0 : 1]",
    ),
    (
        "barstate.islastconfirmedhistory",
        "(barstate.islastconfirmedhistory ? 1 : 0)",
    ),
];

/// The timestamp alone does not settle trading days, bar states or
/// the closing times of other timeframes inside a request.
#[test]
fn a_request_cannot_read_confirmation_states_or_project_other_clocks() {
    for (name, read) in BAR_ENDS {
        for code in [
            "plot(R(@))",
            "plot(R(close > open ? high : low - @))",
            "[a, b] = R([close, @])\nplot(b)",
            // Through variables of the script and their history.
            "x = @\nplot(R(x))",
            "x = @\ny = x * 2\nplot(R(y[1]))",
            "float x = 0\nx := x + @\nplot(R(x))",
            "var int n = 0\nif @ > 0\n    n += 1\nplot(R(n))",
            "a = array.from(close, @ * 1.0)\nplot(R(a.sum()))",
            "type P\n    float x\np = P.new(@)\nplot(R(p.x))",
            // Through functions, parameters and methods.
            "f() => @\nplot(R(f()))",
            "f() =>\n    float s = 0\n    for i = 0 to 2\n        s += @\n    s\nplot(R(f()))",
            "f(x) => x * 2\nplot(R(f(@)))",
            "f(x) =>\n    y = R(x)\n    y\nplot(f(@))",
            "method m(float x) => x + @\nx = close\nplot(R(x.m()))",
            // In a condition around the call that changes what is requested.
            "var a = array.from(1.0, 2.0)\nfloat x = na\nif a.pop() > 0 and @ > 0\n    a.push(1)\n    x := R(a.size())\nplot(x)",
            "var a = array.from(1.0, 2.0)\nfloat x = na\nif @ > 0 and a.pop() > 0\n    a.push(1)\n    x := R(a.size())\nplot(x)",
        ] {
            let code = code.replace('@', read);
            assert_eq!(refusal(&code), bar_end(name), "{code}");
        }
    }
    let library = "//@version=6\nlibrary(\"lib\")\nexport closes() => time_tradingday\nexport method done(float x) => barstate.isconfirmed ? x : x[1]\nexport asked(float x) =>\n    r = request.security(syminfo.tickerid, \"60\", x)\n    r\n";
    let libraries = [("user/lib/1".to_owned(), library.to_owned())];
    for (name, expression) in [
        (
            "time_tradingday",
            "request.security(syminfo.tickerid, \"60\", lib.closes())",
        ),
        (
            "barstate.isconfirmed",
            "request.security(syminfo.tickerid, \"60\", x.done())",
        ),
        ("time_tradingday", "lib.asked(time_tradingday)"),
    ] {
        let source = format!("//@version=6\nindicator(\"t\")\nimport user/lib/1 as lib\nx = close\nplot({expression})\n");
        let result = pinewasm_compiler::compile_with_libraries(
            &source,
            &libraries,
            CompileOptions::default(),
        );
        let message = &result.diagnostics[0].message;
        assert!(message.ends_with(&bar_end(name)), "{expression}: {message}");
    }
}

/// The chart reads the ends of its own bars as before: around a request, beside
/// one, and in code that no request depends on.
#[test]
fn the_chart_still_reads_when_its_own_bars_end() {
    let high = "math.max(high, 0)";
    for (_, read) in BAR_ENDS {
        for code in [
            format!("float x = 0\nif {read} > 0\n    x := R({high})"),
            format!("x = {read} > 0 ? R({high}) : 0"),
            format!("x = nz(R({high})) + {read}"),
            format!("float y = close\nx = R(nz(y))\ny := {read}"),
            format!("f() =>\n    y = {read}\n    [R({high}), y]\n[x, y] = f()"),
            format!("f() =>\n    y = {read}\n    close\nx = R(f())"),
        ] {
            let code = code.replace("R(", "request.security(syminfo.tickerid, \"60\", ");
            run(&script(&code, &["x".into()]), &chart());
        }
    }
}

/// PineWASM marks the first and the last bar of a run, not those of a session, so a
/// request cannot ask for them. `timeframe.change("1D")` marks each new day
/// after the first requested day.
#[test]
fn a_request_cannot_read_which_bar_of_its_session_it_is() {
    for name in [
        "session.isfirstbar",
        "session.isfirstbar_regular",
        "session.islastbar",
        "session.islastbar_regular",
    ] {
        for code in [
            "plot(R(@ ? 1 : 0))",
            "x = R(@)\nplot(x ? 1 : 0)",
            "plot(R(@[1] ? 1 : 0))",
            "f() =>\n    var float opened = na\n    if @\n        opened := open\n    opened\nplot(R(f()))",
            "first = @\nplot(R(ta.valuewhen(first, high, 0)))",
        ] {
            let expected = format!("uses `{name}`, and PineWASM does not follow the sessions of the requested bars. `timeframe.change(\"1D\")` marks each new day after the first");
            assert_eq!(refusal(&code.replace('@', name)), expected, "{code}");
        }
        run(
            &script(&format!("x = {name}"), &["x ? 1 : 0".into()]),
            &chart(),
        );
    }
    // Hourly bars of three New York days. A 240-minute bar opens at 09:30 and at
    // 13:30, and the first of them is the first of its session.
    let bars = 3 * 7;
    let mut data = truncated(&chart(), bars);
    data.time = (0..bars as i64)
        .map(|bar| START + (bar / 7 * 24 + 14 + bar % 7) * 3_600_000 + 1_800_000)
        .collect();
    data.timeframe = "60".into();
    data.syminfo.timezone = "America/New_York".into();
    data.syminfo.session_hours = "0930-1600:23456".into();
    let request = |what: &str| {
        format!("request.security(syminfo.tickerid, \"240\", {what}, lookahead = barmerge.lookahead_on)")
    };
    let shown = [
        request("timeframe.change(\"1D\") ? 1 : 0"),
        request("ta.valuewhen(timeframe.change(\"1D\"), high, 0)"),
    ];
    let values = plots_of(&script("", &shown), &data);
    // The first requested day has no previous day to compare against.
    assert_eq!(values[0][..7], [Some(0.0); 7]);
    assert_eq!(values[1][..7], [None; 7]);
    let shown = values[0].iter().zip(&values[1]).enumerate().skip(7);
    for (bar, (opens, high)) in shown {
        let first = bar - bar % 7;
        let highs = data.high[first..first + 4].iter().copied();
        let expected = [
            f64::from(u8::from(bar - first < 4)),
            highs.fold(f64::MIN, f64::max),
        ];
        assert_eq!([*opens, *high], expected.map(Some), "{bar}");
    }
}

/// An expression for each `ta.*` function and variable of the registry. Those
/// with more than one result give one of them.
const INDICATORS: &[(&str, &str)] = &[
    ("ta.accdist", "ta.accdist"),
    ("ta.alma", "ta.alma(close, 5, 0.85, 6)"),
    ("ta.atr", "ta.atr(4)"),
    ("ta.barssince", "ta.barssince(close > open)"),
    ("ta.bb", "[m, u, l] = ta.bb(close, 5, 2)|u - l + m"),
    ("ta.bbw", "ta.bbw(close, 5, 2)"),
    ("ta.cci", "ta.cci(close, 5)"),
    ("ta.change", "ta.change(close, 2)"),
    ("ta.cmo", "ta.cmo(close, 5)"),
    ("ta.cog", "ta.cog(close, 5)"),
    ("ta.correlation", "ta.correlation(close, open, 5)"),
    ("ta.cross", "ta.cross(close, open) ? 1 : 0"),
    (
        "ta.crossover",
        "ta.crossover(close, ta.sma(close, 3)) ? 1 : 0",
    ),
    (
        "ta.crossunder",
        "ta.crossunder(close, ta.sma(close, 3)) ? 1 : 0",
    ),
    ("ta.cum", "ta.cum(volume)"),
    ("ta.dev", "ta.dev(close, 5)"),
    ("ta.dmi", "[p, m, a] = ta.dmi(5, 4)|p - m + a"),
    ("ta.ema", "ta.ema(nz(close[1], open), 5)"),
    ("ta.falling", "ta.falling(close, 2) ? 1 : 0"),
    ("ta.highest", "ta.highest(high, 4)"),
    ("ta.highestbars", "ta.highestbars(high, 4)"),
    ("ta.hma", "ta.hma(math.max(close, open), 5)"),
    ("ta.iii", "ta.iii"),
    ("ta.kc", "[m, u, l] = ta.kc(close, 5, 1.5)|u - l + m"),
    ("ta.kcw", "ta.kcw(close, 5, 1.5)"),
    ("ta.linreg", "ta.linreg(close, 5, 1)"),
    ("ta.lowest", "ta.lowest(low, 4)"),
    ("ta.lowestbars", "ta.lowestbars(low, 4)"),
    (
        "ta.macd",
        "[m, s, h] = ta.macd(close, 3, 6, 4)|m - s > 0 ? h : m",
    ),
    ("ta.max", "ta.max(close)"),
    ("ta.median", "ta.median(close, 5)"),
    ("ta.mfi", "ta.mfi(hlc3, 5)"),
    ("ta.min", "ta.min(close)"),
    ("ta.mode", "ta.mode(math.round(close), 5)"),
    ("ta.mom", "ta.mom(close, 3)"),
    ("ta.nvi", "ta.nvi"),
    ("ta.obv", "ta.obv"),
    (
        "ta.percentile_linear_interpolation",
        "ta.percentile_linear_interpolation(close, 5, 40)",
    ),
    (
        "ta.percentile_nearest_rank",
        "ta.percentile_nearest_rank(close, 5, 40)",
    ),
    ("ta.percentrank", "ta.percentrank(close, 5)"),
    ("ta.pivothigh", "ta.pivothigh(high, 2, 1)"),
    ("ta.pivotlow", "ta.pivotlow(low, 2, 1)"),
    (
        "ta.pivot_point_levels",
        "ta.pivot_point_levels(\"Traditional\", bar_index % 5 == 0).get(1)",
    ),
    ("ta.pvi", "ta.pvi"),
    ("ta.pvt", "ta.pvt"),
    ("ta.range", "ta.range(close, 5)"),
    ("ta.rci", "ta.rci(close, 5)"),
    ("ta.rising", "ta.rising(close, 2) ? 1 : 0"),
    ("ta.rma", "ta.rma(close, 5)"),
    ("ta.roc", "ta.roc(close, 3)"),
    ("ta.rsi", "ta.rsi(math.max(close, open), 5)"),
    ("ta.sar", "ta.sar(0.02, 0.02, 0.2)"),
    ("ta.sma", "ta.sma(math.max(close, open), 5)"),
    ("ta.stdev", "ta.stdev(close, 5)"),
    ("ta.stoch", "ta.stoch(close, high, low, 5)"),
    ("ta.supertrend", "[s, d] = ta.supertrend(2, 4)|s * d"),
    ("ta.swma", "ta.swma(close)"),
    ("ta.tr", "ta.tr(true)"),
    ("ta.tsi", "ta.tsi(close, 3, 5)"),
    ("ta.valuewhen", "ta.valuewhen(close > open, close, 1)"),
    ("ta.variance", "ta.variance(close, 5)"),
    ("ta.vwap", "ta.vwap(close)"),
    ("ta.vwma", "ta.vwma(math.max(close, open), 5)"),
    ("ta.wad", "ta.wad"),
    ("ta.wma", "ta.wma(math.max(close, open), 5)"),
    ("ta.wpr", "ta.wpr(5)"),
    ("ta.wvad", "ta.wvad"),
];

#[test]
fn every_indicator_has_the_values_of_the_requested_chart() {
    let mut names = std::collections::BTreeSet::new();
    let catalog = pinewasm_compiler::builtin_catalog();
    let mut pending = vec![&catalog];
    while let Some(value) = pending.pop() {
        match value {
            serde_json::Value::String(name) if name.starts_with("ta.") => {
                names.insert(name.clone());
            }
            serde_json::Value::Array(values) => pending.extend(values),
            serde_json::Value::Object(entries) => pending.extend(entries.values()),
            _ => {}
        }
    }
    assert!(
        names.len() > 50,
        "the catalog names the indicators: {names:?}"
    );
    let listed: std::collections::BTreeSet<_> = INDICATORS
        .iter()
        .map(|(name, _)| (*name).to_owned())
        .collect();
    assert_eq!(names, listed);
    for (_, expression) in INDICATORS {
        match expression.split_once('|') {
            // A tuple of the script, and the same tuple inside a function.
            Some((tuple, value)) => {
                matches_the_hourly_chart(tuple, value);
                matches_the_hourly_chart(&format!("f() =>\n    {tuple}\n    {value}"), "f()");
            }
            None => matches_the_hourly_chart("", expression),
        }
    }
}

/// Twice-daily bars. Each pair makes one of these daily bars, from Monday,
/// January 1, 2024.
fn half_days() -> MarketData {
    let mut data = MarketData {
        timeframe: "720".into(),
        ..MarketData::default()
    };
    data.syminfo.session_hours = "24x7".into();
    for (day, [open, high, low, close]) in [
        [10.0, 14.0, 8.0, 12.0],
        [12.0, 16.0, 11.0, 15.0],
        [15.0, 18.0, 13.0, 14.0],
        [14.0, 20.0, 12.0, 19.0],
        [19.0, 22.0, 17.0, 18.0],
        [18.0, 21.0, 10.0, 11.0],
        [11.0, 13.0, 9.0, 12.0],
        [12.0, 15.0, 11.0, 13.0],
    ]
    .into_iter()
    .enumerate()
    {
        let noon = f64::midpoint(high, low);
        data.open.extend([open, noon]);
        data.high.extend([high, noon.max(close)]);
        data.low.extend([open.min(noon), low]);
        data.close.extend([noon, close]);
        data.volume.extend([1.0, 1.0]);
        let time = START + day as i64 * 86_400_000;
        data.time.extend([time, time + 43_200_000]);
    }
    data
}

/// The levels of `ta.pivot_point_levels(arguments)` on daily bars, by chart bar of
/// [`half_days`].
fn daily_levels(arguments: &str) -> Vec<Vec<Option<f64>>> {
    let list = |of: fn(usize) -> String| (0..11).map(of).collect::<Vec<_>>().join(", ");
    let source = format!(
        "f() =>\n    p = ta.pivot_point_levels({arguments})\n    [{}]\n[{}] = request.security(syminfo.tickerid, \"1D\", f())",
        list(|level| format!("p.get({level})")),
        list(|level| format!("v{level}")),
    );
    let plotted: Vec<_> = (0..11).map(|level| format!("v{level}")).collect();
    let plots = plots_of(&script(&source, &plotted), &half_days());
    (0..16)
        .map(|bar| plots.iter().map(|plot| plot[bar]).collect())
        .collect()
}

fn same_levels(actual: &[Option<f64>], expected: &[f64], what: &str) {
    assert_eq!(actual.len(), 11, "{what}");
    for (level, actual) in actual.iter().enumerate() {
        let expected = expected.get(level);
        let same = match (actual, expected) {
            (Some(actual), Some(expected)) => (actual - expected).abs() < 1e-9,
            (None, None) => true,
            _ => false,
        };
        assert!(same, "{what}, level {level}: {actual:?} for {expected:?}");
    }
}

/// Every type gives the levels of the finished period of three requested days. The
/// numbers follow from the formulas of the types: the first period has the prices 10, 18,
/// 8 and 14 and a next open of 14, the second one 14, 22, 10 and 11 and a next open of 11.
#[test]
fn pivot_levels_are_calculated_on_the_requested_bars() {
    let third = |thirds: f64| thirds / 3.0;
    let cases: [(&str, Vec<f64>, Vec<f64>); 6] = [
        (
            "Traditional",
            [40, 56, 26, 70, 10, 86, -4, 102, -18, 118, -32]
                .map(|value| third(value.into()))
                .to_vec(),
            [43, 56, 20, 79, 7, 92, -16, 105, -39, 118, -62]
                .map(|value| third(value.into()))
                .to_vec(),
        ),
        (
            "Fibonacci",
            vec![
                third(40.0),
                third(51.46),
                third(28.54),
                third(58.54),
                third(21.46),
                third(70.0),
                third(10.0),
            ],
            vec![
                third(43.0),
                third(56.752),
                third(29.248),
                third(65.248),
                third(20.752),
                third(79.0),
                third(7.0),
            ],
        ),
        (
            "Woodie",
            vec![13.5, 19.0, 9.0, 23.5, 3.5, 29.0, -1.0, 39.0, -11.0],
            vec![13.5, 17.0, 5.0, 25.5, 1.5, 29.0, -7.0, 41.0, -19.0],
        ),
        (
            "Classic",
            [40, 56, 26, 70, 10, 100, -20, 130, -50]
                .map(|value| third(value.into()))
                .to_vec(),
            [43, 56, 20, 79, 7, 115, -29, 151, -65]
                .map(|value| third(value.into()))
                .to_vec(),
        ),
        ("DM", vec![14.5, 21.0, 11.0], vec![13.25, 16.5, 4.5]),
        (
            "Camarilla",
            vec![
                third(40.0),
                third(44.75),
                third(39.25),
                third(47.5),
                third(36.5),
                16.75,
                11.25,
                19.5,
                8.5,
                31.5,
                -3.5,
            ],
            vec![
                third(43.0),
                12.1,
                9.9,
                13.2,
                8.8,
                14.3,
                7.7,
                17.6,
                4.4,
                24.2,
                -2.2,
            ],
        ),
    ];
    for (name, first, second) in cases {
        let levels = daily_levels(&format!("\"{name}\", bar_index % 3 == 0"));
        for (bar, levels) in levels.iter().enumerate() {
            // Days 3 and 6 close the periods. The chart has a day from its last bar on.
            let expected: &[f64] = match bar {
                0..=6 => &[],
                7..=12 => &first,
                _ => &second,
            };
            same_levels(levels, expected, &format!("{name}, chart bar {bar}"));
        }
    }
}

#[test]
fn developing_pivots_follow_the_requested_bars() {
    let days = [
        [12.0, 16.0, 10.0],
        [13.75, 19.5, 11.5],
        [14.5, 21.0, 11.0],
        [17.75, 23.5, 15.5],
        [18.5, 25.0, 15.0],
        [13.25, 16.5, 4.5],
        [11.75, 14.5, 10.5],
        [13.0, 17.0, 11.0],
    ];
    let levels = daily_levels("\"DM\", bar_index % 3 == 0, true");
    same_levels(&levels[0], &[], "chart bar 0");
    for (bar, levels) in levels.iter().enumerate().skip(1) {
        same_levels(levels, &days[(bar - 1) / 2], &format!("chart bar {bar}"));
    }
}

#[test]
fn weekly_pivots_can_be_requested_from_daily_bars() {
    let plotted = [0, 1, 2].map(|level| {
        format!("request.security(syminfo.tickerid, \"1D\", ta.pivot_point_levels(\"DM\", timeframe.change(\"1W\")).get({level}))")
    });
    let plots = plots_of(&script("", &plotted), &half_days());
    // The week has the prices 10, 22, 8 and 12. The next one opens on the last day.
    for (plot, level) in plots.iter().zip([16.0, 24.0, 10.0]) {
        assert_eq!(plot[..15], [None; 15]);
        assert_eq!(plot[15], Some(level));
    }
}

/// The type, the anchor and the flag may be anything that they may be on a chart, and
/// the levels are an array like any other that the expression makes.
#[test]
fn every_form_of_pivot_levels_has_the_values_of_the_requested_chart() {
    let call = "ta.pivot_point_levels(\"Traditional\", bar_index % 5 == 0)";
    let function = |body: &str| format!("f() =>\n    p = {call}\n    {body}");
    for (code, expression) in [
        (String::new(), "array.get(ta.pivot_point_levels(developing = true, anchor = bar_index % 4 == 0, type = \"Fibonacci\"), 1)"),
        (String::new(), "ta.pivot_point_levels(bar_index % 8 < 4 ? \"Classic\" : \"DM\", close > open).get(2)"),
        (String::new(), "ta.pivot_point_levels(\"DM\", bar_index % 4 == 0, close > open).get(0)"),
        (String::new(), "ta.pivot_point_levels(\"Camarilla\", timeframe.change(\"D\")).get(9)"),
        (String::new(), "ta.pivot_point_levels(\"Woodie\", timeframe.change(\"240\")).get(8)"),
        (String::new(), "ta.sma(nz(ta.pivot_point_levels(\"DM\", ta.crossover(close, open)).get(0)), 3)"),
        (format!("p = {call}"), "p.get(3)"),
        (format!("p = {call}\nq = p[1]"), "na(q) ? na : q.get(0)"),
        (function("p.set(0, close)\n    p.push(1)\n    p.size() + p.get(0)"), "f()"),
        (function("float t = 0\n    for v in p\n        t += nz(v)\n    t"), "f()"),
        (function("p.get(0)"), "f() - f()[2]"),
        ("f(t, a) => ta.pivot_point_levels(t, a).get(0)".into(), "f(\"DM\", close > open) - f(\"Classic\", bar_index % 3 == 0)"),
        ("anchor = close > open\nkind = anchor ? \"DM\" : \"Woodie\"".into(), "ta.pivot_point_levels(kind, anchor).get(1)"),
    ] {
        let direct = run(&script(&code, &[expression.to_owned()]), &hours(&chart()));
        let levels = direct.plots[0].values.iter().filter_map(number).count();
        assert!(levels > 10, "{expression} has {levels} levels");
        matches_the_hourly_chart(&code, expression);
    }
    // An array of eleven empty levels is an array.
    gives(
        "plot(R(na(ta.pivot_point_levels(\"DM\", close > open)) ? 1 : 2))",
        "plot(2)",
    );
    gives(
        "plot(R(ta.pivot_point_levels(\"DM\", close < 0).size()))",
        "plot(11)",
    );
    let tuple = "f() =>\n    p = ta.pivot_point_levels(\"Classic\", bar_index % 5 == 0)\n    [p.get(0), p.get(1), p.size()]\n";
    let shown = "\nplot(nz(a) * 1000 + nz(b))\n";
    gives(
        &format!("{tuple}[a, b, c] = R(f()){shown}"),
        &format!("{tuple}[a, b, c] = f(){shown}"),
    );
    gives(
        &format!("{tuple}[a, b, c] = R(f())\nint size = c\nplot(size)"),
        "plot(11)",
    );
    assert_eq!(
        refusal("x = R(ta.pivot_point_levels(\"DM\", close > open))\nplot(close)"),
        "uses a result of type `array<float>`"
    );
}

/// On the chart's own timeframe the request has the values of the call on the chart.
#[test]
fn pivot_levels_of_the_charts_own_timeframe_are_those_of_the_chart() {
    let call = "ta.pivot_point_levels(\"Traditional\", timeframe.change(\"60\")).get(1)";
    let request =
        |timeframe: &str| format!("request.security(syminfo.tickerid, {timeframe}, {call})");
    let plots = plots_of(
        &script(
            "",
            &[call.into(), request("timeframe.period"), request("\"\"")],
        ),
        &chart(),
    );
    assert!(plots[0].iter().flatten().count() > 400);
    assert_eq!(plots[1], plots[0]);
    assert_eq!(plots[2], plots[0]);
}

/// The call runs on every requested bar, whatever stands around the request.
#[test]
fn a_request_in_a_block_or_a_loop_calculates_pivot_levels_on_every_bar() {
    let call = "ta.pivot_point_levels(\"DM\", bar_index % 5 == 0)";
    // The last bar of each hour takes the branch.
    gives(
        &format!(
            "float x = na\nif bar_index % 3 == 2\n    p = {call}\n    x := R(p.get(0))\nplot(x)"
        ),
        &format!("p = {call}\nplot(p.get(0))"),
    );
    gives(
        &format!("float x = 0\nfor i = 0 to 1\n    x += nz(R({call}.get(0)))\nplot(x)"),
        &format!("p = nz({call}.get(0))\nplot(0 + p + p)"),
    );
    gives(
        &format!("int n = 0\nwhile n < 2 and nz(R({call}.get(0))) > 0\n    n += 1\nplot(n)"),
        &format!("p = nz({call}.get(0))\nplot(p > 0 ? 2 : 0)"),
    );
    // A direct call in a loop body is still refused, and so is a request whose anchor uses
    // the loop counter.
    let direct = errors(&format!(
        "float x = 0\nfor i = 0 to 1\n    x += nz({call}.get(0))\nplot(x)"
    ));
    assert_eq!(direct.len(), 1, "{direct:?}");
    assert_eq!(direct[0].0, "E0222");
    assert_eq!(
        refusal("float x = 0\nfor i = 0 to 1\n    x += nz(R(ta.pivot_point_levels(\"DM\", bar_index % 5 == i).get(0)))\nplot(x)"),
        "uses `i`, which changes in the loop around the call"
    );
}

#[test]
fn requested_pivot_levels_follow_the_chosen_inputs() {
    let code = "kind = input.string(\"Traditional\", options = [\"Traditional\", \"DM\", \"Camarilla\"])\ngrows = input.bool(false)";
    let expression = "ta.pivot_point_levels(kind, bar_index % 6 == 0, grows).get(2)";
    let (chart, request) = (
        chart(),
        format!("request.security(syminfo.tickerid, \"60\", {expression})"),
    );
    let mut seen = Vec::new();
    for kind in [None, Some("DM"), Some("Camarilla")] {
        for grows in [false, true] {
            let mut options = RunOptions::default();
            if let Some(kind) = kind {
                options.inputs.insert(0, InputValue::String(kind.into()));
            }
            options.inputs.insert(1, InputValue::Bool(grows));
            let requested = plots(
                &script(code, std::slice::from_ref(&request)),
                &chart,
                &options,
            );
            let direct = plots(
                &script(code, &[expression.into()]),
                &hours(&chart),
                &options,
            );
            assert_eq!(at_the_hours(&requested[0]), direct[0], "{kind:?}, {grows}");
            assert!(!seen.contains(&direct[0]), "{kind:?}, {grows}");
            seen.push(direct[0].clone());
        }
    }
}

#[test]
fn each_request_keeps_its_own_pivot_period() {
    let function = "f() =>\n    p = ta.pivot_point_levels(\"Traditional\", bar_index % 7 == 0)\n    p.get(0)\n";
    let request =
        |timeframe: &str| format!("request.security(syminfo.tickerid, \"{timeframe}\", f())");
    let chart = chart();
    let all = plots_of(
        &script(function, &["f()".into(), request("60"), request("15")]),
        &chart,
    );
    let direct = script(function, &["f()".into()]);
    assert_eq!(all[0], plots_of(&direct, &chart)[0]);
    assert_eq!(at_the_hours(&all[1]), plots_of(&direct, &hours(&chart))[0]);
    assert_ne!(at_the_hours(&all[2]), at_the_hours(&all[1]));
}

#[test]
fn a_library_can_give_requested_pivot_levels() {
    let library = "//@version=6\nlibrary(\"lib\")\nexport level(bool anchor) => ta.pivot_point_levels(\"DM\", anchor).get(0)\n";
    let libraries = [("user/lib/1".to_owned(), library.to_owned())];
    let values = |code: &str, data: &MarketData| -> Vec<Option<f64>> {
        let source = format!("//@version=6\nindicator(\"t\")\nimport user/lib/1 as lib\n{code}\n");
        let result = compile_with_libraries(&source, &libraries, CompileOptions::default());
        assert!(result.success, "{code}\n{:?}", result.diagnostics);
        let program = result.program.expect("a compiled program");
        let run = run_program(&program, data, &RunOptions::default());
        run.plots[0].values.iter().map(number).collect()
    };
    let call = "lib.level(bar_index % 5 == 0)";
    let requested = format!("plot(request.security(syminfo.tickerid, \"60\", {call}))");
    let direct = values(&format!("plot({call})"), &hours(&chart()));
    assert!(direct.iter().flatten().count() > 30);
    assert_eq!(at_the_hours(&values(&requested, &chart())), direct);
}

#[test]
fn an_error_of_requested_pivot_levels_names_the_requested_bar() {
    for (arguments, bar, message) in [
        (
            "\"Woodie\", close > open, true",
            0,
            "ta.pivot_point_levels cannot use developing=true with Woodie pivots",
        ),
        (
            "\"Woodie\", close > open, bar_index == 3",
            3,
            "ta.pivot_point_levels cannot use developing=true with Woodie pivots",
        ),
        (
            "bar_index == 2 ? \"Weekly\" : \"DM\", close > open",
            2,
            "ta.pivot_point_levels type must name Traditional, Fibonacci, Woodie, Classic, DM, or Camarilla",
        ),
    ] {
        let source = script(
            "",
            &[format!("request.security(syminfo.tickerid, \"60\", ta.pivot_point_levels({arguments}).get(0))")],
        );
        let error = failure(&source, &chart(), &RunOptions::default());
        assert_eq!(error.kind, RuntimeErrorKind::Unsupported);
        assert_eq!(
            error.message,
            format!("`request.security` on timeframe `60`, bar {bar}: {message}")
        );
        let span = error.span.expect("a span");
        assert!(source[span.start as usize..span.end as usize]
            .starts_with("ta.pivot_point_levels("));
    }
}

/// The eleven levels count toward the elements that the script may hold.
#[test]
fn requested_pivot_levels_count_toward_the_limits_of_the_script() {
    let source = |before: &str| {
        script(
            before,
            &["request.security(syminfo.tickerid, \"60\", ta.pivot_point_levels(\"DM\", close > open).get(0))".into()],
        )
    };
    let with = |limit: usize| RunOptions {
        max_collection_elements: limit,
        ..RunOptions::default()
    };
    let error = failure(&source(""), &chart(), &with(10));
    assert_eq!(error.kind, RuntimeErrorKind::CollectionLimitExceeded);
    let held = source("var held = array.new_float(100)");
    let error = failure(&held, &chart(), &with(110));
    assert_eq!(error.kind, RuntimeErrorKind::CollectionLimitExceeded);
    let end = "That is what the script leaves of its limit of 110";
    assert!(error.message.ends_with(end), "{}", error.message);
}

/// The plots of `source` on `data`, as numbers.
fn plots(source: &str, data: &MarketData, options: &RunOptions) -> Vec<Vec<Option<f64>>> {
    let plots = run_with(source, data, options).plots;
    let numbers = |values: &Vec<Value>| values.iter().map(number).collect();
    plots.iter().map(|plot| numbers(&plot.values)).collect()
}

/// The values of the last chart bar of each hour.
fn plots_of(source: &str, data: &MarketData) -> Vec<Vec<Option<f64>>> {
    plots(source, data, &RunOptions::default())
}

fn at_the_hours(values: &[Option<f64>]) -> Vec<Option<f64>> {
    values
        .iter()
        .skip(HOUR - 1)
        .step_by(HOUR)
        .copied()
        .collect()
}

/// The variable `ta.vwap` in a request averages the requested bars of each
/// requested day.
#[test]
fn the_ta_vwap_variable_restarts_on_the_requested_days() {
    matches_the_hourly_chart("", "ta.vwap");
    matches_the_hourly_chart("f() => ta.vwap", "f()");

    // Four 6-hour bars on each of three days, with one price per bar.
    let prices: Vec<f64> = [10.0, 20.0, 30.0]
        .iter()
        .flat_map(|day| (0..4).map(move |bar| day + f64::from(bar)))
        .collect();
    let mut data = MarketData {
        open: prices.clone(),
        high: prices.clone(),
        low: prices.clone(),
        close: prices.clone(),
        volume: vec![1.0; 12],
        time: (0..12).map(|bar| START + bar * 6 * 3_600_000).collect(),
        timeframe: "360".into(),
        ..MarketData::default()
    };
    let request =
        |timeframe: &str| format!("request.security(syminfo.tickerid, \"{timeframe}\", ta.vwap)");
    let tuple = "[v, c] = request.security(syminfo.tickerid, \"720\", [ta.vwap, close])";
    let values = plots_of(
        &script(
            tuple,
            &["v".into(), request("720"), request("1D"), request("")],
        ),
        &data,
    );
    // A 12-hour bar of the prices p and p + 1 has the hlc3 p + 2/3 and twice
    // the volume. The second one of a day has p + 8/3.
    let half_days = |day: f64| [day + 2.0 / 3.0, day + 5.0 / 3.0];
    let half_days: Vec<f64> = [10.0, 20.0, 30.0].into_iter().flat_map(half_days).collect();
    for bar in 0..12 {
        for plot in &values[..2] {
            match usize::div_ceil(bar, 2) {
                0 => assert_eq!(plot[bar], None),
                closed => assert!((plot[bar].unwrap() - half_days[closed - 1]).abs() < 1e-9),
            }
        }
        // A day of the prices p to p + 3 has the hlc3 p + 2.
        let day = [None, Some(12.0), Some(22.0), Some(32.0)][(bar + 1) / 4];
        assert_eq!(values[2][bar], day, "bar {bar}");
        let first = bar - bar % 4;
        let average = f64::midpoint(prices[first], prices[bar]);
        assert_eq!(values[3][bar], Some(average), "bar {bar}");
    }

    // The host's trading day decides here too: its second day starts with the
    // chart's third bar.
    data.trading_day = (0..12_i64)
        .map(|bar| START + (bar + 2) / 4 * 86_400_000)
        .collect();
    let values = plots_of(&script("", &[request("720")]), &data);
    assert!((values[0][3].unwrap() - (12.0 + 2.0 / 3.0)).abs() < 1e-9);
    // The mean of the hlc3 of the prices 12 and 13 and of 20 and 21.
    assert!((values[0][5].unwrap() - (16.0 + 2.0 / 3.0)).abs() < 1e-9);

    // Another symbol is refused. The message speaks of the expression, as the
    // script has no function.
    for (declaration, plot, message) in [
        (
            "",
            "request.security(\"X:Y\", \"720\", ta.vwap)",
            "`request.security` expression needs calculations the secondary context cannot evaluate",
        ),
        (
            "[v, c] = request.security(\"X:Y\", \"720\", [ta.vwap, close])",
            "v",
            "`request.security` tuple expression needs calculations the secondary context cannot evaluate",
        ),
    ] {
        let refused = compile(&script(declaration, &[plot.into()]), CompileOptions::default());
        assert!(!refused.success);
        assert_eq!(refused.diagnostics[0].code.as_deref(), Some("E0244"));
        assert_eq!(refused.diagnostics[0].message, message);
    }
}

#[test]
fn ta_vwap_omitted_anchor_advances_on_the_requested_chart() {
    let chart = chart();
    let read = "\nplot(v)\nplot(upper)\nplot(lower)";
    let explicit = "[v, upper, lower] = ta.vwap(close, timeframe.change(\"1D\"), 2)";
    let direct = plots_of(&script(&format!("{explicit}{read}"), &[]), &hours(&chart));
    assert!(direct[0][23].is_none());
    assert!(direct[0][24].is_some());
    let request = "request.security(syminfo.tickerid, \"60\", ta.vwap(close, stdev_mult=2))";
    for init in [
        format!("[v, upper, lower] = {request}"),
        format!("f() => {request}\n[v, upper, lower] = f()"),
    ] {
        let requested = plots_of(&script(&format!("{init}{read}"), &[]), &chart);
        assert_eq!(requested.len(), 3);
        for (values, expected) in requested.iter().zip(&direct) {
            assert_eq!(&at_the_hours(values), expected);
        }
    }
}

#[test]
fn a_tuple_hands_back_floats_ints_and_bools_of_one_run() {
    let function = "f() =>\n    var int rises = 0\n    up = close > open\n    if up\n        rises += 1\n    [up ? high : low, rises, up]\n";
    let requested = format!(
        "{function}[price, rises, up] = request.security(syminfo.tickerid, \"60\", f())\nint back = rises\nplot(price)\nplot(rises)\nplot(up ? 1 : 0)\nplot(close[back])"
    );
    let direct =
        format!("{function}[price, rises, up] = f()\nplot(price)\nplot(rises)\nplot(up ? 1 : 0)");
    let chart = chart();
    let options = RunOptions::default();
    let requested = plots(&script(&requested, &[]), &chart, &options);
    let direct = plots(&script(&direct, &[]), &hours(&chart), &options);
    for (requested, direct) in requested.iter().zip(&direct) {
        assert_eq!(&at_the_hours(requested), direct);
    }
    for (bar, value) in requested[3].iter().enumerate() {
        let back = requested[1][bar].and_then(|back| bar.checked_sub(back as usize));
        assert_eq!(*value, back.map(|bar| chart.close[bar]), "bar {bar}");
    }
}

#[test]
fn an_int_keeps_the_fraction_of_a_quotient() {
    // `int / int` is an int that keeps its fraction, on the chart and here.
    matches_the_hourly_chart("", "bar_index / 2");
    matches_the_hourly_chart("half = bar_index / 2", "half + 1");
    matches_the_hourly_chart(
        "f() =>\n    var int last = 0\n    last := bar_index / 3\n    last",
        "f()",
    );
    matches_the_hourly_chart(
        "f() => [bar_index / 2, bar_index]\n[a, b] = f()",
        "ta.valuewhen(close > open, a, 0)",
    );
    // An index takes the whole part.
    gives(
        "half = R(bar_index / 2)\na = array.from(1.0, 2.0, 3.0)\nplot(nz(half) < 3 ? a.get(nz(half)) : half)",
        "half = bar_index / 2\na = array.from(1.0, 2.0, 3.0)\nplot(half < 3 ? a.get(half) : half)",
    );
}

#[test]
fn a_program_follows_the_chosen_inputs() {
    let chart = chart();
    let hours = hours(&chart);
    for (code, expression) in [
        ("n = input.int(4)", "ta.highest(high, n)"),
        ("n = input.int(4)\nm = n * 2 - 1", "ta.stdev(close, m)"),
        ("n = input.int(4)\n[m, s, h] = ta.macd(close, 3, n + 4, 4)", "h"),
        ("n = input.int(4)\nf(k) =>\n    float t = 0.0\n    for i = 1 to k\n        t += nz(close[i])\n    t", "f(n)"),
    ] {
        for choice in [None, Some(2), Some(7)] {
            let mut options = RunOptions::default();
            if let Some(choice) = choice {
                options.inputs.insert(0, InputValue::Int(choice));
            }
            let request = format!("request.security(syminfo.tickerid, \"60\", {expression})");
            let requested = plots(&script(code, &[request]), &chart, &options);
            let direct = plots(&script(code, &[expression.to_owned()]), &hours, &options);
            assert_eq!(at_the_hours(&requested[0]), direct[0], "{expression}, {choice:?}");
        }
    }
    // The macro's own lengths can be inputs too.
    let direct = "a = input.int(3)\nb = input.int(6)\n[m, s, h] = ta.macd(close, a, b, 4)\nplot(h)";
    let requested =
        "a = input.int(3)\nb = input.int(6)\n[m, s, h] = R(ta.macd(close, a, b, 4))\nplot(h)";
    gives(requested, direct);
}

#[test]
fn each_request_keeps_its_own_state() {
    let function =
        "f() =>\n    var float total = 0.0\n    total += close > open ? close : -open\n    total\n";
    let chart = chart();
    let options = RunOptions::default();
    let all = plots(
        &script(
            &format!(
                "{function}R(timeframe) => request.security(syminfo.tickerid, timeframe, f())"
            ),
            &[
                "f()".into(),
                "R(\"60\")".into(),
                "R(\"15\")".into(),
                "f()".into(),
                "R(timeframe.period)".into(),
            ],
        ),
        &chart,
        &options,
    );
    let direct = script(function, &["f()".into()]);
    assert_eq!(all[0], plots(&direct, &chart, &options)[0]);
    assert_eq!(all[3], all[0]);
    assert_eq!(all[4], all[0]);
    assert_eq!(
        at_the_hours(&all[1]),
        plots(&direct, &hours(&chart), &options)[0]
    );
    assert_ne!(at_the_hours(&all[2]), at_the_hours(&all[1]));
}

/// Two regular New York sessions, five minutes a bar, from Friday, December 18,
/// 2026.
fn sessions() -> MarketData {
    let opens = [1_797_604_200_000, 1_797_863_400_000];
    let time: Vec<i64> = opens
        .iter()
        .flat_map(|open| (0..78).map(move |bar| open + bar * FIVE_MINUTES))
        .collect();
    let mut data = chart();
    for lane in [
        &mut data.open,
        &mut data.high,
        &mut data.low,
        &mut data.close,
        &mut data.volume,
    ] {
        lane.truncate(time.len());
    }
    data.time = time;
    data.syminfo.timezone = "America/New_York".into();
    data.syminfo.session_hours = "0930-1600:23456".into();
    data
}

#[test]
fn requested_bars_open_with_their_session() {
    let data = sessions();
    for timeframe in ["15", "45", "60", "240"] {
        let request = |what: &str| {
            format!("request.security(syminfo.tickerid, \"{timeframe}\", {what}, lookahead = barmerge.lookahead_on)")
        };
        let plots = plots(
            &script("", &[request("time"), format!("time(\"{timeframe}\")")]),
            &data,
            &RunOptions::default(),
        );
        assert_eq!(plots[0], plots[1], "{timeframe}");
    }
}

fn truncated(data: &MarketData, bars: usize) -> MarketData {
    let mut data = data.clone();
    for lane in [
        &mut data.open,
        &mut data.high,
        &mut data.low,
        &mut data.close,
        &mut data.volume,
    ] {
        lane.truncate(bars);
    }
    data.time.truncate(bars);
    data
}

#[test]
fn a_live_session_matches_a_fresh_run_after_every_tick() {
    let code = "f() =>\n    var float total = 0.0\n    var a = array.new_float(0)\n    total += close\n    if close > open\n        a.push(high)\n    total + a.size()";
    let request = |what: &str, modes: &str| {
        format!("request.security(syminfo.tickerid, \"60\", {what}{modes})")
    };
    let source = script(
        code,
        &[
            request("f()", ""),
            request("f()", ", lookahead = barmerge.lookahead_on"),
            request("f()[1]", ", barmerge.gaps_on"),
        ],
    );
    for data in [chart(), sessions()] {
        let program = program(&source);
        let options = RunOptions::default();
        let start = 70;
        let mut session = IncrementalSession::new(&program, &truncated(&data, start), &options)
            .expect("a session");
        for bar in start..start + 30 {
            let tick = |close: f64, is_bar_close: bool| Tick {
                bar_index: bar,
                open: data.open[bar],
                high: data.high[bar],
                low: data.low[bar],
                close,
                volume: data.volume[bar],
                time: data.time[bar],
                trading_day: None,
                time_now: None,
                is_bar_close,
            };
            let last = data.close[bar];
            for tick in [
                tick(last - 0.25, false),
                tick(data.low[bar], false),
                tick(last, true),
            ] {
                let live = session.advance(std::slice::from_ref(&tick));
                assert!(live.runtime_errors.is_empty(), "{:?}", live.runtime_errors);
                let mut same = truncated(&data, bar + 1);
                same.close[bar] = tick.close;
                let fresh = run_program(&program, &same, &options);
                for plot in 0..3 {
                    let value = |run: &RunResult| number(&run.plots[plot].values[bar]);
                    assert_eq!(
                        value(&live),
                        value(&fresh),
                        "plot {plot} of bar {bar}: {tick:?}"
                    );
                }
            }
        }
    }
}

fn failure(source: &str, data: &MarketData, options: &RunOptions) -> RuntimeError {
    let errors = run_program(&program(source), data, options).runtime_errors;
    assert_eq!(errors.len(), 1, "{source}\n{errors:?}");
    errors[0].clone()
}

#[test]
fn an_error_of_the_program_is_reported_where_it_is_requested() {
    let chart = chart();
    let options = RunOptions::default();
    let function = "f() =>\n    if bar_index == 3\n        runtime.error(\"three\")\n    close\n";
    let source = script(
        &format!("{function}float x = 0\nif bar_index >= 20\n    x := request.security(syminfo.tickerid, \"60\", f())"),
        &["x".into()],
    );
    let error = failure(&source, &chart, &options);
    assert_eq!(error.kind, RuntimeErrorKind::UserError);
    assert_eq!(
        error.message,
        "`request.security` on timeframe `60`, bar 3: three"
    );
    assert_eq!(error.bar_index, Some(20));
    let span = error.span.expect("a span");
    assert_eq!(
        &source[span.start as usize..span.end as usize],
        "runtime.error(\"three\")"
    );
    // A request that never runs reports nothing.
    let unused = source.replace("bar_index >= 20", "bar_index < 0");
    assert!(run_program(&program(&unused), &chart, &options)
        .runtime_errors
        .is_empty());
    // Neither does one on a timeframe without a bar 3.
    let short = source.replace("\"60\"", "\"D\"");
    assert!(run_program(&program(&short), &chart, &options)
        .runtime_errors
        .is_empty());

    let below = script(
        function,
        &["request.security(syminfo.tickerid, \"1\", f())".into()],
    );
    let error = failure(&below, &chart, &options);
    assert_eq!(error.kind, RuntimeErrorKind::SecurityTimeframeBelowChart);
    assert_eq!(error.bar_index, Some(0));
}

/// The smallest limit that is enough for `source`, found by halving. One unit less
/// stops the run with an error of `kind`.
fn least(source: &str, kind: RuntimeErrorKind, set: fn(&mut RunOptions, u64)) -> u64 {
    let (program, chart) = (program(source), chart());
    let errors = |limit: u64| {
        let mut options = RunOptions::default();
        set(&mut options, limit);
        run_program(&program, &chart, &options).runtime_errors
    };
    let (mut fails, mut runs) = (0, 1 << 32);
    while runs - fails > 1 {
        let middle = fails + (runs - fails) / 2;
        if errors(middle).is_empty() {
            runs = middle;
        } else {
            fails = middle;
        }
    }
    let errors = errors(fails);
    assert_eq!(errors.len(), 1, "{fails}: {errors:?}");
    assert_eq!(errors[0].kind, kind, "{fails}: {errors:?}");
    runs
}

#[test]
fn a_program_spends_the_limits_of_the_script() {
    let chart = chart();
    let request = |what: &str| format!("request.security(syminfo.tickerid, \"60\", {what})");
    let source = script(
        "f() =>\n    var a = array.new_float(0)\n    a.push(close)\n    float t = 0\n    for i = 1 to 5\n        t += nz(close[i])\n    t + a.size()",
        &[request("f()")],
    );
    let instructions = least(
        &source,
        RuntimeErrorKind::RunInstructionLimitExceeded,
        |options, limit| options.max_instructions_per_run = limit,
    );
    // 40 hours with five passes of a loop each, then one value for each bar.
    assert!((1_500..40_000).contains(&instructions), "{instructions}");
    least(
        &source,
        RuntimeErrorKind::VmMemoryLimitExceeded,
        |options, limit| options.max_vm_bytes_per_run = limit as usize,
    );
    // The elements that the script holds and those of the program share one limit.
    let elements = |source: &str| {
        least(
            source,
            RuntimeErrorKind::CollectionLimitExceeded,
            |options, limit| options.max_collection_elements = limit as usize,
        )
    };
    assert_eq!(elements(&source), 40);
    let held = source.replace("f() =>", "var held = array.new_float(100)\nf() =>");
    assert_eq!(elements(&held), 140);
    // So do the strings that both make.
    let strings = |plots: &[String]| {
        least(
            &script("", plots),
            RuntimeErrorKind::StringLimitExceeded,
            |options, limit| options.max_string_bytes_per_run = limit as usize,
        )
    };
    let made = "str.length(str.tostring(bar_index))".to_owned();
    let requested = request(&made);
    // The script makes its first text before the request is read, so the program
    // has to start from what the script has used and to give its own count back.
    assert_eq!(
        strings(&[made.clone(), requested.clone()]),
        strings(&[requested]) + strings(&[made])
    );
    let endless = script(
        "f() =>\n    int n = 0\n    while n >= 0\n        n := n == 5 ? 0 : n + 1\n    n",
        &["request.security(syminfo.tickerid, \"60\", f())".into()],
    );
    let options = RunOptions {
        max_instructions_per_bar: 100_000,
        ..RunOptions::default()
    };
    // The work counts on the chart bar that first reads the request.
    let error = failure(&endless, &chart, &options);
    assert_eq!(error.kind, RuntimeErrorKind::InstructionLimitExceeded);
    assert_eq!(error.bar_index, Some(0));
    let span = error.span.expect("a span");
    assert!(endless[span.start as usize..span.end as usize].starts_with("request.security"));
}

/// A program gets what the script leaves of a limit. An error about memory or elements
/// names both, so that nobody looks for a limit that the host did not set. The most that
/// one collection may hold is no such limit.
#[test]
fn an_error_about_a_limit_names_what_the_script_leaves_and_its_own_limit() {
    let source = |size: &str| {
        script(
            &format!("f() =>\n    var a = array.new_float({size})\n    a.push(close)\n    a.size()\nvar held = array.new_float(100)"),
            &["request.security(syminfo.tickerid, \"60\", f())".into(), "held.size()".into()],
        )
    };
    let start = "`request.security` on timeframe `60`";
    let options = RunOptions {
        max_collection_elements: 110,
        ..RunOptions::default()
    };
    let error = failure(&source("0"), &chart(), &options);
    assert_eq!(error.kind, RuntimeErrorKind::CollectionLimitExceeded);
    assert_eq!(error.message, format!("{start}, bar 10: collection element limit exceeded: adding 1 element(s) would exceed the limit of 10. That is what the script leaves of its limit of 110"));
    let error = failure(&source("100000"), &chart(), &RunOptions::default());
    assert_eq!(error.kind, RuntimeErrorKind::CollectionLimitExceeded);
    assert_eq!(error.message, format!("{start}, bar 0: collection size limit exceeded: an array can hold 100000 elements, and this one would hold 100001"));
    let source = source("0");
    let enough = least(
        &source,
        RuntimeErrorKind::VmMemoryLimitExceeded,
        |options, limit| options.max_vm_bytes_per_run = limit as usize,
    );
    let limit = enough - 1;
    let options = RunOptions {
        max_vm_bytes_per_run: limit as usize,
        ..RunOptions::default()
    };
    let error = failure(&source, &chart(), &options);
    let end = format!(" bytes. That is what the script leaves of its limit of {limit} bytes");
    assert!(
        error.message.starts_with(start) && error.message.ends_with(&end),
        "{}",
        error.message
    );
}

#[test]
fn a_stored_program_keeps_its_requests() {
    let source = script(
        "f() =>\n    float r = close\n    if close > open\n        r := bar_index / 2\n    r\n[a, b, c] = request.security(syminfo.tickerid, \"60\", [f(), bar_index / 2, ta.pivot_point_levels(\"DM\", close > open).get(0)])",
        &["a".into(), "b".into(), "c".into()],
    );
    let program = program(&source);
    assert_eq!(program.request_programs.len(), 1);
    let stored = serde_json::to_string(&program).expect("a stored program");
    let loaded: Program = serde_json::from_str(&stored).expect("the program again");
    assert_eq!(loaded, program);
    let chart = chart();
    let run = |program| run_program(program, &chart, &RunOptions::default()).plots;
    assert_eq!(run(&loaded), run(&program));
}

/// Types, objects and functions for the tests of code that changes something.
/// The script holds everything that a variable here holds.
const OBJECTS: &str = "type Bag
    array<float> q
    map<int, float> m
    matrix<float> x
    float n = 2
type Box
    Bag bag
    label tag
new_bag() =>
    x = matrix.new<float>(3, 2, 1)
    m = map.new<int, float>()
    m.put(1, 5.0)
    Bag.new(array.from(3.0, 1.0, 2.0), m, x)
clear(array<float> z) =>
    z.clear()
    0
twice(array<float> z) => clear(z) + clear(z)
method sorted(array<float> z) =>
    z.sort()
    0
renamed(array<float> z) =>
    array<float> w = na
    w := z
    w.push(1)
    0
picked(array<float> z) =>
    w = close > 0 ? z : array.from(1.0)
    w.push(1)
    0
sliced(array<float> z) =>
    w = z.slice(0, 1)
    w.set(0, 7)
    0
pair(array<float> z) => [z, z]
paired(array<float> z) =>
    [u, w] = pair(z)
    w.push(1)
    0
wrapped(array<float> z) =>
    b = Bag.new(z)
    b.q.push(1)
    0
wipe(map<int, float> z) =>
    z.clear()
    0
raise(matrix<float> z) =>
    z.set(0, 0, 9)
    0
method bump(Bag this) =>
    this.n += 1
    this.n
replace(Bag z) =>
    z.q := array.from(1.0)
    0
copied(Bag z) =>
    b = z.copy()
    b.q.push(1)
    0
listed(Bag z) =>
    bags = array.new<Bag>()
    bags.push(z)
    for b in bags
        b.n += 1
    0
keyed(Bag z) =>
    bags = map.new<int, Bag>()
    bags.put(1, z)
    for [k, b] in bags.copy()
        b.n += 1
    0
kept(Bag z) =>
    var Bag b = z
    b.n += 1
    b.n
moved(label z) =>
    z.set_x(5)
    0
deleted(label z) =>
    label.delete(z)
    0
every() =>
    for z in label.all
        z.set_x(5)
    0
written(table z) =>
    z.cell(0, 0, \"x\")
    0
var bag = new_bag()
var box = Box.new(new_bag(), label.new(0, 0))
var grid = table.new(position.top_left, 1, 1)
var q = array.from(3.0, 1.0, 2.0)
var m = map.new<int, float>()
var x = matrix.new<float>(3, 2, 1)
var tag = label.new(0, 0)
var ob = new_bag()";

/// The chart does not run a requested expression, so one that can change a
/// collection, an object or a drawing of the script is refused: however the
/// change is spelled, and wherever the request stands.
#[test]
fn a_request_cannot_change_an_object_of_the_script() {
    // The type of what changes, the variables that hold one and the changes.
    let arrays = [
        "@.pop()",
        "array.pop(@)",
        "@.shift()",
        "@.remove(1)",
        "array.remove(@, 1)",
        "clear(@)",
        "twice(@)",
        "@.sorted()",
        "(close > 0 ? @.pop() : 0)",
        "ta.sma(@.pop(), 1)",
        "@.size() + @.pop()",
        "renamed(@)",
        "picked(@)",
        "sliced(@)",
        "paired(@)",
        "wrapped(@)",
    ];
    let maps = ["@.put(1, 9.0)", "map.remove(@, 1)", "wipe(@)"];
    let matrices = [
        "matrix.remove_row(@, 0).size()",
        "@.remove_col(0).size()",
        "raise(@)",
    ];
    let objects = [
        "@.bump()",
        "bump(@)",
        "replace(@)",
        "listed(@)",
        "keyed(@)",
        "kept(@)",
    ];
    let groups = [
        (
            "array<float>",
            [("q", "q"), ("bag.q", "bag"), ("box.bag.q", "box")],
            &arrays[..],
        ),
        (
            "map<int, float>",
            [("m", "m"), ("bag.m", "bag"), ("box.bag.m", "box")],
            &maps[..],
        ),
        (
            "matrix<float>",
            [("x", "x"), ("bag.x", "bag"), ("box.bag.x", "box")],
            &matrices[..],
        ),
        (
            "Bag",
            [("bag", "bag"), ("ob", "ob"), ("box.bag", "box")],
            &objects[..],
        ),
        // What a copy of the object holds is the object's own.
        (
            "array<float>",
            [("bag", "bag"), ("ob", "ob"), ("box.bag", "box")],
            &["copied(@)"][..],
        ),
        (
            "label",
            [("tag", "tag"), ("box.tag", "box"), ("tag[1]", "tag")],
            &["moved(@)", "deleted(@)"][..],
        ),
        ("table", [("grid", "grid"); 3], &["written(@)"][..]),
    ];
    let changes = |held: &str, by: &str| {
        format!("may change the `{held}` that the script holds in `{by}`, and a request can only change objects that it makes itself")
    };
    for (held, variables, spellings) in groups {
        for spelling in spellings {
            for (of, by) in variables {
                let change = spelling.replace('@', of);
                assert_eq!(
                    refusal(&format!("{OBJECTS}\nplot(R({change}))")),
                    changes(held, by),
                    "{change}"
                );
                // So does the parameter of a function around the request.
                let change = spelling.replace('@', "z");
                let code = format!("{OBJECTS}\ng(z) =>\n    r = R({change})\n    r\nplot(g({of}))");
                let refusal = refusal(&code);
                assert!(refusal.starts_with("may change "), "{change}: {refusal}");
                assert!(
                    refusal.contains(&format!("`{held}`")),
                    "{change}: {refusal}"
                );
            }
        }
    }
    assert_eq!(
        refusal(&format!("{OBJECTS}\nplot(R(every()))")),
        "may change a value of the script of type `label`, and a request can only change objects that it makes itself"
    );
    for code in [
        "var r = R(@)\nplot(r)",
        "varip r = R(@)\nplot(r)",
        "r = q.size() + R(@)\nplot(r)",
        "r = 0\nfor i = 0 to 3 by int(R(@))\n    r += 1\nplot(r)",
        "r = 0\nfor i = 0 to 3\n    r += int(R(@))\nplot(r)",
        "r = switch\n    R(@) > 2 => 1\n    => 2\nplot(r)",
        "r = 0\nwhile R(@) > 2 and r < 3\n    r += 1\nplot(r)",
        "if R(@) > 2\n    q.push(1)\nplot(q.size())",
        "bag.q.set(q.size(), nz(R(@)))\nplot(bag.q.size())",
        "[r, w] = R([close, @])\nplot(r)",
        "f() =>\n    r = R(@)\n    r\nvar r = q.size() + nz(f())\nplot(r)",
        "f() => R(@)\nplot(f())",
        "plot(R(@ > 0 ? 1 : 0))",
    ] {
        for change in ["q.pop()", "q.sorted()"] {
            let code = format!("{OBJECTS}\n{}", code.replace('@', change));
            assert_eq!(refusal(&code), changes("array<float>", "q"), "{code}");
        }
    }
    // An object that the script holds in a collection alone, and one that a
    // collection or an object of the request takes from the script.
    let links = "type Link\n    float n = 0\n    Link next = na\nvar link = Link.new(1)\nvar links = array.new<Link>()\nvar by_key = map.new<int, Link>()\nvar in_cells = matrix.new<Link>(1, 1)\nif barstate.isfirst\n    links.push(Link.new(1))\n    by_key.put(0, Link.new(1))\n    in_cells.set(0, 0, Link.new(1))";
    for (takes, message) in [
        ("w = by_key.get(0)", changes("Link", "by_key")),
        ("w = in_cells.get(0, 0)", changes("Link", "in_cells")),
        (
            "k = array.new<Link>()\n    k.concat(links)\n    w = k.get(0)",
            untold("array<Link>", "links"),
        ),
        (
            "k = map.new<int, Link>()\n    k.put_all(by_key)\n    w = k.get(0)",
            untold("map<int, Link>", "by_key"),
        ),
        (
            "k = Link.new(5)\n    k.next := link\n    w = k.next",
            changes("Link", "link"),
        ),
    ] {
        let code = format!("{links}\nf() =>\n    {takes}\n    w.n += 1\n    w.n\nplot(R(f()))");
        assert_eq!(refusal(&code), message, "{takes}");
    }
    let code =
        format!("{links}\nf() =>\n    links.push(Link.new(2))\n    links.size()\nplot(R(f()))");
    assert_eq!(refusal(&code), changes("array<Link>", "links"));
    // The chart holds what a function makes outside of the request, too.
    let local = "f() =>\n    own = array.from(close)\n    r = R(own.pop())\n    r\nplot(f())";
    assert_eq!(refusal(local), changes("array<float>", "own"));
    // The host does not run such an expression either.
    let other = format!("//@version=6\nindicator(\"t\")\n{OBJECTS}\nplot(request.security(\"MARKET:ACME\", \"60\", q.pop()))\n");
    let diagnostics = compile(&other, CompileOptions::default()).diagnostics;
    assert!((diagnostics.iter()).any(|found| found.code.as_deref() == Some("E0244")));
}

/// What a refusal says of a new collection with objects of the script in it.
fn untold(held: &str, by: &str) -> String {
    format!("changes a collection of the script's objects, and the compiler cannot tell a new one from the `{held}` that the script holds in `{by}`. A request can count or add up without one")
}

/// A new list that holds objects of the script counts as the script's own list of
/// them. A request can do without one.
#[test]
fn a_new_list_of_the_scripts_objects_counts_as_the_scripts() {
    let pivots = "type Pivot\n    float price\n    int bar\nvar pivots = array.new<Pivot>()\ntop = ta.pivothigh(2, 2)\nif not na(top)\n    pivots.push(Pivot.new(top, bar_index))\nabove(array<Pivot> source) =>\n    ";
    for body in [
        "out = array.new<Pivot>()\n    for p in source\n        if p.price > close\n            out.push(p)\n    out.size()",
        "out = source.copy()\n    out.reverse()\n    out.size()",
    ] {
        assert_eq!(
            refusal(&format!("{pivots}{body}\nplot(R(above(pivots)))")),
            untold("array<Pivot>", "pivots"),
            "{body}"
        );
    }
    let counted = "int n = 0\n    float sum = 0\n    for p in source\n        if p.price > close\n            n += 1\n            sum += p.price\n    n * 1000 + sum";
    matches_the_hourly_chart(&format!("{pivots}{counted}"), "above(pivots)");
}

/// A library's function that changes its argument counts like one of the script.
#[test]
fn a_request_cannot_change_an_object_through_a_library() {
    let library = "//@version=6\nlibrary(\"lib\")\nexport take(array<float> z) =>\n    r = z.pop()\n    r\nexport method drop(array<float> z) => z.pop()\nexport asked(array<float> z) =>\n    r = request.security(syminfo.tickerid, \"60\", z.pop())\n    r\nexport newest() =>\n    var own = array.new_float(0)\n    own.push(close)\n    own.last()\n";
    let libraries = [("user/lib/1".to_owned(), library.to_owned())];
    let compiled = |expression: &str| {
        let source = format!("//@version=6\nindicator(\"t\")\nimport user/lib/1 as lib\nvar a = array.from(1.0, 2.0)\nplot({expression})\n");
        compile_with_libraries(&source, &libraries, CompileOptions::default())
    };
    let request = |what: &str| format!("request.security(syminfo.tickerid, \"60\", {what})");
    for expression in [
        request("lib.take(a)"),
        request("a.drop()"),
        "lib.asked(a)".to_owned(),
    ] {
        let message = &compiled(&expression).diagnostics[0].message;
        let expected = "it may change the `array<float>` that the script holds in `a`";
        assert!(message.contains(expected), "{expression}: {message}");
    }
    let result = compiled(&request("lib.newest()"));
    assert!(result.success, "{:?}", result.diagnostics);
}

/// A request can read everything that the script holds, and change what it makes
/// itself. The chart runs none of it: its variables and collections are those of
/// the script without the request, and an error in the expression is only the
/// requested bars'.
#[test]
fn a_request_leaves_the_chart_as_it_is() {
    let state = "q.sum() + m.size() * 10 + x.avg() * 100 + bag.n * 1000 + bag.q.size() * 10000 + box.bag.q.last() * 100000 + tag.get_x()";
    let code = |request: &str| {
        script(
            &format!("{OBJECTS}\nq.push(close)\nm.put(bar_index, close)\nbag.bump()\nown(float v) =>\n    var kept = array.new_float(0)\n    kept.push(v)\n    var made = new_bag()\n    made.n += 1\n    made.q.push(v)\n    clear(array.from(v)) + kept.size() + made.n + made.q.last()\nseen(Bag z) =>\n    copy = z.q.copy()\n    copy.push(1)\n    copy.sort()\n    part = Bag.new(copy, z.m.copy(), z.x.copy(), z.n)\n    part.n += 1\n    part.x.set(0, 0, 9)\n    part.m.put(1, 1)\n    part.n + part.x.avg() + copy.first()\ntaken(Bag z) =>\n    held = array.from(z)\n    held.push(z)\n    held.reverse()\n    held.last().n\nsafe(float v) =>\n    if timeframe.period == \"5\"\n        runtime.error(\"the chart ran it\")\n    v\nr = {request}\nq.unshift(1)"),
            &["r".into(), state.into()],
        )
    };
    let data = truncated(&chart(), 10 * HOUR);
    let without = plots_of(&code("0"), &data).remove(1);
    for what in [
        "safe(own(close))",
        "safe(seen(bag))",
        "safe(q.sum() + bag.n + ob.q.last() + x.avg())",
        "safe(own(q.last()) + seen(ob) + m.size())",
        "safe(taken(bag))",
    ] {
        let request = format!(
            "request.security(syminfo.tickerid, \"60\", {what}, lookahead = barmerge.lookahead_on)"
        );
        let mut plots = plots_of(&code(&request), &data);
        assert_eq!(plots.remove(1), without, "{what}");
        assert!(plots[0].iter().all(Option::is_some), "{what}");
    }
}

/// A change through another name for the same array counts, and so does one
/// through an object that holds the array. An array that only the loop around
/// the call changes is another one, and does not refuse the request.
#[test]
fn changes_through_another_name_count_and_other_arrays_stay_out() {
    let code = "type Holder\n    array<float> values\nvar a = array.new_float(0)\nb = a\nb.push(close)\nvar inner = array.new_float(0)\nvar holders = array.new<Holder>()\nif holders.size() == 0\n    holders.push(Holder.new(inner))\nholders.get(0).values.push(close)\nvar c = array.new_float(1)\nfloat w = 0.0\nfor i = 0 to 2\n    c.set(0, i)\n    w := request.security(syminfo.tickerid, \"60\", a.size() * 1000 + inner.size())\nz = request.security(syminfo.tickerid, \"60\", bar_index + 1)";
    let source = script(code, &["w".into(), "z".into()]);
    let plots = plots(&source, &chart(), &RunOptions::default());
    let expected: Vec<Option<f64>> = plots[1]
        .iter()
        .map(|hours| hours.map(|hours| hours * 1001.0))
        .collect();
    assert!(expected.iter().flatten().count() > expected.len() / 2);
    assert_eq!(plots[0], expected);
}

/// `timeframe.main_period` is the chart's timeframe inside a request too. The others
/// are those of the requested timeframe, which is a day for 1,440 minutes.
#[test]
fn the_main_period_stays_the_charts_in_a_request() {
    let code = "f() =>\n    var int n = 0\n    n += 1\n    timeframe.main_period == \"5\" and timeframe.period == \"60\" ? n : -n";
    let source = script(
        code,
        &["request.security(syminfo.tickerid, \"60\", f())".into()],
    );
    let plots = plots(&source, &chart(), &RunOptions::default());
    let values: Vec<f64> = plots[0].iter().flatten().copied().collect();
    assert!(values.len() > plots[0].len() / 2);
    assert!(values.iter().all(|&value| value > 0.0), "{values:?}");
    let day = "request.security(syminfo.tickerid, \"1440\", timeframe.period == \"1D\" and timeframe.isdaily and timeframe.multiplier == 1 ? 1 : 0, lookahead = barmerge.lookahead_on)";
    let day = plots_of(&script("", &[day.into()]), &chart()).remove(0);
    assert!(day.iter().all(|&value| value == Some(1.0)), "{day:?}");
}

/// A length from an input that the chart checks when the indicator's call runs
/// is checked there in a program too: a call that never runs does not fail,
/// and one that runs fails as it does on the chart.
#[test]
fn an_input_length_is_checked_when_the_call_runs() {
    let code = |condition: &str| {
        format!("len = input.int(10)\nf() =>\n    var int n = 0\n    n += 1\n    float e = na\n    if {condition}\n        e := ta.ema(close, len)\n    e")
    };
    let mut options = RunOptions::default();
    options.inputs.insert(0, InputValue::Int(0));
    let request = "request.security(syminfo.tickerid, \"60\", f())".to_owned();
    let never = script(&code("close > 1e9"), &[request.clone(), "f()".into()]);
    let errors = run_program(&program(&never), &chart(), &options).runtime_errors;
    assert!(errors.is_empty(), "{errors:?}");
    let on_chart = failure(
        &script(&code("close > 0"), &["f()".into()]),
        &chart(),
        &options,
    );
    let requested = failure(&script(&code("close > 0"), &[request]), &chart(), &options);
    assert_eq!(requested.kind, on_chart.kind, "{requested:?}");
}

/// An error about an illegal length names its input by the number that the script gives
/// it, for which the host chose the value. A program numbers its own inputs, and here it
/// has only some of the script's.
#[test]
fn an_illegal_length_in_a_request_names_the_input_of_the_script() {
    let inputs =
        "fast = input.int(9)\nslow = input.int(21)\nlast = input.int(3)\nplot(ta.sma(close, fast))";
    let mut options = RunOptions::default();
    options.inputs.insert(1, InputValue::Int(0));
    let message = |plot: String| {
        let error = failure(&script(inputs, &[plot]), &chart(), &options);
        assert_eq!(error.kind, RuntimeErrorKind::InvalidTaLength, "{error:?}");
        error.message
    };
    for (expression, names) in [
        // Checked before the run, and when the call runs.
        ("nz(ta.sma(close, slow))", "input 1 is"),
        (
            "nz(ta.wma(close, slow * 2))",
            "calculated length from inputs {1} is",
        ),
        (
            "nz(ta.wma(close, last * slow))",
            "calculated length from inputs {2, 1} is",
        ),
        ("bar_index > 1 ? ta.ema(close, slow) : close", "input 1 is"),
        (
            "bar_index > 1 ? ta.sma(close, slow * last) : close",
            "calculated length from inputs {1, 2} is",
        ),
    ] {
        let chart = message(expression.to_owned());
        assert!(chart.starts_with(names), "{expression}: {chart}");
        let requested = message(format!(
            "request.security(syminfo.tickerid, \"60\", {expression})"
        ));
        let own = requested.strip_prefix("`request.security` on timeframe `60`");
        assert!(
            own.is_some_and(|own| own.ends_with(&format!(": {chart}"))),
            "{requested}\n{chart}"
        );
    }
}

/// An int travels as a float. From 2^53 on that would round some of them, so the run
/// stops on the chart bar that reads such a value. A float is rounded as on the chart.
#[test]
fn an_int_that_a_float_does_not_hold_stops_the_run() {
    let request = |what: &str| format!("request.security(syminfo.tickerid, \"60\", {what})");
    for sign in ["", "-"] {
        // The third hour has 2^53, and the one before it the last int that is safe.
        let large = format!("{sign}(9007199254740990 + bar_index)");
        let source = script("", &[format!("{} % 1000", request(&large))]);
        let outcome = run_program(&program(&source), &chart(), &RunOptions::default());
        let error = &outcome.runtime_errors[0];
        assert_eq!(error.kind, RuntimeErrorKind::Unsupported);
        assert_eq!(error.message, "`request.security` cannot give an int of 2^53 or more: its result travels as a float, which does not hold every int from there on. Request a float, as in `float(x)`");
        assert_eq!(error.bar_index, Some(3 * HOUR as u32 - 1));
        let safe = &outcome.plots[0].values[2 * HOUR - 1..];
        let expected = if sign.is_empty() { 991.0 } else { -991.0 };
        assert!(
            safe.len() >= HOUR
                && safe[..HOUR]
                    .iter()
                    .all(|value| number(value) == Some(expected))
        );
        matches_the_hourly_chart("", &format!("float({large})"));
    }
}

/// Operands run left to right in the functions that a requested expression calls,
/// so one that reads an array or an object before a call that changes it has the
/// old value.
#[test]
fn operands_of_a_requested_expression_run_left_to_right() {
    let code = "type Bag\n    float total = 0\nmethod add(Bag this, float v) =>\n    this.total += v\n    this.total\npush(array<float> z) =>\n    z.push(close)\n    z.size()\nslide(array<float> z, float v) =>\n    z.push(v)\n    if z.size() > 3\n        z.shift()\n    z.sum()\n";
    for (body, expression) in [
        ("f(z) => z.size() + push(z)", "f(array.from(1.0))"),
        (
            "f(z) => z.size() * 100 + push(z) * 10 + z.size()",
            "f(array.from(1.0))",
        ),
        (
            "f(z) => math.max(z.size() * 2, push(z))",
            "f(array.from(1.0))",
        ),
        (
            "f() =>\n    var a = array.new_float(0)\n    a.size() < push(a) ? a.size() : -1",
            "f()",
        ),
        (
            "f() =>\n    var a = array.new_float(0)\n    x = a.size() - push(a)\n    x * 2",
            "f()",
        ),
        (
            "f() =>\n    var b = Bag.new()\n    b.total + b.add(close)",
            "f()",
        ),
        (
            "f() =>\n    var wins = array.new_float(0)\n    wins.sum() - slide(wins, close)",
            "f()",
        ),
    ] {
        gives(
            &format!("{code}{body}\nplot(R({expression}))"),
            &format!("{code}{body}\nplot({expression})"),
        );
    }
    let tuple = |call: &str| {
        format!("{code}f() =>\n    var a = array.new_float(0)\n    [a.size(), push(a), a.size()]\n[x, y, z] = {call}\nplot(x * 10000 + y * 100 + z)")
    };
    gives(&tuple("R(f())"), &tuple("f()"));
}

/// A condition around the call does not decide whether the code runs, but what
/// it changes counts, however the condition is written.
#[test]
fn what_a_condition_around_the_call_changes_counts_in_every_spelling() {
    // The condition takes one of three elements out, and the branch puts one in.
    for body in [
        "if a.pop() > 0\n    a.push(1)\n    x := R(a.size())",
        "if array.pop(a) > 0\n    a.push(1)\n    x := R(a.size())",
        "if pop() > 0\n    a.push(1)\n    x := R(a.size())",
        "taken = a.pop() > 0\nif taken\n    a.push(1)\n    x := R(a.size())",
        "if a.pop() < 0\n    a.push(9)\nelse\n    a.push(1)\n    x := R(a.size())",
        "if close < 0\n    a.push(9)\nelse if a.pop() > 0\n    a.push(1)\n    x := R(a.size())",
        "if true\n    if a.pop() > 0\n        a.push(1)\n        x := R(a.size())",
        "if a.pop() > 0 and a.pop() > 0\n    a.push(1)\n    a.push(1)\n    x := R(a.size())",
        "switch\n    a.pop() > 0 =>\n        a.push(1)\n        x := R(a.size())",
        "switch a.pop()\n    1.0 =>\n        a.push(1)\n        x := R(a.size())\n    =>\n        a.push(1)\n        x := R(a.size())",
        "x := if a.pop() > 0\n    a.push(1)\n    R(a.size())",
        "x := a.pop() > 0 ? put() + R(a.size()) : 0",
    ] {
        let code = format!("var a = array.from(1.0, 2.0, 3.0)\npop() =>\n    v = a.pop()\n    v\nput() =>\n    a.push(1)\n    0\nfloat x = na\n{body}")
            .replace("R(", "request.security(syminfo.tickerid, \"60\", ");
        let source = script(&code, &["x".into(), "a.size()".into()]);
        let plots = plots(&source, &chart(), &RunOptions::default());
        let three = |values: &[Option<f64>]| values.iter().all(|&value| value == Some(3.0));
        assert!(three(&plots[0][HOUR - 1..]), "{body}: {:?}", plots[0]);
        assert!(three(&plots[1]), "{body}: {:?}", plots[1]);
    }
}

/// Objects of a script and ways to change them, in one statement and in two.
const CHANGES: &str = "type Holder
    array<float> q
var a = array.new_float(900, 1.0)
var m = map.new<int, float>()
var h = Holder.new(a)
pop(array<float> z) =>
    v = z.pop()
    v
one(array<float> z) => z.pop()
method take(array<float> z) => z.pop()
method take2(array<float> z) =>
    v = z.pop()
    v
pick(p, q) => p > q ? p : q
";

/// What stands to the left of a call runs before it, so on the chart's own timeframe
/// a request has the value of the expression itself. Where the chart makes such a
/// change after the code that the program would run, the request is refused.
#[test]
fn a_change_to_the_left_of_the_call_counts_or_is_refused() {
    let values = |body: &str, what: &str| {
        let code = format!("{CHANGES}{}", body.replace('@', what));
        plots_of(&script(&code, &["y".into()]), &chart()).remove(0)
    };
    let own = |what: &str| format!("request.security(syminfo.tickerid, \"\", {what})");
    for body in [
        "y = pop(a) * 0 + @",
        "y = a.take2() * 0 + @",
        "y = math.max(pop(a) * 0, @)",
        "y = pop(a) > 0 ? @ : 0",
        "y = pick(a.pop() * 0, @)",
        "x = a.pop()\ny = x * 0 + @",
        "float y = 0\nif a.pop() > 0\n    y := @",
        "var x = a.pop()\ny = x * 0 + @",
    ] {
        let plain = values(body, "a.size()");
        assert_eq!(plain[0], Some(899.0), "{body}");
        assert_eq!(values(body, &own("a.size()")), plain, "{body}");
    }
    // A later switch test now runs inside the preceding else branch.
    // Its request must see the pop from the first test on every bar.
    let later = "y = switch\n    a.pop() < 0 => 1\n    @ == 899 - bar_index => 2\n    => 3";
    assert_eq!(
        values(later, &own("a.size()")),
        vec![Some(2.0); chart().bars()]
    );
    // A change does not count to the right of the call, or in another operand that
    // does not run with it.
    for body in [
        "y = @ + a.pop() * 0",
        "y = @[a.pop() > 5 ? 1 : 0]",
        "y = close < 0 ? a.pop() : @",
        "y = close < 0 ? 0 : close > 0 ? @ : a.pop()",
        "y = if close < 0\n    a.pop()\nelse\n    @",
    ] {
        let values = values(body, &own("a.size()"));
        assert!(values.iter().all(|y| *y == Some(900.0)), "{body}");
    }
    // Nor does one that the expression does not depend on, or the same function in
    // another statement, stand in its way.
    assert!(values("y = a.pop() * 0 + @", &own("nz(close)"))[0].is_some());
    for body in [
        "y = pick(last() * 0, @)\nz = bar_index == 5 ? last() : 0",
        "x = last()\ny = @ + (bar_index == 5 ? last() * 0 : 0)",
        "next() =>\n    v = a.pop()\n    v\ny = next() * 0 + @ + (bar_index == 5 ? next() * 0 : 0)",
    ] {
        let values = values(&format!("last() => a.pop()\n{body}"), &own("a.size()"));
        assert_eq!([values[0], values[7]], [Some(899.0), Some(892.0)], "{body}");
    }
    // A function that is called twice makes its change twice. Each request has the ones
    // before its own call.
    for tail in ["pick(b.pop() * 0, @)", "r = pick(b.pop() * 0, @)\n    r"] {
        let list = "var b = array.new_float(1000, 1.0)";
        let body = format!("{list}\ng() =>\n    {tail}\ny = g() * 1000 + g()");
        let values = values(&body, &own("b.size()"));
        let expected = [Some(999_998.0), Some(992_984.0)];
        assert_eq!([values[0], values[7]], expected, "{body}");
    }
    for (body, what, ty) in [
        "y = a.pop() * 0 + @",
        "y = array.pop(a) * 0 + @",
        "y = one(a) * 0 + @",
        "y = a.take() * 0 + @",
        "y = h.q.pop() * 0 + @",
        // An earlier argument, element, condition or history offset.
        "y = math.max(a.shift() * 0, @)",
        "y = array.from(a.pop(), @).last()",
        "f() => [a.pop(), @]\n[x, y] = f()",
        "y = a.pop() > 0 ? @ : 0",
        "y = a.pop() > 0 and @ > 0 ? 1 : 0",
        "y = (close > 0 ? a.pop() : 0) * 0 + @",
        "y = a.pop() * 0 + (close > 0 ? @ : 0)",
        "y = close[int(a.pop()) % 2] * 0 + @",
        "float y = 0\nif a.pop() * 0 + @ > 97\n    y := 1",
        // Where the chart evaluates operands in place, or in another order.
        "var y = a.pop() * 0 + @",
        "float y = 0\nfor i = int(a.pop()) to 3 by int(@)\n    y += 1",
        "y = switch\n    a.pop() + @ < 0 => 1\n    => 3",
        "y = one(a)[@ > 0 ? 1 : 0]",
        "y = pop(a)[@ > 0 ? 1 : 0]",
        "y = (pick(a.pop(), 1) + 1)[@ > 0 ? 1 : 0]",
    ]
    .map(|body| (body, "a.size()", "array<float>"))
    .into_iter()
    .chain([(
        "y = nz(m.put(bar_index, 1.0)) * 0 + @",
        "m.size()",
        "map<int, float>",
    )]) {
        let code = format!(
            "{CHANGES}{}\nplot(y)",
            body.replace('@', &format!("R({what})"))
        );
        let expected = format!("uses a value of type `{ty}` that its own statement changes before the call. Make that change in a statement before this one");
        assert_eq!(refusal(&code), expected, "{body}");
    }
}

/// Each program has a copy of the code that it depends on. A script with many requests
/// that all depend on its many statements would grow with their product.
#[test]
fn requests_that_repeat_too_much_code_are_refused() {
    let compiled = |count: usize| {
        let request = "request.security(syminfo.tickerid, \"60\", a.size() + nz(close))";
        let steps = (0..count).map(|step| format!("a.push({step})\ny += {request}\n"));
        let steps: String = steps.collect();
        let code = format!("var a = array.new_float()\nfloat y = 0\n{steps}");
        compile(&script(&code, &["y".into()]), CompileOptions::default())
    };
    assert!(compiled(100).success);
    let result = compiled(600);
    assert!(!result.success);
    for error in &result.diagnostics {
        let end = "it uses more code than one script may repeat for its requests";
        assert!(error.message.ends_with(end), "{}", error.message);
    }
}

/// Each request has a list of the changes to its left. Where a statement has very many
/// of both, only an expression that reads a collection or an object is refused.
#[test]
fn a_statement_can_hold_many_changes_and_many_requests() {
    let code = |last: &str| {
        let mut terms: Vec<String> = (0..400)
            .flat_map(|i| ["a.pop()".to_owned(), format!("R(nz(close[{}]))", i % 9)])
            .collect();
        terms.push(format!("R({last})"));
        while terms.len() > 1 {
            let calls = terms.chunks(9);
            let calls = calls.map(|terms| format!("math.max({}, 0)", terms.join(", ")));
            terms = calls.collect();
        }
        format!("{CHANGES}k = close * 2\ny = {}\nplot(y)", terms[0])
    };
    let request = "request.security(syminfo.tickerid, \"60\", ";
    let source = script(&code("nz(k)").replace("R(", request), &[]);
    let result = compile(&source, CompileOptions::default());
    assert!(result.success, "{:?}", result.diagnostics);
    assert_eq!(
        refusal(&code("a.size()")),
        "uses a value of type `array<float>`, and the compiler does not follow so many changes to the left of a call. Make them in a statement before this one"
    );
}

/// A requested expression that becomes a program leaves the code around the call as
/// it is around any other request: the same operands run, in the same order, as often.
#[test]
fn a_program_does_not_change_how_the_code_around_the_call_runs() {
    for body in [
        "x = a.size() * 1000 + (a.pop() > 0 ? @ : 0)",
        "x = a.pop() * 0 + (a.size() > 700 ? @ : 0)",
        "x = a.pop() * 0 + (a.size() > 700 and @ > 0 ? 1 : 0)",
        "x = math.max(a.size(), a.pop() > 0 ? @ : 0)",
        "f() => [a.size(), a.pop() > 0 ? @ : 0]\n[x, y] = f()",
        "var x = a.size() * 1000 + (a.pop() > 0 ? @ : 0)",
        "x = close[a.pop() > 0 and @ > 100 ? 1 : 0]",
        // Evaluated only when the earlier arm fails, and at every test.
        "x = switch\n    close > open => 1\n    (a.pop() > 0 ? @ : 0) > 1 => 2\n    => 3",
        "int x = 0\nwhile ta.cum(1) < 300 and @ > 0 and x < 4\n    x += 1",
    ] {
        let around = |what: &str| {
            let request = format!("request.security(syminfo.tickerid, \"60\", {what})");
            let code = format!("{CHANGES}{}", body.replace('@', &request));
            program(&script(&code, &["x".into(), "a.size()".into()]))
        };
        let [tree, own] = ["close", "nz(close)"].map(around);
        assert!(tree.request_programs.is_empty() && own.request_programs.len() == 1);
        let [length, expected] = [&own, &tree].map(|program| program.functions[0].code.len());
        assert_eq!(length, expected, "{body}");
        let [tree, own] = [tree, own].map(|program| {
            let outcome = run_program(&program, &chart(), &RunOptions::default());
            assert!(outcome.runtime_errors.is_empty(), "{body}");
            let plots = outcome.plots.iter();
            let values = plots.map(|plot| plot.values.iter().map(number).collect::<Vec<_>>());
            values.collect::<Vec<_>>()
        });
        assert_eq!(own, tree, "{body}");
    }
}

/// The initializer of a `var` and a `once` block run once on a chart. A program would
/// run the code in them on every requested bar, so state that they change is refused.
#[test]
fn state_that_the_chart_changes_once_is_refused() {
    let once = "changes once, in a `once` block or the initializer of a `var` around the call";
    let array = format!("a value of type `array<float>` that {once}");
    let count = format!("`n`, which {once}");
    let change = format!("`c`, which {once}");
    for (body, uses) in [
        ("var y = pop(a) * 0 + R(a.size())", &array),
        // The capture before the inlined pick runs under the initializer's
        // guard, exactly like the statement in the body of pop above.
        ("var y = a.pop() * 0 + pick(1, R(a.size()))", &array),
        ("varip y = a.pop() * 0 + pick(1, R(a.size()))", &array),
        (
            "float y = 0\nif bar_index > 24\n    var x = pop(a) * 0 + R(a.size())\n    y := x",
            &array,
        ),
        (
            "float y = 0\nonce bar_index > 24\n    a.push(1)\n    y := R(a.size())",
            &array,
        ),
        (
            "f() =>\n    var int n = 0\n    n += 1\n    R(n)\nvar y = f()",
            &count,
        ),
        (
            "f() =>\n    c = timeframe.change(\"1D\")\n    R(c ? 1 : 0)\nvar y = f()",
            &change,
        ),
    ] {
        let code = format!("{CHANGES}{body}\nplot(y)");
        assert_eq!(refusal(&code), format!("uses {uses}"), "{body}");
    }
    // The expression has its state on the requested bars, wherever it stands.
    for body in [
        "a.push(1)\nvar y = R(a.size() + nz(close[1]))",
        "f() =>\n    var int n = 0\n    n += 1\n    n\nvar y = R(f())",
        "f(x) =>\n    y = R(nz(x))\n    y\nvar y = f(close)",
        "f(x) =>\n    var int k = 5\n    R(nz(x) * k)\nvar y = f(close)",
        "float y = 0\nonce bar_index > 24\n    y := R(a.size() + math.max(close, open))",
        "float y = 0\nonce bar_index > 24\n    y := R(a.size())\n    a.push(1)",
    ] {
        let code = body.replace("R(", "request.security(syminfo.tickerid, \"60\", ");
        run(
            &script(&format!("{CHANGES}{code}"), &["y".into()]),
            &chart(),
        );
    }
}

/// A constant is an expression like any other, and an int stays one. Published versions
/// work one out in a tree, which a standalone module holds too. It stays a tree, unless it
/// divides or a part of it can reach 2^53: a tree works with floats.
#[test]
fn a_constant_int_can_be_requested() {
    let choice = "enum E\n    a\n    b\ne = input.enum(E.b)\nx = 7";
    let half = "half(int x) =>\n    y = x\n    y /= 2\n    y";
    for (code, expression, tree) in [
        ("", "1", true),
        ("", "4 * 4 - 1", true),
        ("", "-7 % 3 * -2", true),
        ("", "5 % 0", true),
        ("x = 3", "x", true),
        ("x = 3", "x[2] + 1", true),
        ("const int K = 3", "K", true),
        ("f() => 5", "f()", true),
        (
            "f() =>\n    int t = 0\n    for i = 0 to 3\n        t += i\n    t",
            "f()",
            true,
        ),
        (choice, "(e == E.a ? 5 : x) * 3", true),
        ("", "9007199254740990 + 1", true),
        (half, "half(8) + 1", true),
        ("", "7 / 2", false),
        ("", "6 / 2 + 1", false),
        (choice, "e == E.a ? 5 : x / 2", false),
        // The compiler works these functions out, and the values keep their fraction.
        (half, "half(7)", false),
        (half, "3 - half(7)[1] % 2", false),
        (
            "f(int x) =>\n    int s = 0\n    for i = 1 to 3\n        s += x\n    s",
            "f(7 / 2)",
            false,
        ),
        // Floats would give 2 for this one.
        ("", "9007199254740993 - 9007199254740990", false),
        ("", "-3 * 3002399751580331 + 5", false),
        (choice, "(e == E.a ? 9007199254740991 : 1) + 2 - 2", false),
        (choice, "(e == E.a ? 1 : 9007199254740991) + 2 - 2", false),
        ("n = input.int(3)", "n", false),
    ] {
        matches_the_hourly_chart(code, expression);
        let request = format!("request.security(syminfo.tickerid, \"60\", {expression})");
        let programs = program(&script(code, &[request])).request_programs.len();
        assert_eq!(programs, usize::from(!tree), "{expression}");
    }
    // Another symbol's comes from the host, which has none here.
    for constant in ["1", "4 * 4 - 1"] {
        let source = script(
            "",
            &[format!(
                "request.security(\"MARKET:ACME\", \"60\", {constant})"
            )],
        );
        let plots = plots(&source, &chart(), &RunOptions::default());
        assert!(plots[0].iter().all(Option::is_none), "{constant}");
    }
    // It still indexes a series.
    gives(
        "n = R(2)\nplot(nz(n) == 2 ? n : 0)",
        "plot(array.from(5, 6, 2).get(2))",
    );
}

/// A calculated length follows the chosen input as on the chart, also where a
/// tree would have to keep the default.
#[test]
fn a_program_reads_a_calculated_length_when_the_call_runs() {
    let chart = chart();
    let hours = hours(&chart);
    for call in ["ta.sma", "ta.wma", "ta.vwma", "ta.ema", "ta.highest"] {
        for length in ["nz(n % 4 + 1)", "math.max(n - 2, 1)", "nz(n) * 2"] {
            for choice in [None, Some(2), Some(7)] {
                let mut options = RunOptions::default();
                if let Some(choice) = choice {
                    options.inputs.insert(0, InputValue::Int(choice));
                }
                let expression = format!("math.abs({call}(close, {length}))");
                let request = format!("request.security(syminfo.tickerid, \"60\", {expression})");
                let code = "n = input.int(5)";
                let requested = plots(&script(code, &[request]), &chart, &options);
                let direct = plots(
                    &script(code, std::slice::from_ref(&expression)),
                    &hours,
                    &options,
                );
                assert_eq!(
                    at_the_hours(&requested[0]),
                    direct[0],
                    "{expression}, {choice:?}"
                );
            }
        }
    }
}

/// A request in the condition of a `while` loop gives one value for the bar, and
/// its indicator state is not the loop's.
#[test]
fn a_while_condition_can_request_a_program() {
    let code = |requested: &str| {
        format!(
            "var a = array.from(1.0)\nint k = 0\nwhile {requested} > 100 + k and k < 5\n    k += 1"
        )
    };
    let request = |what: &str| format!("request.security(syminfo.tickerid, \"60\", {what})");
    let run = |code: &str| {
        plots(
            &script(code, &["k".into()]),
            &chart(),
            &RunOptions::default(),
        )
    };
    let plain = run(&code(&format!("ta.sma({}, 3)", request("close"))));
    assert_eq!(
        run(&code(&format!(
            "ta.sma({}, 3)",
            request("math.max(close, 0)")
        ))),
        plain
    );
    // The value held in a variable, and asked for in the condition itself.
    let what = "ta.highest(3) + a.size()";
    let held = code("nz(high3)").replace(
        "int k = 0",
        &format!("high3 = {}\nint k = 0", request(what)),
    );
    assert_eq!(run(&code(&format!("nz({})", request(what)))), run(&held));
}

#[test]
fn a_request_preserves_integer_arithmetic_inside_a_float_or_a_comparison() {
    for expression in [
        "(9007199254740993 - 9007199254740990) * 1.0",
        "(4611686018427387904 * 4) * 1.0",
        "(-3 * 3002399751580331 + 9007199254740991) * 1.0",
    ] {
        matches_the_hourly_chart("", expression);
    }
    gives(
        "plot(R(9007199254740993 > 9007199254740992) ? 1 : 0)",
        "plot(1)",
    );
    for (what, refused) in [
        ("9007199254740993 > 9007199254740992", true),
        ("(9007199254740993 - 9007199254740990) * 1.0", true),
        ("(4611686018427387904 * 4) * 1.0", true),
        ("(3 * 3002399751580331) * 1.0", true),
        ("9007199254740994.0 * 1.0", false),
        ("9007199254740991 * 1.0", false),
    ] {
        let request = format!("request.security(\"MARKET:ACME\", \"60\", {what})");
        let source = script("", &[format!("na({request}) ? 1 : 0")]);
        let result = compile(&source, CompileOptions::default());
        assert_eq!(result.success, !refused, "{what}: {:?}", result.diagnostics);
        if refused {
            assert!(result.diagnostics.iter().any(|diagnostic| {
                diagnostic.code.as_deref() == Some("E0244") && diagnostic.message.contains("2^53")
            }));
        }
    }
}

#[test]
fn requested_history_warns_only_for_control_on_requested_bars() {
    let warnings = |body: &str| {
        let script = format!("//@version=6\nindicator(\"t\")\n{body}\n");
        let result = compile(&script, CompileOptions::default());
        assert!(result.success, "{script}\n{:?}", result.diagnostics);
        result
            .diagnostics
            .into_iter()
            .filter_map(|d| d.code)
            .filter(|code| matches!(code.as_str(), "W0004" | "W0008" | "W0009"))
            .collect::<Vec<_>>()
    };
    for body in [
        "plot(close > open ? R : 0)",
        "var x = R\nplot(x)",
        "plot(close > open and R > 0 ? 1 : 0)",
        "float x = na\nif close > open\n    x := R\nplot(x)",
    ] {
        let request = "request.security(syminfo.tickerid, \"60\", ta.ema(close, 5))";
        let script = body.replace('R', request);
        assert_eq!(warnings(&script), Vec::<String>::new(), "{script}");
    }
    for script in [
        "plot(request.security(syminfo.tickerid, \"60\", close > open ? ta.ema(close, 5) : 0))",
        "plot(close > open ? request.security(syminfo.tickerid, \"60\", ta.ema(close, 5)) + ta.sma(close, 2) : 0)",
    ] {
        let codes = warnings(script);
        for code in ["W0004", "W0009"] {
            assert_eq!(codes.iter().filter(|c| *c == code).count(), 1, "{script}: {codes:?}");
        }
    }
    for script in [
        "plot(request.security(syminfo.tickerid, \"60\", close > open and ta.ema(close, 5) > 0) ? 1 : 0)",
        "plot(close > open and request.security(syminfo.tickerid, \"60\", ta.ema(close, 5)) > ta.sma(close, 2) ? 1 : 0)",
    ] {
        let codes = warnings(script);
        assert_eq!(codes.iter().filter(|c| *c == "W0008").count(), 1, "{script}: {codes:?}");
    }
}

#[test]
fn a_skipped_helper_warns_only_for_history_outside_its_request() {
    let warnings = |body: &str, guarded: &str| {
        let script =
            format!("//@version=6\nindicator(\"t\")\nf(float x) =>\n{body}\nplot({guarded})\n");
        let result = compile(&script, CompileOptions::default());
        assert!(result.success, "{script}\n{:?}", result.diagnostics);
        let warnings: Vec<_> = result
            .diagnostics
            .iter()
            .map(|d| {
                let span = d.primary_span().unwrap();
                let place = &script[span.start as usize..span.end as usize];
                (d.code.clone().unwrap_or_default(), place.to_owned())
            })
            .collect();
        (script, warnings)
    };
    for (guarded, code) in [
        ("close > open ? f(close) : 0", "W0004"),
        ("close > open and f(close) > 0 ? 1 : 0", "W0008"),
        ("close > open or f(close) > 0 ? 1 : 0", "W0008"),
    ] {
        // The `ta.cum` call turns the expression into a program, which is
        // analyzed twice.
        for value in ["x[1]", "(x + 1)[1]", "x[1] + ta.cum(x)"] {
            let request = format!("request.security(syminfo.tickerid, \"60\", {value})");
            let (script, found) = warnings(&format!("    {request}"), guarded);
            assert!(found.is_empty(), "{script}: {found:?}");
            // A later read in the function itself still depends on the call.
            let body = format!("    r = {request}\n    r + x[1]");
            let (script, found) = warnings(&body, guarded);
            let expected = [(code.to_owned(), "f(close)".to_owned())];
            assert_eq!(found, expected, "{script}");
        }
    }
}
