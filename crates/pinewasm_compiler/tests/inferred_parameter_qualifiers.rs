//! Per-call inference of qualifiers on explicitly typed value parameters.
use pinewasm_compiler::{
    compile, compile_and_run_with_libraries, compile_with_libraries, CompileOptions, InputValue,
    MarketData, RunOptions, Value,
};

fn script(body: &str) -> String {
    format!("//@version=6\nindicator(\"Parameters\")\n{body}\n")
}

fn accepts(body: &str) {
    let result = compile(&script(body), CompileOptions::default());
    assert!(result.success, "{body}\n{:?}", result.diagnostics);
}

fn rejects(body: &str, code: &str) {
    let result = compile(&script(body), CompileOptions::default());
    assert!(!result.success, "{body}");
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code.as_deref() == Some(code)),
        "{body}\n{:?}",
        result.diagnostics
    );
}

#[test]
fn the_body_determines_a_typed_parameters_qualifier() {
    for (parameter, allowed) in [
        ("x", true),
        ("int x", false),
        ("simple int x", true),
        ("const int x", true),
        ("series int x", false),
    ] {
        let source =
            format!("pass({parameter}) => x\nint length = pass(3)\nplot(ta.ema(close, length))");
        if allowed {
            accepts(&source);
        } else {
            rejects(&source, "E0219");
        }
    }
    accepts("pass(x) => x\nconst string title = pass(\"Title\")\nplot(pass(close), title)");
    rejects(
        "pass(int x=3) => x\nsimple int saved = pass()\nplot(close)",
        "E0226",
    );
    rejects(
        "pass(int x) =>\n    const int fixed = x\n    fixed\nplot(pass(2))",
        "E0226",
    );
    rejects("f(const int x) => x\ng(int x) => f(x)\nplot(g(2))", "E0206");
    rejects(
        "f(simple int x) => x\ng(int x) => f(x)\nplot(g(bar_index))",
        "E0206",
    );
    accepts("f(int x) => 2\nconst int y = f(bar_index)\nplot(y)");
}

#[test]
fn arguments_are_independent_and_callers_cannot_restrict_a_returned_parameter() {
    let sink = "fixed(simple int v) => v\n";
    for body in [
        "pass(int n) => n\nplot(fixed(pass(2)))",
        "pass(int n) =>\n    alias = n\n    alias\nplot(fixed(pass(2)))",
        "pass(int x, int y) =>\n    fixed(x)\n    y\nplot(fixed(pass(2,3)))",
        "first(x,y) => x\npass(int x,int y) =>\n    fixed(first(x,y))\n    y\nplot(fixed(pass(2,3)))",
        "pass(int x,int y) =>\n    z = x\n    copy = z\n    z := y\n    fixed(copy)\n    y\nplot(fixed(pass(2,3)))",
        "method pass(int x) => x\nn = input.int(3)\nplot(fixed(n.pass()))",
    ] {
        rejects(&format!("{sink}{body}"), "E0206");
    }
    for body in [
        "apply(int n) => fixed(n)\nplot(fixed(apply(2)))",
        "pass(x) => x\napply(int n) => fixed(pass(n))\nplot(fixed(apply(2)))",
        "apply(int n) =>\n    z = 1\n    fixed(z)\n    z := n\n    fixed(z)\nplot(apply(3))",
        "apply(int n) =>\n    simple int z = 1\n    if n > 1\n        z := 2\n    z\nplot(apply(3))",
        "apply(int n) =>\n    simple int z = 1\n    out = if n > 1\n        z := 2\n        1\n    else\n        2\n    z\nplot(apply(3))",
        "apply(int n) =>\n    z = 1\n    out = switch n\n        1 =>\n            z := 2\n            1\n        => 3\n    fixed(z)\nplot(apply(3))",
        "apply(int n) =>\n    simple int z = 1\n    switch n\n        2 => z := 3\n        => z := 1\n    z\nplot(apply(3))",
        "pair(x, y) => [x,y]\napply(int n) =>\n    [a,b] = pair(n,3)\n    fixed(a)\nplot(apply(3))",
        "apply(int n) =>\n    [a,b] = if n > 1\n        [2,3]\n    else\n        [3,4]\n    fixed(a)\nplot(apply(3))",
        "method keep(simple int n) => n\napply(int n) => n.keep()\nplot(fixed(apply(3)))",
    ] {
        accepts(&format!("{sink}{body}"));
    }
}

#[test]
fn fixed_lengths_reject_series_even_through_known_arguments() {
    for call in [
        "ta.rsi(close, n)",
        "ta.hma(close, n)",
        "ta.rma(close, math.max(n, 2))",
        "ta.atr(n)",
    ] {
        for value in ["3", "input.int(3)", "input.int(2) + 1"] {
            rejects(
                &format!("f(series int n) => {call}\nplot(f({value}))"),
                "E0219",
            );
        }
        accepts(&format!(
            "f(int n) =>\n    {call}\n    n\nsimple int saved = f(3)\nplot(saved)"
        ));
    }
    for length in ["n/2", "math.round(math.sqrt(n))", "int(n * 1.5)"] {
        rejects(
            &format!("f(series int n) => ta.rsi(close,{length})\nplot(f(4))"),
            "E0219",
        );
    }
    accepts("f(series int n) => ta.sma(close,n)\nplot(f(bar_index+1))");
    rejects(
        "f(int n) =>\n    ta.wma(close,n)\n    n\nsimple int saved = f(3)\nplot(close)",
        "E0226",
    );
}

#[test]
fn ta_multipliers_require_simple_values() {
    accepts("f(float n) => ta.bbw(close,4,n)\nplot(f(2.0))");
    rejects(
        "f(series float n) => ta.bbw(close,4,n)\nplot(f(2.0))",
        "E0219",
    );
}

#[test]
fn forwarded_lengths_keep_the_selected_input_through_methods_and_imports() {
    let library = r#"//@version=6
library("Average")
average(int length) => ta.ema(close,length)
export delegated(int n) => average(length=n)
export identity(int x) => x
"#;
    let libraries = [("test/Average/1".to_owned(), library.to_owned())];
    let bad = compile_with_libraries(
        &script("import test/Average/1 as avg\nplot(ta.ema(close,avg.identity(2)))"),
        &libraries,
        CompileOptions::default(),
    );
    assert!(!bad.success);
    assert!(bad
        .diagnostics
        .iter()
        .any(|d| d.code.as_deref() == Some("E0219")));
    let source = script(
        r"import test/Average/1 as avg
n = input.int(2)
method smooth(int n) => ta.ema(close,n)
forward(int length) =>
    alias = length
    alias.smooth()
plot(ta.ema(close,n))
plot(forward(n))
plot(avg.delegated(n))
",
    );
    let data = MarketData {
        open: vec![1.; 8],
        high: vec![10.; 8],
        low: vec![0.; 8],
        close: vec![1., 2., 3., 4., 5., 6., 7., 8.],
        volume: vec![1.; 8],
        ..MarketData::default()
    };
    let mut results = Vec::new();
    for n in [2, 4] {
        let mut options = RunOptions::default();
        options.inputs.insert(0, InputValue::Int(n));
        let result = compile_and_run_with_libraries(
            &source,
            &libraries,
            &data,
            CompileOptions::default(),
            &options,
        );
        assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
        assert!(
            result.runtime_errors.is_empty(),
            "{:?}",
            result.runtime_errors
        );
        assert_eq!(result.plots.len(), 3);
        let values = &result.plots[0].values;
        assert!(values.iter().any(|v| matches!(v, Value::Float(_))));
        assert_eq!(result.plots[1].values, *values);
        assert_eq!(result.plots[2].values, *values);
        results.push(values.clone());
    }
    assert_ne!(results[0], results[1]);
}
