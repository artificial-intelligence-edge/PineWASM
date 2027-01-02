//! A bool is true or false, never `na`: where data is missing, it is false.
//! <https://www.tradingview.com/pine-script-docs/language/type-system/#bool>
//!
//! `b ? 1 : not b ? 2 : 3` gives 1 for true and 2 for false. A bool that were
//! neither would give 3.

use pinewasm_compiler::{
    compile, run_program, CompileOptions, InputValue, MarketData, PreparedProgram, Program,
    RunOptions, RunResult, Value,
};

type Values = Vec<Option<f64>>;

const SHOWN: &str = "plot(b ? 1 : not b ? 2 : 3)\nplot(b == false ? 1 : 0)\n";

fn feed(close: Vec<f64>) -> MarketData {
    MarketData {
        open: close.iter().map(|close| close - 0.25).collect(),
        high: close.iter().map(|close| close + 1.0).collect(),
        low: close.iter().map(|close| close - 1.0).collect(),
        volume: vec![1.0; close.len()],
        close,
        ..MarketData::default()
    }
}

/// Eight daily bars, all above 5 and below 1e9.
fn daily() -> MarketData {
    feed(
        (0..8)
            .map(|bar| 10.0 + f64::from(bar) + 0.5 * f64::from(bar % 3))
            .collect(),
    )
}

/// Eight hourly bars from Monday, January 1, 2024, 00:00 UTC.
fn hourly() -> MarketData {
    let mut data = feed(vec![10.0; 8]);
    data.time = (0..8)
        .map(|bar| 1_704_067_200_000 + bar * 3_600_000)
        .collect();
    data.timeframe = "60".into();
    data.syminfo.session_hours = "24x7".into();
    data
}

fn plotted(run: &RunResult) -> Vec<Values> {
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    let value = |value: &Value| match value {
        Value::Float(value) => Some(*value),
        Value::Int(value) => Some(*value as f64),
        Value::Na => None,
        other => panic!("a plot of {other:?}"),
    };
    let plots = run.plots.iter();
    plots
        .map(|plot| plot.values.iter().map(value).collect())
        .collect()
}

/// The plots of a script, which a saved and a prepared copy of its program
/// give too.
fn plots(body: &str, data: &MarketData) -> Vec<Values> {
    plots_with(body, data, &RunOptions::default())
}

fn plots_with(body: &str, data: &MarketData, options: &RunOptions) -> Vec<Values> {
    let source = format!("//@version=6\nindicator(\"t\")\n{body}");
    let result = compile(&source, CompileOptions::default());
    assert!(result.success, "{source}\n{:?}", result.diagnostics);
    let program = result.program.expect("a compiled program");
    let plots = plotted(&run_program(&program, data, options));
    let json = serde_json::to_string(&program).expect("a saved program");
    let saved: Program = serde_json::from_str(&json).expect("the program again");
    assert_eq!(
        plotted(&run_program(&saved, data, options)),
        plots,
        "saved: {source}"
    );
    let prepared = PreparedProgram::new(saved).expect("a prepared program");
    let run = prepared.run_profiled(data, options, None);
    assert_eq!(plotted(&run), plots, "prepared: {source}");
    plots
}

fn whole(values: &[i32]) -> Values {
    values.iter().map(|&value| Some(value.into())).collect()
}

/// `b`, declared by `body`, is true where `expected` has a 1 and false where it
/// has a 2.
fn assert_bool_on(data: &MarketData, body: &str, expected: &[i32]) {
    let plots = plots(&format!("{body}\n{SHOWN}"), data);
    assert_eq!(plots[0], whole(expected), "{body}");
    let is_false: Vec<i32> = expected.iter().map(|value| value - 1).collect();
    assert_eq!(plots[1], whole(&is_false), "`b == false`: {body}");
}

fn assert_bool(body: &str, expected: &[i32]) {
    assert_bool_on(&daily(), body, expected);
}

/// The plots of `body` hold `expected` on each bar.
fn assert_steady(body: &str, expected: &[i32]) {
    let expected: Vec<Values> = expected.iter().map(|&value| whole(&[value; 8])).collect();
    assert_eq!(plots(body, &daily()), expected, "{body}");
}

const FALSE: [i32; 8] = [2; 8];
const TRUE: [i32; 8] = [1; 8];

/// `s` is `na` on every bar.
const MISSING_STRING: &str = "string s = close > 1e9 ? \"a\" : na\n";

#[test]
fn a_bool_without_data_is_false() {
    let map = "m = map.new<string, bool>()\n";
    let matrix = "a = matrix.new<bool>(1, 1, true)\n";
    for body in [
        "b = ta.valuewhen(false, true, 0)".to_string(),
        "b = ta.valuewhen(true, ta.valuewhen(false, true, 0), 0)".into(),
        format!("{map}b = m.get(\"x\")"),
        format!("{map}b = m.put(\"x\", true)"),
        format!("{map}b = m.remove(\"x\")"),
        format!("{matrix}a.add_row(1)\nb = a.get(1, 0)"),
        format!("{matrix}a.add_col(1)\nb = a.get(0, 1)"),
        format!("{matrix}array<bool> x = na\na.add_row(1, x)\nb = a.get(1, 0)"),
        format!("{matrix}array<bool> x = na\na.add_col(1, x)\nb = a.get(0, 1)"),
        "a = matrix.new<bool>()\na.add_row(0, array.from(true))\na.add_row(0)\nb = a.get(0, 0)"
            .into(),
        "int i = na\nb = array.get(array.from(true, true), i)".into(),
        "int i = na\nb = array.get(array.new<bool>(), i)".into(),
        "int i = na\nb = array.from(true, true).slice(0, 1).get(i)".into(),
    ] {
        assert_bool(&body, &FALSE);
    }
}

#[test]
fn a_string_test_on_a_missing_string_is_false() {
    for name in ["contains", "startswith", "endswith"] {
        for args in ["s, \"a\"", "\"a\", s", "s, s", "s, \"\"", "\"\", s"] {
            assert_bool(&format!("{MISSING_STRING}b = str.{name}({args})"), &FALSE);
        }
        // A string that is declared with `na` is empty text, not a missing string.
        for (args, expected) in [("s, \"a\"", FALSE), ("\"a\", s", TRUE), ("s, s", TRUE)] {
            assert_bool(&format!("string s = na\nb = str.{name}({args})"), &expected);
        }
        for (args, expected) in [
            ("\"\", \"\"", TRUE),
            ("\"a\", \"\"", TRUE),
            ("\"\", \"a\"", FALSE),
            ("\"aba\", \"a\"", TRUE),
        ] {
            assert_bool(&format!("b = str.{name}({args})"), &expected);
        }
    }
}

#[test]
fn every_form_of_a_call_gives_false() {
    let map = "m = map.new<int, bool>()\n";
    for body in [
        format!("{map}b = m.get(1)"),
        format!("{map}b = map.get(m, 1)"),
        format!("{map}b = map.get(id = m, key = 1)"),
        format!("{map}b = map.put(id = m, key = 1, value = true)"),
        format!("{map}b = map.remove(key = 1, id = m)"),
        "enum E\n    x\n    y\nm = map.new<E, bool>()\nm.put(E.x, true)\nb = m.get(E.y)".into(),
        "type T\n    map<int, bool> m\nt = T.new(map.new<int, bool>())\nb = t.m.get(1)".into(),
        format!("f(map<int, bool> x) => x.get(1)\n{map}b = f(m)"),
        format!("method first(map<int, bool> x) => x.get(1)\n{map}b = m.first()"),
        format!("{map}b = if close > 0\n    m.get(1)\nelse\n    true"),
        format!("{map}b = switch\n    close > 0 => m.get(1)\n    => true"),
        format!("{map}f(x) => [x.get(1), close]\n[b, c] = f(m)"),
        format!("{map}bool b = true\nb := m.get(1)"),
        format!("{map}varip bool b = true\nb := m.get(1)"),
        format!("{map}c = m.get(1)\nb = c[1]"),
        format!("{map}b = bool(m.get(1))"),
        "a = matrix.new<bool>(1, 1, true)\nmatrix.add_row(id = a, row = 0)\nb = a.get(0, 0)".into(),
        format!("{MISSING_STRING}b = str.contains(source = \"a\", str = s)"),
        "f(bool x) => ta.valuewhen(false, x, 0)\nb = f(true)".into(),
    ] {
        assert_bool(&body, &FALSE);
    }
}

#[test]
fn other_types_stay_missing() {
    for value in [
        "map.new<string, float>().get(\"x\")",
        "map.new<string, int>().put(\"x\", 1)",
        "map.new<string, string>().remove(\"x\")",
        "map.new<string, color>().get(\"x\")",
        "ta.valuewhen(false, close, 0)",
        "ta.valuewhen(false, 1, 0)",
        "ta.valuewhen(false, color.red, 0)",
        "array.from(1.0).get(i)",
        "array.from(1).get(i)",
        "array.from(\"a\").get(i)",
        "str.pos(s, \"a\")",
        "str.length(s)",
        "str.upper(s)",
        "grown.get(1, 0)",
        "grown.get(0, 1)",
    ] {
        let body = format!(
            "int i = na\n{MISSING_STRING}grown = matrix.new<float>(1, 1, 1.0)\ngrown.add_row(1)\ngrown.add_col(1)\nplot(na({value}) ? 1 : 0)\n"
        );
        assert_steady(&body, &[1]);
    }
}

/// A row or column that is added without a position, a loop used as a value and
/// `ta.change` of a bool.
#[test]
fn omitted_positions_loops_and_changes_follow_the_rule() {
    let map = "m = map.new<int, bool>()\n";
    let matrix = "a = matrix.new<bool>(1, 1, true)\n";
    for body in [
        format!("{matrix}a.add_row()\nb = a.get(1, 0)"),
        format!("{matrix}matrix.add_col(id = a)\nb = a.get(0, 1)"),
        format!("{map}b = for i = 0 to 1\n    m.get(i)"),
        format!("{map}[b, c] = for i = 0 to 1\n    [m.get(i), i]"),
        format!("{map}b = for [k, v] in m\n    v"),
        "b = while false\n    true".into(),
        format!("{map}b = ta.change(m.get(1))"),
    ] {
        assert_bool(&body, &FALSE);
    }
    // False until bar 3, and true from there on. The value changes on bar 3,
    // and bar 4 is compared with bar 2.
    let held = "held = ta.valuewhen(bar_index == 3, true, 0)\n";
    let step = [2, 2, 2, 1, 2, 2, 2, 2];
    assert_bool(&format!("{held}b = ta.change(held)"), &step);
    assert_bool(
        &format!("{held}b = ta.change(held, bar_index == 4 ? 2 : 1)"),
        &[2, 2, 2, 1, 1, 2, 2, 2],
    );
    // The requested value arrives on bar 2.
    assert_bool(
        "b = ta.change(request.security(syminfo.tickerid, \"3D\", close > 5))",
        &[2, 2, 1, 2, 2, 2, 2, 2],
    );
}

#[test]
fn values_that_are_there_are_kept() {
    let show = |name: &str| format!("plot({name} ? 1 : not {name} ? 2 : 3)\n");
    let body = format!(
        "m = map.new<string, bool>()\nm.put(\"k\", true)\na = m.get(\"k\")\nb = m.put(\"k\", false)\nc = m.get(\"k\")\nd = m.remove(\"k\")\ne = m.contains(\"k\")\n{}",
        ["a", "b", "c", "d", "e"].map(show).concat()
    );
    assert_steady(&body, &[1, 1, 2, 2, 2]);
}

#[test]
fn valuewhen_is_false_until_enough_occurrences_exist() {
    // The second occurrence exists from bar 4 on. It holds the value of bar 2.
    let occurs = "bar_index == 2 or bar_index == 4";
    assert_bool(
        &format!("b = ta.valuewhen({occurs}, bar_index == 4, 1)"),
        &FALSE,
    );
    assert_bool(
        &format!("b = ta.valuewhen({occurs}, bar_index == 2, 1)"),
        &[2, 2, 2, 2, 1, 1, 1, 1],
    );
    assert_bool(
        "b = not ta.valuewhen(bar_index == 3, true, 0)",
        &[1, 1, 1, 2, 2, 2, 2, 2],
    );
}

#[test]
fn a_new_matrix_line_holds_false() {
    let grown = "a = matrix.new<bool>(1, 1, true)\na.add_row(1)\n";
    for (value, expected) in [
        ("a.col(0).includes(false)", 1),
        ("a.col(0).indexof(false) == 1", 1),
        ("a.col(0).every()", 0),
        ("a.col(0).some()", 1),
        ("not a.transpose().get(0, 1)", 1),
        ("not a.copy().get(1, 0)", 1),
        ("not a.row(1).get(0)", 1),
        ("not a.submatrix(1, 2, 0, 1).get(0, 0)", 1),
        ("not a.concat(matrix.new<bool>(1, 1, true)).get(1, 0)", 1),
        ("not a.remove_row(1).get(0)", 1),
        ("str.tostring(a) == \"[true]\\n[false]\"", 1),
    ] {
        assert_steady(&format!("{grown}plot({value} ? 1 : 0)\n"), &[expected]);
    }
    let count =
        "n = 0\nfor r in a\n    for v in r\n        if not v\n            n += 1\nplot(n)\n";
    assert_steady(&format!("{grown}{count}"), &[1]);
    // A line before a line that exists moves it.
    let moved = "a = matrix.new<bool>(1, 1, true)\na.add_row(0)\na.add_col(0)\n";
    for (row, column, expected) in [(0, 0, 2), (0, 1, 2), (1, 0, 2), (1, 1, 1)] {
        assert_bool(
            &format!("{moved}b = a.get({row}, {column})"),
            &[expected; 8],
        );
    }
}

#[test]
fn a_missing_bool_is_stored_as_false() {
    let map = "m = map.new<string, bool>()\n";
    for body in [
        "m.put(\"k\", m.get(\"x\"))\nb = m.values().get(0)",
        "a = array.new<bool>()\na.push(m.get(\"x\"))\nb = a.get(0)",
        "a = array.new<bool>(2, m.get(\"x\"))\nb = a.get(1)",
        "a = array.from(m.get(\"x\"), true)\nb = a.get(0)",
        "a = matrix.new<bool>(1, 1, m.get(\"x\"))\nb = a.get(0, 0)",
        "type T\n    bool field\nt = T.new(m.get(\"x\"))\nb = t.field",
        "var bool b = m.get(\"x\")",
        "b = str.tostring(m.get(\"x\")) != \"false\"",
        "b = str.format(\"{0}\", m.get(\"x\")) != \"false\"",
    ] {
        assert_bool(&format!("{map}{body}"), &FALSE);
    }
    let count = "m.put(\"k\", m.get(\"x\"))\nn = 0\nfor [k, v] in m\n    if not v\n        n += 1\nplot(n)\n";
    assert_steady(&format!("{map}{count}"), &[1]);
}

#[test]
fn a_missing_bool_decides_loops_and_branches() {
    let map = "m = map.new<int, bool>()\n";
    let filled = "n = 0\nwhile not m.get(n) and n < 3\n    m.put(n, false)\n    n += 1\nplot(n)\n";
    assert_steady(&format!("{map}{filled}"), &[3]);
    let put = "if m.get(1) == false\n    m.put(1, true)\nplot(m.size())\n";
    assert_steady(&format!("{map}{put}"), &[1]);
    assert_steady(
        &format!(
            "{map}plot(ta.barssince(not m.get(1)))\nplot(not m.get(1) or close < 0 ? 1 : 0)\n"
        ),
        &[0, 1],
    );
}

#[test]
fn a_strategy_trades_on_a_condition_that_is_not_there_yet() {
    let source = "//@version=6\nstrategy(\"t\")\nb = ta.valuewhen(bar_index == 3, true, 0)\nif not b\n    strategy.entry(\"L\", strategy.long)\nplot(strategy.position_size)\n";
    let program = compile(source, CompileOptions::default())
        .program
        .expect("a compiled program");
    let run = run_program(&program, &daily(), &RunOptions::default());
    // The order of bar 0 fills at the open of bar 1.
    assert_eq!(plotted(&run)[0], whole(&[0, 1, 1, 1, 1, 1, 1, 1]));
}

/// The requested bars close on the chart bars 3 and 7.
#[test]
fn a_request_without_a_value_is_false() {
    let data = hourly();
    let function = "f() =>\n    var float kept = na\n    kept := close\n    kept > 5\n";
    for (value, function) in [("close > 5", ""), ("f()", function)] {
        for (gaps, expected) in [
            ("", [2, 2, 2, 1, 1, 1, 1, 1]),
            (", barmerge.gaps_on", [2, 2, 2, 1, 2, 2, 2, 1]),
        ] {
            let request =
                |value: &str| format!("request.security(syminfo.tickerid, \"240\", {value}{gaps})");
            assert_bool_on(
                &data,
                &format!("{function}b = {}", request(value)),
                &expected,
            );
            // The number beside it stays missing.
            let tuple = format!(
                "{function}[b, number] = {}\n",
                request(&format!("[{value}, close]"))
            );
            assert_bool_on(&data, &tuple, &expected);
            let number = plots(&format!("{tuple}plot(number)\n"), &data);
            let there = expected.map(|value| (value == 1).then_some(10.0));
            assert_eq!(number[0], there, "{tuple}");
        }
    }
}

/// The requested bars close on the chart bars 2 and 5. The first has no bar
/// before it, so a comparison with `close[1]` is false there. It is not missing:
/// `false == false` is true.
#[test]
fn a_comparison_in_a_request_is_never_missing() {
    let request = |value: &str| format!("b = request.security(syminfo.tickerid, \"3D\", {value})");
    for (value, expected) in [
        ("close[1] > 0", [2, 2, 2, 2, 2, 1, 1, 1]),
        ("close[1] != close", [2, 2, 2, 2, 2, 1, 1, 1]),
        ("not (close[1] > 0)", [2, 2, 1, 1, 1, 2, 2, 2]),
        (
            "(close[1] > 1e9) == (close > 1e9)",
            [2, 2, 1, 1, 1, 1, 1, 1],
        ),
        ("(close[1] > 0) != (close > 0)", [2, 2, 1, 1, 1, 2, 2, 2]),
        // The history of a bool is false before the first bar, too.
        ("(close > 5)[1] != (close > 5)", [2, 2, 1, 1, 1, 2, 2, 2]),
        (
            "(close > 1e9)[1] == (close > 1e9)",
            [2, 2, 1, 1, 1, 1, 1, 1],
        ),
    ] {
        assert_bool(&request(value), &expected);
    }
    // The selected branch of an enum is part of the requested tree.
    let choice = "enum E\n    a\n    b\ne = input.enum(E.a)\n";
    for (value, expected) in [
        (
            "e == E.a ? close > 5 : close[1] > 5",
            [2, 2, 1, 1, 1, 1, 1, 1],
        ),
        (
            "e == E.b ? close > 5 : close[1] > 5",
            [2, 2, 2, 2, 2, 1, 1, 1],
        ),
    ] {
        assert_bool(&format!("{choice}{}", request(value)), &expected);
    }
}

/// The run's inputs can leave a requested number missing on every bar: an enum
/// choice without a branch, or a history offset that is `na`.
#[test]
fn a_requested_comparison_with_a_number_that_the_inputs_leave_out_is_false() {
    let inputs = "enum E\n    a\n    b\ne = input.enum(E.a)\noff = input.int(0)\nx = e == E.b ? close : na\nf() =>\n    r = if e == E.b\n        close\n    r != 5\ng() =>\n    r = switch e\n        E.b => close\n    not (r != 5)\n";
    let present = [2, 2, 1, 1, 1, 1, 1, 1];
    // The last column holds the result when the inputs select a number.
    for (value, missing, selected) in [
        ("x != 5", FALSE, present),
        ("5 != x", FALSE, present),
        ("x != close", FALSE, FALSE),
        ("x != x", FALSE, FALSE),
        ("-x != 5", FALSE, present),
        ("x[1] != 5", FALSE, [2, 2, 2, 2, 2, 1, 1, 1]),
        ("not (x != 5)", present, FALSE),
        ("(x != 5) == false", present, FALSE),
        ("f()", FALSE, present),
        ("g()", present, FALSE),
        ("close[10 / off] != 5", FALSE, [2, 2, 2, 2, 2, 1, 1, 1]),
        ("close[10 / off] != close", FALSE, [2, 2, 2, 2, 2, 1, 1, 1]),
        (
            "not (close[10 / off] != 5)",
            present,
            [2, 2, 1, 1, 1, 2, 2, 2],
        ),
        // The history of a bool is false there.
        (
            "(close > 5)[10 / off] == false",
            present,
            [2, 2, 1, 1, 1, 2, 2, 2],
        ),
    ] {
        let body =
            format!("{inputs}b = request.security(syminfo.tickerid, \"3D\", {value})\n{SHOWN}");
        assert_eq!(plots(&body, &daily())[0], whole(&missing), "{value}");
        let branch = InputValue::Enum {
            name: "E".into(),
            index: 1,
            member: "b".into(),
            title: None,
        };
        let mut options = RunOptions::default();
        options.inputs.insert(0, branch);
        options.inputs.insert(1, InputValue::Int(10));
        let run = plots_with(&body, &daily(), &options);
        assert_eq!(run[0], whole(&selected), "selected: {value}");
    }
}

#[test]
fn a_requested_program_gives_false_for_missing_data() {
    let count = "f() =>\n    var int n = 0\n    n += 1\n    n > 0\n";
    let present = [2, 2, 1, 1, 1, 1, 1, 1];
    let request = |value: &str| format!("b = request.security(syminfo.tickerid, \"3D\", {value})");
    assert_bool(&format!("{count}{}", request("f()")), &present);
    let read = "f() =>\n    m = map.new<int, bool>()\n    m.get(1)\n";
    assert_bool(&format!("{read}{}", request("f()")), &FALSE);
    assert_bool(&request("ta.valuewhen(close > 1e9, true, 0)"), &FALSE);
    assert_bool(&request("not ta.valuewhen(close > 1e9, true, 0)"), &present);
    let tuple = "f() =>\n    var int n = 0\n    n += 1\n    [n > 0, n]\n[b, n] = request.security(syminfo.tickerid, \"3D\", f())";
    assert_bool(tuple, &present);
    let count = plots(&format!("{tuple}\nplot(n)\n"), &daily());
    assert_eq!(count[0][..3], [None, None, Some(1.0)]);
}
