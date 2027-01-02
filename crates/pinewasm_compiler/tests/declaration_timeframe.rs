//! A declaration timeframe lets the user select another dataset in Settings,
//! even when the default is the chart timeframe.

use pinewasm_compiler::{compile, compile_with_libraries, CompileOptions, CompileResult};
use pinewasm_span::SourceId;

fn check(script: &str) -> CompileResult {
    compile(
        &format!("//@version=6\n{script}\n"),
        CompileOptions::default(),
    )
}

fn assert_conflict(script: &str) {
    let result = check(script);
    let errors = result
        .diagnostics
        .iter()
        .filter(|d| d.is_error())
        .collect::<Vec<_>>();
    assert!(
        !result.success
            && errors.len() == 1
            && errors[0].code.as_deref() == Some("E0204")
            && errors[0].message.contains("timeframe")
            && errors[0].labels.len() == 2,
        "{script}\n{:?}",
        result.diagnostics
    );
}

fn assert_allowed(script: &str) {
    let result = check(script);
    assert!(result.success, "{script}\n{:?}", result.diagnostics);
}

#[test]
fn explicit_timeframes_include_the_empty_default_and_positional_arguments() {
    for declaration in [
        r#"indicator("T", timeframe = "")"#,
        r#"indicator("T", timeframe = "1", timeframe_gaps = false)"#,
        r#"indicator("T", timeframe_gaps = true, timeframe = "1D")"#,
        r#"indicator("T", "T", true, format.price, 2, scale.right, 500, "")"#,
    ] {
        for effect in ["alert(\"x\")", "label.new(bar_index, close, \"x\")"] {
            assert_conflict(&format!("{declaration}\n{effect}"));
        }
    }
}

#[test]
fn nested_statements_inlined_helpers_and_drawing_mutations_count() {
    for body in [
        "if false\n    alert(\"x\")",
        "for i = 0 to 1\n    if close > i\n        alert(\"x\")",
        "mark(float p) => label.new(bar_index, p)\nx = mark(close)",
        "x = close > open ? box.new(bar_index, high, bar_index, low) : na",
        "x = line.new(bar_index, open, bar_index, close)",
        "x = polyline.new(array.new<chart.point>())",
        "line a = na\nx = linefill.new(a, a, color.red)",
        "x = table.new(position.bottom_right, 1, 1)",
        "table t = na\ntable.cell(t, 0, 0, \"test\")",
        "label l = na\nl.set_text(\"test\")",
        "line l = na\nl.set_xy1(bar_index, close)",
        "box b = na\nbox.delete(b)",
    ] {
        assert_conflict(&format!(
            "indicator(\"T\", timeframe = \"1D\")\n{body}\nplot(close)"
        ));
    }
}

#[test]
fn the_timeframe_and_draw_call_keep_distinct_source_paths() {
    let lib = "//@version=6\nlibrary(\"L\")\nexport mark(float p) => label.new(bar_index, p)\n";
    for (body, used) in [("plot(close)", false), ("x = lib.mark(close)", true)] {
        let main = format!(
            "//@version=6\nindicator(\"T\", timeframe = \"1D\")\nimport user/L/1 as lib\n{body}\n"
        );
        let result = compile_with_libraries(
            &main,
            &[("user/L/1".into(), lib.into())],
            CompileOptions::default(),
        );
        assert_eq!(result.success, !used, "{:?}", result.diagnostics);
        if used {
            let error = result.diagnostics.iter().find(|d| d.is_error()).unwrap();
            assert_eq!(
                error.code.as_deref(),
                Some("E0204"),
                "{:?}",
                result.diagnostics
            );
            let declaration = error.labels[0].span;
            let drawing = error.labels[1].span;
            assert_eq!(declaration.source, SourceId::MAIN);
            assert_eq!(drawing.source, SourceId(1));
            assert_eq!(
                &main[declaration.start as usize..declaration.end as usize],
                "\"1D\""
            );
            assert_eq!(
                &lib[drawing.start as usize..drawing.end as usize],
                "label.new(bar_index, p)"
            );
        }
    }
}

#[test]
fn compatible_visuals_and_other_uses_of_timeframes_stay_valid() {
    for body in [
        "plot(close)\nalertcondition(close > open, \"up\", \"up\")",
        "log.info(\"test\")\nbgcolor(color.red)\nhline(1)",
        "p = chart.point.from_index(bar_index, close)\nplot(p.price)",
        "type Counter\n    int n\nc = Counter.new(0)\nc.n := 1\nplot(c.n)",
        "mark(float p) => label.new(bar_index, p)\nplot(close)",
        "// alert(\"test\")\nplot(close, \"label.new()\")",
    ] {
        assert_allowed(&format!("indicator(\"T\", timeframe = \"1D\")\n{body}"));
    }
    assert_allowed("indicator(\"T\")\nx = request.security(\"\", \"1D\", close)\nlabel.new(bar_index, x)\nalert(\"ok\")");
    assert_allowed("indicator(\"T\")\ntf = input.timeframe(\"60\")\nalert(timeframe.period + tf)");
    assert_allowed("strategy(\"T\")\nalert(\"ok\")\nlabel.new(bar_index, close)");
}

#[test]
fn invalid_declaration_arguments_keep_their_own_diagnostic() {
    for (arg, expected) in [
        ("timeframe = 1", "E0205"),
        ("timeframe = input.timeframe(\"60\")", "E0206"),
        ("timeframe_gaps = true", "E0204"),
    ] {
        let result = check(&format!("indicator(\"T\", {arg})\nalert(\"x\")"));
        let errors = result
            .diagnostics
            .iter()
            .filter(|d| d.is_error())
            .collect::<Vec<_>>();
        assert_eq!(errors.len(), 1, "{:?}", result.diagnostics);
        assert_eq!(
            errors[0].code.as_deref(),
            Some(expected),
            "{:?}",
            result.diagnostics
        );
    }
}
