//! A setter that writes several fields of a drawing calculates all of its
//! values before it writes the first one. A value that reads the same drawing
//! then sees it as it was before the call, which is what
//! `line.set_xy2(l, x, line.get_price(l, x))` needs to extend a trend line.
//!
//! The expected numbers are worked out by hand from the coordinates that each
//! test gives its drawings.
use pinewasm_compiler::{
    compile_and_run_with_libraries, CompileOptions, MarketData, RunOptions, RunResult,
    RuntimeErrorKind,
};
use pinewasm_hir::drawing::drawing_function_surface;
use pinewasm_hir::Type;
use serde_json::{json, Value};

const BARS: usize = 4;

/// Run a script that has to compile and may stop with an error.
fn execute(body: &str, libraries: &[(String, String)]) -> RunResult {
    let market = MarketData {
        open: vec![10.0; BARS],
        high: vec![12.0; BARS],
        low: vec![9.0; BARS],
        close: vec![11.0; BARS],
        volume: vec![100.0; BARS],
        ..MarketData::default()
    };
    let result = compile_and_run_with_libraries(
        &format!("//@version=6\nindicator(\"Setter values\", overlay = true)\n{body}\n"),
        libraries,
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

fn run_with(body: &str, libraries: &[(String, String)]) -> RunResult {
    let result = execute(body, libraries);
    assert!(
        result.runtime_errors.is_empty(),
        "{body}\n{:?}",
        result.runtime_errors
    );
    assert_eq!(result.bars_executed as usize, BARS);
    result
}

/// `names` of every drawing of `kind` (`lines`, `labels` or `boxes`) at the
/// end of the run, in creation order.
fn fields_after(result: &RunResult, kind: &str, names: &[&str]) -> Vec<Value> {
    let drawings = serde_json::to_value(&result.drawings).expect("drawings serialize");
    drawings[kind]
        .as_array()
        .unwrap_or_else(|| panic!("no {kind} in {drawings}"))
        .iter()
        .map(|drawing| {
            names
                .iter()
                .map(|name| drawing["fields"][name].clone())
                .collect()
        })
        .collect()
}

/// `[x2, y2]` of every line at the end of a run of `body`.
fn line_ends(body: &str) -> Vec<Value> {
    fields_after(&run_with(body, &[]), "lines", &["x2", "y2"])
}

/// A namespace, its section of the drawings, a constructor call and the fields
/// that the setters below write. The line rises by 2 for each bar.
const OBJECTS: [(&str, &str, &str, &[&str]); 3] = [
    (
        "line",
        "lines",
        "line.new(1, 10.0, 3, 14.0)",
        &["x1", "y1", "x2", "y2", "xloc"],
    ),
    ("label", "labels", "label.new(1, 10.0)", &["x", "y", "xloc"]),
    (
        "box",
        "boxes",
        "box.new(1, 10.0, 3, 2.0)",
        &["left", "top", "right", "bottom", "xloc"],
    ),
];

/// A setter, the named values of a call on `o` that read what the call writes,
/// and the fields of `o` after it.
type Case = (&'static str, &'static [(&'static str, &'static str)], Value);

fn cases() -> Vec<Case> {
    let (index, time) = ("xloc.bar_index", "xloc.bar_time");
    vec![
        (
            "line.set_xy1",
            &[
                ("x", "o.get_x1() + 4"),
                ("y", "o.get_x1() * 100 + o.get_y1()"),
            ],
            json!([5, 110.0, 3, 14.0, index]),
        ),
        (
            "line.set_xy2",
            &[
                ("x", "o.get_x2() + 4"),
                ("y", "o.get_price(o.get_x2() + 4)"),
            ],
            json!([1, 10.0, 7, 22.0, index]),
        ),
        (
            "line.set_xloc",
            &[
                ("x1", "o.get_x2()"),
                ("x2", "o.get_x1()"),
                (
                    "xloc",
                    "o.get_x1() < o.get_x2() ? xloc.bar_time : xloc.bar_index",
                ),
            ],
            json!([3, 10.0, 1, 14.0, time]),
        ),
        (
            "line.set_first_point",
            &[(
                "point",
                "chart.point.from_index(o.get_x1() + 4, o.get_x1() * 100 + o.get_y1())",
            )],
            json!([5, 110.0, 3, 14.0, index]),
        ),
        (
            "line.set_second_point",
            &[(
                "point",
                "chart.point.from_index(o.get_x2() + 4, o.get_price(o.get_x2() + 4))",
            )],
            json!([1, 10.0, 7, 22.0, index]),
        ),
        (
            "label.set_xy",
            &[("x", "o.get_x() + 4"), ("y", "o.get_x() * 100 + o.get_y()")],
            json!([5, 110.0, index]),
        ),
        (
            "label.set_xloc",
            &[
                ("x", "o.get_x() + 4"),
                ("xloc", "o.get_x() == 1 ? xloc.bar_time : xloc.bar_index"),
            ],
            json!([5, 10.0, time]),
        ),
        (
            "label.set_point",
            &[(
                "point",
                "chart.point.from_index(o.get_x() + 4, o.get_x() * 100 + o.get_y())",
            )],
            json!([5, 110.0, index]),
        ),
        (
            "box.set_lefttop",
            &[
                ("left", "o.get_left() + 4"),
                ("top", "o.get_left() * 100 + o.get_top()"),
            ],
            json!([5, 110.0, 3, 2.0, index]),
        ),
        (
            "box.set_rightbottom",
            &[
                ("right", "o.get_right() + 4"),
                ("bottom", "o.get_right() * 100 + o.get_bottom()"),
            ],
            json!([1, 10.0, 7, 302.0, index]),
        ),
        (
            "box.set_xloc",
            &[
                ("left", "o.get_right()"),
                ("right", "o.get_left()"),
                (
                    "xloc",
                    "o.get_left() < o.get_right() ? xloc.bar_time : xloc.bar_index",
                ),
            ],
            json!([3, 10.0, 1, 2.0, time]),
        ),
        (
            "box.set_top_left_point",
            &[(
                "point",
                "chart.point.from_index(o.get_left() + 4, o.get_left() * 100 + o.get_top())",
            )],
            json!([5, 110.0, 3, 2.0, index]),
        ),
        (
            "box.set_bottom_right_point",
            &[(
                "point",
                "chart.point.from_index(o.get_right() + 4, o.get_right() * 100 + o.get_bottom())",
            )],
            json!([1, 10.0, 7, 302.0, index]),
        ),
    ]
}

#[test]
fn the_cases_name_every_setter_of_several_fields() {
    let point = Type::Object("chart.point".into());
    let mut several: Vec<&str> = drawing_function_surface()
        .iter()
        .filter(|spec| {
            let (namespace, member) = spec.name.split_once('.').expect("a namespace");
            // `table.cell` writes its attributes together, and the other cell
            // functions write one. A script cannot read any of them back.
            namespace != "table"
                && member.starts_with("set_")
                && spec.overloads.iter().any(|parameters| {
                    parameters.len() > 2 || parameters.iter().any(|p| p.ty == point)
                })
        })
        .map(|spec| spec.name.as_str())
        .collect();
    let cases = cases();
    let mut covered: Vec<&str> = cases.iter().map(|(setter, ..)| *setter).collect();
    several.sort_unstable();
    covered.sort_unstable();
    assert_eq!(covered, several);
}

#[test]
fn every_setter_of_several_fields_reads_the_drawing_from_before_the_call() {
    let mut wrong = Vec::new();
    for (setter, values, after) in cases() {
        let (namespace, member) = setter.split_once('.').expect("a namespace");
        let (_, kind, constructor, names) = OBJECTS
            .into_iter()
            .find(|(name, ..)| *name == namespace)
            .expect("an object of the namespace");
        let positional: Vec<&str> = values.iter().map(|(_, value)| *value).collect();
        let positional = positional.join(", ");
        // Written in the opposite order, which does not change the order in
        // which the values run.
        let named: Vec<String> = values
            .iter()
            .rev()
            .map(|(name, value)| format!("{name} = {value}"))
            .collect();
        let named = named.join(", ");
        for call in [
            format!("o.{member}({positional})"),
            format!("{setter}(o, {positional})"),
            format!("o.{member}({named})"),
            format!("{setter}({named}, id = o)"),
        ] {
            let result = run_with(
                &format!("var o = {constructor}\nif bar_index == 1\n    {call}"),
                &[],
            );
            let found = fields_after(&result, kind, names);
            if found != [after.clone()] {
                wrong.push(format!("{call}: {found:?}, expected {after}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_trend_line_keeps_its_slope_when_every_bar_extends_it() {
    // The line starts at 10 and rises by 2 for each bar.
    let result = run_with(
        "var l = line.new(0, 10.0, 2, 14.0)
l.set_xy2(bar_index + 3, l.get_price(bar_index + 3))
plot(l.get_y2())",
        &[],
    );
    let ends: Vec<Value> = result.plots[0]
        .values
        .iter()
        .map(|value| serde_json::to_value(value).expect("a value serializes"))
        .collect();
    assert_eq!(ends, [json!(16.0), json!(18.0), json!(20.0), json!(22.0)]);
}

#[test]
fn drawings_in_collections_and_objects_follow_the_same_rule() {
    // Each line from (0, 10) to (2, 14) is extended to bar 5, where it is at 20.
    let ends = line_ends(
        "type Channel
    line top
    array<line> others
new_line() => line.new(0, 10.0, 2, 14.0)
var listed = array.from(new_line(), new_line())
var channel = Channel.new(new_line(), array.from(new_line()))
var channels = array.from(Channel.new(new_line(), array.new<line>()))
var named = map.new<string, line>()
var grid = matrix.new<line>(1, 1)
if bar_index == 0
    named.put(\"a\", new_line())
    grid.set(0, 0, new_line())
if bar_index == 1
    listed.get(0).set_xy2(5, listed.get(0).get_price(5))
    line.set_xy2(listed.last(), 5, line.get_price(listed.last(), 5))
    channel.top.set_xy2(5, channel.top.get_price(5))
    channel.others.first().set_xy2(5, channel.others.first().get_price(5))
    channels.get(0).top.set_xy2(5, channels.get(0).top.get_price(5))
    named.get(\"a\").set_xy2(5, named.get(\"a\").get_price(5))
    grid.get(0, 0).set_xy2(5, grid.get(0, 0).get_price(5))",
    );
    assert_eq!(ends, vec![json!([5, 20.0]); 7]);
}

#[test]
fn functions_methods_loops_and_libraries_follow_the_same_rule() {
    // Each line from (0, 10) to (2, 14) grows by three bars, to 20.
    let library = "//@version=6
library(\"Lines\")
export grow(line which, int bars) =>
    which.set_xy2(which.get_x2() + bars, which.get_price(which.get_x2() + bars))
export method longer(line this, int bars) =>
    line.set_xy2(this, this.get_x2() + bars, this.get_price(this.get_x2() + bars))
";
    let result = run_with(
        "import me/Lines/1 as lines
grow(line which, int bars) =>
    which.set_xy2(which.get_x2() + bars, which.get_price(which.get_x2() + bars))
method stretch(line this, int bars) =>
    line.set_xy2(this, this.get_x2() + bars, this.get_price(this.get_x2() + bars))
new_line() => line.new(0, 10.0, 2, 14.0)
var all = array.from(new_line(), new_line(), new_line(), new_line(), new_line(), new_line(), new_line())
if bar_index == 1
    grow(all.get(0), 3)
    all.get(1).stretch(3)
    lines.grow(all.get(2), 3)
    all.get(3).longer(3)
    for i = 1 to 3
        all.get(4).set_xy2(all.get(4).get_x2() + 1, all.get(4).get_price(all.get(4).get_x2() + 1))
    while all.get(5).get_x2() < 5
        grow(all.get(5), 1)
    for [index, each] in all
        if index == 6
            each.set_xy2(each.get_x2() + 3, each.get_price(each.get_x2() + 3))",
        &[("me/Lines/1".to_string(), library.to_string())],
    );
    assert_eq!(
        fields_after(&result, "lines", &["x2", "y2"]),
        vec![json!([5, 20.0]); 7]
    );
}

#[test]
fn values_run_once_from_left_to_right() {
    let result = run_with(
        "var l = line.new(0, 10.0, 2, 14.0)
var next = array.from(5, 6, 7, 8, 9, 1)
if bar_index == 1
    l.set_xy2(next.shift(), next.shift() * 10 + l.get_x2())
if bar_index == 2
    l.set_xloc(next.shift(), next.shift(), next.shift() + l.get_x2() == 14 ? xloc.bar_time : xloc.bar_index)
plot(next.size())",
        &[],
    );
    // Bar 1 takes 5 and 6: x2 = 5 and y2 = 6 * 10 + 2. Bar 2 takes 7, 8 and 9,
    // and 9 plus the 5 of bar 1 is 14.
    assert_eq!(
        fields_after(&result, "lines", &["x1", "y1", "x2", "y2", "xloc"]),
        [json!([7, 10.0, 8, 62.0, "xloc.bar_time"])]
    );
    let left: Vec<Value> = result.plots[0]
        .values
        .iter()
        .map(|value| serde_json::to_value(value).expect("a value serializes"))
        .collect();
    assert_eq!(left, [json!(6.0), json!(4.0), json!(1.0), json!(1.0)]);
}

#[test]
fn a_value_that_changes_the_drawing_acts_before_the_call_writes() {
    let ends = line_ends(
        "move(line which) =>
    which.set_x2(100)
    which.get_y2() + which.get_x2()
place(line which) =>
    which.set_x2(100)
    7
var first = line.new(0, 10.0, 2, 14.0)
var second = line.new(0, 10.0, 2, 14.0)
if bar_index == 1
    first.set_xy2(first.get_x2() + 1, move(first))
    second.set_xy2(place(second), second.get_x2())",
    );
    // `first.get_x2()` runs before `move`, which leaves x2 at 100 and returns
    // 14 + 100. `second.get_x2()` runs after `place` has moved the end to 100.
    assert_eq!(ends, [json!([3, 114.0]), json!([7, 100.0])]);
}

#[test]
fn a_missing_value_is_written_after_the_others_are_read() {
    let ends = line_ends(
        "var no_time = line.new(0, 10.0, 2, 14.0)
var no_price = line.new(0, 10.0, 2, 14.0)
var empty = line.new(na, na, na, na)
if bar_index == 1
    no_time.set_xy2(na, no_time.get_x2())
    no_price.set_xy2(no_price.get_x2() + 1, na)
    empty.set_xy2(4, nz(empty.get_x2(), 9))",
    );
    assert_eq!(
        ends,
        [json!([null, 2.0]), json!([3, null]), json!([4, 9.0])]
    );
}

#[test]
fn every_value_runs_before_a_missing_drawing_stops_the_script() {
    for (second, stops_with) in [
        ("1.0", RuntimeErrorKind::NaFieldAccess),
        // The second value fails first, so the call never reaches its writes.
        (
            "array.get(array.new<float>(), 3)",
            RuntimeErrorKind::CollectionIndexOutOfBounds,
        ),
    ] {
        let result = execute(
            &format!("line l = na\nl.set_xy2(1, {second})\nplot(close)"),
            &[],
        );
        let kinds: Vec<_> = result.runtime_errors.iter().map(|e| e.kind).collect();
        assert_eq!(kinds, [stops_with], "{second}");
    }
}
