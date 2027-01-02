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

/// The plots of a script on 40 bars with input 0 at `n`. It has no diagnostics.
fn plots(body: &str, n: i64) -> Vec<Vec<Value>> {
    let close: Vec<f64> = (0..40)
        .map(|bar| f64::from(50 + bar * bar * 7 % 31))
        .collect();
    let data = MarketData {
        open: close.iter().map(|x| x - 0.5).collect(),
        high: close.iter().map(|x| x + 1.0).collect(),
        low: close.iter().map(|x| x - 1.0).collect(),
        volume: vec![1.; close.len()],
        close,
        ..MarketData::default()
    };
    let mut options = RunOptions::default();
    options.inputs.insert(0, InputValue::Int(n));
    let source = script(&format!("n = input.int(5)\n{body}"));
    let result =
        compile_and_run_with_libraries(&source, &[], &data, CompileOptions::default(), &options);
    assert!(
        result.diagnostics.is_empty() && result.runtime_errors.is_empty(),
        "{source}{:?}\n{:?}",
        result.diagnostics,
        result.runtime_errors
    );
    result.plots.into_iter().map(|plot| plot.values).collect()
}

#[test]
fn lengths_through_typed_helpers_behave_as_written_in_the_call() {
    for call in [
        "ta.sma(close, L)",
        "ta.stdev(close, L)",
        "math.sum(close, L)",
        "ta.wma(close, L)",
        "ta.ema(close, L)",
        "ta.rsi(close, L)",
        "ta.atr(L)",
        "ta.valuewhen(close > open, close, L)",
        "ta.linreg(close, 9, L)",
        "ta.pivothigh(close, L, 2)",
    ] {
        for (body, length) in [("p", "A"), ("m", "A"), ("p + 1", "A + 1"), ("k", "A + 1")] {
            let helper = call.replace('L', body);
            for argument in ["5", "n", "n + 1"] {
                let direct = call.replace('L', &length.replace('A', argument));
                let source = format!(
                    "f(int p) =>\n    m = p\n    k = p + 1\n    {helper}\nplot(f({argument}))\nplot({direct})"
                );
                let defaults = plots(&source, 5);
                assert_eq!(defaults[0], defaults[1], "{source}");
                let selected = plots(&source, 2);
                assert_eq!(selected[0], selected[1], "{source}");
                if argument != "5" {
                    assert_ne!(defaults[0], selected[0], "{source}");
                }
            }
        }
    }
}

#[test]
fn a_typed_parameter_still_selects_known_values() {
    for (typed, direct) in [
        (
            "f(int i) => i == 0 ? close : ta.valuewhen(close > open, close, i - 1)\nplot(f(0))\nplot(f(1))",
            "plot(close)\nplot(ta.valuewhen(close > open, close, 0))",
        ),
        (
            "b = input.int(9)\nf(int i) =>\n    length = i == 0 ? n : b\n    ta.rsi(close, length)\nplot(f(0))\nplot(f(1))",
            "b = input.int(9)\nplot(ta.rsi(close, n))\nplot(ta.rsi(close, b))",
        ),
        (
            "f(int i) =>\n    length = switch i\n        0 => n\n        => 9\n    ta.ema(close, length)\nplot(f(0))\nplot(f(1))",
            "plot(ta.ema(close, n))\nplot(ta.ema(close, 9))",
        ),
    ] {
        for n in [5, 3] {
            assert_eq!(plots(typed, n), plots(direct, n), "{typed}");
        }
    }
}

#[test]
fn values_chosen_by_a_typed_parameter_carry_its_qualifier() {
    const TWICE: &str = "twice(x) =>\n    y = x * 2\n    y\n";
    for value in [
        "n > 1 ? 2 : 3",
        "if n > 1\n        2\n    else\n        3",
        "switch n\n        1 => 2\n        => 3",
        "n > 1 and n < 9 ? 2 : 3",
        // The right side runs statements, so hidden variables hold both sides.
        "true and twice(n) > 1 ? 2 : 3",
        "n > 5 or twice(4) > 1 ? 2 : 3",
        "math.max(n, 2)",
        "int(n / 1.5)",
    ] {
        // Inside the function the value makes the parameter `simple`, so the
        // function gives a `simple` value too.
        accepts(&format!(
            "{TWICE}f(int n) =>\n    v = {value}\n    simple int s = v\n    n\nplot(ta.ema(close, f(3)))"
        ));
        let outside = format!("{TWICE}f(int n) =>\n    v = {value}\n    v\n");
        rejects(&format!("{outside}plot(ta.ema(close, f(3)))"), "E0219");
        rejects(&format!("{outside}simple int s = f(3)\nplot(s)"), "E0226");
        accepts(&format!("{outside}plot(ta.sma(close, f(3)))"));
        accepts(&format!(
            "{}plot(ta.ema(close, f(3)))",
            outside.replace("int n", "simple int n")
        ));
    }
}

#[test]
fn a_place_for_constants_refuses_a_typed_parameter_without_const() {
    for (body, code) in [
        ("f(string t) => t\nplot(close, title = f(\"A\"))", "E0206"),
        ("f(int w) => w\nplot(close, linewidth = f(2))", "E0206"),
        (
            "f(bool on) => label.new(bar_index, high, force_overlay = on)\nf(true)\nplot(close)",
            "E0206",
        ),
    ] {
        rejects(body, code);
        for allowed in ["const ", ""] {
            // An untyped parameter passes the constant on.
            let source = ["string", "int", "bool"]
                .iter()
                .fold(body.to_owned(), |s, ty| {
                    let written = if allowed.is_empty() {
                        String::new()
                    } else {
                        format!("{allowed}{ty} ")
                    };
                    s.replace(&format!("f({ty} "), &format!("f({written}"))
                });
            accepts(&source);
        }
    }
}

#[test]
fn arguments_read_on_each_call_follow_the_same_rule() {
    for (call, code) in [
        ("ta.sar(pass(0.02), 0.02, 0.2)", "E0219"),
        ("ta.alma(close, 9, pass(0.85), 6)", "E0219"),
        ("ta.valuewhen(close > open, close, int(pass(1)))", "E0219"),
        (
            "nz(request.footprint(int(pass(100)), 70).buy_volume())",
            "E0206",
        ),
    ] {
        rejects(&format!("pass(float n) => n\nplot({call})"), code);
        for parameter in ["simple float n", "n"] {
            accepts(&format!("pass({parameter}) => n\nplot({call})"));
        }
        // A use in the body makes the parameter `simple`.
        let inside = call.replace("pass(", "math.abs(");
        let inside = inside
            .replace("math.abs(0.02)", "n")
            .replace("math.abs(0.85)", "n");
        let inside = inside
            .replace("math.abs(100)", "n")
            .replace("math.abs(1)", "n");
        accepts(&format!("f(float n) => {inside}\nplot(f(1))"));
    }
    // The factor of `ta.supertrend` may change per bar.
    accepts("pass(float n) => n\n[t, d] = ta.supertrend(pass(3.0), 10)\nplot(t)");
}

#[test]
fn a_sort_field_is_a_constant() {
    let sort = "type P\n    int a = 0\n    int b = 0\nps = array.from(P.new(2, 1), P.new(1, 2))\n\
                pass(PARAMETER) => n\nps.sort(order.ascending, pass(1))\nplot(ps.size())";
    accepts(&sort.replace("PARAMETER", "const int n"));
    accepts(&sort.replace("PARAMETER", "n"));
    rejects(&sort.replace("PARAMETER", "int n"), "E0234");
}

/// The overload that a typed parameter picks is one that it may enter, also for
/// the value that a function returns from it.
#[test]
fn the_choice_of_an_overload_agrees_with_the_limit() {
    let pair = "f(simple int x) => 1\nf(series int x) => 2\n";
    for body in [
        "pass(int n) => n\nplot(f(pass(3)))",
        "h(int n) => f(n)\nplot(h(3))",
        "h(int n) => f(n) + ta.ema(close, n)\nplot(h(3))",
        "method h(int n) => f(n)\nplot((3).h())",
    ] {
        accepts(&format!("{pair}{body}"));
    }
    // The chosen overload makes the parameter `simple`.
    let fixed = "f(const int x) => 1\nf(simple int x) => 2\n";
    accepts(&format!(
        "{fixed}h(int n) => f(n)\nsimple int s = h(3)\nplot(s)"
    ));
    rejects(
        &format!("{fixed}pass(int n) => n\nplot(f(pass(3)))"),
        "E0224",
    );
}
