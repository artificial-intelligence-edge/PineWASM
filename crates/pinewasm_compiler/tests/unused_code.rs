//! Statements that no output depends on are not in the compiled program.
//! Work that can stop the run stays, and so does everything observable.
//!
//! Unless a test says otherwise, it runs on four bars with open 2, high 5,
//! low 0 and close 1, 2, 3, 4. Expected values are worked out by hand.

use pinewasm_compiler::{
    compile, compile_with_libraries, run_program, CompileOptions, InputValue, MarketData,
    PreparedProgram, Program, RealtimeSim, RunOptions, RunResult, RuntimeErrorKind, Tick, Value,
};
use serde_json::json;

fn feed() -> MarketData {
    MarketData {
        open: vec![2.0; 4],
        high: vec![5.0; 4],
        low: vec![0.0; 4],
        close: vec![1.0, 2.0, 3.0, 4.0],
        volume: vec![1.0; 4],
        ..MarketData::default()
    }
}

fn program_of(header: &str, body: &str) -> Program {
    let source = format!("//@version=6\n{header}\n{body}\n");
    let result = compile(&source, CompileOptions::default());
    assert!(result.success, "{source}\n{:?}", result.diagnostics);
    result.program.expect("a compiled program")
}

fn program(body: &str) -> Program {
    program_of("indicator(\"Unused\")", body)
}

fn run_with(body: &str, options: &RunOptions) -> RunResult {
    run_program(&program(body), &feed(), options)
}

fn limited(limit: u64) -> RunOptions {
    RunOptions {
        max_instructions_per_bar: limit,
        ..RunOptions::default()
    }
}

fn values(result: &RunResult, plot: usize) -> Vec<Value> {
    result.plots[plot].values.clone()
}

fn numbers(expected: &[f64]) -> Vec<Value> {
    expected
        .iter()
        .map(|value| Value::from_f64(*value))
        .collect()
}

#[track_caller]
fn plots(body: &str, expected: &[&[f64]]) {
    let result = run_with(body, &RunOptions::default());
    assert!(
        result.runtime_errors.is_empty(),
        "{body}\n{:?}",
        result.runtime_errors
    );
    assert_eq!(result.plots.len(), expected.len(), "{body}");
    for (plot, expected) in expected.iter().enumerate() {
        assert_eq!(
            values(&result, plot),
            numbers(expected),
            "plot {plot}\n{body}"
        );
    }
}

/// Both scripts compile to the same instructions.
#[track_caller]
fn same_code(body: &str, control: &str) {
    assert_eq!(
        program(body).main().code,
        program(control).main().code,
        "{body}"
    );
}

/// The instructions of `body`, as text.
fn instructions(body: &str) -> String {
    format!("{:?}", program(body).main().code)
}

/// `body` stops with `kind` on `bar`, at the source text `at`.
#[track_caller]
fn stops(body: &str, options: &RunOptions, kind: RuntimeErrorKind, bar: u32, at: &str) {
    for before in ["", "gone = math.sin(close) * open\n"] {
        let source = format!("//@version=6\nindicator(\"Unused\")\n{before}{body}\n");
        let compiled = compile(&source, CompileOptions::default());
        assert!(compiled.success, "{source}\n{:?}", compiled.diagnostics);
        let compiled = compiled.program.unwrap();
        assert!(!format!("{:?}", compiled.main().code).contains("MathSin"));
        let result = run_program(&compiled, &feed(), options);
        let [error] = result.runtime_errors.as_slice() else {
            panic!("{source}\n{:?}", result.runtime_errors);
        };
        assert_eq!(
            (error.kind, error.bar_index),
            (kind, Some(bar)),
            "{source}\n{error:?}"
        );
        let span = error.span.expect("a place in the source");
        let text = &source[span.start as usize..span.end as usize];
        assert!(text.contains(at), "{source}\n{text}");
    }
}

const LONG_LOOP: &str = "int k = 0\nfor i = 1 to 100000000\n    k += i\nplot(close)";

#[test]
fn a_loop_that_no_output_uses_does_not_run() {
    plots(LONG_LOOP, &[&[1.0, 2.0, 3.0, 4.0]]);
    same_code(LONG_LOOP, "plot(close)");
}

#[test]
fn a_loop_in_a_called_function_does_not_run() {
    let expected: &[&[f64]] = &[&[2.0, 3.0, 4.0, 5.0]];
    let work = "int k = 0\n    for i = 1 to 100000000\n        k += i\n    x + 1";
    plots(&format!("f(x) =>\n    {work}\nplot(f(close))"), expected);
    plots(
        &format!("method f(float x) =>\n    {work}\nx = close\nplot(x.f())"),
        expected,
    );
    plots(
        &format!("f(x) =>\n    {work}\nfloat y = na\nif close > 0\n    y := f(close)\nplot(y)"),
        expected,
    );

    let library = format!("//@version=6\nlibrary(\"L\")\nexport f(float x) =>\n    {work}\n");
    let compiled = compile_with_libraries(
        "//@version=6\nindicator(\"Unused\")\nimport U/L/1 as l\nplot(l.f(close))\n",
        &[("U/L/1".into(), library)],
        CompileOptions::default(),
    );
    assert!(compiled.success, "{:?}", compiled.diagnostics);
    let result = run_program(&compiled.program.unwrap(), &feed(), &RunOptions::default());
    assert!(result.runtime_errors.is_empty());
    assert_eq!(values(&result, 0), numbers(expected[0]));
}

#[test]
fn removed_code_uses_no_instructions() {
    let body = "for i = 1 to 100\n    x = i * close\nplot(close)";
    let needed = program("plot(close)").main().code.len() as u64;
    let run = |options: &RunOptions| run_with(body, options).runtime_errors;
    assert!(run(&limited(needed)).is_empty());
    assert_eq!(
        run(&limited(needed - 1))[0].kind,
        RuntimeErrorKind::InstructionLimitExceeded
    );
    let whole_run = |limit| RunOptions {
        max_instructions_per_run: limit,
        ..RunOptions::default()
    };
    assert!(run(&whole_run(4 * needed)).is_empty());
    assert_eq!(
        run(&whole_run(4 * needed - 1))[0].kind,
        RuntimeErrorKind::RunInstructionLimitExceeded
    );
}

#[test]
fn unused_values_are_removed_with_everything_only_they_read() {
    for unused in [
        "x = math.exp(close)\ny = math.sin(x + open)",
        "math.sin(close)",
        "x = close + 1\nx := x * 2",
        "var float t = 0.0\nt += close",
        "varip float t = 0.0\nt += close",
        "var int n = 0",
        "varip int n = 0",
        "u = (close + 1)[1]",
        "u = close[3] > open ? high : low",
        "b = close > open and high > low or not (volume == 1)",
        "float x = na\nif close > open\n    x := high\nelse\n    x := low",
        "float x = na\nif close > open\n    x := high\nelse if close < 2\n    x := low\nelse\n    x := 5",
        "x = switch\n    close > open => high\n    close < 2 => low\n    => 5.0",
        "x = switch bar_index\n    0 => high\n    1 => low\n    => 5.0",
        "int n = 0\nfor i = 0 to 9\n    if i == 7\n        break\n    for j = i to 9\n        if j % 2 == 0\n            continue\n        n += j",
        "c = color.new(color.red, 50)",
        "c = color.from_gradient(close, 0, 10, color.red, color.blue)\nd = c == color.red",
        "c = color.new(color.red, close)\nr = color.r(c) + color.g(c) + color.b(c)\nt = color.t(c)\nd = color(c)",
        "r = math.round(close)\ns = math.max(r, math.floor(open), 3)",
        "x = nz(close[1], open) + math.avg(high, low) + math.pow(close, 2)",
        "h = hour + dayofmonth + bar_index",
        "enum E\n    a\n    b\ne = close > 2 ? E.a : E.b\ng = e == E.a",
    ] {
        same_code(&format!("{unused}\nplot(close)"), "plot(close)");
    }
    same_code(
        "f(x) => [x + 1, math.sin(x)]\n[a, b] = f(close)\nplot(a)",
        "f(x) => x + 1\na = f(close)\nplot(a)",
    );
}

#[test]
fn an_unused_statement_in_a_loop_that_stays_is_removed() {
    let body = |unused: &str| format!("float s = 0\nfor i = 1 to 3\n    s += i\n{unused}\nplot(s)");
    plots(&body("    d = close * i"), &[&[6.0; 4]]);
    same_code(&body("    d = close * i"), &body(""));
}

/// x is 2, 3, 9, 5 and y is 5, 6, 12, 8.
#[test]
fn every_write_of_a_used_variable_stays() {
    plots(
        "x = close + 1\nif bar_index == 2\n    x := x + 5\ny = x + open\nfor i = 0 to 1\n    y := y + i\nplot(y[1])\nplot(ta.sma(x, 2))",
        &[&[f64::NAN, 5.0, 6.0, 12.0], &[f64::NAN, 2.5, 6.0, 7.0]],
    );
    plots(
        "var float t = 0\nvar int n = 0\nif close > 1\n    n += 1\nif n % 2 == 1\n    t += close\nplot(t)",
        &[&[0.0, 2.0, 2.0, 6.0]],
    );
    plots(
        "f() =>\n    var int n = 0\n    n += 1\n    n\na = f()\nplot(f() * 10)",
        &[&[10.0, 20.0, 30.0, 40.0]],
    );
}

#[test]
fn the_ways_out_of_a_loop_that_stays_are_kept() {
    plots(
        "int n = 0\nfor i = 0 to 9\n    if i == 4\n        break\n    n += 1\nplot(n)",
        &[&[4.0; 4]],
    );
    plots(
        "int n = 0\nfor i = 0 to 9\n    stop = i == 4\n    if stop\n        break\n    n += 1\nplot(n)",
        &[&[4.0; 4]],
    );
    plots(
        "int n = 0\nfor i = 0 to 9\n    odd = i % 2\n    if odd == 1\n        continue\n    n += 1\nplot(n)",
        &[&[5.0; 4]],
    );
    // The break belongs to the inner loop, which stays for `n` alone.
    plots(
        "int n = 0\nfor i = 0 to 2\n    int j = 0\n    while true\n        j += 1\n        if j > i\n            break\n        n += 1\nplot(n)",
        &[&[3.0; 4]],
    );
}

#[test]
fn a_variable_that_only_a_loop_bound_reads_stays() {
    plots(
        "m = bar_index + 1\nint s = 0\nfor i = 1 to m\n    s += 1\nplot(s)",
        &[&[1.0, 2.0, 3.0, 4.0]],
    );
    plots(
        "a = bar_index\nst = 1 + a\nint s = 0\nfor i = a to 6 by st\n    s += 1\nplot(s)",
        // 0..6 by 1, 1..6 by 2, 2..6 by 3, 3..6 by 4.
        &[&[7.0, 3.0, 2.0, 1.0]],
    );
}

#[test]
fn a_variable_that_only_a_risk_rule_reads_stays() {
    let orders = |rule: &str| {
        let program = program_of(
            "strategy(\"Unused\", pyramiding = 10)",
            &format!("{rule}\nstrategy.entry(\"L\", strategy.long, qty = 5)\nplot(strategy.position_size)"),
        );
        let result = run_program(&program, &feed(), &RunOptions::default());
        assert!(result.runtime_errors.is_empty());
        let position = values(&result, 0);
        (position, serde_json::to_value(result.strategy).unwrap())
    };
    let fixed = orders("strategy.risk.max_position_size(2)");
    let variable = orders("half = 1\nq = half * 2\nstrategy.risk.max_position_size(q)");
    assert_eq!(variable, fixed);
    assert_eq!(fixed.0.last(), Some(&Value::Float(2.0)));
}

/// The run hands these values to the host. No statement reads them.
#[test]
fn a_calculated_presentation_value_stays() {
    let display = |width: &str| {
        let program = program(&format!(
            "n = input.int(3)\nf(x) => x + 1\n{width}\nplot(close, linewidth = w)"
        ));
        let result = run_program(&program, &feed(), &RunOptions::default());
        assert!(result.runtime_errors.is_empty());
        serde_json::to_string(&result.plots[0].style).unwrap()
    };
    for (width, expected) in [("w = n", 3), ("w = n + 1", 4), ("w = f(n) * 2", 8)] {
        let style = display(width);
        assert!(
            style.contains(&format!("{{\"Int\":{expected}}}")),
            "{width}\n{style}"
        );
    }
}

#[test]
fn unused_work_that_can_fail_still_stops_the_script() {
    use RuntimeErrorKind as Kind;
    let plain = RunOptions::default();
    let case = |unused: &str, options: &RunOptions, kind, bar, at: &str| {
        stops(&format!("{unused}\nplot(close)"), options, kind, bar, at);
    };
    case(
        "x = array.get(array.from(1), 5)",
        &plain,
        Kind::CollectionIndexOutOfBounds,
        0,
        "array.get",
    );
    case(
        "x = ta.sma(close, bar_index)",
        &plain,
        Kind::InvalidTaLength,
        0,
        "ta.sma",
    );
    case(
        "x = str.repeat(\"a\", 24)",
        &RunOptions {
            max_string_bytes_per_run: 16,
            ..RunOptions::default()
        },
        Kind::StringLimitExceeded,
        0,
        "str.repeat",
    );
    case(
        "s = \"0123456789\"\nt = s + s",
        &RunOptions {
            max_string_bytes_per_run: 16,
            ..RunOptions::default()
        },
        Kind::StringLimitExceeded,
        0,
        "s + s",
    );
    case(
        "x = array.new_float(3, close)",
        &RunOptions {
            max_collection_elements: 2,
            ..RunOptions::default()
        },
        Kind::CollectionLimitExceeded,
        0,
        "array.new_float",
    );
    case(
        "if bar_index == 1\n    runtime.error(\"stop\")",
        &plain,
        Kind::UserError,
        1,
        "runtime.error",
    );
    case(
        "type T\n    float v\nT t = na\nx = t.v",
        &plain,
        Kind::NaFieldAccess,
        0,
        "t.v",
    );
    case(
        "s = input.int(0)\nfor i = 1 to 3 by s\n    x = i",
        &plain,
        Kind::UserError,
        0,
        "for i",
    );
    // The error is in one operand of a value that is otherwise safe.
    case(
        "x = 1 + math.cos(array.get(array.from(1.0), 5) * 2)",
        &plain,
        Kind::CollectionIndexOutOfBounds,
        0,
        "array.get",
    );
}

/// The buffer of a historical run grows to 5,000 bars, and no further.
#[test]
fn an_unused_history_read_past_the_limit_still_stops_the_script() {
    let program = program_of(
        "indicator(\"Unused\", max_bars_back = 2)",
        "x = close + 1\ny = x[bar_index == 3 ? 5001 : 0]\nplot(close)",
    );
    let result = run_program(&program, &feed(), &RunOptions::default());
    let [error] = result.runtime_errors.as_slice() else {
        panic!("{:?}", result.runtime_errors);
    };
    assert_eq!(
        (error.kind, error.bar_index),
        (RuntimeErrorKind::HistoryBufferLimitExceeded, Some(3))
    );
}

#[test]
fn a_loop_that_may_never_end_still_reaches_the_limit() {
    // Two to the power of 53 and more: adding 1 to such a float changes nothing.
    let large = "int a = 1000000000000000001";
    for body in [
        "int k = 0\nwhile true\n    k += 1",
        "int k = 0\nwhile k < 3\n    x = close",
        "for j = 0 to 2\n    while true\n        x = close",
        "int n = 3\nfor i = 0 to n\n    n += 1",
        "int n = 3\nfor i = 0 to n\n    if close > 0\n        for j = 0 to 1\n            n += 1",
        "int k = 1\nf() =>\n    int r = 1\n    if k > 1\n        r := k + 2\n    r + k\nfor i = 0 to f()\n    k += 1",
        "for i = 1e17 to 1.1e17\n    x = i",
        // An int keeps the fraction of a division, so these count with floats.
        &format!("{large}\nfor i = a / 2 to a / 2 + 1000\n    x = i"),
        &format!("{large}\nint b = a / 2\nfor i = b to b + 1000\n    x = i"),
        &format!("{large}\nfor i = a / 2 to 6e17\n    x = i"),
        &format!("{large}\nint b = 1\nb := a / 2\nc = b - 1\nfor i = c to c + 1000\n    x = i"),
        "f(int s) =>\n    for i = s to s + 1000\n        x = i\n    1\nplot(f(1000000000000000001 / 2))",
        &format!("{large}\nfor i = close > 0 ? a / 2 : 1 to 6e17\n    x = i"),
        &format!("{large}\nvar int b = a / 2\nfor i = b to b + 1000\n    x = i"),
        &format!("{large}\nint b = a / 2\nint c = b[0 * bar_index]\nfor i = c to c + 1000\n    x = i"),
        &format!("{large}\nint b = nz((a / 2)[1], a / 2)\nfor i = b to b + 1000\n    x = i"),
        &format!("{large}\nint b = math.abs(a / 2)\nfor i = b to 6e17\n    x = i"),
    ] {
        let result = run_with(&format!("{body}\nplot(close)"), &limited(100_000));
        let kinds: Vec<_> = result.runtime_errors.iter().map(|error| error.kind).collect();
        assert_eq!(kinds, [RuntimeErrorKind::InstructionLimitExceeded], "{body}");
    }
}

#[test]
fn a_loop_that_is_certain_to_end_is_removed() {
    for body in [
        "a = 1000000000000000001\nfor i = int(a / 2) to int(a / 2) + 1000\n    x = i",
        "for i = 0 to 1e18\n    x = i",
        "for i = 100000000 to 0\n    x = i",
        "for i = 0 to 100000000 by 3\n    x = i",
        "n = bar_index + 100000000\nfor i = bar_index to n\n    x = i",
        "for i = 0 to 100000\n    for j = i + 1 to 100000\n        x = i * j",
        "n = 5\nn := n * 100000000\nm = -n\nfor i = m to n\n    x = i",
        "f(int s) =>\n    for i = s to s + 100000000\n        x = i\n    1\ny = f(3)",
        "int n = 100000000\nfor i = 0 to n\n    m = n + i",
        // The largest int: the counter turns `na` after it.
        "for i = 9223372036854775800 to 9223372036854775807\n    x = i",
    ] {
        same_code(&format!("{body}\nplot(close)"), "plot(close)");
    }
}

/// The call itself stays, because it can fail or has a state. Its result is
/// always a whole number, so a loop that starts there is certain to end.
#[test]
fn a_loop_that_starts_at_a_size_a_position_or_a_time_is_removed() {
    for start in [
        "a = array.from(1, 2)\nn = a.size() - 1",
        "a = array.from(1, 2)\nn = a.indexof(2) + a.lastindexof(1)",
        "a = array.from(1, 2)\nn = a.binary_search(2)",
        "m = matrix.new<float>(2, 3, 1.0)\nn = m.rows() * m.columns() - m.elements_count()",
        "m = map.new<string, float>()\nn = m.size()",
        "n = str.length(\"abc\") + str.pos(\"abc\", \"c\")",
        "n = nz(ta.barssince(close > 0))",
        "n = nz(ta.highestbars(2)) + nz(ta.lowestbars(2))",
        "n = year(time) + month(time) + hour(time, \"UTC\") + weekofyear(time)",
        "n = time(\"D\")",
        "n = time_close(\"D\", \"0000-2400\")",
        "n = timestamp(2020, 1, 1)",
        "n = timestamp(\"UTC\", 2020, 1, 1)",
        "text = close > 0 ? \"2020-01-01\" : \"2021-01-01\"\nn = timestamp(text)",
        "n = timeframe.in_seconds(\"D\")",
        "n = int(math.sign(bar_index - 2))",
        "n = bar_index[bar_index]",
        "k = bar_index + 1\nn = nz(k[bar_index]) + nz((k * 2)[1])",
    ] {
        let body = |code: &str| format!("{start}\n{code}\nplot(close)");
        same_code(
            &body("for i = n to -9000000000000000\n    x = i"),
            &body(""),
        );
    }
    let trade = |code: &str| {
        let body = format!("n = strategy.closedtrades.entry_bar_index(0)\n{code}\nplot(close)");
        program_of("strategy(\"Unused\")", &body)
            .main()
            .code
            .clone()
    };
    assert_eq!(trade("for i = n to 9000000000000000\n    x = i"), trade(""));
}

/// An unused indicator call stays with the calculation of the length that it
/// reads when it runs, so an illegal length still stops the script.
#[test]
fn an_unused_call_still_reads_its_calculated_length() {
    for call in [
        "ta.rsi(close, k)",
        "ta.stdev(close, k)",
        "ta.mom(close, k)",
        "ta.sma(close, f(k))",
    ] {
        let body = format!(
            "f(series int l) => l\nn = input.int(6)\nint k = n / 2\nunused = {call}\nplot(close)"
        );
        for (selected, stopped) in [(6, false), (0, true)] {
            let options = RunOptions {
                inputs: [(0, InputValue::Int(selected))].into(),
                ..RunOptions::default()
            };
            let errors = run_with(&body, &options).runtime_errors;
            let kinds: Vec<_> = errors.iter().map(|error| error.kind).collect();
            let expected = [RuntimeErrorKind::InvalidTaLength];
            assert_eq!(kinds, expected[..usize::from(stopped)], "{call} {selected}");
        }
    }
}

/// The loop would end, but the pass does not follow a value through an array,
/// a field, a request or an indicator that gives back its source.
#[test]
fn a_loop_that_starts_at_an_int_from_elsewhere_stays() {
    for start in [
        "a = array.from(1, 2)\nn = a.get(0)",
        "type T\n    int v\nt = T.new(1)\nn = t.v",
        "n = request.security(syminfo.tickerid, \"1D\", bar_index)",
        "n = ta.valuewhen(close > 0, bar_index, 0)",
    ] {
        let body = |code: &str| format!("{start}\n{code}\nplot(close)");
        let with = instructions(&body("for i = n to 5\n    x = i"));
        assert_ne!(with, instructions(&body("")), "{start}");
    }
}

/// A literal is not text that has to be built.
#[test]
fn an_unused_text_literal_does_not_keep_its_loop() {
    let body = "string s = \"\"\nfor i = 1 to 100000000\n    s := \"abc\"\nplot(close)";
    plots(body, &[&[1.0, 2.0, 3.0, 4.0]]);
    same_code(body, "plot(close)");
}

/// Only what the script plots is used, but the request returns both values.
/// `s` is always 5, but it is used, and so are all its writes.
#[test]
fn a_returned_request_value_and_an_overwritten_value_stay() {
    for body in [
        "f() =>\n    int u = 0\n    for i = 1 to 100000000\n        u += i\n    [close, u]\n[a, b] = request.security(syminfo.tickerid, \"1D\", f())\nplot(a)",
        "int s = 0\nfor i = 1 to 100000000\n    s += i\ns := 5\nplot(s)",
    ] {
        let result = run_program(&program(body), &hours(4), &limited(100_000));
        let kinds: Vec<_> = result.runtime_errors.iter().map(|error| error.kind).collect();
        assert_eq!(kinds, [RuntimeErrorKind::InstructionLimitExceeded], "{body}");
    }
}

/// A bound that reads the input itself keeps its loop, as every direct read
/// of an input stays. A bound that reads a variable does not.
#[test]
fn an_unused_loop_stays_when_its_bound_reads_an_input_directly() {
    let direct = "for i = 1 to input.int(100000000)\n    x = i\nplot(close)";
    let result = run_with(direct, &limited(100_000));
    assert_eq!(
        result.runtime_errors[0].kind,
        RuntimeErrorKind::InstructionLimitExceeded
    );
    plots(
        "n = input.int(100000000)\nfor i = 1 to n\n    x = i\nplot(close)",
        &[&[1.0, 2.0, 3.0, 4.0]],
    );
}

#[test]
fn an_unused_loop_over_an_array_stays() {
    let code = instructions("a = array.from(1, 2)\nfor v in a\n    x = v\nplot(close)");
    assert!(code.contains("ArraySize"), "{code}");
}

#[test]
fn an_unused_input_stays_and_takes_an_override() {
    let program = program("len = input.int(5)\nu = close * len\nplot(close)");
    assert_eq!(program.inputs.len(), 1);
    let code = format!("{:?}", program.main().code);
    assert!(
        code.contains("ReadInput") && !code.contains("F64Mul"),
        "{code}"
    );
    let mut options = RunOptions::default();
    options
        .inputs
        .insert(program.inputs[0].id, InputValue::Int(9));
    let result = run_program(&program, &feed(), &options);
    assert!(result.runtime_errors.is_empty() && result.diagnostics.is_empty());
}

#[test]
fn an_unused_random_draw_still_takes_its_turn() {
    let unused = "r = math.random(0, 1, 7)\nplot(math.random(0, 1, 7))";
    assert_eq!(instructions(unused).matches("MathRandom").count(), 2);
    let used = "r = math.random(0, 1, 7)\nplot(math.random(0, 1, 7))\nplot(r)";
    let run = |body: &str| values(&run_with(body, &RunOptions::default()), 0);
    assert_eq!(run(unused), run(used));
}

#[test]
fn other_work_that_is_not_known_to_be_safe_stays() {
    for (unused, instruction) in [
        (
            "n = input.int(5)\nr = math.round(close, n / 2)",
            "MathRound",
        ),
        ("t = time_close", "TimeClose"),
        ("t = time_close[1]", "TimeClose"),
        ("e = ta.ema(close, 3)", "CallTa"),
        ("s = str.tostring(close)", "StrTostring"),
        (
            "r = request.security(syminfo.tickerid, \"1D\", close)",
            "ReadSecurity",
        ),
        ("a = array.new_int(1)", "ArrayNew"),
        ("l = label.new(bar_index, close)", "RegisterDrawing"),
    ] {
        let code = instructions(&format!("{unused}\nplot(close)"));
        assert!(code.contains(instruction), "{unused}\n{code}");
    }
}

/// One-hour bars from Monday, January 1, 2024, 00:00 UTC.
fn hours(bars: usize) -> MarketData {
    let close: Vec<f64> = (0..bars).map(|bar| (100 + bar * 7 % 13) as f64).collect();
    let mut data = MarketData {
        open: close.clone(),
        high: close.iter().map(|value| value + 1.0).collect(),
        low: close.iter().map(|value| value - 1.0).collect(),
        volume: vec![1.0; bars],
        time: (0..bars as i64)
            .map(|bar| 1_704_067_200_000 + bar * 3_600_000)
            .collect(),
        timeframe: "60".into(),
        close,
        ..MarketData::default()
    };
    data.syminfo.session_hours = "24x7".into();
    data
}

const REQUEST: &str = "plot(request.security(syminfo.tickerid, \"240\", f(close)))";

#[test]
fn unused_code_in_a_requested_expression_does_not_run() {
    let run = |body: &str| run_program(&program(body), &hours(24), &RunOptions::default());
    let state = "var float t = 0\n    t += x";
    let with = run(&format!(
        "f(x) =>\n    {state}\n    int k = 0\n    for i = 1 to 100000000\n        k += i\n    t\n{REQUEST}"
    ));
    let without = run(&format!("f(x) =>\n    {state}\n    t\n{REQUEST}"));
    assert!(with.runtime_errors.is_empty(), "{:?}", with.runtime_errors);
    assert_eq!(values(&with, 0), values(&without, 0));
    assert!(values(&with, 0)
        .iter()
        .any(|value| matches!(value, Value::Float(_))));
}

/// A request that reads its bars' closing times needs them, used or not.
#[test]
fn an_unused_close_time_in_a_request_still_reports_unknown_closing_times() {
    let mut data = hours(24);
    data.syminfo.timezone = "America/New_York".into();
    for read in ["time_close + 1", "time_close[1]"] {
        let body = format!(
            "f(x) =>\n    unused = {read}\n    var float t = 0\n    t += x\n    t\n{REQUEST}"
        );
        let result = run_program(&program(&body), &data, &RunOptions::default());
        let [error] = result.runtime_errors.as_slice() else {
            panic!("{body}\n{:?}", result.runtime_errors);
        };
        assert_eq!(error.kind, RuntimeErrorKind::Unsupported, "{error:?}");
        assert!(error.message.contains("time_close"), "{error:?}");
    }
    let chart = program("unused = time_close + 1\nplot(close)");
    let result = run_program(&chart, &data, &RunOptions::default());
    assert!(result.runtime_errors.is_empty());
}

#[test]
fn live_ticks_give_the_same_results_without_the_unused_code() {
    let body = |unused: &str| {
        format!("var int n = 0\nvarip int v = 0\nn += 1\nv += 1\n{unused}\nif close > 3\n    alert(\"up\")\nplot(n)\nplot(v)")
    };
    let tick = |bar_index: usize, close: f64, is_bar_close: bool| Tick {
        bar_index,
        open: 2.0,
        high: 5.0,
        low: 0.0,
        close,
        volume: 1.0,
        time: bar_index as i64 * 60_000,
        trading_day: None,
        time_now: None,
        is_bar_close,
        standard_ohlc: None,
    };
    let options = RunOptions {
        realtime: Some(RealtimeSim {
            ticks: vec![
                tick(3, 3.5, false),
                tick(3, 2.5, false),
                tick(3, 4.0, true),
                tick(4, 1.0, false),
                tick(4, 6.0, true),
            ],
        }),
        realtime_trace: true,
        ..RunOptions::default()
    };
    let with = program(&body(
        "var float u = 0\nvarip float w = 0\nu += close\nw += close\nfor i = 1 to 100000000\n    x = i * w",
    ));
    let without = program(&body(""));
    let outcome = |result: RunResult| {
        json!([
            result.plots,
            result.alerts,
            result.runtime_errors,
            result.realtime_trace
        ])
    };
    let expected = outcome(run_program(&without, &feed(), &options));
    assert_eq!(outcome(run_program(&with, &feed(), &options)), expected);
    let prepared = PreparedProgram::new(with.clone()).expect("a valid program");
    assert_eq!(
        outcome(prepared.run_profiled(&feed(), &options, None)),
        expected
    );
    let stored: Program = serde_json::from_str(&serde_json::to_string(&with).unwrap()).unwrap();
    assert_eq!(outcome(run_program(&stored, &feed(), &options)), expected);
}

#[test]
fn a_profile_has_no_rows_for_removed_code() {
    let options = RunOptions {
        profile: true,
        ..RunOptions::default()
    };
    let result = run_with("x = close * 2\nplot(close)", &options);
    let profile = result.profile.expect("a profile");
    let rows = program("plot(close)").main().code.len();
    assert_eq!(profile.count, vec![4.0; rows]);
    assert_eq!(profile.units, vec![4.0; rows]);
}
