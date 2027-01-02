//! chart.point coordinates and expression evaluation regressions.
//! Expectations are scalar language semantics, independent of renderer geometry.
use pinewasm_compiler::{
    compile_and_run, CompileOptions, MarketData, RunOptions, RunResult, Value,
};
use serde_json::{json, Value as Json};

const FIRST: i64 = 1_700_000_000_000;
const STEP: i64 = 86_400_000;

fn evaluate(body: &str) -> RunResult {
    let market = MarketData {
        open: vec![10.0; 8],
        high: vec![12.0; 8],
        low: vec![9.0; 8],
        close: vec![11.0; 8],
        volume: vec![100.0; 8],
        time: (0..8).map(|i| FIRST + i * STEP).collect(),
        timeframe: "1D".into(),
        ..MarketData::default()
    };
    let result = compile_and_run(
        &format!("//@version=6\nindicator(\"Point coordinates\",overlay=true)\n{body}"),
        &market,
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        result.diagnostics.iter().all(|d| !d.is_error()),
        "{:?}",
        result.diagnostics
    );
    result
}

fn run(body: &str) -> RunResult {
    let result = evaluate(body);
    assert!(
        result.runtime_errors.is_empty(),
        "{:?}",
        result.runtime_errors
    );
    assert_eq!(result.bars_executed, 8);
    result
}

fn drawings(result: &RunResult) -> Json {
    serde_json::to_value(&result.drawings).unwrap()
}

fn assert_plot(result: &RunResult, slot: usize, expected: &[i64]) {
    assert_eq!(result.plots[slot].values.len(), expected.len());
    for (value, expected) in result.plots[slot].values.iter().zip(expected) {
        assert!(
            matches!(value, Value::Int(n) if n==expected)
                || matches!(value, Value::Float(n) if *n == *expected as f64),
            "plot {slot}: {value:?} != {expected}"
        );
    }
}

#[test]
fn point_constructors_select_time_or_index_from_mixed_points() {
    for (mode, expected) in [("xloc.bar_index", 3), ("xloc.bar_time", FIRST)] {
        let r=run(&format!("if barstate.islast\n    p=chart.point.new({FIRST},3,12)\n    q=chart.point.new({},5,9)\n    line.new(p,q,xloc={mode})\n    box.new(p,q,xloc={mode})\n    label.new(p,\"P\",xloc={mode})",FIRST+2*STEP));
        let d = drawings(&r);
        for (family, field) in [("lines", "x1"), ("boxes", "left"), ("labels", "x")] {
            assert_eq!(
                d[family][0]["fields"][field],
                json!(expected),
                "{family}/{mode}"
            );
        }
        assert_eq!(d["lines"][0]["fields"]["y1"], json!(12.0));
        assert_eq!(d["boxes"][0]["fields"]["bottom"], json!(9.0));
    }
}

#[test]
fn from_time_points_supply_time_coordinates_to_every_point_constructor() {
    let r=run(&format!("if barstate.islast\n    p=chart.point.from_time({FIRST},12)\n    q=chart.point.from_time({},9)\n    line.new(p,q,xloc=xloc.bar_time)\n    box.new(p,q,xloc=xloc.bar_time)\n    label.new(p,\"P\",xloc=xloc.bar_time)",FIRST+STEP));
    let d = drawings(&r);
    assert_eq!(d["lines"][0]["fields"]["x1"], json!(FIRST));
    assert_eq!(d["lines"][0]["fields"]["x2"], json!(FIRST + STEP));
    assert_eq!(d["boxes"][0]["fields"]["left"], json!(FIRST));
    assert_eq!(d["boxes"][0]["fields"]["right"], json!(FIRST + STEP));
    assert_eq!(d["labels"][0]["fields"]["x"], json!(FIRST));
}

#[test]
fn missing_selected_point_coordinate_remains_absent_without_fallback() {
    for (point, mode) in [
        (
            format!("chart.point.from_time({FIRST},12)"),
            "xloc.bar_index",
        ),
        ("chart.point.from_index(3,12)".into(), "xloc.bar_time"),
    ] {
        let r=run(&format!("if barstate.islast\n    p={point}\n    line.new(p,p,xloc={mode})\n    box.new(p,p,xloc={mode})\n    label.new(p,\"P\",xloc={mode})"));
        let d = drawings(&r);
        for (family, field) in [
            ("lines", "x1"),
            ("lines", "x2"),
            ("boxes", "left"),
            ("boxes", "right"),
            ("labels", "x"),
        ] {
            assert!(
                d[family][0]["fields"][field].is_null(),
                "{family}/{mode}: {}",
                d[family][0]["fields"][field]
            );
        }
    }
}

#[test]
fn series_xloc_selects_each_bars_coordinate_without_changing_price() {
    let r=run("p=chart.point.new(time,bar_index,high)\nq=chart.point.new(time+86400000,bar_index+1,low)\nm=bar_index%2==0?xloc.bar_time:xloc.bar_index\nline.new(p,q,xloc=m)\nbox.new(p,q,xloc=m)\nlabel.new(p,\"P\",xloc=m)");
    let d = drawings(&r);
    for i in 0..8 {
        let x = if i % 2 == 0 {
            FIRST + (i as i64) * STEP
        } else {
            i as i64
        };
        for (family, field) in [("lines", "x1"), ("boxes", "left"), ("labels", "x")] {
            assert_eq!(d[family][i]["fields"][field], json!(x), "{family}/bar {i}");
        }
    }
}

#[test]
fn line_point_constructor_evaluates_each_direct_pop_once() {
    let r=run("a=array.from(100,101,102,103,104,105)\nline.new(chart.point.from_index(array.pop(a),12),chart.point.from_index(array.pop(a),9))\nplot(array.size(a))");
    assert_plot(&r, 0, &[4; 8]);
    let d = drawings(&r);
    assert_eq!(d["lines"][0]["fields"]["x1"], json!(105));
    assert_eq!(d["lines"][0]["fields"]["x2"], json!(104));
}

#[test]
fn box_point_constructor_evaluates_each_direct_pop_once() {
    let r=run("a=array.from(100,101,102,103,104,105)\nbox.new(chart.point.from_index(array.pop(a),12),chart.point.from_index(array.pop(a),9))\nplot(array.size(a))");
    assert_plot(&r, 0, &[4; 8]);
    let d = drawings(&r);
    assert_eq!(d["boxes"][0]["fields"]["left"], json!(105));
    assert_eq!(d["boxes"][0]["fields"]["right"], json!(104));
}

#[test]
fn label_point_constructor_evaluates_direct_pop_once() {
    let r=run("a=array.from(100,101,102,103)\nlabel.new(chart.point.from_index(array.pop(a),12),\"P\")\nplot(array.size(a))");
    assert_plot(&r, 0, &[3; 8]);
    assert_eq!(drawings(&r)["labels"][0]["fields"]["x"], json!(103));
}

#[test]
fn all_point_setters_select_the_receivers_current_xloc_and_copy_scalars() {
    for mode in ["xloc.bar_time", "xloc.bar_index"] {
        let r=run(&format!("if barstate.islast\n    p=chart.point.new({FIRST},3,12)\n    q=chart.point.new({},5,9)\n    l=line.new(0,0,1,1,xloc={mode})\n    b=box.new(0,0,1,1,xloc={mode})\n    v=label.new(0,0,\"P\",xloc={mode})\n    line.set_first_point(l,p)\n    l.set_second_point(q)\n    box.set_top_left_point(b,p)\n    b.set_bottom_right_point(q)\n    label.set_point(v,p)\n    p.index:=77\n    p.time:={}\n    p.price:=88\n    q.index:=99",FIRST+STEP,FIRST+7*STEP));
        let d = drawings(&r);
        let x1 = if mode == "xloc.bar_time" { FIRST } else { 3 };
        let x2 = if mode == "xloc.bar_time" {
            FIRST + STEP
        } else {
            5
        };
        for (family, field) in [("lines", "x1"), ("boxes", "left"), ("labels", "x")] {
            assert_eq!(d[family][0]["fields"][field], json!(x1), "{family}/{mode}");
        }
        assert_eq!(d["lines"][0]["fields"]["x2"], json!(x2));
        assert_eq!(d["boxes"][0]["fields"]["right"], json!(x2));
        assert_eq!(d["labels"][0]["fields"]["y"], json!(12.0));
    }
}

#[test]
fn point_setter_arguments_evaluate_once_and_a_direct_receiver_registers_once() {
    for statement in [
        "line.set_first_point(line.new(0,0,1,1),chart.point.from_index(array.pop(a),12))",
        "line.set_second_point(line.new(0,0,1,1),chart.point.from_index(array.pop(a),12))",
        "box.set_top_left_point(box.new(0,0,1,1),chart.point.from_index(array.pop(a),12))",
        "box.set_bottom_right_point(box.new(0,0,1,1),chart.point.from_index(array.pop(a),12))",
        "label.set_point(label.new(0,0),chart.point.from_index(array.pop(a),12))",
    ] {
        let r = run(&format!(
            "a=array.from(100,101,102,103)\n{statement}\nplot(array.size(a))"
        ));
        assert_plot(&r, 0, &[3; 8]);
        let d = drawings(&r);
        let family = if statement.starts_with("line") {
            "lines"
        } else if statement.starts_with("box") {
            "boxes"
        } else {
            "labels"
        };
        assert_eq!(d[family].as_array().unwrap().len(), 8);
    }
}

#[test]
fn named_point_setters_follow_the_public_id_and_point_signature() {
    let r=run(&format!("if barstate.islast\n    p=chart.point.new({FIRST},3,12)\n    l=line.new(0,0,1,1,xloc=xloc.bar_time)\n    b=box.new(0,0,1,1,xloc=xloc.bar_time)\n    v=label.new(0,0,xloc=xloc.bar_time)\n    line.set_first_point(point=p,id=l)\n    line.set_second_point(id=l,point=p)\n    box.set_top_left_point(point=p,id=b)\n    box.set_bottom_right_point(id=b,point=p)\n    label.set_point(point=p,id=v)"));
    let d = drawings(&r);
    for (family, field) in [
        ("lines", "x1"),
        ("lines", "x2"),
        ("boxes", "left"),
        ("boxes", "right"),
        ("labels", "x"),
    ] {
        assert_eq!(d[family][0]["fields"][field], json!(FIRST));
    }
}

#[test]
fn persistent_point_constructor_keeps_direct_effects_inside_first_initialization() {
    let r=run("var a=array.from(100,101,102,103)\nvar l=label.new(chart.point.from_index(array.pop(a),12),\"P\")\nplot(array.size(a))");
    assert_plot(&r, 0, &[3; 8]);
    assert_eq!(r.drawings.labels.len(), 1);
}

#[test]
fn skipped_conditional_and_lazy_boolean_calls_do_not_consume_point_arguments() {
    let r=run("a=array.from(100,101,102,103)\nif bar_index==0\n    label.new(chart.point.from_index(array.pop(a),12),\"P\")\nplot(array.size(a))\nb=array.from(100,101,102,103)\nok=bar_index==0 and not na(label.new(chart.point.from_index(array.pop(b),12),\"P\"))\nplot(array.size(b))");
    assert_plot(&r, 0, &[3, 4, 4, 4, 4, 4, 4, 4]);
    assert_plot(&r, 1, &[3, 4, 4, 4, 4, 4, 4, 4]);
    assert_eq!(r.drawings.labels.len(), 2);
}

#[test]
fn loop_calls_rebind_each_execution_and_each_argument_order() {
    let r=run("a=array.from(100,101,102,103,104,105)\nfor i=0 to 1\n    label.new(chart.point.from_index(array.pop(a),12),\"P\")\nplot(array.size(a))");
    assert_plot(&r, 0, &[4; 8]);
    let d = drawings(&r);
    assert_eq!(d["labels"][0]["fields"]["x"], json!(105));
    assert_eq!(d["labels"][1]["fields"]["x"], json!(104));
}

#[test]
fn now_carries_current_time_and_index_and_omitted_price_is_close() {
    let r=run("p=chart.point.now(high)\nq=chart.point.now()\nplot(p.time)\nplot(p.index)\nplot(p.price)\nplot(q.price)\nplot(q.time)\nplot(q.index)\nz=chart.point.now(na)\nplot(na(z.price)?1:0)");
    let times: Vec<_> = (0..8).map(|i| FIRST + i * STEP).collect();
    let indices: Vec<_> = (0..8).collect();
    assert_plot(&r, 0, &times);
    assert_plot(&r, 1, &indices);
    assert_plot(&r, 2, &[12; 8]);
    assert_plot(&r, 3, &[11; 8]);
    assert_plot(&r, 4, &times);
    assert_plot(&r, 5, &indices);
    assert_plot(&r, 6, &[1; 8]);
}

#[test]
fn parenthesized_points_select_the_point_overload() {
    let r=run(&format!("if barstate.islast\n    p=chart.point.new({FIRST},3,12)\n    line.new((p),(p),xloc=xloc.bar_time)\n    box.new((p),(p),xloc=xloc.bar_time)\n    label.new((p),\"P\",xloc=xloc.bar_time)"));
    for (family, field) in [("lines", "x1"), ("boxes", "left"), ("labels", "x")] {
        assert_eq!(drawings(&r)[family][0]["fields"][field], json!(FIRST));
    }
}

#[test]
fn point_fields_select_the_point_overload() {
    let r=run(&format!("type Holder\n    chart.point anchor\nif barstate.islast\n    h=Holder.new(chart.point.new({FIRST},3,12))\n    line.new(h.anchor,h.anchor,xloc=xloc.bar_time)\n    box.new(h.anchor,h.anchor,xloc=xloc.bar_time)\n    label.new(h.anchor,\"P\",xloc=xloc.bar_time)"));
    for (family, field) in [("lines", "x1"), ("boxes", "left"), ("labels", "x")] {
        assert_eq!(drawings(&r)[family][0]["fields"][field], json!(FIRST));
    }
}

#[test]
fn direct_point_collection_reads_select_the_overload_and_pop_once() {
    for statement in [
        "line.new(array.pop(a),array.pop(a),xloc=xloc.bar_time)",
        "box.new(array.pop(a),array.pop(a),xloc=xloc.bar_time)",
        "label.new(array.pop(a),\"P\",xloc=xloc.bar_time)",
    ] {
        let r=run(&format!("a=array.from(chart.point.new({FIRST},3,12),chart.point.new({},5,9),chart.point.new({},7,11))\n{statement}\nplot(array.size(a))",FIRST+STEP,FIRST+2*STEP));
        assert_plot(
            &r,
            0,
            &[if statement.starts_with("label") { 2 } else { 1 }; 8],
        );
        let (family, field) = if statement.starts_with("line") {
            ("lines", "x1")
        } else if statement.starts_with("box") {
            ("boxes", "left")
        } else {
            ("labels", "x")
        };
        assert_eq!(
            drawings(&r)[family][0]["fields"][field],
            json!(FIRST + 2 * STEP)
        );
    }
}

#[test]
fn side_effecting_point_price_and_dynamic_xloc_are_captured_once_in_order() {
    let r=run(&format!("a=array.from(100,101,102,103,104,105)\nline.new(chart.point.new({FIRST},array.pop(a),array.pop(a)),chart.point.new({},array.pop(a),array.pop(a)),xloc=array.pop(a)==101?xloc.bar_time:xloc.bar_index)\nplot(array.size(a))",FIRST+STEP));
    assert_plot(&r, 0, &[1; 8]);
    let d = drawings(&r);
    assert_eq!(d["lines"][0]["fields"]["x1"], json!(FIRST));
    assert_eq!(d["lines"][0]["fields"]["x2"], json!(FIRST + STEP));
    assert_eq!(d["lines"][0]["fields"]["y1"], json!(104.0));
    assert_eq!(d["lines"][0]["fields"]["y2"], json!(102.0));
}

#[test]
fn setters_use_xloc_after_reanchoring_and_keep_missing_selected_coordinates() {
    let r=run(&format!("if barstate.islast\n    p=chart.point.new({FIRST},3,12)\n    l=line.new(0,0,1,1)\n    b=box.new(0,0,1,1)\n    v=label.new(0,0)\n    line.set_xloc(l,{FIRST},{},xloc.bar_time)\n    box.set_xloc(b,{FIRST},{},xloc.bar_time)\n    label.set_xloc(v,{FIRST},xloc.bar_time)\n    l.set_first_point(p)\n    b.set_top_left_point(p)\n    v.set_point(p)\n    q=chart.point.from_index(7,9)\n    l.set_second_point(q)\n    b.set_bottom_right_point(q)",FIRST+STEP,FIRST+STEP));
    let d = drawings(&r);
    for (family, field) in [("lines", "x1"), ("boxes", "left"), ("labels", "x")] {
        assert_eq!(d[family][0]["fields"][field], json!(FIRST));
    }
    assert!(d["lines"][0]["fields"]["x2"].is_null());
    assert!(d["boxes"][0]["fields"]["right"].is_null());
}

#[test]
fn constructor_scalars_are_copied_before_later_point_mutation() {
    let r=run(&format!("if barstate.islast\n    p=chart.point.new({FIRST},3,12)\n    line.new(p,p,xloc=xloc.bar_time)\n    box.new(p,p,xloc=xloc.bar_time)\n    label.new(p,\"P\",xloc=xloc.bar_time)\n    p.index:=99\n    p.time:={}\n    p.price:=77",FIRST+STEP));
    let d = drawings(&r);
    for (family, x, y) in [
        ("lines", "x1", "y1"),
        ("boxes", "left", "top"),
        ("labels", "x", "y"),
    ] {
        assert_eq!(d[family][0]["fields"][x], json!(FIRST));
        assert_eq!(d[family][0]["fields"][y], json!(12.0));
    }
}

#[test]
fn canonical_legacy_time_xloc_keeps_its_existing_coordinate_meaning() {
    let r=run(&format!("if barstate.islast\n    p=chart.point.new({FIRST},3,12)\n    line.new(p,p,xloc=\"xloc.bar_time\")\n    box.new(p,p,xloc=\"xloc.bar_time\")\n    label.new(p,\"P\",xloc=\"xloc.bar_time\")"));
    for (family, field) in [("lines", "x1"), ("boxes", "left"), ("labels", "x")] {
        assert_eq!(drawings(&r)[family][0]["fields"][field], json!(FIRST));
    }
}

#[test]
fn local_dotted_line_point_pop_selects_point_overload_once() {
    let r = run("if barstate.islast\n    a=array.from(chart.point.from_index(3,12),chart.point.from_index(5,9))\n    q=chart.point.from_index(3,12)\n    line.new(a.pop(),q)\n    label.new(0,0,str.tostring(array.size(a)))");
    let d = drawings(&r);
    assert_eq!(d["lines"][0]["fields"]["x1"], json!(5));
    assert_eq!(d["lines"][0]["fields"]["y1"], json!(9.0));
    assert_eq!(d["labels"][0]["fields"]["text"], json!("1"));
}

#[test]
fn local_dotted_box_point_pop_selects_point_overload_once() {
    let r = run("if barstate.islast\n    a=array.from(chart.point.from_index(3,12),chart.point.from_index(5,9))\n    q=chart.point.from_index(3,12)\n    box.new(a.pop(),q)\n    label.new(0,0,str.tostring(array.size(a)))");
    let d = drawings(&r);
    assert_eq!(d["boxes"][0]["fields"]["left"], json!(5));
    assert_eq!(d["boxes"][0]["fields"]["top"], json!(9.0));
    assert_eq!(d["labels"][0]["fields"]["text"], json!("1"));
}

#[test]
fn local_dotted_label_point_pop_selects_point_overload_once() {
    let r = run("if barstate.islast\n    a=array.from(chart.point.from_index(3,12),chart.point.from_index(5,9))\n    label.new(a.pop(),\"P\")\n    label.new(0,0,str.tostring(array.size(a)))");
    let d = drawings(&r);
    assert_eq!(d["labels"][0]["fields"]["x"], json!(5));
    assert_eq!(d["labels"][0]["fields"]["y"], json!(9.0));
    assert_eq!(d["labels"][1]["fields"]["text"], json!("1"));
}

#[test]
fn dotted_array_point_read_methods_bind_without_speculative_evaluation() {
    for (method, index, remaining) in [
        ("get(0)", 3, 2),
        ("pop()", 5, 1),
        ("shift()", 3, 1),
        ("first()", 3, 2),
        ("last()", 5, 2),
    ] {
        for statement in [
            format!("line.new(a.{method},q)"),
            format!("box.new(a.{method},q)"),
            format!("label.new(a.{method},\"P\")"),
        ] {
            let r=run(&format!("if barstate.islast\n    a=array.from(chart.point.from_index(3,12),chart.point.from_index(5,9))\n    q=chart.point.from_index(3,12)\n    {statement}\n    label.new(0,0,str.tostring(array.size(a)))"));
            let d = drawings(&r);
            let (family, field) = if statement.starts_with("line") {
                ("lines", "x1")
            } else if statement.starts_with("box") {
                ("boxes", "left")
            } else {
                ("labels", "x")
            };
            assert_eq!(d[family][0]["fields"][field], json!(index), "{statement}");
            let witness = usize::from(family == "labels");
            assert_eq!(
                d["labels"][witness]["fields"]["text"],
                json!(remaining.to_string()),
                "{statement}"
            );
        }
    }
}

#[test]
fn dotted_map_and_matrix_point_reads_select_point_overloads() {
    for (setup, read) in [
        (
            "m=map.new<string,chart.point>()\nmap.put(m,\"k\",chart.point.from_index(3,12))",
            "m.get(\"k\")",
        ),
        (
            "m=matrix.new<chart.point>(1,1,chart.point.from_index(3,12))",
            "m.get(0,0)",
        ),
    ] {
        let r=run(&format!("{setup}\nq=chart.point.from_index(3,12)\nline.new({read},q)\nbox.new({read},q)\nlabel.new({read},\"P\")"));
        let d = drawings(&r);
        for (family, field) in [("lines", "x1"), ("boxes", "left"), ("labels", "x")] {
            assert_eq!(d[family][0]["fields"][field], json!(3), "{read}");
        }
    }
}

fn assert_range_error(body: &str) {
    let r = evaluate(body);
    assert_eq!(r.runtime_errors.len(), 1, "{body}: {:?}", r.runtime_errors);
    let error = &r.runtime_errors[0];
    assert_eq!(error.kind, pinewasm_compiler::RuntimeErrorKind::Unsupported);
    assert_eq!(error.bar_index, Some(7), "{body}");
    assert!(error.span.is_some());
    assert!(error.message.contains("xloc.bar_index"), "{body}: {error}");
}

#[test]
fn drawing_index_bounds_apply_on_the_executing_bar_to_each_coordinate() {
    for make in [
        "line.new(x, close, bar_index, high)",
        "line.new(bar_index, close, x, high)",
        "box.new(x, high, bar_index, low)",
        "box.new(bar_index, high, x, low)",
        "label.new(x, high)",
        "line.new(p, q)",
        "box.new(q, p)",
        "label.new(p, \"x\")",
        "polyline.new(array.from(q, p, q))",
    ] {
        let body = |x: &str| {
            format!("if barstate.islast\n    x = {x}\n    p = chart.point.new(time, x, high)\n    q = chart.point.now(close)\n    {make}\nplot(close)")
        };
        for x in ["bar_index - 10000", "bar_index + 500", "int(na)"] {
            run(&body(x));
        }
        for x in [
            "bar_index - 10001",
            "bar_index + 501",
            "9223372036854775807",
            "-9223372036854775807",
        ] {
            assert_range_error(&body(x));
        }
    }
}

#[test]
fn coordinate_setters_and_mode_changes_check_the_new_anchor() {
    for set in [
        "l.set_x1(x)",
        "l.set_x2(x)",
        "l.set_xy1(x, low)",
        "l.set_xy2(x, high)",
        "l.set_first_point(p)",
        "l.set_second_point(p)",
        "b.set_left(x)",
        "b.set_right(x)",
        "b.set_lefttop(x, high)",
        "b.set_rightbottom(x, low)",
        "b.set_top_left_point(p)",
        "b.set_bottom_right_point(p)",
        "v.set_x(x)",
        "v.set_xy(x, low)",
        "v.set_point(p)",
        "pl.set_points(array.from(q, p))",
    ] {
        let script = |mode: &str, x: &str| {
            format!(
            "if barstate.islast\n    x = {x}\n    p = chart.point.new(time, x, high)\n    q = chart.point.now(close)\n    l = line.new(q, q, xloc={mode})\n    b = box.new(q, q, xloc={mode})\n    v = label.new(q, \"v\", xloc={mode})\n    pl = polyline.new(array.from(q, q), xloc={mode})\n    {set}\nplot(close)"
        )
        };
        for x in ["bar_index - 10001", "bar_index + 501"] {
            assert_range_error(&script("xloc.bar_index", x));
        }
        for x in ["bar_index - 10000", "bar_index + 500", "int(na)"] {
            run(&script("xloc.bar_index", x));
        }
        for mode in ["xloc.bar_time", "\"xloc.bar_time\""] {
            run(&script(mode, "time"));
        }
    }
}

#[test]
fn a_switch_to_index_checks_both_new_endpoints_and_a_switch_to_time_accepts_timestamps() {
    for set in [
        "line.set_xloc(l, x, bar_index, xloc.bar_index)",
        "line.set_xloc(l, bar_index, x, xloc.bar_index)",
        "box.set_xloc(b, x, bar_index, xloc.bar_index)",
        "box.set_xloc(b, bar_index, x, xloc.bar_index)",
        "label.set_xloc(v, x, xloc.bar_index)",
        "polyline.set_xloc(pl, xloc.bar_index)",
    ] {
        let script = |x: &str| {
            format!(
            "if barstate.islast\n    x = {x}\n    p = chart.point.new(time, x, high)\n    q = chart.point.now(close)\n    l = line.new(q, q)\n    b = box.new(q, q)\n    v = label.new(q, \"v\")\n    line.set_xloc(l, time, time+1, xloc.bar_time)\n    box.set_xloc(b, time, time+1, xloc.bar_time)\n    label.set_xloc(v, time, xloc.bar_time)\n    pl = polyline.new(array.from(q, p), xloc=xloc.bar_time)\n    {set}\nplot(close)"
        )
        };
        assert_range_error(&script("bar_index + 501"));
        assert_range_error(&script("bar_index - 10001"));
        run(&script("bar_index - 10000"));
        run(&script("int(na)"));
    }
}

#[test]
fn changing_anchor_evaluates_coordinates_then_mode_once() {
    let r = run("a = array.from(0, 1000001, 1000000)\nl = line.new(0, 1, 1, 2)\nline.set_xloc(l, a.pop(), a.pop(), a.pop() == 0 ? xloc.bar_time : xloc.bar_index)\nplot(array.size(a))\nplot(l.get_x1())\nplot(l.get_x2())");
    assert_plot(&r, 0, &[0; 8]);
    assert_plot(&r, 1, &[1_000_000; 8]);
    assert_plot(&r, 2, &[1_000_001; 8]);
}

#[test]
fn set_xloc_leaves_the_anchor_and_the_coordinates_of_the_call() {
    for (new, set, fields) in [
        (
            "line.new(1, 10, 3, 14)",
            "line.set_xloc(d, d.get_x2(), d.get_x1(), xloc.bar_index)",
            json!({"x1": 3, "x2": 1, "xloc": "xloc.bar_index"}),
        ),
        (
            "line.new(time, 10, time + 1, 14, xloc=xloc.bar_time)",
            "line.set_xloc(d, 2, 4, xloc.bar_index)",
            json!({"x1": 2, "x2": 4, "xloc": "xloc.bar_index"}),
        ),
        (
            "line.new(1, 10, 3, 14)",
            "line.set_xloc(d, 1000000, 2000000, xloc.bar_time)",
            json!({"x1": 1_000_000, "x2": 2_000_000, "xloc": "xloc.bar_time"}),
        ),
        (
            "box.new(time, 14, time + 1, 10, xloc=xloc.bar_time)",
            "box.set_xloc(d, 2, 4, xloc.bar_index)",
            json!({"left": 2, "right": 4, "xloc": "xloc.bar_index"}),
        ),
        (
            "label.new(time, 14, xloc=xloc.bar_time)",
            "label.set_xloc(d, 2, xloc.bar_index)",
            json!({"x": 2, "xloc": "xloc.bar_index"}),
        ),
    ] {
        let result = run(&format!(
            "var d = {new}\nif bar_index == 5\n    {set}\nplot(close)"
        ));
        let drawings = serde_json::to_value(&result.drawings).unwrap();
        let kind = format!("{}s", new.split('.').next().unwrap());
        let kind = if kind == "boxs" { "boxes" } else { &kind };
        let actual = &drawings[kind][0]["fields"];
        for (name, value) in fields.as_object().unwrap() {
            assert_eq!(&actual[name], value, "{set}: {name} in {drawings}");
        }
    }
}

#[test]
fn unchanged_old_endpoints_copies_and_retired_drawings_are_left_alone() {
    run("var l = line.new(-10000, high, 0, low)\nl.set_y1(high)\nl.set_x2(bar_index)\nv = label.new(bar_index, close)\nv.delete()\nv.set_x(bar_index + 501)\nplot(close)");
    // The script gives a copy no coordinate. It keeps the ones that were
    // checked when they were written, until a setter writes new ones.
    let copy = |new: &str, update: &str| {
        format!("var d = {new}\nif barstate.islast\n    c = d.copy()\n    {update}\nplot(close)")
    };
    for (new, far) in [
        (
            "line.new(-10000, high, 0, low)",
            "c.set_x2(bar_index + 501)",
        ),
        ("box.new(-10000, high, 0, low)", "c.set_left(-10000)"),
        ("label.new(-10000, high)", "c.set_x(-10000)"),
    ] {
        run(&copy(
            new,
            "c.set_xloc(PAIR xloc.bar_index)"
                .replace(
                    "PAIR",
                    if new.starts_with("label") {
                        "bar_index,"
                    } else {
                        "bar_index - 1, bar_index,"
                    },
                )
                .as_str(),
        ));
        run(&copy(new, "log.info('copied')"));
        assert_range_error(&copy(new, far));
    }
}

/// The form in which earlier compilers stored `set_xloc`: one plain write per
/// field, the anchor last or first, all with the span of the call.
/// Each group of assignments in `body` becomes such a call.
fn stored_program(body: &str, groups: usize) -> pinewasm_compiler::Program {
    use pinewasm_csil::CsilInstr::{ReadUserSlot, SetField};
    let source = format!("//@version=6\nindicator(\"Stored\", overlay=true)\n{body}");
    let compiled = pinewasm_compiler::compile(&source, CompileOptions::default());
    let mut program = compiled.program.expect("a valid program");
    let main = &mut program.functions[0];
    main.budget_reference = None;
    let writes: Vec<_> = (0..main.code.len())
        .filter(|&pc| matches!(main.code[pc], SetField { .. }))
        .collect();
    assert_eq!(writes.len() % groups, 0);
    for call in writes.chunks(writes.len() / groups) {
        let (first, last) = (call[0], *call.last().unwrap());
        let span = main.source_map[first].to(main.source_map[last]);
        for pc in first..=last {
            if matches!(main.code[pc], SetField { .. } | ReadUserSlot { .. }) {
                main.source_map[pc] = span;
            }
        }
    }
    let text = serde_json::to_string(&program).unwrap();
    serde_json::from_str(&text).unwrap()
}

#[test]
fn a_stored_set_xloc_checks_the_new_pair_wherever_it_writes_the_anchor() {
    let bars = 4_usize;
    let market = MarketData {
        open: vec![10.0; bars],
        high: vec![12.0; bars],
        low: vec![9.0; bars],
        close: vec![11.0; bars],
        volume: vec![100.0; bars],
        time: (0..4).map(|i| FIRST + i * STEP).collect(),
        timeframe: "1D".into(),
        ..MarketData::default()
    };
    let run = |program: &pinewasm_compiler::Program| {
        pinewasm_compiler::run_program(program, &market, &RunOptions::default())
    };
    for (new, coordinates, anchor) in [
        (
            "line.new(bar_index, low, bar_index, high)",
            ["x1", "x2"],
            "xloc.bar_time",
        ),
        (
            "box.new(bar_index, high, bar_index, low)",
            ["left", "right"],
            "xloc.bar_time",
        ),
        ("label.new(bar_index, high)", ["x", "x"], "xloc.bar_time"),
    ] {
        let [a, b] = coordinates;
        let body = |mode: &str| {
            format!("d = {new}\nd.{a} := time\nd.{b} := close > open ? time + 1 : time + 2\nd.xloc := {mode}\nplot(d.{b})\n")
        };
        let r = run(&stored_program(&body(anchor), 1));
        assert!(r.runtime_errors.is_empty(), "{new}: {:?}", r.runtime_errors);
        let expected: Vec<_> = (0..4)
            .map(|i| Value::Float((FIRST + i * STEP + 1) as f64))
            .collect();
        assert_eq!(r.plots[0].values, expected, "{new}");
        // An index anchor still checks the coordinates before it.
        let r = run(&stored_program(&body("xloc.bar_index"), 1));
        let error = &r.runtime_errors[0];
        assert_eq!(error.kind, pinewasm_compiler::RuntimeErrorKind::Unsupported);
        assert_eq!(error.bar_index, Some(0), "{new}");
    }
    // With the anchor first, each coordinate after it is checked against it.
    for (kind, new, [a, b]) in [
        ("line", "time, low, time, high", ["x1", "x2"]),
        ("box", "time, high, time, low", ["left", "right"]),
        ("label", "time, high", ["x", "x"]),
    ] {
        for (x, stops) in [("bar_index + 500", false), ("bar_index + 501", true)] {
            for fields in [[a, b], [b, a]] {
                let [last, first] = fields;
                let body = format!("d = {kind}.new({new}, xloc=xloc.bar_time)\nd.xloc := xloc.bar_index\nd.{first} := bar_index\nd.{last} := {x}\nplot(d.{last} - bar_index)\n");
                let r = run(&stored_program(&body, 1));
                assert_eq!(r.runtime_errors.len(), usize::from(stops), "{body}");
                if !stops {
                    assert_eq!(r.plots[0].values, vec![Value::Float(500.0); 4], "{body}");
                }
            }
        }
    }
    // An anchor that only one of two coordinates follows checks the other.
    let one = "d = line.new(time, low, time, high, xloc=xloc.bar_time)\nd.xloc := xloc.bar_index\nd.x2 := bar_index\nplot(close)\n";
    assert_eq!(
        run(&stored_program(one, 1)).runtime_errors[0].bar_index,
        Some(0)
    );
    // A write of one call never relies on the anchor of another.
    let two = "d = line.new(bar_index, low, bar_index, high)\nd.x1 := time\nd.x2 := bar_index\nd.x1 := bar_index\nd.xloc := xloc.bar_time\nplot(close)\n";
    assert_eq!(
        run(&stored_program(two, 2)).runtime_errors[0].bar_index,
        Some(0)
    );
}

#[test]
fn reading_numbers_of_a_polyline_does_not_copy_its_points() {
    let market = MarketData {
        open: vec![1.0],
        high: vec![1.0],
        low: vec![1.0],
        close: vec![1.0],
        volume: vec![1.0],
        ..MarketData::default()
    };
    let options = RunOptions {
        // Copying the 200 points on each of the 200 turns needs 160,000.
        max_collection_elements: 10_000,
        ..RunOptions::default()
    };
    let run = |body: &str| {
        let source = format!("//@version=6\nindicator('Points')\na = array.new<chart.point>()\nfor i = 0 to 199\n    a.push(chart.point.from_index(i, i))\npl = polyline.new(a)\nfloat total = 0\nfor i = 0 to 199\n    {body}\nplot(total)\n");
        compile_and_run(&source, &market, CompileOptions::default(), &options)
    };
    for (body, total) in [
        ("total += pl.points.get(i).price", 19_900.0),
        ("total += array.get(pl.points, i).index", 19_900.0),
        ("total += pl.points.size()", 40_000.0),
        ("total += pl.points.last().price", 39_800.0),
        ("total += pl.points.first().index", 0.0),
    ] {
        let r = run(body);
        assert!(
            r.runtime_errors.is_empty(),
            "{body}: {:?}",
            r.runtime_errors
        );
        assert_eq!(r.plots[0].values, [Value::Float(total)], "{body}");
    }
    // A point that the script keeps can change, so it needs a copy.
    let r = run("p = pl.points.get(i)\n    p.price := 0\n    total += pl.points.get(i).price");
    assert_eq!(
        r.runtime_errors[0].kind,
        pinewasm_compiler::RuntimeErrorKind::CollectionLimitExceeded
    );
}

#[test]
fn direct_mode_changes_recheck_coordinates_through_aliases() {
    for make in [
        "line.new(x, high, bar_index, low, xloc=xloc.bar_time)",
        "line.new(bar_index, high, x, low, xloc=xloc.bar_time)",
        "box.new(x, high, bar_index, low, xloc=xloc.bar_time)",
        "box.new(bar_index, high, x, low, xloc=xloc.bar_time)",
        "label.new(x, high, xloc=xloc.bar_time)",
        "polyline.new(array.from(chart.point.from_index(x, high)), xloc=xloc.bar_time)",
    ] {
        let script = |x: &str, mode: &str| {
            format!(
            "if barstate.islast\n    x = {x}\n    obj = {make}\n    a = array.from(obj)\n    other = a.get(0)\n    other.xloc := {mode}\nplot(close)"
        )
        };
        for mode in ["xloc.bar_index", "\"bi\"", "\"xloc.bar_index\""] {
            assert_range_error(&script("bar_index + 501", mode));
            assert_range_error(&script("bar_index - 10001", mode));
            run(&script("bar_index + 500", mode));
            run(&script("int(na)", mode));
        }
        run(&script("time", "xloc.bar_time"));
    }
}

#[test]
fn polyline_vertices_cannot_be_replaced_by_mutating_an_alias() {
    for update in [
        "pl.set_points(a)\na.push(bad)",
        "pl.points := a\na.push(bad)",
        "pl.set_points(a)\np.index := 1500",
        "out = pl.points\nout.push(bad)",
        "out = polyline.get_points(pl)\nout.push(bad)",
        "q = array.get(pl.points, 0)\nq.index := 1500",
    ] {
        let r = run(&format!("p = chart.point.now(close)\na = array.from(p)\npl = polyline.new(a)\nbad = chart.point.from_index(1500, high)\n{update}\nplot(array.size(pl.points))\nplot(array.first(pl.points).index)"));
        assert_plot(&r, 0, &[1; 8]);
        assert_plot(&r, 1, &[0, 1, 2, 3, 4, 5, 6, 7]);
    }
    assert_range_error("if barstate.islast\n    pl = polyline.new(array.from(chart.point.now(close)))\n    a = pl.points\n    a.push(chart.point.from_index(bar_index + 501, high))\n    pl.set_points(a)\nplot(close)");
}
