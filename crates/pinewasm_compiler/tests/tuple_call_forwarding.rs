//! A user function whose final expression calls another tuple-returning user
//! function forwards that tuple: `outer(x) => inner(x)` destructures exactly
//! like `inner`. The same holds for the final value of a conditional value
//! block, and for a tuple `ta.*` function in place of `inner`. A
//! tuple-returning call may also stand alone as a statement. Anywhere a single
//! value is needed it stays `E0225`.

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
}

#[test]
fn a_tuple_call_may_stand_alone_as_a_statement() {
    let plain = plots("plot(close)\n");
    for body in [
        "inner(close)\nplot(close)\n",
        "outer(close)\nplot(close)\n",
        "(outer(close))\nplot(close)\n",
        "if c\n    inner(close)\nplot(close)\n",
        "if c\n    outer(close)\nplot(close)\n",
        "if c\n    inner(close)\nelse\n    inner(open)\nplot(close)\n",
        "plot(close)\nif c\n    inner(close)\n",
        "for i = 0 to 2\n    inner(i)\nplot(close)\n",
        "int i = 0\nwhile i < 3\n    inner(i)\n    i += 1\nplot(close)\n",
        "switch\n    c => inner(close)\n    => outer(open)\nplot(close)\n",
        "g(x, bool k) =>\n    if k\n        inner(x)\n    x\nplot(g(close, c))\n",
        "g(x) =>\n    inner(x)\n    x\nplot(g(close))\n",
        "g(x, bool k) =>\n    if k\n        inner(x)\ng(close, c)\nplot(close)\n",
        "g(x, bool k) =>\n    if k\n        [x, x * 2]\ng(close, c)\nplot(close)\n",
        "g(x, bool k) =>\n    if k\n        [x, x * 2]\n    else\n        inner(x)\ng(close, c)\nplot(close)\n",
        "g(x, bool k) =>\n    if k\n        inner(x)\n    else\n        [x, x * 2]\ng(close, c)\nplot(close)\n",
        "g(x, bool k) =>\n    switch\n        k => [x, x * 2]\n        => inner(x)\ng(close, c)\nplot(close)\n",
        "h() =>\n    for i = 0 to 1\n        inner(i)\nh()\nplot(close)\n",
        "ta.macd(close, 3, 5, 2)\nplot(close)\n",
        "ta.vwap(hlc3, timeframe.change(\"1D\"), 1.0)\nplot(close)\n",
        "m(x) => ta.macd(x, 3, 5, 2)\nm(close)\nplot(close)\n",
    ] {
        assert_eq!(plots(body), plain, "{body}");
    }
}

#[test]
fn a_tuple_call_that_stands_alone_runs_each_element_once() {
    // `g` counts its own calls. The tuple holds two of them, and each
    // statement runs where it is reached.
    let counted = |calls: &str| {
        let body = format!(
            "var a = array.new_int()\ng() =>\n    array.push(a, 1)\n    1\nf() => [g(), g()]\n{calls}plot(array.size(a))\n"
        );
        float_values(&plots(&body)[0])
    };
    let bars = 12;
    let per_bar = |n: usize| {
        (1..=bars)
            .map(|bar| Some((n * bar) as f64))
            .collect::<Vec<_>>()
    };
    assert_eq!(counted("f()\n"), per_bar(2));
    assert_eq!(counted("f()\nf()\n"), per_bar(4));
    assert_eq!(counted("for i = 0 to 2\n    f()\n"), per_bar(6));
    let mut once = vec![Some(0.0); bars];
    once[3..].fill(Some(2.0));
    assert_eq!(counted("if bar_index == 3\n    f()\n"), once);
}

#[test]
fn a_library_tuple_call_may_stand_alone() {
    let libraries = [
        ("t/Fw/1".to_string(), FUNCTION_LIBRARY.to_string()),
        ("t/Fm/1".to_string(), METHOD_LIBRARY.to_string()),
    ];
    let alone = plots_with_libraries(
        "import t/Fw/1 as m\nimport t/Fm/1 as fm\nm.fwd(close)\nm.pair(open)\nfloat v = close\nv.mfwd()\nv.mpair()\nplot(close)\n",
        &libraries,
    );
    assert_eq!(alone, plots("plot(close)\n"));
}

/// `ta.*` state moves on once per bar, so a tuple call that stands alone has
/// the limits of one that is destructured: none in a loop, and a warning where
/// some bars skip it.
#[test]
fn a_tuple_ta_call_that_stands_alone_keeps_the_rules_for_state() {
    let diagnostics = |body: &str| -> Vec<String> {
        compile(&format!("{HEADER}{body}"), CompileOptions::default())
            .diagnostics
            .into_iter()
            .filter_map(|diagnostic| diagnostic.code)
            .collect()
    };
    let helper = "m(x) => ta.macd(x, 3, 5, 2)\n";
    for (block, code) in [("for i = 0 to 1", "E0222"), ("if c", "W0004")] {
        for call in ["ta.macd(close, 3, 5, 2)", "m(close)"] {
            let alone = diagnostics(&format!("{helper}{block}\n    {call}\nplot(close)\n"));
            let destructured = diagnostics(&format!(
                "{helper}{block}\n    [_, _, _] = {call}\nplot(close)\n"
            ));
            assert_eq!(alone, [code], "{block}, {call}");
            assert_eq!(alone, destructured, "{block}, {call}");
        }
    }
    // No warning of its own: nothing is lost by not reading the tuple.
    assert!(diagnostics(&format!("{helper}m(close)\nouter(close)\nplot(close)\n")).is_empty());
}

#[test]
fn a_loop_that_ends_in_a_tuple_call_has_no_value() {
    for body in [
        "h() =>\n    for i = 0 to 1\n        inner(i)\nx = h()\nplot(close)\n",
        "h() =>\n    for i = 0 to 1\n        y = i\n        inner(y)\nplot(h())\n",
    ] {
        let (success, errors) = errors(body);
        assert!(!success, "{body}");
        assert!(codes(&errors).contains(&"E0227"), "{body}\n{errors:?}");
    }
}

#[test]
fn a_discarded_tuple_keeps_the_rules_of_a_destructured_one() {
    // No type for a bare `na`; branches of different sizes.
    let (_, untyped) = errors("nainner(close)\nplot(close)\n");
    assert_eq!(codes(&untyped), ["E0220"], "{untyped:?}");
    assert_only_e0225(
        "g(x, bool k) =>\n    if k\n        [x, x]\n    else\n        [x, x, x]\ng(close, c)\nplot(close)\n",
    );
    assert_only_e0225("[close, open]\nplot(close)\n");
}

/// The branches of a helper's last `if` or `switch` agree on the tuple that
/// they return, also when the helper is called as a statement.
#[test]
fn the_branches_of_a_discarded_call_return_one_tuple_size() {
    const SIZES: &str = "conditional branches return tuples of different sizes";
    const SAME: &str = "conditional branches must all return tuples of the same size";
    let call = |branches: &str| format!("g(x, bool k) =>\n{branches}g(close, c)\nplot(close)\n");
    for (branches, message) in [
        ("    if k\n        inner(x)\n    else\n        ta.macd(x, 3, 5, 2)\n", SIZES),
        ("    if k\n        outer(x)\n    else\n        ta.macd(x, 3, 5, 2)\n", SIZES),
        ("    if k\n        outer(x)\n    else\n        x\n", SAME),
        ("    if k\n        inner(x)\n    else\n        x\n", SAME),
        ("    if k\n        x\n    else\n        inner(x)\n", SAME),
        ("    if k\n        inner(x)\n    else\n        y = x\n", SAME),
        ("    if k\n        inner(x)\n    else\n        log.info(\"none\")\n", SAME),
        (
            "    switch\n        k => inner(x)\n        x > 1 => ta.macd(x, 3, 5, 2)\n        => inner(x)\n",
            SIZES,
        ),
        (
            "    if k\n        inner(x)\n    else if x > 1\n        if x > 2\n            outer(x)\n        else\n            ta.macd(x, 3, 5, 2)\n",
            SIZES,
        ),
    ] {
        let errors = assert_only_e0225(&call(branches));
        assert_eq!(errors.len(), 1, "{branches}\n{errors:?}");
        assert_eq!(errors[0].1, message, "{branches}");
    }
    let plain = plots("plot(close)\n");
    for branches in [
        "    if k\n        inner(x)\n    else\n        outer(x)\n",
        "    if k\n        outer(x)\n    else if x > 1\n        inner(x)\n",
        "    if k\n        inner(x)\n    else\n        for i = 0 to 1\n            inner(i)\n",
    ] {
        assert_eq!(plots(&call(branches)), plain, "{branches}");
    }
    // What a call returns can depend on the argument types, so each call of
    // the helper is checked for itself.
    let by_type = "method both(float x) => [x, x * 2]\nmethod both(string x) => x\n\
         g(v, bool k) =>\n    if k\n        inner(1.0)\n    else\n        v.both()\n";
    assert_eq!(
        plots(&format!("{by_type}g(close, c)\nplot(close)\n")),
        plain
    );
    let errors = assert_only_e0225(&format!("{by_type}g(close, c)\ng(\"a\", c)\nplot(close)\n"));
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].1, SAME);
    // Nor is a helper that only calls such a helper reported a second time.
    let errors = assert_only_e0225(
        "g(x, bool k) =>\n    if k\n        inner(x)\n    else\n        x\n\
         h(x, bool k) =>\n    if k\n        g(x, k)\n    else\n        x\n\
         h(close, c)\nplot(close)\n",
    );
    assert_eq!(errors.len(), 1, "{errors:?}");
    // A branch that fails for a reason of its own gets no second error.
    let (_, unknown) = self::errors(&call(
        "    if k\n        inner(x)\n    else\n        missing(x)\n",
    ));
    assert_eq!(codes(&unknown), ["E0202"], "{unknown:?}");
    // An `if` outside a function has no result to agree on.
    let outside = "if c\n    inner(close)\nelse\n    ta.macd(close, 3, 5, 2)\nplot(close)\n";
    assert_eq!(plots(outside), plain);
}

/// Nothing reads a discarded tuple, but the types of its elements still have to
/// agree between the branches, by the rule of the destructured form.
#[test]
fn the_branches_of_a_discarded_call_return_matching_types() {
    let helpers = "numbers() => [1, 2]\nmixed() => [1.5, 2]\nstrings() => [\"a\", \"b\"]\n\
         flags() => [true, 2]\nstrings_again() =>\n    if close > open\n        strings()\n    else\n        strings()\n";
    for (first, second, agree) in [
        ("numbers()", "numbers()", true),
        ("numbers()", "mixed()", true),
        ("mixed()", "numbers()", true),
        ("strings()", "strings_again()", true),
        ("numbers()", "strings()", false),
        ("strings()", "mixed()", false),
        ("numbers()", "flags()", false),
        ("numbers()", "strings_again()", false),
    ] {
        for branches in [
            format!("    if k\n        {first}\n    else\n        {second}\n"),
            format!("    switch\n        k => {first}\n        => {second}\n"),
            format!(
                "    if k\n        {first}\n    else if close > open\n        {first}\n    else\n        {second}\n"
            ),
        ] {
            let g = format!("{helpers}g(bool k) =>\n{branches}");
            let (_, dropped) = errors(&format!("{g}g(c)\nplot(close)\n"));
            let (_, read) = errors(&format!("{g}[a, b] = g(c)\nplot(close)\n"));
            let expected: &[&str] = if agree { &[] } else { &["E0207"] };
            assert_eq!(codes(&dropped), expected, "{branches}\n{dropped:?}");
            assert_eq!(codes(&read), expected, "{branches}\n{read:?}");
        }
    }
}

/// An `na` element takes its type from the other branches, also when nothing
/// reads the tuple. With no branch to take it from, it has no type.
#[test]
fn a_missing_element_of_a_discarded_branch_takes_the_type_of_the_others() {
    let helpers = "missing() => [na, 1]\nboth() => [na, na]\npresent() => [close, 2]\n\
         words() => [\"a\", 2]\nflags() => [true, 2]\n\
         nested(bool k) =>\n    if k\n        missing()\n    else\n        both()\n\
         settled(bool k) =>\n    if k\n        present()\n    else\n        missing()\n\
         forwards() => missing()\n";
    for (first, second, expected) in [
        ("missing()", "present()", vec![]),
        ("present()", "missing()", vec![]),
        ("words()", "both()", vec![]),
        ("settled(k)", "missing()", vec![]),
        ("settled(k)", "forwards()", vec![]),
        ("missing()", "missing()", vec!["E0220"]),
        ("nested(k)", "words()", vec!["E0220"]),
        ("settled(k)", "words()", vec!["E0207"]),
        ("missing()", "flags()", vec!["E0207"]),
    ] {
        for branches in [
            format!("    if k\n        {first}\n    else\n        {second}\n"),
            format!("    switch\n        k => {first}\n        => {second}\n"),
        ] {
            let g = format!("{helpers}g(bool k) =>\n{branches}");
            let (_, dropped) = errors(&format!("{g}g(close > open)\nplot(close)\n"));
            let (_, read) = errors(&format!("{g}[a, b] = g(close > open)\nplot(close)\n"));
            // A `switch` that is read can report a second error for the arm.
            assert_eq!(
                codes(&read).first(),
                expected.first(),
                "read: {branches}\n{read:?}"
            );
            assert_eq!(
                codes(&dropped),
                expected,
                "dropped: {branches}\n{dropped:?}"
            );
            if expected.is_empty() {
                assert_same_plots(
                    &format!("{g}g(close > open)\nplot(close)\n"),
                    &format!("{g}[a, b] = g(close > open)\nplot(close)\n"),
                );
            }
        }
    }
    // Alone, or beside a branch that has no value, nothing gives it a type.
    for g in [
        "g(bool k) => missing()\n",
        "g(bool k) =>\n    if k\n        [na, 1]\n    else\n        for i = 0 to 1\n            present()\n",
    ] {
        let (_, dropped) = errors(&format!("{helpers}{g}g(close > open)\nplot(close)\n"));
        assert_eq!(codes(&dropped), ["E0220"], "{g}\n{dropped:?}");
    }
}

/// An element of a tuple is a single value, whatever kind of call supplies it.
#[test]
fn a_tuple_element_is_a_single_value() {
    for element in ["inner(x)", "both(x)", "x.both()", "ta.macd(x, 3, 5, 2)"] {
        for call in ["f(close)", "[a, b] = f(close)"] {
            assert_only_e0225(&format!(
                "method both(float x) => [x, x * 2]\nf(float x) => [{element}, 1.0]\n{call}\nplot(close)\n"
            ));
        }
    }
    let libraries = [("t/Fw/1".to_string(), FUNCTION_LIBRARY.to_string())];
    for element in ["m.pair(x)", "m.fwd(x)"] {
        for call in ["f(close)", "[a, b] = f(close)"] {
            let source = format!(
                "{HEADER}import t/Fw/1 as m\nf(float x) => [{element}, 1.0]\n{call}\nplot(close)\n"
            );
            let result = compile_and_run_with_libraries(
                &source,
                &libraries,
                &market(),
                CompileOptions::default(),
                &RunOptions::default(),
            );
            let errors = errors_of(&result.compile.expect("a compile result"));
            assert_eq!(codes(&errors), ["E0225"], "{source}\n{errors:?}");
        }
    }
}

/// The elements of a tuple run from left to right, also when a later one is a
/// helper whose body runs ahead of the statement.
#[test]
fn tuple_elements_run_from_left_to_right() {
    for (tuple, kept, values) in [
        // The 1 is popped, then the 5 is pushed.
        ("[array.pop(a), g()]", 5.0, [1.0, 2.0]),
        // The 5 is pushed, then popped.
        ("[g(), array.pop(a)]", 1.0, [2.0, 5.0]),
    ] {
        let script = |call: &str, read: &str| {
            format!(
                "a = array.from(1)\ng() =>\n    array.push(a, 5)\n    2\nf() => {tuple}\n{call}\nplot(array.get(a, 0))\n{read}"
            )
        };
        let expect = |plot: &[Value], value: f64| {
            assert_eq!(float_values(plot), vec![Some(value); 12], "{tuple}");
        };
        let read = plots(&script("[x, y] = f()", "plot(x)\nplot(y)\n"));
        expect(&read[0], kept);
        expect(&read[1], values[0]);
        expect(&read[2], values[1]);
        expect(&plots(&script("f()", ""))[0], kept);
    }
}

/// An element may be a call that returns nothing, such as a push. It runs in
/// its place, also between helpers whose bodies run ahead of the statement and
/// when nothing reads the tuple. Reading its target is an error.
#[test]
fn a_tuple_element_may_be_a_call_without_a_value() {
    let helpers = "var a = array.new_float()\nadd(x) =>\n    a.push(x)\ncount() =>\n    n = a.size()\n    n\n";
    for push in ["array.push(a, x)", "a.push(x)", "add(x)"] {
        let script = |call: &str, read: &str| {
            format!(
                "{helpers}f(x) => [count(), {push}, count(), x]\n{call}\nplot(a.size())\n{read}"
            )
        };
        let grows = |step: usize, first: usize| -> Vec<Option<f64>> {
            (0..12)
                .map(|bar| Some((bar * step + first) as f64))
                .collect()
        };
        let read = plots(&script(
            "[before, _, after, value] = f(close)",
            "plot(before)\nplot(after)\nplot(value)\n",
        ));
        assert_eq!(float_values(&read[0]), grows(1, 1), "{push}");
        assert_eq!(float_values(&read[1]), grows(1, 0), "{push}");
        assert_eq!(float_values(&read[2]), grows(1, 1), "{push}");
        let close: Vec<_> = market().close.into_iter().map(Some).collect();
        assert_eq!(float_values(&read[3]), close, "{push}");
        let dropped = plots(&script("f(close)\nf(open)", ""));
        assert_eq!(float_values(&dropped[0]), grows(2, 2), "{push}");
        // The branches of a conditional tuple.
        for call in ["g(close, c)", "[_, v] = g(close, c)"] {
            let branches = format!(
                "{helpers}g(x, bool k) =>\n    if k\n        [{push}, x]\n    else\n        [{push}, 1]\n{call}\nplot(a.size())\n"
            );
            assert_eq!(float_values(&plots(&branches)[0]), grows(1, 1), "{push}");
            let mixed = branches.replace(
                &format!("else\n        [{push}, 1]"),
                "else\n        [1.0, 1]",
            );
            let (_, errors) = errors(&mixed);
            assert_eq!(codes(&errors), ["E0207"], "{mixed}\n{errors:?}");
        }
        for (read, code) in [
            ("plot(p)", "E0205"),
            ("q = p", "E0212"),
            ("plot(nz(p))", "E0205"),
        ] {
            let (_, errors) = errors(&format!(
                "{helpers}f(x) => [{push}, x]\n[p, v] = f(close)\n{read}\nplot(v)\n"
            ));
            assert_eq!(codes(&errors), [code], "{push}, {read}\n{errors:?}");
        }
    }
    // Only a tuple takes such a call. As an argument it stays an error, also
    // before a helper whose body runs ahead of the statement.
    let (_, errors) = errors(&format!(
        "{helpers}b = array.from(array.push(a, 1.0), count())\nplot(b.size())\n"
    ));
    assert_eq!(codes(&errors)[0], "E0234", "{errors:?}");
    // A `log.*` call is no expression at all.
    let (_, errors) = self::errors("f(x) => [log.info(\"a\"), x]\nf(close)\nplot(close)\n");
    assert_eq!(codes(&errors), ["E0212"], "{errors:?}");
}

/// A tuple literal may end one branch of a helper that is called as a
/// statement when another branch ends in a loop, like a call that returns one.
#[test]
fn a_literal_tail_may_stand_beside_a_loop() {
    let helpers = "var a = array.new_int()\nadd(x) =>\n    a.push(x)\n    [x, x * 2]\n";
    for literal in ["[x, x * 2]", "inner(x)"] {
        for branches in [
            format!("    if k\n        {literal}\n    else\n        for i = 0 to 2\n            add(i)\n"),
            format!("    if not k\n        for i = 0 to 2\n            add(i)\n    else\n        {literal}\n"),
            format!("    switch\n        k => {literal}\n        =>\n            int i = 0\n            while i < 3\n                i += 1\n                add(i)\n"),
        ] {
            let g = format!("{helpers}g(x, bool k) =>\n{branches}");
            let sizes = float_values(&plots(&format!("{g}g(close, c)\nplot(a.size())\n"))[0]);
            // The loop runs on the eight bars that close below their open.
            assert_eq!(sizes[11], Some(24.0), "{g}");
            let (_, read) = errors(&format!("{g}[p, q] = g(close, c)\nplot(p)\n"));
            assert_eq!(codes(&read), ["E0227"], "{g}\n{read:?}");
        }
        // The other branches still have to agree with it.
        for (other, code) in [
            ("[x, x, x]", "E0225"),
            ("[\"a\", x]", "E0207"),
            ("x", "E0225"),
        ] {
            let (_, errors) = errors(&format!(
                "g(x, bool k) =>\n    if k\n        {literal}\n    else if x > 1\n        {other}\n    else\n        for i = 0 to 1\n            i\ng(close, c)\nplot(close)\n"
            ));
            assert_eq!(codes(&errors), [code], "{literal}, {other}\n{errors:?}");
        }
    }
    // Only the last expression of a branch may be a literal.
    for body in [
        "    if k\n        [x, x]\n        inner(x)\n    else\n        for i = 0 to 1\n            inner(i)\n",
        "    if k\n        inner(x)\n    else\n        for i = 0 to 1\n            [i, i]\n",
    ] {
        assert_only_e0225(&format!("g(x, bool k) =>\n{body}g(close, c)\nplot(close)\n"));
    }
}

/// An element can hold its effect itself, not only in the body of a helper
/// that runs ahead of it. Each one runs, in order, when nothing reads the tuple.
#[test]
fn effects_inside_the_elements_run_in_order() {
    // Without the first, the value at index 1 is the 2 and not the 3.
    for call in ["f()", "[_, _] = f()"] {
        let body = format!(
            "a = array.from(1, 2, 3, 4)\nf() => [array.shift(a), array.remove(a, 1)]\n{call}\n\
             plot(array.size(a))\nplot(array.get(a, 0))\nplot(array.get(a, 1))\n"
        );
        let plots = plots(&body);
        for (plot, expected) in plots.iter().zip([2.0, 2.0, 4.0]) {
            assert_eq!(float_values(plot), vec![Some(expected); 12], "{call}");
        }
    }
}

/// A tuple call inside a helper runs only where the helper does.
#[test]
fn a_tuple_statement_runs_where_its_helper_runs() {
    for (use_site, runs) in [
        ("b = c and h(true)\n", 4.0),
        ("b = c or h(true)\n", 8.0),
        ("b = c ? h(true) : false\n", 4.0),
        ("b = switch\n    c => h(true)\n    => false\n", 4.0),
        ("int i = 0\nwhile i < 3 and h(true)\n    i += 1\n", 36.0),
        ("once\n    t()\n", 1.0),
    ] {
        let script = |call: &str| {
            format!(
                "var a = array.new_int()\nt() =>\n    array.push(a, 1)\n    [1, 2]\nh(bool x) =>\n    {call}\n    x\n{use_site}plot(array.size(a))\n"
            )
        };
        let alone = assert_same_plots(&script("t()"), &script("[_, _] = t()"));
        let last = float_values(&alone[0]).pop().flatten();
        assert_eq!(last, Some(runs), "{use_site}");
    }
}

#[test]
fn tuple_call_outside_tail_position_stays_e0225() {
    for body in [
        "h(x) => x\ng(x) => h(inner(x))\nplot(g(close))\n",
        "g(x) => inner(x) + 1\nplot(g(close))\n",
        "g(x) => [inner(x), x]\n[a, b] = g(close)\nplot(b)\n",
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
fn a_function_or_branch_may_end_in_a_tuple_ta_call() {
    for call in [
        "ta.macd(close, 3, 5, 2)",
        "ta.bb(close, 4, 2)",
        "ta.kc(close, 4, 1.5)",
        "ta.dmi(3, 2)",
        "ta.vwap(hlc3, timeframe.change(\"1D\"), 1.0)",
        "ta.vwap(stdev_mult = 1.0, source = hlc3, anchor = timeframe.change(\"1D\"))",
    ] {
        let read = "plot(p)\nplot(q)\nplot(r)\n";
        let direct = format!("[p, q, r] = {call}\n{read}");
        assert_same_plots(&format!("f() => {call}\n[p, q, r] = f()\n{read}"), &direct);
        assert_same_plots(
            &format!("f() => ({call})\nv() => f()\n[p, q, r] = v()\n{read}"),
            &direct,
        );
        // Both a tuple call and a literal may supply a branch, and the call
        // still runs on every bar that takes its branch.
        assert_same_plots(
            &format!("f(bool k) =>\n    if k\n        {call}\n    else\n        [0.0, 0.0, 0.0]\n[p, q, r] = f(true)\n{read}"),
            &direct,
        );
        // A second call site, and a statement, keep state of their own.
        assert_same_plots(
            &format!("f() => {call}\nf()\n[p, q, r] = f()\nf()\n{call}\n{read}"),
            &direct,
        );
    }
    // The one pair, and the overload of `ta.vwap` that is a single value.
    assert_same_plots(
        "f() => ta.supertrend(1.5, 3)\nf()\n[p, q] = f()\nplot(p)\nplot(q)\n",
        "[p, q] = ta.supertrend(1.5, 3)\nplot(p)\nplot(q)\n",
    );
    assert_same_plots(
        "f() => ta.vwap(hlc3, timeframe.change(\"1D\"))\nplot(f())\n",
        "plot(ta.vwap(hlc3, timeframe.change(\"1D\")))\n",
    );
    let errors = assert_only_e0225("f() => ta.macd(close, 3, 5, 2)\nplot(f())\n");
    assert!(errors[0].1.contains("`f` returns a tuple"), "{errors:?}");
    let errors = assert_only_e0225("plot(ta.macd(close, 3, 5, 2))\n");
    assert!(
        errors[0].1.contains("`ta.macd` returns a tuple"),
        "{errors:?}"
    );
}

#[test]
fn request_security_accepts_forwarded_pure_tuple_helper() {
    assert_same_plots(
        "[a, b] = request.security(syminfo.tickerid, \"60\", outer(close))\nplot(a)\nplot(b)\n",
        "[a, b] = request.security(syminfo.tickerid, \"60\", inner(close))\nplot(a)\nplot(b)\n",
    );
}

#[test]
fn request_security_treats_a_forwarded_helper_like_the_direct_form() {
    let helpers = "vinner(x) =>\n    var float acc = 0.0\n    acc += x\n    [acc, x]\n\
                   vouter(x) => vinner(x)\n\
                   linner(x) =>\n    label.new(bar_index, x)\n    [x, x]\n\
                   louter(x) => linner(x)\n\
                   minner(x) => ta.macd(x, 12, 26, 9)\n\
                   mouter(x) => minner(x)\n";
    let call = |targets: &str, name: &str| {
        format!("{helpers}{targets}request.security(syminfo.tickerid, \"60\", {name}(close))\nplot(a)\nplot(b)\n")
    };
    for (targets, direct, forwarded) in [
        ("[a, b] = ", "vinner", "vouter"),
        ("[a, b, k] = ", "minner", "mouter"),
    ] {
        assert_same_plots(&call(targets, forwarded), &call(targets, direct));
    }
    for (direct, forwarded, code) in
        [("[a, b] = ", "linner", "louter", "E0244")].map(|(targets, direct, forwarded, code)| {
            (call(targets, direct), call(targets, forwarded), code)
        })
    {
        let (direct_success, direct_errors) = errors(&direct);
        let (forwarded_success, forwarded_errors) = errors(&forwarded);
        assert!(
            !direct_success && !forwarded_success,
            "{direct}\n{forwarded}"
        );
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

/// A function may end in a request that returns a tuple: its values equal the
/// direct destructuring form, through two functions, and also when the
/// function is called as a statement first.
#[test]
fn a_function_may_end_in_a_request_that_returns_a_tuple() {
    let request = "request.security(syminfo.tickerid, \"60\", [high, low])";
    let direct = format!("[h, l] = {request}\nplot(h)\nplot(l)\n");
    for body in [
        format!("f() => {request}\n[h, l] = f()\nplot(h)\nplot(l)\n"),
        format!("f() => {request}\ng() => f()\n[h, l] = g()\nplot(h)\nplot(l)\n"),
        format!("f() =>\n    x = 1\n    {request}\n[h, l] = f()\nplot(h)\nplot(l)\n"),
        format!("f() => {request}\nf()\n[h, l] = f()\nplot(h)\nplot(l)\n"),
        "f(tf) => request.security(syminfo.tickerid, tf, [high, low])\n[h, l] = f(\"60\")\nplot(h)\nplot(l)\n".to_string(),
        "g() => [high, low]\nf() => request.security(syminfo.tickerid, \"60\", g())\n[h, l] = f()\nplot(h)\nplot(l)\n".to_string(),
    ] {
        assert_same_plots(&body, &direct);
    }
    // A tuple `ta.*` call and a tuple whose elements run as a program.
    let bands = assert_same_plots(
        "f() => request.security(syminfo.tickerid, \"60\", ta.bb(close, 2, 2))\n[m, u, l] = f()\nplot(u - l)\n",
        "[m, u, l] = request.security(syminfo.tickerid, \"60\", ta.bb(close, 2, 2))\nplot(u - l)\n",
    );
    assert!(float_values(&bands[0]).iter().any(Option::is_some));
    // On a different symbol MACD must keep its secondary-context lowering.
    let (success, found) = errors(
        "f() => request.security(\"NASDAQ:AAPL\", \"D\", ta.macd(close, 12, 26, 9))\n[m, s, h] = f()\nplot(m)\n",
    );
    assert!(success, "{found:?}");
    assert_same_plots(
        "f() => request.security(syminfo.tickerid, \"60\", [close > open ? high : low, bar_index])\n[a, b] = f()\nplot(a)\nplot(b)\n",
        "[a, b] = request.security(syminfo.tickerid, \"60\", [close > open ? high : low, bar_index])\nplot(a)\nplot(b)\n",
    );
    // A branch of a value may be such a request too.
    assert_same_plots(
        "[h, l] = if bar_index % 2 == 0\n    request.security(syminfo.tickerid, \"60\", [high, low])\nelse\n    [high, low]\nplot(h - l)\n",
        "[rh, rl] = request.security(syminfo.tickerid, \"60\", [high, low])\nplot(bar_index % 2 == 0 ? rh - rl : high - low)\n",
    );
    // `ta.vwap` of one source gives one value there, at the end of a function
    // or of a branch.
    let vwap = "request.security(syminfo.tickerid, \"60\", ta.vwap(close))";
    assert_same_plots(
        &format!("f() => {vwap}\nplot(f())\n"),
        &format!("plot({vwap})\n"),
    );
    assert_same_plots(
        &format!("x = if barstate.isconfirmed\n    {vwap}\nelse\n    close\nplot(x)\n"),
        &format!("plot(barstate.isconfirmed ? {vwap} : close)\n"),
    );
    // A literal tuple of one element stays a tuple, and so does a function's.
    assert_same_plots(
        "f() => request.security(syminfo.tickerid, \"60\", [close])\n[a] = f()\nplot(a)\n",
        "[a] = request.security(syminfo.tickerid, \"60\", [close])\nplot(a)\n",
    );
    // A single value stays one.
    assert_same_plots(
        "f() => request.security(syminfo.tickerid, \"60\", close)\nplot(f())\n",
        "plot(request.security(syminfo.tickerid, \"60\", close))\n",
    );
    assert_same_plots(
        "g() => close\nf() => request.security(syminfo.tickerid, \"60\", g())\nplot(f())\n",
        "plot(request.security(syminfo.tickerid, \"60\", close))\n",
    );
    // A request tuple used as a scalar fails even if it has only one element.
    for body in [
        format!("f() => {request}\nplot(f())\n"),
        "f() => request.security(syminfo.tickerid, \"60\", [close])\nplot(f())\n".to_string(),
        "g() => [close]\nf() => request.security(syminfo.tickerid, \"60\", g())\nplot(f())\n"
            .to_string(),
    ] {
        let (success, found) = errors(&body);
        assert!(!success && codes(&found).contains(&"E0225"), "{found:?}");
    }
}

#[test]
fn direct_request_statements_require_a_consumer() {
    for (target, call) in [
        ("v", r#"request.security(syminfo.tickerid, "D", close)"#),
        (
            "[a, b]",
            r#"request.security(syminfo.tickerid, "D", [open, close])"#,
        ),
        (
            "v",
            r#"request.security_lower_tf(syminfo.tickerid, "1", close)"#,
        ),
        ("v", r#"request.currency_rate("EUR", "USD")"#),
        (
            "v",
            r#"request.financial("NASDAQ:AAPL", "TOTAL_REVENUE", "FQ")"#,
        ),
        ("v", r#"request.economic("US", "GDP")"#),
        ("v", r#"request.dividends("NASDAQ:AAPL")"#),
        ("v", r#"request.splits("NASDAQ:AAPL", splits.numerator)"#),
        ("v", r#"request.earnings("NASDAQ:AAPL")"#),
        ("v", r#"request.seed("feed", "ACME", close)"#),
        (
            "v",
            r#"request.quandl("CFTC/SB_FO_ALL", barmerge.gaps_off, 0)"#,
        ),
        ("v", "request.footprint(100)"),
    ] {
        let check = |body: &str| {
            let source = format!("indicator(\"Test\")\n{body}\nplot(close)\n");
            compile(&source, CompileOptions::default())
        };
        let bound = check(&format!("{target} = {call}"));
        assert!(bound.success, "{call}: {:?}", bound.diagnostics);
        for body in [
            call.to_owned(),
            format!("({call})"),
            format!("if close > open\n    {call}"),
            format!("for i = 1 to 2\n    {call}"),
        ] {
            let result = check(&body);
            let errors: Vec<_> = result.diagnostics.iter().filter(|d| d.is_error()).collect();
            assert_eq!(errors.len(), 1, "{body}: {:?}", result.diagnostics);
            assert_eq!(errors[0].code.as_deref(), Some("E0242"), "{body}");
            assert!(errors[0].message.contains("cannot be used as a statement"));
        }
    }
}

#[test]
fn request_results_in_function_branch_and_loop_tails_still_compile() {
    let source = r#"indicator("Test")
fetch() => request.security(syminfo.tickerid, "D", close)
a = if close > open
    request.security(syminfo.tickerid, "D", open)
else
    request.currency_rate("USD", "USD")
loop_result() =>
    for i = 1 to 2
        request.security(syminfo.tickerid, "D", close)
plot(fetch())
plot(a)
plot(loop_result())
"#;
    let result = compile(source, CompileOptions::default());
    assert!(result.success, "{:?}", result.diagnostics);
}
