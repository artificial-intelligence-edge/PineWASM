//! A bare `na` as the object argument of a drawing function takes the type of
//! the parameter, so it acts like a variable of that type that holds `na`:
//! `delete` and a setter do nothing, and a getter returns `na`. `table.cell`
//! stops the run with `NaFieldAccess`.

use pinewasm_compiler::{
    compile_and_run, CompileOptions, MarketData, RunOptions, RunResult, RuntimeErrorKind, Value,
};
use pinewasm_hir::drawing::{drawing_function_surface, DrawingFunctionSpec};
use pinewasm_hir::Type;

const CLOSE: [f64; 3] = [10.0, 12.0, 11.0];

fn run_body(body: &str) -> RunResult {
    let market = MarketData {
        open: CLOSE.to_vec(),
        high: CLOSE.to_vec(),
        low: CLOSE.to_vec(),
        close: CLOSE.to_vec(),
        volume: vec![1.0; CLOSE.len()],
        ..MarketData::default()
    };
    compile_and_run(
        &format!("//@version=6\nindicator(\"T\", overlay=true)\n{body}"),
        &market,
        CompileOptions::default(),
        &RunOptions::default(),
    )
}

fn error_codes(run: &RunResult) -> Vec<&str> {
    run.diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.is_error())
        .map(|diagnostic| diagnostic.code.as_deref().unwrap_or("none"))
        .collect()
}

/// `run` compiled, reached the last bar and plotted `close`.
fn assert_ran(body: &str, run: &RunResult) {
    assert_eq!(error_codes(run), [""; 0], "{body}");
    assert!(
        run.runtime_errors.is_empty(),
        "{body}: {:?}",
        run.runtime_errors
    );
    assert_eq!(run.plots[0].values, CLOSE.map(Value::Float), "{body}");
}

/// `run` compiled and stopped on the first bar because an object is `na`.
fn assert_stopped(body: &str, run: &RunResult) {
    assert_eq!(error_codes(run), [""; 0], "{body}");
    let kinds: Vec<_> = run.runtime_errors.iter().map(|error| error.kind).collect();
    assert_eq!(kinds, [RuntimeErrorKind::NaFieldAccess], "{body}");
    assert_eq!(run.bars_executed, 0, "{body}");
}

/// The drawing functions without a result whose first parameter is a drawing:
/// `delete`, the setters and the table-cell functions.
fn mutators() -> impl Iterator<Item = &'static DrawingFunctionSpec> {
    drawing_function_surface()
        .iter()
        .filter(|spec| spec.ret == Type::Void)
}

/// Only `table.cell` needs a table.
fn needs_a_table(name: &str) -> bool {
    name == "table.cell"
}

/// A value for each parameter after the object.
fn other_arguments(spec: &DrawingFunctionSpec) -> Vec<(&str, String)> {
    spec.overloads[0][1..]
        .iter()
        .map(|param| {
            let value = match &param.ty {
                Type::Int => "1".to_string(),
                Type::Float => "2.0".to_string(),
                Type::Bool => "true".to_string(),
                Type::Color => "color.red".to_string(),
                Type::Object(name) if name == "chart.point" => "chart.point.now(1.0)".to_string(),
                Type::Object(name) => format!("{name}(na)"),
                Type::Array(_) => "array.new<chart.point>()".to_string(),
                ty if ty.is_text_format() => "text.format_none".to_string(),
                _ => match param.name.as_str() {
                    "position" => "position.top_left",
                    "xloc" => "xloc.bar_index",
                    "yloc" => "yloc.price",
                    "extend" => "extend.none",
                    "text_size" | "size" => "size.small",
                    "text_halign" | "textalign" => "text.align_left",
                    "text_valign" => "text.align_top",
                    "text_wrap" => "text.wrap_none",
                    "text_font_family" => "font.family_default",
                    "style" if spec.name.starts_with("label.") => "label.style_label_up",
                    "style" | "line_style" | "border_style" => "line.style_solid",
                    _ => "\"x\"",
                }
                .to_string(),
            };
            (param.name.as_str(), value)
        })
        .collect()
}

#[test]
fn every_mutator_takes_na_like_a_typed_missing_drawing() {
    let (mut deletes, mut others, mut cells) = (0, 0, 0);
    for spec in mutators() {
        let object = &spec.overloads[0][0];
        let Type::Object(kind) = &object.ty else {
            panic!("`{}` does not start with a drawing", spec.name);
        };
        let rest = other_arguments(spec);
        let positional: String = rest.iter().map(|(_, v)| format!(", {v}")).collect();
        let named: String = rest.iter().map(|(n, v)| format!("{n}={v}, ")).collect();
        let name = &spec.name;
        for call in [
            // The typed variable shows what the bare `na` must do.
            format!("var {kind} missing = na\n{name}(missing{positional})\n"),
            format!("{name}(na{positional})\n"),
            format!("{name}((na){positional})\n"),
            format!("{name}({named}{}=na)\n", object.name),
            format!("{name}(close > 11 ? na : na{positional})\n"),
        ] {
            let body = format!("{call}plot(close)\n");
            let run = run_body(&body);
            if needs_a_table(name) {
                assert_stopped(&body, &run);
            } else {
                assert_ran(&body, &run);
                assert!(run.drawings.lines.is_empty(), "{body}");
                assert!(run.drawings.tables.is_empty(), "{body}");
            }
        }
        if name.ends_with(".delete") {
            deletes += 1;
        } else if needs_a_table(name) {
            cells += 1;
        } else {
            others += 1;
        }
    }
    assert_eq!(deletes, 6);
    assert!(others > 60, "only {others} setters");
    assert_eq!(cells, 1);
}

#[test]
fn deleting_na_leaves_the_live_drawings() {
    let body = "\
if barstate.isfirst
    a = line.new(0, 1.0, 1, 2.0)
    b = line.new(0, 3.0, 1, 4.0)
    label.new(0, 1.0, \"x\")
    box.new(0, 2.0, 1, 1.0)
    linefill.new(a, b, color.red)
    polyline.new(array.from(chart.point.from_index(0, 1.0), chart.point.from_index(1, 2.0)))
    table.new(position.top_right, 1, 1)
line.delete(na)
label.delete(na)
box.delete(na)
linefill.delete(na)
polyline.delete(na)
table.delete(na)
plot(close)
";
    let run = run_body(body);
    assert_ran(body, &run);
    let drawings = &run.drawings;
    assert_eq!(drawings.lines.len(), 2);
    assert_eq!(drawings.labels.len(), 1);
    assert_eq!(drawings.boxes.len(), 1);
    assert_eq!(drawings.linefills.len(), 1);
    assert_eq!(drawings.polylines.len(), 1);
    assert_eq!(drawings.tables.len(), 1);
}

/// A setter that leaves out its optional value checks its object the same way.
#[test]
fn setters_without_a_value_take_a_bare_na_object() {
    for call in [
        "label.set_size(na)",
        "label.set_text_formatting(id=na)",
        "box.set_text_formatting(na)",
        "table.set_frame_width(na)",
        "table.set_border_color(table_id=na)",
        "table.cell_set_text_size(na, 0, 0)",
        "table.cell_set_text_formatting(na, 0, 0)",
    ] {
        let body = format!("{call}\nplot(close)\n");
        assert_ran(&body, &run_body(&body));
    }
    for call in ["label.set_size(line(na))", "box.set_text_formatting(1)"] {
        let run = run_body(&format!("{call}\nplot(close)\n"));
        assert_eq!(error_codes(&run), ["E0238"], "{call}");
    }
}

#[test]
fn a_table_cell_on_na_that_never_runs_does_not_stop_the_script() {
    let body = "if close < 0\n    table.cell(na, 0, 0)\nplot(close)\n";
    assert_ran(body, &run_body(body));
}

#[test]
fn delete_accepts_na_in_functions_loops_and_branches() {
    for body in [
        "f() =>\n    line.delete(na)\n    close\nplot(f())\n",
        "for i = 0 to 2\n    label.delete(na)\nplot(close)\n",
        "switch\n    close > 11 => box.delete(na)\n    => table.delete(na)\nplot(close)\n",
        "var line l = line.new(0, 1.0, 1, 2.0)\nline.delete(close > 11 ? l : na)\nplot(close)\n",
    ] {
        assert_ran(body, &run_body(body));
    }
}

#[test]
fn point_setters_take_a_bare_na_point() {
    for (create, name) in [
        ("line.new(0, 1.0, 1, 2.0)", "line.set_first_point"),
        ("line.new(0, 1.0, 1, 2.0)", "line.set_second_point"),
        ("label.new(0, 1.0)", "label.set_point"),
        ("box.new(0, 2.0, 1, 1.0)", "box.set_top_left_point"),
        ("box.new(0, 2.0, 1, 1.0)", "box.set_bottom_right_point"),
    ] {
        for call in [
            format!("var chart.point p = na\n{name}(d, p)\n"),
            format!("{name}(d, na)\n"),
            format!("{name}(point=na, id=d)\n"),
        ] {
            let body = format!("d = {create}\n{call}plot(close)\n");
            assert_stopped(&body, &run_body(&body));
        }
    }
}

#[test]
fn point_constructors_take_a_bare_na_point() {
    for (typed, bare) in [
        (
            "line.new(first_point=p, second_point=p)",
            "line.new(first_point=na, second_point=na)",
        ),
        // The named point selects the point form, so the first `na` is a point.
        (
            "line.new(p, second_point=q)",
            "line.new(na, second_point=q)",
        ),
        ("box.new(p, bottom_right=q)", "box.new(na, bottom_right=q)"),
        ("line.new(q, p)", "line.new(q, na)"),
        ("line.new(q, p)", "line.new(q, (na))"),
        ("line.new(q, p)", "line.new(q, close > 11 ? na : na)"),
        ("label.new(point=p)", "label.new(point=na)"),
        (
            "label.new(text=\"x\", point=p)",
            "label.new(text=\"x\", point=na)",
        ),
        (
            "box.new(top_left=p, bottom_right=q)",
            "box.new(top_left=na, bottom_right=q)",
        ),
        ("box.new(q, p)", "box.new(q, na)"),
    ] {
        let points = "chart.point p = na\nq = chart.point.now(1.0)\n";
        for call in [typed, bare] {
            let body = format!("{points}{call}\nplot(close)\n");
            assert_stopped(&body, &run_body(&body));
            // A call that never runs does not stop the script.
            let body = format!("{points}if close < 0\n    {call}\nplot(close)\n");
            assert_ran(&body, &run_body(&body));
        }
    }
}

#[test]
fn a_constructor_point_of_another_type_is_still_refused_once() {
    for call in [
        "label.new(point=1)",
        "line.new(chart.point.now(1.0), close > 11 ? 1 : na)",
        "box.new(top_left=chart.point.now(1.0), bottom_right=line(na))",
    ] {
        let run = run_body(&format!("{call}\nplot(close)\n"));
        assert_eq!(error_codes(&run), ["E0237"], "{call}");
    }
}

#[test]
fn a_receiver_of_another_type_is_still_refused_once() {
    for call in [
        "line.delete(1)",
        "line.delete(label(na))",
        "line.set_x1(label(na), 1)",
        "line.set_xy1(1.5, 1, 2.0)",
        "line.set_first_point(\"x\", chart.point.now(1.0))",
        "table.set_bgcolor(1, color.red)",
        "table.cell(line(na), 0, 0)",
        "table.cell_set_text(1, 0, 0, \"x\")",
        "table.clear(1, 0, 0)",
        "table.merge_cells(1, 0, 0, 0, 0)",
        "line.delete(close > 11 ? 1 : na)",
    ] {
        let run = run_body(&format!("{call}\nplot(close)\n"));
        assert_eq!(error_codes(&run), ["E0238"], "{call}");
    }
}
