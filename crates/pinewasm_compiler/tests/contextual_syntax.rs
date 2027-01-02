//! Surface syntax accepted by this compiler.

use pinewasm_compiler::{compile, compile_and_run, CompileOptions, MarketData, RunOptions};

#[test]
fn type_identifier_and_leading_dot_literals_keep_their_values() {
    let source = r#"//@version=6
indicator("Contextual syntax")
type = .5
f(string type) =>
    switch type
        "half" => .5
        => .25e1
type Point
    float value
point = Point.new(-.25)
plot(type + f("half") + point.value)
plot(f(type="other"))
"#;
    let market = MarketData {
        open: vec![1.0; 2],
        high: vec![1.0; 2],
        low: vec![1.0; 2],
        close: vec![1.0; 2],
        volume: vec![1.0; 2],
        ..MarketData::default()
    };
    let result = compile_and_run(
        source,
        &market,
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        result.compile.as_ref().is_some_and(|c| c.success),
        "{:?}",
        result.diagnostics
    );
    assert!(
        result.runtime_errors.is_empty(),
        "{:?}",
        result.runtime_errors
    );
    assert_eq!(
        serde_json::to_string(&result.plots[0].values).unwrap(),
        "[0.75,0.75]"
    );
    assert_eq!(
        serde_json::to_string(&result.plots[1].values).unwrap(),
        "[2.5,2.5]"
    );
}

#[test]
fn drawing_count_bounds_distinguish_polylines() {
    for declaration in ["indicator", "strategy"] {
        let source = format!(
            "//@version=6\n{declaration}(\"Zero caps\", max_lines_count=0, max_labels_count=0, max_boxes_count=0, max_polylines_count=1)\nplot(close)\n"
        );
        let result = compile(&source, CompileOptions::default());
        assert!(result.success, "{:?}", result.diagnostics);
        let caps = result.program.unwrap().metadata.drawing_caps;
        assert_eq!(caps.max_lines_count, Some(0));
        assert_eq!(caps.max_labels_count, Some(0));
        assert_eq!(caps.max_boxes_count, Some(0));
        for invalid in [
            source.replace("max_lines_count=0", "max_lines_count=-1"),
            source.replace("max_polylines_count=1", "max_polylines_count=0"),
            source.replace("max_polylines_count=1", "max_polylines_count=101"),
        ] {
            let result = compile(&invalid, CompileOptions::default());
            assert!(!result.success);
            assert!(result
                .diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some("E0219")));
        }
    }
}

#[test]
fn statements_may_follow_the_declaration_on_its_line() {
    let market = MarketData {
        open: vec![1.0, 2.0, 3.0],
        high: vec![1.0, 2.0, 3.0],
        low: vec![1.0, 2.0, 3.0],
        close: vec![1.0, 2.0, 3.0],
        volume: vec![1.0; 3],
        ..MarketData::default()
    };
    for declaration in ["indicator", "strategy"] {
        for (line, values) in [
            ("D, x = 1", "[1.0,1.0,1.0]"),
            ("D, var x = 0, x += 2", "[2.0,4.0,6.0]"),
            ("D, [x, y] = pair(close)", "[2.0,4.0,6.0]"),
            ("D, x = nz(close[1])", "[0.0,1.0,2.0]"),
            ("a = 3, D, x = a * close", "[3.0,6.0,9.0]"),
            ("D, x = 0, if close > 1\n    x := 5", "[0.0,5.0,5.0]"),
            ("D,\nx = 4", "[4.0,4.0,4.0]"),
        ] {
            let line = line.replace('D', &format!("{declaration}(\"Shared line\")"));
            let source =
                format!("//@version=6\n{line}\npair(float v) => [v * 2, v * 3]\nplot(float(x))\n");
            let result = compile_and_run(
                &source,
                &market,
                CompileOptions::default(),
                &RunOptions::default(),
            );
            assert!(
                result.diagnostics.is_empty(),
                "{source}{:?}",
                result.diagnostics
            );
            assert!(
                result.runtime_errors.is_empty(),
                "{source}{:?}",
                result.runtime_errors
            );
            assert_eq!(
                serde_json::to_string(&result.plots[0].values).unwrap(),
                values,
                "{source}"
            );
        }
    }
}

#[test]
fn a_second_declaration_on_the_same_line_is_still_refused() {
    for (second, code) in [("indicator", "E0213"), ("strategy", "E0240")] {
        let source = format!("//@version=6\nindicator(\"a\"), {second}(\"b\")\nplot(close)\n");
        let result = compile(&source, CompileOptions::default());
        assert!(
            result
                .diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some(code)),
            "{source}{:?}",
            result.diagnostics
        );
    }
}
