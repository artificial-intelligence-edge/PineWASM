//! `label.new`, `line.new` and `box.new` take coordinates or `chart.point` values. The
//! type of a positional first argument selects the form, however it is written.
//! The expected values follow from the bars below and the rules of the language.
use pinewasm_compiler::{
    compile, compile_and_run_with_libraries, CompileOptions, MarketData, RunOptions, RunResult,
    Value,
};
use serde_json::{json, Value as Json};

const FIRST: i64 = 1_700_000_000_000;
const STEP: i64 = 86_400_000;
const POINT: &str = "p = chart.point.now(close)\n";
const NONE: Option<f64> = None;

fn script(body: &str) -> String {
    format!("//@version=6\nindicator(\"Point forms\", overlay=true)\n{body}\n")
}

fn execute(body: &str, libs: &[(String, String)]) -> RunResult {
    let bars = |from: i64| (0..8).map(|i| (from + i) as f64).collect::<Vec<_>>();
    let market = MarketData {
        open: bars(200),
        high: bars(300),
        low: bars(50),
        close: bars(100),
        volume: vec![1.0; 8],
        time: (0..8).map(|i| FIRST + i * STEP).collect(),
        timeframe: "1D".into(),
        ..MarketData::default()
    };
    let result = compile_and_run_with_libraries(
        &script(body),
        libs,
        &market,
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        result.diagnostics.iter().all(|d| !d.is_error()),
        "{body}\n{:?}",
        result.diagnostics
    );
    result
}

fn run_with(body: &str, libs: &[(String, String)]) -> RunResult {
    let result = execute(body, libs);
    assert!(
        result.runtime_errors.is_empty(),
        "{body}\n{:?}",
        result.runtime_errors
    );
    assert_eq!(result.bars_executed, 8);
    result
}

fn run(body: &str) -> RunResult {
    run_with(body, &[])
}

/// The codes and messages of the errors, in their order.
fn errors(body: &str) -> Vec<String> {
    compile(&script(body), CompileOptions::default())
        .diagnostics
        .iter()
        .filter(|d| d.is_error())
        .map(|d| format!("{}: {}", d.code.as_deref().unwrap_or("?"), d.message))
        .collect()
}

fn plot(result: &RunResult, index: usize) -> Vec<Option<f64>> {
    let number = |value: &Value| match value {
        Value::Int(n) => Some(*n as f64),
        Value::Float(n) => Some(*n),
        Value::Na => None,
        other => panic!("not a number: {other:?}"),
    };
    result.plots[index].values.iter().map(number).collect()
}

/// `from`, `from + 1`, ... on the eight bars.
fn rising(from: i64) -> Vec<Option<f64>> {
    (0..8).map(|i| Some((from + i) as f64)).collect()
}

fn same(value: i64) -> Vec<Option<f64>> {
    vec![Some(value as f64); 8]
}

fn drawings(result: &RunResult) -> Json {
    serde_json::to_value(&result.drawings).unwrap()
}

/// The declarations, the expression that gives a point, and its price on the first bar.
fn point_expressions() -> Vec<(String, &'static str, i64)> {
    let user = |code: &str| format!("{code}\n{POINT}");
    vec![
        (user(""), "p", 100),
        (user(""), "p.copy()", 100),
        (user(""), "(p.copy())", 100),
        (user(""), "chart.point.copy(p)", 100),
        (user(""), "p.copy().copy()", 100),
        (user("f(chart.point q) => q"), "f(p)", 100),
        (user("f(q) => q"), "f(p)", 100),
        (user("g(y) => chart.point.now(y)\nf(y) => g(y)"), "f(close)", 100),
        (user("g(y) => chart.point.now(y)\nf(y) =>\n    q = g(y)\n    q"), "f(close)", 100),
        (user("f(c) => c ? chart.point.now(close) : chart.point.now(open)"), "f(true)", 100),
        (user("f(c) => c ? chart.point.now(close) : chart.point.now(open)"), "f(false)", 200),
        (user("f(c) =>\n    if c\n        chart.point.now(close)\n    else\n        chart.point.now(open)"), "f(close > 0)", 100),
        (user("f(c) =>\n    switch c\n        true => chart.point.now(close)\n        => chart.point.now(open)"), "f(close > 0)", 100),
        (user("f(c) =>\n    switch c\n        true => chart.point.now(close)\n        => chart.point.now(open)"), "f(close < 0)", 200),
        (user("method up(chart.point q, float d) => chart.point.new(q.time, q.index, q.price + d)"), "p.up(2)", 102),
        (user("method up(chart.point q, float d) => chart.point.new(q.time, q.index, q.price + d)"), "up(p, 2)", 102),
        (user("method up(chart.point q, float d) => chart.point.new(q.time, q.index, q.price + d)"), "p.up(2).up(3)", 105),
        (format!("{POINT}a = array.from(p)\n"), "a.first()", 100),
        (format!("{POINT}a = array.from(p)\n"), "a.copy().first()", 100),
        (format!("{POINT}m = map.new<string, chart.point>()\nm.put(\"k\", p)\n"), "m.values().get(0)", 100),
        (user("type H\n    chart.point c\nmk() => H.new(chart.point.now(close))"), "mk().c", 100),
        (user("type H\n    chart.point c\nmk() => H.new(chart.point.now(close))"), "mk().c.copy()", 100),
        (user(""), "close > 0 ? p : na", 100),
        (user(""), "close < 0 ? na : p", 100),
        (user(""), "true ? p : na", 100),
        (user(""), "close > 0 ? p.copy() : chart.point.now(open)", 100),
    ]
}

#[test]
fn every_point_expression_selects_the_point_form() {
    for (declarations, e, price) in point_expressions() {
        let result = run(&format!(
            "{declarations}lb = label.new({e}, \"x\")\n\
             ln = line.new({e}, chart.point.now(open))\n\
             bx = box.new({e}, chart.point.now(open))\n\
             plot(lb.get_y())\nplot(ln.get_y1())\nplot(bx.get_top())\n\
             plot(ln.get_y2())\nplot(bx.get_bottom())\n\
             plot(lb.get_x())\nplot(ln.get_x1())\nplot(bx.get_left())"
        ));
        for first in 0..3 {
            assert_eq!(plot(&result, first), rising(price), "{e}: plot {first}");
        }
        for second in 3..5 {
            assert_eq!(plot(&result, second), rising(200), "{e}: plot {second}");
        }
        for x in 5..8 {
            assert_eq!(plot(&result, x), rising(0), "{e}: plot {x}");
        }
        // In place, and not as the value of a variable.
        let result = run(&format!(
            "{declarations}plot(label.new({e}, \"x\").get_y())"
        ));
        assert_eq!(plot(&result, 0), rising(price), "{e}");
    }
}

#[test]
fn history_of_a_point_selects_the_point_form() {
    let mut before = vec![NONE];
    before.extend((100..107).map(|v| Some(f64::from(v))));
    let mut now = rising(100);
    now[0] = None;
    for (call, first, second) in [
        ("label.new(p[1], \"x\")", "get_y", None),
        ("line.new(p[1], p)", "get_y1", Some("get_y2")),
        ("box.new(p[1], p)", "get_top", Some("get_bottom")),
    ] {
        let second_read = second.map_or(String::new(), |g| format!("    z := d.{g}()\n"));
        let result = run(&format!(
            "{POINT}float y = na\nfloat z = na\nif bar_index > 0\n    d = {call}\n    y := d.{first}()\n{second_read}plot(y)\nplot(z)"
        ));
        assert_eq!(plot(&result, 0), before, "{call}");
        if second.is_some() {
            assert_eq!(plot(&result, 1), now, "{call}");
        }
    }
}

#[test]
fn a_missing_point_is_the_same_runtime_error_in_each_form() {
    let stop = |body: &str| {
        let result = execute(&format!("{POINT}{body}"), &[]);
        let warnings: Vec<_> = result.diagnostics.iter().map(|d| d.code.clone()).collect();
        let [error] = result.runtime_errors.as_slice() else {
            panic!("{body}: {:?}", result.runtime_errors);
        };
        (format!("{:?}", error.kind), error.bar_index, warnings)
    };
    let direct = stop("plot(label.new(p[1], \"x\").get_y())");
    assert_eq!((direct.0.as_str(), direct.1), ("NaFieldAccess", Some(0)));
    assert_eq!(direct, stop("q = p[1]\nplot(label.new(q, \"x\").get_y())"));
    assert_eq!(
        direct,
        stop("plot(label.new(point = p[1], text = \"x\").get_y())")
    );

    let missing = stop("plot(label.new(close > 0 ? na : p, \"x\").get_y())");
    assert_eq!((missing.0.as_str(), missing.1), ("NaFieldAccess", Some(0)));

    // The call inside the history runs for the first time on the second bar.
    let copy = stop("if bar_index > 0\n    label.new(p.copy()[1], \"x\")");
    assert_eq!((copy.0.as_str(), copy.1), ("NaFieldAccess", Some(1)));
    let named = stop("if bar_index > 0\n    label.new(point = p.copy()[1], text = \"x\")");
    assert_eq!(copy, named);
}

#[test]
fn library_calls_select_the_point_form() {
    let library = "//@version=6\nlibrary(\"L\")\n\
        export mk(float y) => chart.point.now(y)\n\
        export same(chart.point q) => q\n\
        export method shift(chart.point q, float d) => chart.point.new(q.time, q.index, q.price + d)\n\
        export mark(chart.point q) => label.new(q.copy(), \"x\").get_y()\n";
    let libs = [("U/L/1".to_string(), library.to_string())];
    for (value, price) in [
        ("label.new(L.mk(close), \"x\").get_y()", 100),
        ("label.new(L.same(p), \"x\").get_y()", 100),
        ("label.new(p.shift(2), \"x\").get_y()", 102),
        ("line.new(L.mk(close), p).get_y1()", 100),
        ("line.new(p.shift(2), L.mk(open)).get_y1()", 102),
        ("line.new(p.shift(2), L.mk(open)).get_y2()", 200),
        ("box.new(L.mk(close), p).get_top()", 100),
        ("box.new(p.shift(2), L.mk(open)).get_bottom()", 200),
        ("L.mark(p)", 100),
    ] {
        let result = run_with(&format!("import U/L/1 as L\n{POINT}plot({value})"), &libs);
        assert_eq!(plot(&result, 0), rising(price), "{value}");
    }
}

#[test]
fn a_user_method_named_like_a_collection_read_selects_by_its_result() {
    let result = run("method pop(array<chart.point> a, int i) => bar_index + i\n\
         a = array.from(chart.point.now(close))\n\
         l = label.new(a.pop(5), close, \"x\")\nplot(l.get_x())\nplot(l.get_y())\nplot(a.size())");
    assert_eq!(plot(&result, 0), rising(5));
    assert_eq!(plot(&result, 1), rising(100));
    assert_eq!(plot(&result, 2), same(1));
}

const POP: &str = "f(arr) =>\n    q = chart.point.new(time, bar_index, arr.pop())\n    q\n";

#[test]
fn points_are_evaluated_once_and_in_order() {
    for (call, first, second) in [
        ("line.new(f(a), f(a))", "d.get_y1()", "d.get_y2()"),
        ("box.new(f(a), f(a))", "d.get_top()", "d.get_bottom()"),
        (
            "label.new(f(a), str.tostring(a.pop()))",
            "d.get_y()",
            "str.tonumber(d.get_text())",
        ),
        // A named first point runs first as well.
        (
            "line.new(second_point = f(a), first_point = f(a))",
            "d.get_y1()",
            "d.get_y2()",
        ),
    ] {
        let result = run(&format!(
            "{POP}a = array.from(1.0, 2.0, 3.0)\nd = {call}\nplot({first})\nplot({second})\nplot(a.size())"
        ));
        assert_eq!(plot(&result, 0), same(3), "{call}");
        assert_eq!(plot(&result, 1), same(2), "{call}");
        assert_eq!(plot(&result, 2), same(1), "{call}");
    }
}

#[test]
fn a_direct_read_before_a_function_argument_keeps_its_order() {
    let points = "b = array.from(chart.point.now(1), chart.point.now(2), chart.point.now(3))\n";
    for call in [
        "line.new(b.pop(), h(b))",
        "line.new(h(b), b.pop())",
        "line.new(b.copy().last(), k(b))",
    ] {
        let result = run(&format!(
            "h(arr) => arr.pop()\nk(arr) =>\n    arr.pop()\n    arr.pop()\n{points}l = {call}\nplot(l.get_y1())\nplot(l.get_y2())\nplot(b.size())"
        ));
        assert_eq!(plot(&result, 0), same(3), "{call}");
        assert_eq!(plot(&result, 1), same(2), "{call}");
        assert_eq!(plot(&result, 2), same(1), "{call}");
    }
}

#[test]
fn a_staged_method_argument_runs_once() {
    let result = run(&format!(
        "{POP}method mark(array<float> a, chart.point q, float d) =>\n    label.new(q, str.tostring(a.size() + d))\n\
         a = array.from(1.0, 2.0, 3.0)\nl = a.mark(f(a), a.pop())\n\
         plot(l.get_y())\nplot(str.tonumber(l.get_text()))\nplot(a.size())"
    ));
    assert_eq!(plot(&result, 0), same(3));
    // One element is left, and the second read gave 2.
    assert_eq!(plot(&result, 1), same(3));
    assert_eq!(plot(&result, 2), same(1));
}

#[test]
fn guards_hold_for_a_computed_first_point() {
    let labels = |result: &RunResult| drawings(result)["labels"].as_array().unwrap().len();
    let once = run(&format!(
        "{POP}var a = array.from(1.0, 2.0, 3.0)\nvar l = label.new(f(a), \"x\")\nplot(l.get_y())\nplot(a.size())"
    ));
    assert_eq!(plot(&once, 0), same(3));
    assert_eq!(plot(&once, 1), same(2));
    assert_eq!(labels(&once), 1);

    let mut first_bar = same(3);
    first_bar[0] = Some(2.0);
    for guarded in [
        "ok = bar_index == 0 and not na(label.new(f(a), \"x\"))",
        "ok = bar_index != 0 or na(label.new(f(a), \"x\"))",
        "if bar_index == 0\n    label.new(f(a), \"x\")",
        "l = bar_index == 0 ? label.new(f(a), \"x\") : na",
    ] {
        let result = run(&format!(
            "{POP}a = array.from(1.0, 2.0, 3.0)\n{guarded}\nplot(a.size())"
        ));
        assert_eq!(plot(&result, 0), first_bar, "{guarded}");
        assert_eq!(labels(&result), 1, "{guarded}");
    }

    let looped = run(&format!(
        "{POP}a = array.from(1.0, 2.0, 3.0)\nfor i = 0 to 1\n    label.new(f(a), \"x\")\nplot(a.size())"
    ));
    assert_eq!(plot(&looped, 0), same(1));
    let made = drawings(&looped);
    assert_eq!(made["labels"].as_array().unwrap().len(), 16);
    assert_eq!(made["labels"][0]["fields"]["y"], json!(3.0));
    assert_eq!(made["labels"][1]["fields"]["y"], json!(2.0));
}

#[test]
fn one_call_creates_one_drawing() {
    let result = run(&format!(
        "{POINT}label.new(p.copy(), \"x\")\nline.new(p.copy(), p)\nbox.new(p.copy(), p)"
    ));
    let made = drawings(&result);
    for family in ["labels", "lines", "boxes"] {
        assert_eq!(made[family].as_array().unwrap().len(), 8, "{family}");
    }
}

#[test]
fn xloc_selects_the_time_or_the_index_of_a_computed_point() {
    for (option, x) in [("", 3), (", xloc = xloc.bar_time", FIRST)] {
        let result = run(&format!(
            "if barstate.islast\n    p = chart.point.new({FIRST}, 3, 12)\n    label.new(p.copy(), \"P\"{option})\n    line.new(p.copy(), p{option})\n    box.new(p.copy(), p{option})"
        ));
        let made = drawings(&result);
        for (family, at, price) in [
            ("labels", "x", "y"),
            ("lines", "x1", "y1"),
            ("boxes", "left", "top"),
        ] {
            let fields = &made[family][0]["fields"];
            assert_eq!(fields[at], json!(x), "{family}{option}");
            assert_eq!(fields[price], json!(12.0), "{family}{option}");
        }
    }
}

#[test]
fn coordinate_calls_keep_the_coordinate_form() {
    let result = run("f(q) => q + 1\nl = label.new(f(bar_index), close, \"x\")\nplot(l.get_x())\nplot(l.get_y())");
    assert_eq!(plot(&result, 0), rising(1));
    assert_eq!(plot(&result, 1), rising(100));

    let result = run("l = label.new(na, close, \"x\")\nplot(l.get_x())\nplot(l.get_y())");
    assert_eq!(plot(&result, 0), vec![NONE; 8]);
    assert_eq!(plot(&result, 1), rising(100));

    let result =
        run("g() => bar_index > 2 ? bar_index : na\nplot(label.new(g(), close, \"x\").get_x())");
    let mut late = rising(0);
    late[..3].fill(None);
    assert_eq!(plot(&result, 0), late);

    let result = run("f(arr) => int(arr.pop())\na = array.from(1.0, 2.0, 3.0)\n\
         l = line.new(f(a), a.pop(), f(a), close)\nplot(l.get_x1())\nplot(l.get_y1())\nplot(l.get_x2())\nplot(a.size())");
    for (index, value) in [3, 2, 1, 0].into_iter().enumerate() {
        assert_eq!(plot(&result, index), same(value));
    }
}

#[test]
fn positional_and_named_points_compile_to_the_same_program() {
    let program = |call: &str| {
        let result = compile(
            &script(&format!("f(q) => q\n{POINT}{call}")),
            CompileOptions::all(),
        );
        assert!(result.success, "{call}: {:?}", result.diagnostics);
        let text = result.csil_text.unwrap();
        let code = |line: &str| line.split(';').next().unwrap().trim_end().to_string();
        text.lines().map(code).collect::<Vec<_>>()
    };
    for (positional, named) in [
        (
            "label.new(p.copy(), \"x\")",
            "label.new(point = p.copy(), text = \"x\")",
        ),
        (
            "line.new(p.copy(), f(p))",
            "line.new(first_point = p.copy(), second_point = f(p))",
        ),
        (
            "box.new(f(p), p.copy())",
            "box.new(bottom_right = p.copy(), top_left = f(p))",
        ),
    ] {
        assert_eq!(program(positional), program(named), "{positional}");
    }
}

#[test]
fn errors_are_reported_once() {
    let unknown = |name: &str| format!("E0201: unknown identifier `{name}`");
    let no_parameter = |name: &str| format!("E0228: `label` has no parameter named `{name}`");
    let bound_twice =
        |name: &str| format!("E0228: `label` argument `{name}` is bound more than once");
    for (call, expected) in [
        ("label.new(nope, \"x\")", vec![unknown("nope")]),
        (
            "label.new(nope, nope2)",
            vec![unknown("nope"), unknown("nope2")],
        ),
        ("label.new(nope, na)", vec![unknown("nope")]),
        // The form is not known, so neither are its other parameters.
        ("label.new(nope, foo = 1)", vec![unknown("nope")]),
        ("line.new(nope)", vec![unknown("nope")]),
        (
            "label.new(nope, point = p)",
            vec![unknown("nope"), bound_twice("point")],
        ),
        (
            "label.new(chart.point.now(true), \"x\")",
            vec!["E0237: field expects float, found bool".into()],
        ),
        ("label.new(p, foo = 1)", vec![no_parameter("foo")]),
        ("label.new(p, \"x\", point = p)", vec![bound_twice("point")]),
        ("label.new(p, y = close)", vec![no_parameter("y")]),
        (
            "label.new(bar_index, close, foo = 1)",
            vec![no_parameter("foo")],
        ),
        (
            "label.new(array.from(p), foo = 1)",
            vec![no_parameter("foo")],
        ),
    ] {
        assert_eq!(errors(&format!("{POINT}{call}")), expected, "{call}");
    }
    let missing = errors(&format!("{POINT}label.new(p.nope(), \"x\")"));
    assert_eq!(missing.len(), 1, "{missing:?}");
    assert!(missing[0].contains("nope"), "{missing:?}");
}

#[test]
fn values_of_a_wrong_type_stay_refused() {
    for (call, expected) in [
        (
            "label.new(\"a\", close)",
            "E0237: field expects int, found string",
        ),
        (
            "label.new(close, close, \"x\")",
            "E0237: field expects int, found float",
        ),
        (
            "line.new(p.copy(), 5)",
            "E0237: `line.new` argument `second_point` must be a chart.point, found int",
        ),
        (
            "line.new(bar_index, second_point = p)",
            "E0237: `line.new` argument `first_point` must be a chart.point, found int",
        ),
        (
            "line.new(first_point = na, second_point = p)",
            "E0220: `na` has no type of its own here",
        ),
        (
            "line.new(na, second_point = p)",
            "E0220: `na` has no type of its own here",
        ),
        (
            "line.new(p.copy())",
            "E0237: `line.new` is missing the `second_point` argument",
        ),
    ] {
        assert_eq!(errors(&format!("{POINT}{call}")), [expected], "{call}");
    }
    assert!(!errors(&format!("{POINT}line.new(na, p)")).is_empty());
}
