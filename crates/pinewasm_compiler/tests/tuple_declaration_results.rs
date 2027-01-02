//! A block that ends in a tuple declaration, `[a, b] = f()`, gives that tuple as
//! its value, as a block that ends in `x = f()` gives `x`. In a local block, a
//! tuple that nothing reads is computed and dropped with a warning.

use pinewasm_compiler::{
    compile_and_run_with_libraries, CompileOptions, MarketData, RunOptions, RunResult, Value,
};

const CLOSE: [f64; 5] = [10.0, 14.0, 9.0, 16.0, 20.0];

const HEADER: &str = "//@version=6\nindicator(\"Results\")\n\
    g(x) => [x, x * 2]\n\
    up = close > 12\n";

fn run_with_libraries(body: &str, libraries: &[(String, String)]) -> RunResult {
    let close = CLOSE.to_vec();
    let market = MarketData {
        open: close.iter().map(|c| c - 1.0).collect(),
        high: close.iter().map(|c| c + 2.0).collect(),
        low: close.iter().map(|c| c - 3.0).collect(),
        volume: vec![1.0; close.len()],
        close,
        ..MarketData::default()
    };
    compile_and_run_with_libraries(
        &format!("{HEADER}{body}"),
        libraries,
        &market,
        CompileOptions::default(),
        &RunOptions::default(),
    )
}

fn run(body: &str) -> RunResult {
    run_with_libraries(body, &[])
}

/// The codes of the messages, in order.
fn codes(result: &RunResult) -> Vec<&str> {
    let codes = result.diagnostics.iter();
    codes.map(|d| d.code.as_deref().unwrap_or("none")).collect()
}

fn plots(body: &str, result: &RunResult) -> Vec<Vec<Option<f64>>> {
    assert!(
        result.compile.as_ref().is_some_and(|c| c.success),
        "{body}\n{:?}",
        result.diagnostics
    );
    assert!(
        result.runtime_errors.is_empty(),
        "{body}\n{:?}",
        result.runtime_errors
    );
    let number = |value: &Value| match value {
        Value::Na => None,
        Value::Int(v) => Some(*v as f64),
        Value::Float(v) => Some(*v),
        other => panic!("unexpected plot value {other:?}"),
    };
    let series = result.plots.iter();
    series
        .map(|plot| plot.values.iter().map(number).collect())
        .collect()
}

/// The script compiles without a message and plots `first` and `second`.
fn gives(body: &str, first: [Option<f64>; 5], second: [Option<f64>; 5]) {
    let result = run(&format!("{body}plot(u)\nplot(v)\n"));
    assert_eq!(plots(body, &result), [first, second], "{body}");
    assert_eq!(codes(&result), [""; 0], "{body}");
}

fn refused(body: &str, code: &str, message: &str) {
    let result = run(body);
    let errors: Vec<_> = result.diagnostics.iter().filter(|d| d.is_error()).collect();
    assert_eq!(errors.len(), 1, "{body}\n{errors:?}");
    assert_eq!(errors[0].code.as_deref(), Some(code), "{body}");
    assert!(errors[0].message.contains(message), "{body}\n{errors:?}");
}

fn each(value: impl Fn(f64) -> f64) -> [Option<f64>; 5] {
    CLOSE.map(|close| Some(value(close)))
}

#[test]
fn a_function_gives_the_tuple_that_it_declares_last() {
    for function in [
        "f(x) =>\n    [a, b] = g(x)\n",
        "f(x) => [a, b] = g(x)\n",
        "f(x) =>\n    y = x + 1\n    z = y - 1\n    [a, b] = g(z)\n",
        // A target can have the name of a parameter.
        "f(x) =>\n    [x, b] = g(x)\n",
        "h(x) =>\n    [a, b] = g(x)\nf(x) => h(x)\n",
        "h(x) =>\n    [a, b] = g(x)\nf(x) =>\n    [a, b] = h(x)\n",
        "method m(float x) =>\n    [a, b] = g(x)\nf(x) =>\n    [a, b] = x.m()\n",
    ] {
        gives(
            &format!("{function}[u, v] = f(close)\n"),
            each(|c| c),
            each(|c| c * 2.0),
        );
    }
}

#[test]
fn the_right_side_can_be_any_tuple() {
    // The bands of a window of two bars: the middle and two deviations.
    let window = |bar: usize| f64::midpoint(CLOSE[bar], CLOSE[bar - 1]);
    let half = |bar: usize| (CLOSE[bar] - CLOSE[bar - 1]).abs() / 2.0;
    let result = run(
        "f() =>\n    [middle, upper, _] = ta.bb(close, 2, 2)\n[u, v, w] = f()\n\
         plot(u)\nplot(v)\nplot(w)\n",
    );
    let bands = plots("ta.bb", &result);
    for band in &bands {
        assert_eq!(band[0], None);
    }
    for bar in 1..CLOSE.len() {
        for (band, sign) in bands.iter().zip([0.0, 2.0, -2.0]) {
            let expected = window(bar) + sign * half(bar);
            assert!((band[bar].unwrap() - expected).abs() < 1e-9, "{bar}");
        }
    }
    gives(
        "f() =>\n    [a, b] = request.security(syminfo.tickerid, \"1D\", [high, low])\n[u, v] = f()\n",
        each(|c| c + 2.0),
        each(|c| c - 3.0),
    );
    gives(
        "f() =>\n    [a, b] = if up\n        [close, 1]\n    else\n        [na, 2]\n[u, v] = f()\n",
        [None, Some(14.0), None, Some(16.0), Some(20.0)],
        [2.0, 1.0, 2.0, 1.0, 1.0].map(Some),
    );
}

#[test]
fn a_request_can_use_such_a_function() {
    gives(
        "f(x) =>\n    [a, _] = g(x)\n[u, v] = request.security(syminfo.tickerid, \"1D\", f(high))\n",
        each(|c| c + 2.0),
        each(|c| (c + 2.0) * 2.0),
    );
}

/// The value of an item that is called `_` is part of the result.
#[test]
fn an_unnamed_item_keeps_its_value() {
    for targets in ["_, b", "a, _", "_, _"] {
        for body in [
            format!("f(x) =>\n    [{targets}] = g(x)\n[u, v] = f(close)\n"),
            format!("[u, v] = for i = 0 to 2\n    [{targets}] = g(close)\n"),
        ] {
            gives(&body, each(|c| c), each(|c| c * 2.0));
        }
    }
    // It still cannot be read by its name.
    refused(
        "f(x) =>\n    [_, b] = g(x)\n    b + _\nplot(f(close))\n",
        "E0201",
        "`_` cannot be read",
    );
}

/// An item can be a call without a value. It runs, and the result passes the
/// item on without a value, as a plain tuple does.
#[test]
fn an_item_without_a_value_is_passed_on() {
    for target in ["_", "a"] {
        gives(
            &format!(
                "var calls = array.new_float()\nadd(x) => [calls.push(x), x]\n\
                 f(x) =>\n    [{target}, b] = add(x)\n[_, u] = f(close)\nv = calls.size()\n"
            ),
            each(|c| c),
            [1.0, 2.0, 3.0, 4.0, 5.0].map(Some),
        );
    }
}

#[test]
fn each_call_and_each_item_keeps_its_own_history() {
    gives(
        "f(x) =>\n    var total = 0.0\n    total += x\n    [a, _] = g(total)\n\
         [u, _] = f(close)\n[_, w] = f(1)\nv = w[1]\n",
        [10.0, 24.0, 33.0, 49.0, 69.0].map(Some),
        [None, Some(2.0), Some(4.0), Some(6.0), Some(8.0)],
    );
}

#[test]
fn branches_and_arms_mix_with_plain_tuples() {
    let first = CLOSE.map(|c| Some(if c > 12.0 { c } else { 1.0 }));
    let second = CLOSE.map(|c| Some(if c > 12.0 { c * 2.0 } else { 2.5 }));
    for value in [
        "if up\n    [a, b] = g(close)\nelse\n    [1, 2.5]\n",
        "if not up\n    [1, 2.5]\nelse\n    [a, b] = g(close)\n",
        "if close > 18\n    [a, b] = g(close)\nelse if up\n    [_, c] = g(close)\nelse\n    [1, 2.5]\n",
        "if up\n    if close > 15\n        [a, b] = g(close)\n    else\n        [close, close * 2]\nelse\n    [1, 2.5]\n",
        "switch\n    up =>\n        [a, b] = g(close)\n    => [1, 2.5]\n",
        "switch\n    up => [a, b] = g(close)\n    => [1, 2.5]\n",
        "switch up\n    false => [1, 2.5]\n    true =>\n        [a, b] = g(close)\n",
    ] {
        gives(&format!("[u, v] = {value}"), first, second);
        let inner = value.trim_end().replace('\n', "\n    ");
        gives(
            &format!("f() =>\n    {inner}\n[u, v] = f()\n"),
            first,
            second,
        );
    }
    // No branch runs.
    gives(
        "[u, v] = if up\n    [a, b] = g(close)\n",
        CLOSE.map(|c| (c > 12.0).then_some(c)),
        CLOSE.map(|c| (c > 12.0).then_some(c * 2.0)),
    );
}

#[test]
fn a_loop_gives_the_tuple_of_its_last_iteration() {
    for (before, header, step) in [
        ("", "for i = 1 to 3", ""),
        ("", "for i in array.from(1, 2, 3)", ""),
        ("int i = 0\n", "while i < 3", "    i += 1\n"),
    ] {
        gives(
            &format!("{before}[u, v] = {header}\n{step}    [a, b] = g(i)\n"),
            [Some(3.0); 5],
            [Some(6.0); 5],
        );
    }
    gives(
        "[u, v] = for i in array.new_int()\n    [a, b] = g(i)\n",
        [None; 5],
        [None; 5],
    );
}

#[test]
fn library_functions_and_methods_give_their_last_tuple() {
    let library = "//@version=6\nlibrary(\"Pair\")\n\
        g(float x) => [x, x * 2]\n\
        export pair(float x) =>\n    [a, b] = g(x)\n\
        export method halves(float x) =>\n    y = x / 2\n    [_, b] = g(y)\n";
    let libraries = [("t/Pair/1".to_string(), library.to_string())];
    let body = "import t/Pair/1 as p\n[a, b] = p.pair(close)\n[c, d] = close.halves()\n\
                plot(a)\nplot(b)\nplot(c)\nplot(d)\n";
    let result = run_with_libraries(body, &libraries);
    assert_eq!(
        plots(body, &result),
        [
            each(|c| c),
            each(|c| c * 2.0),
            each(|c| c / 2.0),
            each(|c| c)
        ]
    );
    assert_eq!(codes(&result), [""; 0]);
}

#[test]
fn the_items_are_checked_like_those_of_a_plain_tuple() {
    refused(
        "f(x) =>\n    [a, b] = g(x)\n[u, v, w] = f(close)\n",
        "E0225",
        "3 target(s), but the value is a 2-tuple",
    );
    refused(
        "f(x) =>\n    [a, b, c] = g(x)\n[u, v, w] = f(close)\n",
        "E0225",
        "3 target(s), but the value is a 2-tuple",
    );
    refused(
        "f(x) =>\n    [a, b] = g(x)\nplot(f(close))\n",
        "E0225",
        "`f` returns a tuple",
    );
    refused(
        "[u, v] = if up\n    [a, b] = g(close)\nelse\n    [1, 2, 3]\n",
        "E0225",
        "tuples of different sizes",
    );
    refused(
        "[u, v] = if up\n    [a, b] = g(close)\nelse\n    [1, \"two\"]\n",
        "E0207",
        "components have mismatched types",
    );
    refused(
        "[u, v] = if up\n    [a, b] = g(close)\nelse\n    close\n",
        "E0225",
        "must all return tuples",
    );
    refused(
        "f(x) =>\n    a = x\n    [a, b] = g(x)\n[u, v] = f(close)\n",
        "E0211",
        "`a` is already declared",
    );
}

/// A tuple declaration has always been allowed where nothing reads its value.
#[test]
fn an_unread_declaration_stays_silent() {
    for body in [
        "if up\n    [a, b] = g(close)\n",
        "for i = 0 to 2\n    [a, b] = g(i)\n",
        "f(x) =>\n    [a, b] = g(x)\nf(close)\n",
        "f(x) =>\n    if x > 12\n        log.info(\"up\")\n    else\n        [a, b] = g(x)\nf(close)\n",
    ] {
        let result = run(&format!("{body}plot(close)\n"));
        assert_eq!(plots(body, &result), [each(|c| c)], "{body}");
        assert_eq!(codes(&result), [""; 0], "{body}");
    }
}

/// In a helper that is called as a statement, a last tuple declaration gives an
/// `na` of another branch its type. It is not compared with the other branches.
#[test]
fn a_declaration_gives_an_na_of_another_branch_its_type() {
    let helpers = "k(x) => [x, na]\nthree(x) => [x, x, x]\nflag(x) => [x, x > 1]\n\
        add(x) => [x, array.new_float().push(x)]\n\
        h(x) =>\n    if x > 15\n        for i = 0 to 1\n            i\n    else\n        [a, b] = g(x)\n";
    let call = |branches: &str| format!("{helpers}f(x) =>\n{branches}f(close)\n");
    for branches in [
        "    if x > 12\n        [a, b] = g(x)\n    else\n        k(x)\n",
        "    if x > 12\n        k(x)\n    else\n        [_, _] = g(x)\n",
        "    if x > 15\n        for i = 0 to 1\n            g(x)\n    else if x > 12\n        [a, b] = g(x)\n    else\n        [x, na]\n",
        "    switch\n        x > 15 => k(x)\n        x > 12 => [a, b] = g(x)\n        => k(x)\n",
        // The size of this declaration does not fit, the next one gives the type.
        "    switch\n        x > 15 => [a, b, c] = three(x)\n        x > 12 => [a, b] = g(x)\n        => k(x)\n",
        // The declaration is in a helper that the branch calls.
        "    if x > 12\n        h(x)\n    else\n        k(x)\n",
        "    if x > 12\n        [a, b] = add(x)\n    else\n        k(x)\n",
        // Accepted without an `na` too, whatever the declaration holds.
        "    if x > 12\n        [a, b, c] = three(x)\n    else\n        g(x)\n",
        "    if x > 12\n        [a, b] = flag(x)\n    else\n        g(x)\n",
    ] {
        let body = call(branches);
        let result = run(&format!("{body}plot(close)\n"));
        assert_eq!(plots(&body, &result), [each(|c| c)], "{body}");
        assert_eq!(codes(&result), [""; 0], "{body}");
    }
    for branches in [
        "    if x > 12\n        [a, b, c] = three(x)\n    else\n        k(x)\n",
        // An `na` is no `bool`.
        "    if x > 12\n        [a, b] = flag(x)\n    else\n        k(x)\n",
    ] {
        refused(&call(branches), "E0220", "`na` has no type");
    }
    // A declaration that fails for a reason of its own gives no second error.
    refused(
        &call("    if x > 12\n        [a, b] = missing(x)\n    else\n        k(x)\n"),
        "E0202",
        "missing",
    );
    // The branches that are compared still have to agree.
    refused(
        &call("    switch\n        x > 15 => [a, b] = g(x)\n        x > 12 => three(x)\n        => k(x)\n"),
        "E0225",
        "tuples of different sizes",
    );
}

/// The last tuple of a helper that is called as a statement does not warn. Its
/// branches have to agree, unless one of them ends in a loop.
#[test]
fn the_last_tuple_of_a_helper_called_as_a_statement_stays_silent() {
    for function in [
        "f(x) =>\n    [x, 1]\n",
        "f(x) =>\n    if x > 12\n        [x, 1]\n",
        "f(x) =>\n    for i = 0 to 1\n        [x, 1]\n",
    ] {
        let result = run(&format!("{function}f(close)\nplot(close)\n"));
        assert_eq!(plots(function, &result), [each(|c| c)], "{function}");
        assert_eq!(codes(&result), [""; 0], "{function}");
    }
    refused(
        "f(x) =>\n    if x > 12\n        [na, x]\nf(close)\n",
        "E0220",
        "component has no type",
    );
    refused(
        "f(x) =>\n    if x > 12\n        [1, x]\n    else\n        [1, x, 2]\nf(close)\n",
        "E0225",
        "tuples of different sizes",
    );
}

/// The value of a leftover `if`, `switch` or loop in front of the real result,
/// or of a tuple on a line of its own, is dropped.
#[test]
fn an_unread_tuple_in_a_block_is_dropped_with_a_warning() {
    for (unread, warnings) in [
        ("    if x > 12\n        [b, a]\n", 1),
        // The branches need not agree, and an `na` needs no type.
        (
            "    if x > 12\n        [na, na]\n    else\n        [a, b, a]\n",
            2,
        ),
        ("    if x > 12\n        if x > 15\n            [b, a]\n", 1),
        (
            "    switch\n        x > 12 => [b, a]\n        => [na, 1]\n",
            2,
        ),
        ("    for i = 0 to 2\n        [i, a]\n", 1),
        (
            "    int i = 0\n    while i < 2\n        i += 1\n        [i, a]\n",
            1,
        ),
        ("    [b, a]\n", 1),
    ] {
        let function = format!("f(x) =>\n    a = x + 1\n    b = x + 2\n{unread}    [a, b]\n");
        for call in [
            "[u, v] = f(close)\n",
            "[u, v] = request.security(syminfo.tickerid, \"1D\", f(close))\n",
            "f(close)\nu = close + 1\nv = close + 2\n",
        ] {
            let body = format!("{function}{call}plot(u)\nplot(v)\n");
            let result = run(&body);
            let expected = [each(|c| c + 1.0), each(|c| c + 2.0)];
            assert_eq!(plots(&body, &result), expected, "{body}");
            assert_eq!(codes(&result), vec!["W0002"; warnings], "{body}");
        }
    }
    // The same in a block outside a function, and in a branch that gives a value.
    for body in [
        "if up\n    [close, 1]\nx = close\n",
        "for i = 0 to 1\n    [close, i]\nx = close\n",
        "x = if up\n    [1, 2]\n    close\nelse\n    close\n",
    ] {
        let result = run(&format!("{body}plot(x)\n"));
        assert_eq!(plots(body, &result), [each(|c| c)], "{body}");
        assert_eq!(codes(&result), ["W0002"], "{body}");
    }
}

#[test]
fn the_items_of_an_unread_tuple_still_run_once_and_in_order() {
    let body = "a = array.from(1, 2, 3, 4)\nif true\n    [array.shift(a), array.remove(a, 1)]\n\
                plot(array.get(a, 0))\nplot(array.get(a, 1))\nplot(array.size(a))\n";
    let result = run(body);
    let expected = [2.0, 4.0, 2.0].map(|value| [Some(value); 5]);
    assert_eq!(plots(body, &result), expected);
}

#[test]
fn a_tuple_in_any_other_place_is_still_refused() {
    for body in [
        "[close, open]\n",
        "plot([close, open])\n",
        "x = [close, open]\n",
        "if up\n    ([close, open])\n",
        "x = if up\n    [a, b] = g(close)\n    [a, b] + 1\n",
        // A literal on the right side, also in the last statement.
        "[a, b] = [1, 2]\n",
        "f() =>\n    [a, b] = [1, 2]\n[x, y] = f()\n",
        "[x, y] = if up\n    [a, b] = [1, 2]\n",
        "[x, y] = for i = 0 to 5\n    [a, b] = [i, i]\n",
        "x = for i = 0 to 5\n    [a, b] = [i, i]\n",
    ] {
        refused(
            body,
            "E0225",
            "a tuple `[...]` is only allowed as the last statement of a function or a value \
             block, as a statement in a local block, or in a supported `request` expression",
        );
    }
    refused("if up\n    [g(close), 1]\n", "E0225", "`g` returns a tuple");
}
