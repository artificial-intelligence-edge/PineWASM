//! A loop used as a value gives what the last statement of its body gave in
//! the latest iteration that ran it:
//! <https://www.tradingview.com/pine-script-docs/language/loops/#keywords-and-return-expressions>.

use pinewasm_compiler::{
    compile, compile_and_run, CompileOptions, MarketData, RunOptions, RunResult, RuntimeErrorKind,
    Value,
};

const BARS: usize = 4;

fn script(body: &str) -> String {
    format!("//@version=6\nindicator(\"Loop values\")\n{body}\n")
}

fn run_with(body: &str, options: &RunOptions) -> RunResult {
    let close = vec![10.0, 12.0, 15.0, 11.0];
    let market = MarketData {
        open: close.clone(),
        high: close.iter().map(|v| v + 1.0).collect(),
        low: close.iter().map(|v| v - 1.0).collect(),
        volume: vec![100.0; BARS],
        time: (0..BARS as i64)
            .map(|i| 1_700_000_000_000 + i * 60_000)
            .collect(),
        timeframe: "1".into(),
        close,
        ..MarketData::default()
    };
    let result = compile_and_run(&script(body), &market, CompileOptions::default(), options);
    assert!(
        result.compile.as_ref().is_some_and(|r| r.success),
        "{body}\n{:?}",
        result.diagnostics
    );
    result
}

fn plots(body: &str) -> Vec<Vec<Value>> {
    let result = run_with(body, &RunOptions::default());
    assert!(
        result.runtime_errors.is_empty(),
        "{body}\n{:?}",
        result.runtime_errors
    );
    assert_eq!(result.bars_executed as usize, BARS);
    result.plots.into_iter().map(|plot| plot.values).collect()
}

fn every_bar(body: &str, expected: &[f64]) {
    let expected: Vec<_> = expected
        .iter()
        .map(|v| vec![Value::Float(*v); BARS])
        .collect();
    assert_eq!(plots(body), expected, "{body}");
}

fn first_error(body: &str) -> (String, String) {
    let compiled = compile(&script(body), CompileOptions::default());
    assert!(!compiled.success, "{body}");
    let error = compiled.diagnostics.iter().find(|d| d.is_error()).unwrap();
    (error.code.clone().unwrap(), error.message.clone())
}

#[test]
fn every_kind_of_loop_gives_the_value_of_its_last_iteration() {
    every_bar("x = for i = 0 to 2\n    i * 3\nplot(x)", &[6.0]);
    every_bar(
        "i = 0\nx = while i < 3\n    i += 1\n    i * 3\nplot(x)",
        &[9.0],
    );
    every_bar(
        "x = for v in array.from(1, 2, 3)\n    v * 3\nplot(x)",
        &[9.0],
    );
    every_bar(
        "x = for [i, v] in array.from(5, 7)\n    i * 10 + v\nplot(x)",
        &[17.0],
    );
    every_bar(
        "m = matrix.new<float>(2, 3, 4.0)\nx = for row in m\n    row\ny = for [i, row] in m\n    i + row.sum()\nplot(x.sum())\nplot(y)",
        &[12.0, 13.0],
    );
    every_bar(
        "m = map.new<string, float>()\nm.put(\"a\", 2.0)\nm.put(\"b\", 5.0)\nx = for [k, v] in m\n    k + str.tostring(v)\nplot(x == \"b5\" ? 1 : 0)",
        &[1.0],
    );
    // Counting down, and by more than one.
    every_bar("x = for i = 9 to 2 by 3\n    i\nplot(x)", &[3.0]);
}

#[test]
fn a_loop_gives_a_tuple() {
    every_bar(
        "[a, b] = for i = 0 to 2\n    [i, 2 * i]\nplot(a)\nplot(b)",
        &[2.0, 4.0],
    );
    every_bar(
        "i = 0\n[a, b] = while i < 3\n    i += 1\n    [i, i == 3]\nplot(a)\nplot(b ? 1 : 0)",
        &[3.0, 1.0],
    );
    every_bar(
        "[a, b] = for [i, v] in array.from(5, 7)\n    [i, str.tostring(v)]\nplot(a)\nplot(b == \"7\" ? 1 : 0)",
        &[1.0, 1.0],
    );
    every_bar(
        "f(n) =>\n    for i = 0 to n\n        [i, 2 * i]\n[a, b] = f(1)\n[c, d] = f(4)\nplot(a + b)\nplot(c + d)",
        &[3.0, 12.0],
    );
    every_bar(
        "[a, b] = for v in array.new_int()\n    [v, true]\nplot(na(a) ? 1 : 0)\nplot(b == false ? 1 : 0)",
        &[1.0, 1.0],
    );
}

#[test]
fn a_loop_gives_any_type_that_a_variable_can_hold() {
    every_bar(
        "x = for i = 0 to 2\n    color.rgb(i, 0, 0)\nplot(color.r(x))",
        &[2.0],
    );
    every_bar(
        "type P\n    int a = 1\nx = for i = 0 to 2\n    P.new(i)\nplot(x.a)",
        &[2.0],
    );
    every_bar(
        "enum E\n    a\n    b\nx = for i = 1 to 3\n    i == 3 ? E.b : E.a\nplot(x == E.b ? 1 : 0)",
        &[1.0],
    );
    every_bar(
        "x = for i = 1 to 3\n    array.new_int(i, i)\nplot(x.sum())",
        &[9.0],
    );
    every_bar(
        "x = for i = 0 to 2\n    label.new(bar_index, i)\nplot(x.get_y())",
        &[2.0],
    );
}

#[test]
fn without_a_finished_value_the_result_is_missing() {
    let na = "\nplot(na(x) ? 1 : 0)";
    for looped in [
        "x = for v in array.new_float()\n    v",
        "x = for i = 0 to int(na)\n    i",
        "x = while close < 0\n    1",
        "x = for i = 0 to 9\n    if i == 0\n        break\n    i",
        "x = for i = 0 to 9\n    if i >= 0\n        continue\n    i",
        "m = map.new<string, float>()\nx = for [k, v] in m\n    v",
        "x = for i = 0 to 2\n    if i > 5\n        i",
        // The inner loop is the value, and in the last iteration it has none.
        "x = for i = 1 to 3\n    for v in (i == 3 ? array.new_int() : array.from(i))\n        v",
        "float x = for i = 0 to 2\n    na",
        "x = for v in array.new_int()\n    label.new(bar_index, v)",
    ] {
        every_bar(&format!("{looped}{na}"), &[1.0]);
    }
    // A bool cannot be missing.
    for looped in [
        "x = for v in array.new_int()\n    v > 1",
        "f() =>\n    for v in array.new_int()\n        v > 1\nx = f()",
        "f() =>\n    for i = 0 to 2\n        if i == 0\n            break\n        i > 1\nx = f()",
    ] {
        every_bar(
            &format!(
                "{looped}\nplot(x == false ? 1 : 0)\nplot(str.tostring(x) == \"false\" ? 1 : 0)"
            ),
            &[1.0, 1.0],
        );
    }
}

/// A loop that gives no string gives `na`, as an unmatched `switch` does. Only an
/// omitted `else` in its body gives empty text.
#[test]
fn a_string_loop_without_a_value_is_unavailable_and_not_empty() {
    let shown = "\nplot(na(x) ? 1 : 0)\nplot(x == \"\" ? 1 : 0)";
    for (looped, empty) in [
        ("x = for v in array.new_string()\n    v", 0.0),
        ("[x, y] = for v in array.new_string()\n    [v, 1]", 0.0),
        ("string x = for i = 0 to 2\n    na", 0.0),
        ("x = for i = 0 to 2\n    if i > 5\n        \"a\"", 1.0),
        (
            "[x, y] = for i = 0 to 2\n    if i > 5\n        [\"a\", 1]",
            1.0,
        ),
        ("x = for i = 0 to 2\n    string s = na", 1.0),
    ] {
        every_bar(&format!("{looped}{shown}"), &[1.0, empty]);
    }
}

#[test]
fn break_and_continue_keep_the_latest_value() {
    every_bar(
        "x = for i = 0 to 9\n    if i == 4\n        break\n    i\nplot(x)",
        &[3.0],
    );
    every_bar(
        "x = for i = 0 to 5\n    if i > 3\n        continue\n    i\nplot(x)",
        &[3.0],
    );
    // The value belongs to the outer loop, and the `break` to the inner one.
    every_bar(
        "x = for i = 1 to 3\n    for j = 1 to 9\n        if j == 3\n            break\n        i * 10 + j\nplot(x)",
        &[32.0],
    );
    every_bar(
        "s = \"\"\nx = for n in array.from(1, 5, 2, -3, 14, 7, 9, 8, 15, 12)\n    if n == 8\n        break\n    else if n % 2 == 0\n        continue\n    s += str.tostring(n) + \", \"\nplot(x == \"1, 5, -3, 7, 9, \" ? 1 : 0)",
        &[1.0],
    );
}

#[test]
fn the_last_statement_may_be_an_assignment_or_a_structure() {
    every_bar(
        "x = for i = 0 to 5\n    y = i * 2\ns = 0\nz = for i = 0 to 5\n    s += i\nplot(x)\nplot(z)",
        &[10.0, 15.0],
    );
    every_bar(
        "x = for i = 0 to 5\n    if i < 3\n        i\n    else\n        i + 0.5\nplot(x)",
        &[5.5],
    );
    every_bar(
        "x = for i = 0 to 5\n    switch i\n        5 => \"five\"\n        => \"other\"\nplot(x == \"five\" ? 1 : 0)",
        &[1.0],
    );
    every_bar(
        "x = for i = 1 to 3\n    y = for j = 1 to 2\n        i * 10 + j\n    y + 100\nplot(x)",
        &[132.0],
    );
}

#[test]
fn a_loop_ends_a_function_or_a_branch() {
    every_bar(
        "f(n) =>\n    i = 0\n    while i < n\n        i += 1\n        i * 3\ng(a) =>\n    for v in a\n        v * 3\nplot(f(4))\nplot(f(2))\nplot(g(array.from(1, 4)))",
        &[12.0, 6.0, 12.0],
    );
    let expected = vec![vec![
        Value::Float(-1.5),
        Value::Float(3.0),
        Value::Float(3.0),
        Value::Float(-1.5),
    ]];
    for body in [
        "x = if close > 11\n    i = 0\n    while i < 3\n        i += 1\n        i\nelse\n    -1.5\nplot(x)",
        "x = switch\n    close > 11 =>\n        for v in array.from(1, 3)\n            v\n    => -1.5\nplot(x)",
    ] {
        assert_eq!(plots(body), expected, "{body}");
    }
}

#[test]
fn the_result_joins_the_type_of_its_variable_and_is_a_series() {
    every_bar(
        "float x = for i = 0 to 2\n    i\nfloat y = 1.5\ny := for i = 0 to 2\n    i\nz = 1.5\nz += for i = 0 to 2\n    i\nplot(x / 4)\nplot(y / 4)\nplot(z)",
        &[0.5, 0.5, 3.5],
    );
    assert_eq!(
        plots("x = for i = 0 to 2\n    close * i\nplot(x[1])\nplot(ta.sma(x, 2))"),
        [
            [f64::NAN, 20.0, 24.0, 30.0].map(Value::Float).to_vec(),
            [f64::NAN, 22.0, 27.0, 26.0].map(Value::Float).to_vec(),
        ]
        .map(|plot| plot
            .into_iter()
            .map(|v| match v {
                Value::Float(v) if v.is_nan() => Value::Na,
                v => v,
            })
            .collect::<Vec<_>>())
    );
    for (body, code) in [
        ("string x = for i = 0 to 2\n    i", "E0226"),
        ("simple int x = for i = 0 to 2\n    i", "E0226"),
        ("x = \"a\"\nx := for i = 0 to 2\n    i", "E0218"),
        ("x = for i = 0 to 2\n    3\nplot(ta.ema(close, x))", "E0219"),
        (
            "var k = 3\nk := for i = 0 to 2\n    3\nplot(ta.ema(close, k))",
            "E0219",
        ),
        ("[a, b] = for i = 0 to 2\n    i", "E0225"),
        ("x = for i = 0 to 2\n    [i, i]", "E0212"),
        ("x = for i = 0 to 2\n    y = i\n    y\nplot(y)", "E0201"),
        ("x = for i = 0 to 2\n    i = 4\n    i", "E0211"),
        ("x = for i = 0 to 2\n    na", "E0220"),
        ("[a, b] = for i = 0 to 2\n    [i, na]", "E0220"),
        ("x = for i = 0 to 2\n    ta.ema(close, 2)", "E0222"),
    ] {
        assert_eq!(first_error(body).0, code, "{body}");
    }
}

/// The manual: such a loop "ends immediately after its first iteration".
#[test]
fn a_loop_that_initializes_a_var_ends_after_one_iteration() {
    every_bar("var x = for i = 1 to 5\n    i\nplot(x)", &[1.0]);
    every_bar("varip x = for i = 1 to 5\n    i\nplot(x)", &[1.0]);
    every_bar("var x = for v in array.from(7, 8)\n    v\nplot(x)", &[7.0]);
    every_bar(
        "var n = array.new_int()\nadd(v) =>\n    n.push(v)\n    v\nvar i = 0\nvar x = while i < 5\n    i += 1\n    add(i)\nplot(x)\nplot(n.size())",
        &[1.0, 1.0],
    );
    // `continue` ends the first iteration as well.
    every_bar(
        "var x = for i = 1 to 5\n    if i < 3\n        continue\n    i\nplot(na(x) ? 1 : 0)",
        &[1.0],
    );
    // A loop in the body runs to its end.
    every_bar(
        "var x = for i = 1 to 5\n    for j = 1 to 4\n        if j == 2\n            continue\n        i * 10 + j\nplot(x)",
        &[14.0],
    );
    // The two ways that the manual gives to run every iteration.
    every_bar("var x = 0\nx := for i = 1 to 5\n    i\nplot(x)", &[5.0]);
    every_bar(
        "f() =>\n    for i = 1 to 5\n        i\nvar x = f()\nplot(x)",
        &[5.0],
    );
    // This loop is a branch of the initializer, not the initializer.
    every_bar(
        "var x = if close > 0\n    for i = 1 to 5\n        i\nplot(x)",
        &[5.0],
    );
}

#[test]
fn every_effect_runs_once_per_iteration() {
    every_bar(
        "n = array.new_int()\nx = for i = 0 to 2\n    n.push(i)\n    n.size()\nplot(x)\nplot(n.size())",
        &[3.0, 3.0],
    );
    // The start once, the end before each of four checks.
    every_bar(
        "n = array.new_int()\ng(v) =>\n    n.push(v)\n    v\nx = for i = g(0) to g(2)\n    i\nplot(x)\nplot(n.size())",
        &[2.0, 5.0],
    );
    every_bar(
        "n = array.new_int()\na() =>\n    n.push(0)\n    array.from(1, 2, 3)\n[x, y] = for v in a()\n    [v, n.size()]\nplot(x)\nplot(y)\nplot(n.size())",
        &[3.0, 1.0, 1.0],
    );
}

#[test]
fn a_body_without_a_value_is_refused() {
    for body in [
        "x = for i = 0 to 5\n    i\n    break",
        "x = for i = 0 to 5\n    _ = i",
        "x = for i = 0 to 5\n    once\n        int z = 1",
        "x = for i = 0 to 5\n    [a, b] = [i, i]",
        "q = array.new_int()\nx = for i = 0 to 5\n    q.push(i)",
        "q = array.new_int()\n[x, y] = for i = 0 to 5\n    [q.push(i), i]",
        "i = 0\nx = while i < 5\n    i += 1\n    if i > 3\n        break\n    else\n        i",
        "q = array.new_int()\nf() =>\n    for v in q\n        q.clear()\nx = f()",
    ] {
        assert_eq!(first_error(body).0, "E0227", "{body}");
    }
    assert_eq!(
        first_error("x = for i = 0 to 5\n    log.info(\"a\")").0,
        "E0212"
    );
    // The same bodies stand in a loop whose value nothing uses.
    every_bar(
        "q = array.new_int()\nf() =>\n    for i = 0 to 5\n        q.push(i)\nf()\nfor i = 0 to 5\n    if i > 3\n        break\n    else\n        i\nplot(q.size())",
        &[6.0],
    );
}

#[test]
fn a_type_without_a_missing_value_is_refused() {
    for body in [
        "p = plot(close)\nx = for i = 0 to 2\n    p",
        "p = hline(1)\nx = for i = 0 to 2\n    p",
        "x = for i = 0 to 2\n    text.format_bold",
        "x = for i = 0 to 2\n    display.all",
        "x = while false\n    plot.style_line",
        "x = for i = 0 to 2\n    hline.style_solid",
        "x = while false\n    backadjustment.on",
        "x = for i = 0 to 2\n    settlement_as_close.off",
        "f() =>\n    for v in array.from(1)\n        [v, plot.style_line]\n[a, b] = f()",
        "p = plot(close)\nf() =>\n    for i = 0 to 2\n        [i, p]\n[a, b] = f()",
    ] {
        let (code, message) = first_error(&format!("{body}\nplot(open)"));
        assert_eq!(code, "E0220", "{body}");
        assert!(message.starts_with("a loop cannot return a"), "{message}");
    }
}

#[test]
fn the_work_and_memory_limits_hold() {
    let options = RunOptions {
        max_instructions_per_bar: 100_000,
        max_collection_elements: 1_000,
        ..RunOptions::default()
    };
    for (body, kind) in [
        (
            "x = while true\n    1\nplot(x)",
            RuntimeErrorKind::InstructionLimitExceeded,
        ),
        (
            "x = for i = 0 to 1000\n    array.new_int(100, i)\nplot(x.size())",
            RuntimeErrorKind::CollectionLimitExceeded,
        ),
    ] {
        let result = run_with(body, &options);
        assert_eq!(result.runtime_errors.len(), 1, "{body}");
        assert_eq!(result.runtime_errors[0].kind, kind, "{body}");
    }
}

#[test]
fn a_request_uses_the_value_of_a_loop() {
    let expected = vec![[20.0, 24.0, 30.0, 22.0].map(Value::Float).to_vec()];
    for body in [
        "x = for i = 0 to 2\n    close * i\nplot(request.security(syminfo.tickerid, timeframe.period, x))",
        "f() =>\n    x = for i = 0 to 2\n        close * i\n    x\nplot(request.security(syminfo.tickerid, timeframe.period, f()))",
    ] {
        assert_eq!(plots(body), expected, "{body}");
    }
}

#[test]
fn a_missing_loop_value_beside_another_branch_needs_a_written_type() {
    let body = |element: &str| {
        format!("[a, b] = if close > 0\n    for i = 0 to 1\n        [i, {element}]\nelse\n    [3, 4]\nplot(a)\nplot(na(b) ? 1 : 0)")
    };
    assert_eq!(first_error(&body("na")).0, "E0220");
    let values = plots(&body("int(na)"));
    assert_eq!(values[0].last(), Some(&Value::Float(1.0)));
    assert_eq!(values[1].last(), Some(&Value::Float(1.0)));
}
