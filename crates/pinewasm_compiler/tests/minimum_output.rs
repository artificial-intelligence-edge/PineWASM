//! Output requirements apply to explicit indicator and strategy declarations.

use pinewasm_compiler::{compile, compile_with_libraries, CompileOptions, CompileResult};

fn check(script: &str) -> CompileResult {
    compile(
        &format!("//@version=6\n{script}\n"),
        CompileOptions::default(),
    )
}

fn allowed(script: &str) {
    let result = check(script);
    assert!(result.success, "{script}\n{:?}", result.diagnostics);
}

fn missing(script: &str) {
    let result = check(script);
    let errors = result
        .diagnostics
        .iter()
        .filter(|d| d.is_error())
        .collect::<Vec<_>>();
    assert!(
        !result.success && errors.len() == 1 && errors[0].code.as_deref() == Some("E0255"),
        "{script}\n{:?}",
        result.diagnostics
    );
    let span = errors[0].primary_span().unwrap();
    assert_eq!(span.start, 13);
    assert!(span.end > span.start);
}

#[test]
fn pure_values_do_not_produce_output() {
    for decl in ["indicator(\"A\")", "strategy(\"A\")"] {
        for body in [
            "",
            "x=close",
            "x = input.int(1)",
            "x = request.security(\"\", \"1D\", close)",
            "x = chart.point.from_index(bar_index, close)",
            "f(float p) => label.new(bar_index, p)\nx=close",
            "x = array.new_float()\nx.push(close)",
            "runtime.error(\"stop\")",
        ] {
            missing(&format!("{decl}\n{body}"));
        }
    }
}

#[test]
fn output_calls_count_without_needing_to_execute_or_display() {
    for decl in ["indicator(\"A\")", "strategy(\"A\")"] {
        for body in [
            "plot(close,display=display.none)",
            "plotshape(false)",
            "hline(0)",
            "barcolor(color.red)",
            "bgcolor(color.green)",
            "if false\n    alert(\"never\")",
            "log.info(\"hello\")",
            "if close > open\n    log.warning(\"test\")",
            "f(float p) => label.new(bar_index, p)\nx=f(close)",
            "x = table.new(position.bottom_right, 1, 1)",
            "for i=0 to 1\n    x=line.new(bar_index, open, bar_index, close)",
        ] {
            allowed(&format!("{decl}\n{body}"));
        }
    }
    allowed("indicator(\"A\")\nalertcondition(false, \"title\", \"message\")");
}

#[test]
fn a_strategy_can_place_orders_without_a_plot() {
    for body in [
        "strategy.entry(\"L\", strategy.long)",
        "strategy.order(\"L\", strategy.long)",
        "strategy.exit(\"X\", \"L\", profit=1)",
        "strategy.close(\"L\")",
        "if false\n    strategy.close_all()",
    ] {
        allowed(&format!("strategy(\"S\")\n{body}"));
    }
    for body in [
        "strategy.cancel(\"L\")",
        "strategy.cancel_all()",
        "strategy.risk.max_position_size(1)",
        "alertcondition(true, \"title\", \"message\")",
    ] {
        missing(&format!("strategy(\"S\")\n{body}"));
    }
}

#[test]
fn library_bodies_only_count_when_used() {
    let library = "//@version=6\nlibrary(\"L\")\nexport mark(float p) => label.new(bar_index, p)\n";
    for (body, used) in [("x=close", false), ("x=lib.mark(close)", true)] {
        let source = format!("//@version=6\nindicator(\"A\")\nimport user/L/1 as lib\n{body}\n");
        let result = compile_with_libraries(
            &source,
            &[("user/L/1".to_owned(), library.to_owned())],
            CompileOptions::default(),
        );
        assert_eq!(result.success, used, "{:?}", result.diagnostics);
        assert_eq!(
            result
                .diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some("E0255")),
            !used
        );
    }
}

#[test]
fn existing_diagnostics_libraries_and_undeclared_fragments_stay_valid() {
    allowed("library(\"L\")\nexport f() => 1");
    let fragment = check("x=close");
    assert!(
        fragment.success
            && fragment
                .diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some("W0001"))
    );
    let invalid = check("indicator(\"T\")\nx=unknown_name");
    assert!(
        !invalid.success
            && invalid
                .diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some("E0201"))
    );
    assert!(!invalid
        .diagnostics
        .iter()
        .any(|d| d.code.as_deref() == Some("E0255")));
}
