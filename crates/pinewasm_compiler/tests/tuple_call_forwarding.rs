//! A user function whose final expression calls another tuple-returning user
//! function forwards that tuple: `outer(x) => inner(x)` destructures exactly
//! like `inner`. The same holds for the final value of a conditional value
//! block. A tuple-returning call anywhere else stays `E0225`.

use pinewasm_compiler::{
    compile, compile_and_run, compile_and_run_with_libraries, CompileOptions, CompileResult,
    MarketData, RunOptions, RunResult, Value,
};

const HEADER: &str = "//@version=6\nindicator(\"Forward\")\n\
    inner(x) => [x, x * 2]\n\
    outer(x) => inner(x)\n\
    nainner(x) => [x, na]\n\
    naouter(x) => nainner(x)\n\
    c = close > open\n";

/// Twelve quarter-hour bars whose close is above the open on some bars and
/// below it on others, so conditional branches take both paths.
fn market() -> MarketData {
    let close: Vec<f64> = (0..12)
        .map(|i| 100.0 + f64::from(i) * 0.5 + if i % 3 == 0 { 2.0 } else { -1.0 })
        .collect();
    let open: Vec<f64> = (0..12).map(|i| 100.0 + f64::from(i) * 0.5).collect();
    MarketData {
        high: close
            .iter()
            .zip(&open)
            .map(|(c, o)| c.max(*o) + 1.0)
            .collect(),
        low: close
            .iter()
            .zip(&open)
            .map(|(c, o)| c.min(*o) - 1.0)
            .collect(),
        volume: vec![1000.0; close.len()],
        time: (0..close.len())
            .map(|i| 1_704_067_200_000 + i as i64 * 900_000)
            .collect(),
        timeframe: "15".into(),
        open,
        close,
        ..MarketData::default()
    }
}

fn check_run(source: &str, result: RunResult) -> Vec<Vec<Value>> {
    assert!(
        result.compile.as_ref().is_some_and(|c| c.success),
        "{source}\n{:?}",
        result.diagnostics
    );
    assert!(
        result.runtime_errors.is_empty(),
        "{source}\n{:?}",
        result.runtime_errors
    );
    result.plots.into_iter().map(|plot| plot.values).collect()
}

fn plots(body: &str) -> Vec<Vec<Value>> {
    let source = format!("{HEADER}{body}");
    let result = compile_and_run(
        &source,
        &market(),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    check_run(&source, result)
}

fn plots_with_libraries(body: &str, libraries: &[(String, String)]) -> Vec<Vec<Value>> {
    let source = format!("{HEADER}{body}");
    let result = compile_and_run_with_libraries(
        &source,
        libraries,
        &market(),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    check_run(&source, result)
}

/// Asserts that both programs compile, run, and plot identical values.
fn assert_same_plots(forwarded: &str, reference: &str) -> Vec<Vec<Value>> {
    let lhs = plots(forwarded);
    let rhs = plots(reference);
    assert!(!lhs.is_empty(), "{forwarded}\nplotted nothing");
    assert_eq!(lhs, rhs, "forwarded:\n{forwarded}\nreference:\n{reference}");
    lhs
}

fn errors_of(result: &CompileResult) -> Vec<(String, String)> {
    result
        .diagnostics
        .iter()
        .filter(|d| d.is_error())
        .map(|d| (d.code.clone().unwrap_or_default(), d.message.clone()))
        .collect()
}

fn errors(body: &str) -> (bool, Vec<(String, String)>) {
    let result = compile(&format!("{HEADER}{body}"), CompileOptions::default());
    (result.success, errors_of(&result))
}

fn codes(errors: &[(String, String)]) -> Vec<&str> {
    errors.iter().map(|(code, _)| code.as_str()).collect()
}

/// Asserts that the program fails and that every error it reports is E0225.
fn assert_only_e0225(body: &str) -> Vec<(String, String)> {
    let (success, errors) = errors(body);
    assert!(!success, "{body}\nunexpectedly compiled");
    assert!(
        !errors.is_empty() && errors.iter().all(|(code, _)| code == "E0225"),
        "{body}\nexpected only E0225: {errors:?}"
    );
    errors
}

/// Asserts that two programs give the same success flag and error codes.
fn assert_same_outcome(forwarded: &str, literal: &str) -> Vec<(String, String)> {
    let (lhs_success, lhs) = errors(forwarded);
    let (rhs_success, rhs) = errors(literal);
    assert_eq!(
        (lhs_success, codes(&lhs)),
        (rhs_success, codes(&rhs)),
        "forwarded:\n{forwarded}\n{lhs:?}\nliteral:\n{literal}\n{rhs:?}"
    );
    lhs
}

fn float_values(values: &[Value]) -> Vec<Option<f64>> {
    values
        .iter()
        .map(|value| match value {
            Value::Na => None,
            Value::Float(v) => Some(*v),
            Value::Int(v) => Some(*v as f64),
            other => panic!("unexpected plot value {other:?}"),
        })
        .collect()
}

#[test]
fn forwarded_tuple_call_matches_direct_destructuring() {
    let values = assert_same_plots(
        "[a, b] = outer(close)\nplot(a)\nplot(b)\n",
        "[a, b] = inner(close)\nplot(a)\nplot(b)\n",
    );
    let close = market().close;
    assert_eq!(
        float_values(&values[1]),
        close.iter().map(|c| Some(c * 2.0)).collect::<Vec<_>>()
    );
}

#[test]
fn parenthesized_tail_call_forwards_tuple() {
    assert_same_plots(
        "p1(x) => (inner(x))\np2(x) => ((inner(x)))\n\
         [a, b] = p1(close)\n[d, e] = p2(open)\nplot(a)\nplot(b)\nplot(d)\nplot(e)\n",
        "[a, b] = inner(close)\n[d, e] = inner(open)\nplot(a)\nplot(b)\nplot(d)\nplot(e)\n",
    );
}

#[test]
fn parenthesized_destructure_of_forwarding_call() {
    assert_same_plots(
        "[a, b] = (outer(close))\nplot(a)\nplot(b)\n",
        "[a, b] = (inner(close))\nplot(a)\nplot(b)\n",
    );
}

#[test]
fn block_body_ending_in_tuple_call_forwards() {
    assert_same_plots(
        "blk(x) =>\n    y = x + 1\n    inner(y)\n[a, b] = blk(close)\nplot(a)\nplot(b)\n",
        "[a, b] = inner(close + 1)\nplot(a)\nplot(b)\n",
    );
}

#[test]
fn forwarding_chain_of_three_functions() {
    assert_same_plots(
        "f1(x) => inner(x)\nf2(x) => f1(x)\nf3(x) => f2(x)\n\
         [a, b] = f3(close)\nplot(a)\nplot(b)\n",
        "[a, b] = inner(close)\nplot(a)\nplot(b)\n",
    );
}

#[test]
fn forwarded_stateful_helper_matches_direct_call() {
    let helper = "accinner(x) =>\n    var float acc = 0.0\n    acc += x\n    [acc, ta.sma(x, 3)]\n\
                  accouter(x) => accinner(x)\n";
    let values = assert_same_plots(
        &format!(
            "{helper}[p, q] = accouter(close)\n[r, s] = accouter(open)\n\
             plot(p)\nplot(q)\nplot(r)\nplot(s)\n"
        ),
        &format!(
            "{helper}[p, q] = accinner(close)\n[r, s] = accinner(open)\n\
             plot(p)\nplot(q)\nplot(r)\nplot(s)\n"
        ),
    );
    // Each call site keeps its own accumulator.
    let data = market();
    let last = data.close.len() - 1;
    assert_eq!(
        float_values(&values[0])[last],
        Some(data.close.iter().sum::<f64>())
    );
    assert_eq!(
        float_values(&values[2])[last],
        Some(data.open.iter().sum::<f64>())
    );
}

#[test]
fn forwarding_with_named_and_default_arguments_and_mixed_component_types() {
    let helpers = "mixed(float x, int n = 2, bool up = true) => [x * n, up and x > 0, n + 1]\n\
                   fwdmixed(float x, int n = 2, bool up = true) => mixed(x, n = n, up = up)\n";
    assert_same_plots(
        &format!(
            "{helpers}[a, b, k] = fwdmixed(close, up = false)\n[_, b2, _] = fwdmixed(x = open, n = 3)\n\
             plot(a)\nplot(b ? 1 : 0)\nplot(k)\nplot(b2 ? 1 : 0)\n"
        ),
        &format!(
            "{helpers}[a, b, k] = mixed(close, up = false)\n[_, b2, _] = mixed(x = open, n = 3)\n\
             plot(a)\nplot(b ? 1 : 0)\nplot(k)\nplot(b2 ? 1 : 0)\n"
        ),
    );
}

#[test]
fn conditional_tuple_calls_forward() {
    let plot_ab = "plot(a)\nplot(b)\n";
    // A function tail `if`/`else` whose branches end in tuple calls.
    assert_same_plots(
        &format!(
            "g(x, bool k) =>\n    if k\n        inner(x)\n    else\n        inner(x + 1)\n\
             [a, b] = g(close, c)\n{plot_ab}"
        ),
        &format!(
            "g(x, bool k) =>\n    if k\n        [x, x * 2]\n    else\n        [x + 1, (x + 1) * 2]\n\
             [a, b] = g(close, c)\n{plot_ab}"
        ),
    );
    // A function tail `if` without `else`.
    assert_same_plots(
        &format!("g(x, bool k) =>\n    if k\n        inner(x)\n[a, b] = g(close, c)\n{plot_ab}"),
        &format!("g(x, bool k) =>\n    if k\n        [x, x * 2]\n[a, b] = g(close, c)\n{plot_ab}"),
    );
    // A destructured `if`.
    assert_same_plots(
        &format!("[a, b] = if c\n    inner(close)\nelse\n    outer(open)\n{plot_ab}"),
        &format!("[a, b] = if c\n    [close, close * 2]\nelse\n    [open, open * 2]\n{plot_ab}"),
    );
    // A destructured `switch`.
    assert_same_plots(
        &format!("[a, b] = switch\n    c => inner(close)\n    => outer(open)\n{plot_ab}"),
        &format!(
            "[a, b] = switch\n    c => [close, close * 2]\n    => [open, open * 2]\n{plot_ab}"
        ),
    );
    // A forwarded tuple with an `na` element behaves like the inline literal,
    // directly and through a forwarding chain.
    let literal = assert_same_plots(
        &format!("[a, b] = if c\n    nainner(close)\nelse\n    [close, 1.0]\n{plot_ab}"),
        &format!("[a, b] = if c\n    [close, na]\nelse\n    [close, 1.0]\n{plot_ab}"),
    );
    assert_same_plots(
        &format!("[a, b] = if c\n    naouter(close)\nelse\n    [close, 1.0]\n{plot_ab}"),
        &format!("[a, b] = if c\n    [close, na]\nelse\n    [close, 1.0]\n{plot_ab}"),
    );
    let data = market();
    let expected: Vec<Option<f64>> = data
        .close
        .iter()
        .zip(&data.open)
        .map(|(c, o)| if c > o { None } else { Some(1.0) })
        .collect();
    assert!(expected.contains(&None) && expected.contains(&Some(1.0)));
    assert_eq!(float_values(&literal[1]), expected);
}

#[test]
fn na_deferral_parity_outside_simple_arguments() {
    // A user call inside the branch value clears the `na` deferral for the
    // literal form; the forwarded form must report the same outcome. The
    // outcome itself is not pinned, so a later fix can change both forms.
    assert_same_outcome(
        "f(x) => x + 1\n[a, b] = if c\n    nainner(f(close))\nelse\n    [close, 1.0]\nplot(a)\nplot(b)\n",
        "f(x) => x + 1\n[a, b] = if c\n    [f(close), na]\nelse\n    [close, 1.0]\nplot(a)\nplot(b)\n",
    );
    // Outside a conditional branch nothing defers the `na` element.
    assert_same_outcome(
        "[a, b] = naouter(close)\nplot(a)\nplot(b)\n",
        "[a, b] = nainner(close)\nplot(a)\nplot(b)\n",
    );
}

const METHOD_LIBRARY: &str = "//@version=6\nlibrary(\"Fm\")\n\
    helper(x) => [x, x * 2]\n\
    export method mfwd(float x) => helper(x)\n\
    export method mpair(float x) => [x, x * 2]\n";

const FUNCTION_LIBRARY: &str = "//@version=6\nlibrary(\"Fw\")\n\
    helper(x) => [x, x * 2]\n\
    export fwd(float x) => helper(x)\n\
    export pair(float x) => [x, x * 2]\n";

#[test]
fn method_body_forwards_tuple_call() {
    let body = "[a, b] = v.m()\n[d, e] = m(open)\nplot(a)\nplot(b)\nplot(d)\nplot(e)\n";
    assert_same_plots(
        &format!("method m(float x) => inner(x)\nfloat v = close\n{body}"),
        &format!("method m(float x) => [x, x * 2]\nfloat v = close\n{body}"),
    );

    let libraries = [("t/Fm/1".to_string(), METHOD_LIBRARY.to_string())];
    let forwarded = plots_with_libraries(
        "import t/Fm/1 as fm\nfloat v = close\n[a, b] = v.mfwd()\nplot(a)\nplot(b)\n",
        &libraries,
    );
    let direct = plots_with_libraries(
        "import t/Fm/1 as fm\nfloat v = close\n[a, b] = v.mpair()\nplot(a)\nplot(b)\n",
        &libraries,
    );
    assert_eq!(forwarded, direct);
}

#[test]
fn library_function_forwards_private_tuple_helper() {
    let libraries = [("t/Fw/1".to_string(), FUNCTION_LIBRARY.to_string())];
    let forwarded = plots_with_libraries(
        "import t/Fw/1 as m\n[a, b] = m.fwd(close)\nplot(a)\nplot(b)\n",
        &libraries,
    );
    let direct = plots_with_libraries(
        "import t/Fw/1 as m\n[a, b] = m.pair(close)\nplot(a)\nplot(b)\n",
        &libraries,
    );
    assert_eq!(forwarded, direct);
    assert_eq!(
        forwarded,
        plots("[a, b] = inner(close)\nplot(a)\nplot(b)\n")
    );
}

#[test]
fn forwarding_function_used_as_scalar_is_e0225() {
    for body in [
        "plot(outer(close))\n",
        "y = outer(close)\nplot(close)\n",
        "var t = outer(close)\nplot(close)\n",
        "t = 0.0\nt := outer(close)\nplot(t)\n",
    ] {
        let errors = assert_only_e0225(body);
        assert_eq!(errors.len(), 1, "{body}\n{errors:?}");
        assert!(
            errors[0].1.contains("`outer` returns a tuple"),
            "{body}\nexpected the error to name `outer`: {errors:?}"
        );
    }
    // Called as a statement, a helper whose body ends in a call is expanded
    // for its effects, so the inner call is checked as a statement of its own.
    let errors = assert_only_e0225("outer(close)\nplot(close)\n");
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        errors[0].1.contains("`inner` returns a tuple"),
        "expected the error to name `inner`: {errors:?}"
    );
}

#[test]
fn statement_level_if_ending_in_tuple_call_stays_e0225() {
    for body in [
        "if c\n    inner(close)\nplot(close)\n",
        "if c\n    outer(close)\nplot(close)\n",
        "if c\n    inner(close)\nelse\n    inner(open)\nplot(close)\n",
        "plot(close)\nif c\n    inner(close)\n",
        "g(x, bool k) =>\n    if k\n        inner(x)\n    x\nplot(g(close, c))\n",
    ] {
        assert_only_e0225(body);
    }
    // A statement call of a function whose tail `if` ends in a tuple call or
    // a tuple literal is rejected either way.
    let call = assert_only_e0225(
        "g(x, bool k) =>\n    if k\n        inner(x)\ng(close, c)\nplot(close)\n",
    );
    assert!(call[0].1.contains("`inner` returns a tuple"), "{call:?}");
    let literal = assert_only_e0225(
        "g(x, bool k) =>\n    if k\n        [x, x * 2]\ng(close, c)\nplot(close)\n",
    );
    assert!(literal[0].1.contains("`g` returns a tuple"), "{literal:?}");
}

#[test]
fn tuple_call_outside_tail_position_stays_e0225() {
    for body in [
        "h(x) => x\ng(x) => h(inner(x))\nplot(g(close))\n",
        "g(x) => inner(x) + 1\nplot(g(close))\n",
        "g(x) => [inner(x), x]\n[a, b] = g(close)\nplot(b)\n",
        "g(x) =>\n    inner(x)\n    x\nplot(g(close))\n",
        "g(x, bool k) => k ? inner(x) : inner(x + 1)\n[a, b] = g(close, c)\nplot(a)\n",
        "g(x) => ([x, x * 2])\n[a, b] = g(close)\nplot(a)\n",
    ] {
        assert_only_e0225(body);
    }
}

#[test]
fn forwarded_tuple_arity_mismatch_is_e0225() {
    let errors = assert_only_e0225("[a, b, k] = outer(close)\nplot(a)\n");
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        errors[0]
            .1
            .contains("destructuring pattern has 3 target(s), but the value is a 2-tuple"),
        "{errors:?}"
    );
}

#[test]
fn scalar_declaration_from_conditional_tuple_calls_is_e0212() {
    for body in [
        "y = if c\n    inner(close)\nelse\n    inner(open)\nplot(close)\n",
        "y = switch\n    c => inner(close)\n    => inner(open)\nplot(close)\n",
    ] {
        let (success, errors) = errors(body);
        assert!(!success, "{body}");
        assert_eq!(codes(&errors), ["E0212"], "{body}\n{errors:?}");
        assert!(
            errors[0].1.contains("cannot assign a void value"),
            "{errors:?}"
        );
    }
}

#[test]
fn scalar_use_of_conditional_tuple_calls_matches_literal_branches() {
    let calls = "if c\n    inner(close)\nelse\n    inner(open)\n";
    let literals = "if c\n    [close, close * 2]\nelse\n    [open, open * 2]\n";
    for (prefix, suffix) in [
        ("y = 1.0 + ", "plot(y)\n"),
        ("var y = ", "plot(y)\n"),
        ("y = 0.0\ny := ", "plot(y)\n"),
    ] {
        assert_same_outcome(
            &format!("{prefix}{calls}{suffix}"),
            &format!("{prefix}{literals}{suffix}"),
        );
    }
    let errors = assert_same_outcome(
        "g(x, bool k) =>\n    if k\n        inner(x)\n    else\n        inner(open)\nplot(g(close, c))\n",
        "g(x, bool k) =>\n    if k\n        [x, x * 2]\n    else\n        [open, open * 2]\nplot(g(close, c))\n",
    );
    assert_eq!(codes(&errors), ["E0225"], "{errors:?}");
    assert!(errors[0].1.contains("`g` returns a tuple"), "{errors:?}");
}

#[test]
fn builtin_tuple_ta_call_as_function_tail_stays_e0225() {
    for (body, name) in [
        (
            "f() => ta.macd(close, 12, 26, 9)\n[a, b, k] = f()\nplot(a)\n",
            "ta.macd",
        ),
        (
            "f() => ta.bb(close, 20, 2)\n[a, b, k] = f()\nplot(a)\n",
            "ta.bb",
        ),
    ] {
        let errors = assert_only_e0225(body);
        assert!(
            errors
                .iter()
                .any(|(_, message)| message.contains(&format!("`{name}` returns a tuple"))),
            "{body}\n{errors:?}"
        );
    }
}

#[test]
fn request_security_accepts_forwarded_pure_tuple_helper() {
    assert_same_plots(
        "[a, b] = request.security(syminfo.tickerid, \"60\", outer(close))\nplot(a)\nplot(b)\n",
        "[a, b] = request.security(syminfo.tickerid, \"60\", inner(close))\nplot(a)\nplot(b)\n",
    );
}

#[test]
fn request_security_rejects_forwarded_helper_the_direct_form_rejects() {
    let helpers = "vinner(x) =>\n    var float acc = 0.0\n    acc += x\n    [acc, x]\n\
                   vouter(x) => vinner(x)\n\
                   linner(x) =>\n    label.new(bar_index, x)\n    [x, x]\n\
                   louter(x) => linner(x)\n\
                   minner(x) => ta.macd(x, 12, 26, 9)\n\
                   mouter(x) => minner(x)\n";
    for (direct, forwarded, code) in [
        ("[a, b] = ", "vinner", "vouter", "E0244"),
        ("[a, b] = ", "linner", "louter", "E0244"),
        ("[a, b, k] = ", "minner", "mouter", "E0225"),
    ]
    .map(|(targets, direct, forwarded, code)| {
        let call =
            |name: &str| format!("{helpers}{targets}request.security(syminfo.tickerid, \"60\", {name}(close))\nplot(a)\n");
        (call(direct), call(forwarded), code)
    }) {
        let (direct_success, direct_errors) = errors(&direct);
        let (forwarded_success, forwarded_errors) = errors(&forwarded);
        assert!(!direct_success && !forwarded_success, "{direct}\n{forwarded}");
        assert_eq!(
            codes(&direct_errors),
            codes(&forwarded_errors),
            "direct:\n{direct}\n{direct_errors:?}\nforwarded:\n{forwarded}\n{forwarded_errors:?}"
        );
        assert!(
            codes(&forwarded_errors).contains(&code),
            "{forwarded}\nexpected {code}: {forwarded_errors:?}"
        );
    }
}
