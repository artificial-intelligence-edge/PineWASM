//! A script often declares `var line l = na`, creates the line on a later bar
//! and calls its setters on every bar. A setter on a drawing that is `na` does
//! nothing, and a copy of one is `na`. The functions that address the cells of
//! a table and objects of user-defined types still need an object.
//!
//! The limit order example of `strategy.entry` in the Pine v6 reference calls
//! two setters on a line before the line exists.

use pinewasm_compiler::{
    compile, run_program, CompileOptions, MarketData, Program, RealtimeSim, RunOptions, RunResult,
    RuntimeErrorKind, Tick, Value,
};

const CLOSE: [f64; 3] = [10.0, 12.0, 11.0];

fn script(body: &str) -> String {
    format!("//@version=6\nindicator(\"T\", overlay=true)\n{body}")
}

fn market() -> MarketData {
    MarketData {
        open: CLOSE.to_vec(),
        high: CLOSE.to_vec(),
        low: CLOSE.to_vec(),
        close: CLOSE.to_vec(),
        volume: vec![1.0; CLOSE.len()],
        time: (0..CLOSE.len() as i64).map(|bar| bar * 60_000).collect(),
        ..MarketData::default()
    }
}

fn program(source: &str) -> Program {
    let result = compile(source, CompileOptions::default());
    assert!(result.success, "{source}\n{:?}", result.diagnostics);
    result.program.expect("program")
}

fn run(body: &str) -> RunResult {
    run_program(&program(&script(body)), &market(), &RunOptions::default())
}

/// The values of every plot. The run must reach the last bar.
fn plots(body: &str) -> Vec<Vec<Option<f64>>> {
    plots_of(body, &run(body))
}

fn plots_of(body: &str, run: &RunResult) -> Vec<Vec<Option<f64>>> {
    assert!(
        run.runtime_errors.is_empty(),
        "{body}: {:?}",
        run.runtime_errors
    );
    run.plots
        .iter()
        .map(|plot| plot.values.iter().map(number).collect())
        .collect()
}

fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Int(value) => Some(*value as f64),
        Value::Float(value) => Some(*value),
        Value::Na => None,
        other => panic!("not a number: {other:?}"),
    }
}

fn all(value: f64) -> Vec<Option<f64>> {
    vec![Some(value); CLOSE.len()]
}

fn some(values: [f64; 3]) -> Vec<Option<f64>> {
    values.map(Some).to_vec()
}

fn assert_stops(body: &str) {
    let run = run(body);
    let kinds: Vec<_> = run.runtime_errors.iter().map(|error| error.kind).collect();
    assert_eq!(kinds, [RuntimeErrorKind::NaFieldAccess], "{body}");
    assert_eq!(run.bars_executed, 0, "{body}");
}

fn field(drawing: &pinewasm_compiler::DrawingObject, name: &str) -> Option<f64> {
    number(&drawing.fields[name])
}

#[test]
fn setters_wait_for_a_line_that_a_later_bar_creates() {
    for setters in [
        "line.set_x2(l, bar_index + 5)\nline.set_y2(l, close)\n",
        "l.set_x2(bar_index + 5)\nl.set_y2(close)\n",
        "line.set_xy2(l, bar_index + 5, close)\n",
        "l.set_xy2(y=close, x=bar_index + 5)\n",
        "l.set_second_point(chart.point.from_index(bar_index + 5, close))\n",
    ] {
        let body = format!(
            "var line l = na\nif bar_index == 1\n    l := line.new(0, close, bar_index, 50.0)\n\
             {setters}plot(line.get_x2(l))\nplot(line.get_y2(l))\n"
        );
        let result = run(&body);
        assert_eq!(
            plots_of(&body, &result),
            [
                vec![None, Some(6.0), Some(7.0)],
                vec![None, Some(12.0), Some(11.0)]
            ],
            "{body}"
        );
        // One line, from (0, 12) to (7, 11).
        let lines = &result.drawings.lines;
        assert_eq!(lines.len(), 1, "{body}");
        let ends = ["x1", "y1", "x2", "y2"].map(|name| field(&lines[0], name).unwrap());
        assert_eq!(ends, [0.0, 12.0, 7.0, 11.0], "{body}");
    }
}

/// The form of the `strategy.entry` example, with fixed bars.
#[test]
fn a_method_with_two_setters_runs_before_its_line_exists() {
    let body = "\
method stopExtend(line l) =>
    l.set_x2(bar_index)
    l.set_extend(extend.none)
var line limit = na
if bar_index != 1
    limit.stopExtend()
if bar_index == 1
    limit := line.new(bar_index, close, bar_index + 1, close, extend=extend.right)
plot(close)
";
    let result = run(body);
    assert_eq!(plots_of(body, &result), [some(CLOSE)]);
    let lines = &result.drawings.lines;
    assert_eq!(lines.len(), 1);
    assert_eq!(field(&lines[0], "x2"), Some(2.0));
    assert_eq!(
        lines[0].fields["extend"],
        Value::String("extend.none".into())
    );
}

#[test]
fn the_drawing_can_come_from_any_expression() {
    for body in [
        "a = array.new<line>(2)\na.get(1).set_x1(3)\narray.get(a, 0).set_xy1(3, close)\n",
        "for l in array.new<line>(2)\n    l.set_color(color.red)\n",
        "m = map.new<string, label>()\nm.get(\"none\").set_text(\"x\")\nlabel.set_xy(m.get(\"none\"), 1, close)\n",
        "m = matrix.new<box>(1, 1)\nm.get(0, 0).set_top(close)\nbox.set_rightbottom(m.get(0, 0), 1, close)\n",
        "type Holder\n    line ln\nh = Holder.new()\nh.ln.set_x2(bar_index)\nline.set_xy2(h.ln, 1, close)\n",
        "line l = na\nl[1].set_x2(bar_index)\nline.set_xy2(l[1], bar_index, close)\n",
        "linefill.get_line1(linefill(na)).set_x1(4)\n",
        "f() =>\n    line l = na\n    l\nf().set_x1(4)\nline.set_style(f(), line.style_dashed)\n",
        "line l = na\nlabel b = na\n(close > 11 ? l : na).set_x1(1)\nlabel.set_text(b, close > 11 ? \"a\" : \"b\")\n",
        "line l = na\nlinefill.set_color(linefill.new(l, l, color.red), color.blue)\n",
        "polyline p = na\np.set_closed(true)\npolyline.set_line_color(p, color.red)\n\
         polyline.set_fill_color(na, color.red)\n",
        "label b = na\nbox x = na\nb.set_text_formatting(text.format_bold + text.format_italic)\n\
         b.set_size(bar_index + 10)\nx.set_text_size(12)\n",
    ] {
        let body = format!("{body}plot(close)\n");
        assert_eq!(plots(&body), [some(CLOSE)], "{body}");
    }
}

#[test]
fn a_setter_on_na_works_in_every_block() {
    for body in [
        "f(line l) =>\n    l.set_x1(3)\nf(na)\n",
        "f(line l) =>\n    l.set_xy1(3, close)\nvar line l = na\nf(l)\n",
        "var line l = na\nclose > 11 ? l.set_x1(3) : l.set_xy2(4, close)\n",
        "var line l = na\nif close > 11\n    l.set_x1(3)\nelse\n    l.set_x2(3)\n",
        "var line l = na\nswitch\n    close > 11 => l.set_x1(3)\n    => l.set_x2(3)\n",
        "var line l = na\nfor i = 0 to 2\n    l.set_x1(i)\n",
        "var line l = na\ni = 0\nwhile i < 2\n    l.set_x1(i)\n    i += 1\n",
    ] {
        let body = format!("{body}plot(close)\n");
        assert_eq!(plots(&body), [some(CLOSE)], "{body}");
    }
}

/// The end of a counted loop runs a function with a setter once per test.
#[test]
fn a_loop_end_can_set_or_copy_a_drawing() {
    let body = "\
f(line l) =>
    l.set_x1(3)
    2
g(label q) =>
    label.copy(q)
    1
var line l = na
var label none = na
passes = 0
for i = 0 to f(l)
    passes += 1
for i = 0 to g(none)
    passes += 1
plot(passes)
plot(array.size(label.all))
";
    assert_eq!(plots(body), [all(5.0), all(0.0)]);
}

#[test]
fn arguments_run_once_also_when_the_drawing_is_na() {
    let setup =
        "var calls = array.new_int()\nf(int x) =>\n    calls.push(x)\n    x\nvar line l = na\n";
    for (call, per_bar) in [
        ("line.set_x2(l, f(5))", 1.0),
        ("l.set_xy1(f(5), f(6))", 2.0),
        ("l.set_xy1(y=f(5), x=f(6))", 2.0),
        (
            "l.set_first_point(chart.point.from_index(f(5), close))",
            1.0,
        ),
    ] {
        let body = format!("{setup}{call}\nplot(calls.size())\n");
        let expected = [per_bar, 2.0 * per_bar, 3.0 * per_bar];
        assert_eq!(plots(&body), [some(expected)], "{call}");
    }
    // Named arguments run in the order of the parameters.
    let body = format!("{setup}l.set_xy1(y=f(5), x=f(6))\nplot(calls.get(0))\n");
    assert_eq!(plots(&body), [all(6.0)]);
}

/// A cumulative sum in an argument counts the bars on which the line is `na`.
#[test]
fn state_in_an_argument_counts_the_bars_without_a_drawing() {
    for setter in [
        "l.set_y1(ta.cum(close))",
        "l.set_xy1(0, ta.cum(close))",
        "l.set_first_point(chart.point.from_index(0, ta.cum(close)))",
    ] {
        let body = format!(
            "var line l = na\nif bar_index == 1\n    l := line.new(0, 1.0, 1, 1.0)\n\
             {setter}\nplot(l.get_y1())\n"
        );
        assert_eq!(
            plots(&body),
            [vec![None, Some(22.0), Some(33.0)]],
            "{setter}"
        );
    }
}

/// The values of a setter are calculated before it writes its first field.
#[test]
fn a_compound_setter_reads_the_drawing_from_before_the_call() {
    let body = "\
var label b = label.new(10, 20.0)
if bar_index == 0
    label.set_xy(b, label.get_x(b) + 5, label.get_x(b) * 1.0)
plot(b.get_x())
plot(b.get_y())
";
    assert_eq!(plots(body), [all(15.0), all(10.0)]);
}

#[test]
fn a_drawing_that_an_argument_removes_is_not_written() {
    let body = "\
f(line l) =>
    l.delete()
    5
l = line.new(0, 1.0, 1, 2.0)
l.set_x2(f(l))
k = line.new(0, 1.0, 1, 2.0)
k.set_xy1(f(k), close)
plot(array.size(line.all))
";
    assert_eq!(plots(body), [all(0.0)]);
    // The argument puts another table in the place of `t`.
    let body = "\
f() =>
    table.new(position.top_left, 1, 1, bgcolor=#0000FF)
    #FF0000
t = table.new(position.top_left, 1, 1)
t.set_bgcolor(f())
plot(close)
";
    let result = run(body);
    assert_eq!(plots_of(body, &result), [some(CLOSE)]);
    assert_eq!(result.drawings.tables.len(), 1);
    assert!(matches!(
        result.drawings.tables[0].fields["bgcolor"],
        Value::Color { r: 0, b: 255, .. }
    ));
}

const POINT_SETTERS: [(&str, &str); 5] = [
    ("line.new(0, 1.0, 1, 2.0)", "line.set_first_point"),
    ("line.new(0, 1.0, 1, 2.0)", "line.set_second_point"),
    ("label.new(0, 1.0)", "label.set_point"),
    ("box.new(0, 2.0, 1, 1.0)", "box.set_top_left_point"),
    ("box.new(0, 2.0, 1, 1.0)", "box.set_bottom_right_point"),
];

/// An `na` point matters only to a drawing that is there.
#[test]
fn point_setters_read_the_point_only_for_a_live_drawing() {
    for (create, name) in POINT_SETTERS {
        let kind = name.split('.').next().unwrap();
        for point in ["chart.point.now(close)", "p", "na"] {
            for drawing in [
                format!("var {kind} d = na\n"),
                format!("d = {create}\n{kind}.delete(d)\n"),
            ] {
                let body =
                    format!("chart.point p = na\n{drawing}{name}(d, {point})\nplot(close)\n");
                assert_eq!(plots(&body), [some(CLOSE)], "{body}");
            }
        }
        assert_stops(&format!(
            "chart.point p = na\nd = {create}\n{name}(d, p)\nplot(close)\n"
        ));
    }
}

#[test]
fn a_copy_of_na_is_na_and_creates_nothing() {
    let kinds: Vec<&str> = pinewasm_hir::drawing::drawing_function_surface()
        .iter()
        .filter_map(|spec| spec.name.strip_suffix(".copy"))
        .filter(|kind| *kind != "chart.point")
        .collect();
    assert!(kinds.len() >= 3, "{kinds:?}");
    for kind in kinds {
        for copy in [
            format!("{kind}.copy(d)"),
            "d.copy()".to_string(),
            format!("{kind}.copy(na)"),
        ] {
            let body = format!(
                "var {kind} d = na\nc = {copy}\nplot(na(c) ? 1 : 0)\nplot(array.size({kind}.all))\n"
            );
            assert_eq!(plots(&body), [all(1.0), all(0.0)], "{body}");
        }
    }
    // A setter on that copy does nothing either.
    let body = "line l = na\nl.copy().set_x1(3)\nplot(array.size(line.all))\n";
    assert_eq!(plots(body), [all(0.0)]);
}

#[test]
fn a_copy_of_a_live_drawing_is_a_second_drawing() {
    let body = "\
var label a = label.new(1, 5.0)
var label b = a.copy()
if bar_index == 0
    b.set_y(7.0)
plot(a.get_y())
plot(b.get_y())
plot(array.size(label.all))
";
    assert_eq!(plots(body), [all(5.0), all(7.0), all(2.0)]);
}

#[test]
fn a_copy_of_a_deleted_drawing_is_na() {
    let deleted = "l = line.new(0, 1.0, 1, 2.0)\nl.delete()\nc = l.copy()\n\
                   plot(na(c) ? 1 : 0)\nplot(array.size(line.all))\n";
    assert_eq!(plots(deleted), [all(1.0), all(0.0)]);
}

/// A copy can stand alone as a statement. A choice that the script writes is
/// another matter: its value is thrown away.
#[test]
fn a_copy_as_a_statement_gives_no_warning() {
    let warnings = |body: &str| -> Vec<String> {
        compile(&script(body), CompileOptions::default())
            .diagnostics
            .into_iter()
            .filter_map(|diagnostic| diagnostic.code)
            .collect()
    };
    for call in ["label.copy(b)", "b.copy()", "label.copy(label.new(0, 1.0))"] {
        let body = format!("var label b = na\n{call}\nplot(close)\n");
        assert_eq!(warnings(&body), [""; 0], "{call}");
    }
    let body = "na(close) ? label(na) : label.new(0, 1.0)\nplot(close)\n";
    assert_eq!(warnings(body), ["W0002"]);
}

#[test]
fn table_attributes_can_be_set_without_a_table() {
    let setters = "\
t.set_position(position.bottom_left)
t.set_bgcolor(#00FF00)
t.set_bgcolor()
t.set_frame_color(color.red)
t.set_frame_width(2)
t.set_border_color(color.red)
t.set_border_width(bar_index + 1)
plot(close)
";
    for (create, left) in [
        ("var table t = na\n", 0),
        ("t = table.new(position.top_left, 1, 1)\nt.delete()\n", 0),
        // A new table in the same position takes the place of `t`.
        (
            "t = table.new(position.top_left, 1, 1)\n\
             u = table.new(position.top_left, 1, 1, bgcolor=#0000FF)\n",
            1,
        ),
    ] {
        let body = format!("{create}{setters}");
        let result = run(&body);
        assert_eq!(plots_of(&body, &result), [some(CLOSE)], "{body}");
        assert_eq!(result.drawings.tables.len(), left, "{body}");
        for table in &result.drawings.tables {
            assert_eq!(
                table.fields["position"],
                Value::String("position.top_left".into())
            );
            assert!(matches!(
                table.fields["bgcolor"],
                Value::Color { g: 0, b: 255, .. }
            ));
        }
    }
}

/// A new table in the same position takes the place of `old`. The functions
/// that address cells do nothing on `old` and leave the new table alone.
#[test]
fn cell_functions_do_nothing_on_a_replaced_table() {
    for call in [
        "table.cell(old, f(0), 1, \"x\")",
        "old.cell_set_text(f(0), 1, \"x\")",
        "table.cell_set_bgcolor(old, f(0), 1, color.red)",
        "table.clear(old, f(0), 0)",
        "old.clear(f(0), 0, 1, 1)",
        "table.merge_cells(old, f(0), 0, 1, 1)",
        "saved.get(0).merge_cells(f(0), 0, 1, 1)",
    ] {
        let body = format!(
            "var calls = array.new_int()\nf(int x) =>\n    calls.push(x)\n    x\n\
             var table old = table.new(position.top_left, 2, 2)\nvar saved = array.from(old)\n\
             var table new = table.new(position.top_left, 1, 1)\n\
             if barstate.isfirst\n    new.cell(0, 0, \"kept\")\n\
             {call}\nplot(calls.size())\nplot(na(old) ? 1 : 0)\n"
        );
        let result = run(&body);
        assert_eq!(
            plots_of(&body, &result),
            [some([1.0, 2.0, 3.0]), all(1.0)],
            "{call}"
        );
        let tables = &result.drawings.tables;
        assert_eq!(tables.len(), 1, "{call}");
        assert_eq!(tables[0].cells.len(), 1, "{call}");
        let cell = &tables[0].cells[0];
        assert_eq!((cell.column, cell.row, cell.merged), (0, 0, false));
        assert_eq!(cell.attrs["text"], Value::String("kept".into()), "{call}");
    }
}

#[test]
fn cell_functions_still_need_a_table() {
    for call in [
        "t.cell(0, 0, \"x\")",
        "t.cell_set_text(0, 0, \"x\")",
        "t.cell_set_bgcolor(0, 0, color.red)",
        "t.clear(0, 0)",
        "t.merge_cells(0, 0, 0, 0)",
    ] {
        assert_stops(&format!("var table t = na\n{call}\nplot(close)\n"));
    }
}

#[test]
fn user_types_and_points_still_need_an_object() {
    for body in [
        "type T\n    float x\nT t = na\nt.x := 1.0\n",
        "type T\n    float x\nT t = na\nplot(t.x)\n",
        "type T\n    float x\nT t = na\nc = t.copy()\n",
        "type T\n    line l\nT t = na\nt.l.set_x1(3)\n",
        "type T\n    line l\nT t = na\nt.l := line.copy(na)\n",
        "chart.point p = na\nc = chart.point.copy(p)\n",
        "chart.point p = na\np.price := 1.0\n",
    ] {
        assert_stops(&format!("{body}plot(close)\n"));
    }
}

/// `line.new(...)` is never `na`, so its setters need no test.
#[test]
fn a_new_drawing_is_set_without_a_test() {
    for (setter, values, x1, y1) in [
        ("set_x1", "3", 3.0, 1.0),
        ("set_xy1", "3, 4.0", 3.0, 4.0),
        (
            "set_first_point",
            "chart.point.from_index(3, 4.0)",
            3.0,
            4.0,
        ),
    ] {
        let source = script(&format!(
            "if bar_index == 0\n    line.{setter}(line.new(0, 1.0, 1, 2.0), {values})\nplot(close)\n"
        ));
        let program = program(&source);
        let tests = program.main().code.iter().filter(|instruction| {
            matches!(
                instruction,
                pinewasm_csil::CsilInstr::CallPure {
                    func: pinewasm_hir::PureFunc::Na,
                    ..
                }
            )
        });
        assert_eq!(tests.count(), 0, "{setter}");
        let result = run_program(&program, &market(), &RunOptions::default());
        assert_eq!(result.drawings.lines.len(), 1);
        assert_eq!(field(&result.drawings.lines[0], "x1"), Some(x1), "{setter}");
        assert_eq!(field(&result.drawings.lines[0], "y1"), Some(y1), "{setter}");
    }
}

/// The line is created on the first tick of an open bar. Each later tick runs
/// the bar again from a state without the line.
#[test]
fn live_ticks_set_a_line_that_the_open_bar_creates() {
    let body = "\
var line l = na
l.set_y2(close)
if barstate.isrealtime and na(l)
    l := line.new(0, 1.0, 1, 2.0)
l.set_x2(bar_index + 100)
plot(l.get_y2())
plot(l.get_x2())
plot(array.size(line.all))
";
    let tick = |bar: usize, close: f64, last: bool| Tick {
        bar_index: bar,
        time: bar as i64 * 60_000,
        open: close,
        high: close,
        low: close,
        close,
        volume: 1.0,
        trading_day: None,
        is_bar_close: last,
    };
    let result = run_program(
        &program(&script(body)),
        &market(),
        &RunOptions {
            realtime: Some(RealtimeSim {
                ticks: vec![
                    tick(3, 20.0, false),
                    tick(3, 21.0, false),
                    tick(3, 22.0, true),
                    tick(4, 30.0, false),
                    tick(4, 31.0, true),
                ],
            }),
            ..RunOptions::default()
        },
    );
    // Bar 3 creates the line after its first setter ran. Bar 4 moves it.
    assert_eq!(
        plots_of(body, &result),
        [
            vec![None, None, None, Some(2.0), Some(31.0)],
            vec![None, None, None, Some(103.0), Some(104.0)],
            vec![Some(0.0), Some(0.0), Some(0.0), Some(1.0), Some(1.0)],
        ]
    );
}

#[test]
fn a_requested_expression_can_set_its_own_missing_line() {
    let body = "\
f() =>
    var line l = na
    l.set_x1(1)
    l.set_xy1(1, close)
    close
plot(request.security(syminfo.tickerid, timeframe.period, f()))
";
    assert_eq!(plots(body), [some(CLOSE)]);
}

/// A request still cannot change what the script holds, and the message names
/// the script's own variable.
#[test]
fn a_requested_expression_still_cannot_set_a_line_of_the_script() {
    for (setup, call, name) in [
        ("var line held = na", "held.set_x1(1)", "held"),
        ("var line held = na", "held.set_x1(bar_index * 2)", "held"),
        ("var line held = na", "held.set_xy1(1, close * 2)", "held"),
        (
            "var lines = array.new<line>(1)",
            "lines.get(0).set_xy1(1, close)",
            "lines",
        ),
    ] {
        let result = compile(
            &script(&format!(
                "{setup}\nf() =>\n    {call}\n    close\n\
                 plot(request.security(syminfo.tickerid, timeframe.period, f()))\n"
            )),
            CompileOptions::default(),
        );
        let errors: Vec<_> = result
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.is_error())
            .collect();
        assert_eq!(errors.len(), 1, "{call}: {errors:?}");
        assert_eq!(errors[0].code.as_deref(), Some("E0244"), "{call}");
        assert!(
            errors[0].message.contains(&format!("holds in `{name}`")),
            "{call}: {}",
            errors[0].message
        );
    }
}

/// The program uses only instructions that every runtime has, and a program
/// that was stored as JSON gives the same result.
#[test]
fn a_stored_program_gives_the_same_result() {
    let body = "var line l = na\nif bar_index == 1\n    l := line.new(0, close, 1, close)\n\
                l.set_x2(bar_index + 5)\nc = l.copy()\nplot(l.get_x2())\nplot(na(c) ? 1 : 0)\n";
    let original = program(&script(body));
    assert_eq!(original.header.runtime_abi_version, 0);
    let stored = Program::from_json(&original.to_json()).expect("stored program");
    for program in [&original, &stored] {
        let result = run_program(program, &market(), &RunOptions::default());
        assert_eq!(
            plots_of(body, &result),
            [
                vec![None, Some(6.0), Some(7.0)],
                vec![Some(1.0), Some(0.0), Some(0.0)]
            ]
        );
    }
}
