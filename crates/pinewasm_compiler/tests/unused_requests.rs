//! A statement that is a `request.*` call, in parentheses or not, is `E0242`, unless it is
//! the last one of its block. Another statement whose value is the result of a request
//! that nothing reads is `W0017`. Its call still runs, and the statement has no `W0002`
//! beside it.

use pinewasm_compiler::{
    compile, compile_and_run, compile_with_libraries, CompileOptions, Diagnostic, MarketData,
    RunOptions, Severity,
};

/// A call of each `request.*` function.
const REQUESTS: [&str; 11] = [
    r#"request.security(syminfo.tickerid, "D", close)"#,
    r#"request.security_lower_tf(syminfo.tickerid, "1", close)"#,
    r#"request.currency_rate("EUR", "USD")"#,
    r#"request.financial("NASDAQ:AAPL", "TOTAL_REVENUE", "FQ")"#,
    r#"request.economic("US", "GDP")"#,
    r#"request.dividends("NASDAQ:AAPL")"#,
    r#"request.splits("NASDAQ:AAPL", splits.numerator)"#,
    r#"request.earnings("NASDAQ:AAPL")"#,
    r#"request.seed("feed", "ACME", close)"#,
    r#"request.quandl("CFTC/SB_FO_ALL", barmerge.gaps_off, 0)"#,
    "request.footprint(100)",
];

const DAILY: &str = r#"request.security(syminfo.tickerid, "D", close)"#;

/// The diagnostics of `body`, without the `W0014` that each `request.quandl` has and the
/// warnings about calls that do not run on every bar.
fn diagnostics(body: &str) -> Vec<Diagnostic> {
    let source = format!("//@version=6\nindicator(\"Test\")\n{body}\nplot(close)\n");
    let result = compile(&source, CompileOptions::default());
    let mut found = result.diagnostics;
    found.retain(|d| {
        !matches!(
            d.code.as_deref(),
            Some("W0014" | "W0004" | "W0008" | "W0009")
        )
    });
    found
}

fn codes(body: &str) -> Vec<String> {
    let found = diagnostics(body);
    assert!(
        found.iter().all(|d| d.severity == Severity::Warning),
        "{body}\n{found:?}"
    );
    found.into_iter().filter_map(|d| d.code).collect()
}

#[test]
fn a_request_statement_is_an_error() {
    for call in REQUESTS {
        let name = call.split('(').next().unwrap();
        for body in [
            call.to_owned(),
            format!("({call})"),
            format!("(({call}))"),
            format!("{call}, x = 1"),
            format!("if close > open\n    {call}\n    label.new(bar_index, high)"),
            format!("v = if close > open\n    {call}\n    close\nplot(v)"),
            format!("switch\n    close > open =>\n        {call}\n        x = 1"),
            format!("for i = 1 to 2\n    {call}\n    x = i"),
            format!("i = 0\nwhile i < 2\n    {call}\n    i += 1"),
            format!("once\n    {call}\n    x = 1"),
            // Each call of `f` has a copy of its body.
            format!("f() =>\n    {call}\n    close\nplot(f() + f())\nplot(f())"),
            format!("f() =>\n    {call}\n    close"),
            format!("f() =>\n    ({call})\n    close"),
            format!("f() =>\n    ({call})\n    close\nplot(f())"),
            format!("f() =>\n    if close > open\n        {call}\n        x = 1\n    close"),
            format!("method m(float x) =>\n    {call}\n    x\nplot(close.m())"),
        ] {
            let found = diagnostics(&body);
            assert_eq!(found.len(), 1, "{body}\n{found:?}");
            assert_eq!(found[0].code.as_deref(), Some("E0242"), "{body}");
            assert_eq!(
                found[0].message,
                format!("the result of `{name}()` must be used")
            );
        }
    }
}

#[test]
fn an_unused_request_at_the_end_of_a_block_is_one_warning() {
    for call in REQUESTS {
        assert!(codes(&format!("v = {call}")).is_empty(), "{call}");
        for body in [
            format!("if close > open\n    {call}"),
            format!("if close > open\n    ({call})"),
            format!("if close > open\n    label.new(bar_index, high)\nelse\n    {call}"),
            format!("switch\n    close > open => {call}"),
            format!("for i = 1 to 2\n    {call}"),
            format!("for v in array.from(1, 2)\n    {call}"),
            format!("i = 0\nwhile i < 2\n    i += 1\n    {call}"),
            format!("once\n    {call}"),
            format!("f() =>\n    if close > open\n        {call}\n    close\nplot(f())"),
        ] {
            assert_eq!(codes(&body), ["W0017"], "{body}");
        }
    }
}

#[test]
fn a_value_that_comes_from_a_request_is_one_warning() {
    for body in [
        format!("{DAILY} + 1"),
        format!("-{DAILY}"),
        format!("{DAILY}[1]"),
        format!("close > open ? {DAILY} : na"),
        format!("close > {DAILY}"),
        format!("f() => {DAILY}\nf()"),
        format!("f() => {DAILY}\nf() * 2"),
        format!("f() => {DAILY}\ng() => f()[1]\ng()"),
        format!("f() => {DAILY}\nif close > open\n    f()"),
        format!("f() =>\n    if close > open\n        {DAILY}\n    else\n        close\nf()"),
        // Each call of `f` has a copy of its body.
        format!("f() =>\n    {DAILY} + 1\n    close\nplot(f() + f())\nplot(f())"),
        "f() => request.security(syminfo.tickerid, \"D\", [open, close])\nf()".to_owned(),
    ] {
        assert_eq!(codes(&body), ["W0017"], "{body}");
    }
    let found = diagnostics(&format!("f() => {DAILY}\nf()"));
    assert_eq!(
        found[0].message,
        "the result of `request.security` is not used"
    );
}

#[test]
fn a_used_request_is_no_warning() {
    for body in [
        format!("_ = {DAILY}"),
        format!("f() => {DAILY}\nplot(f())"),
        format!("f() => {DAILY}\n"),
        format!("v = if close > open\n    {DAILY}\nelse\n    request.currency_rate(\"USD\", \"USD\")\nplot(v)"),
        format!("v = for i = 1 to 2\n    {DAILY}\nplot(v)"),
        format!("f() =>\n    for i = 1 to 2\n        {DAILY}\nplot(f())"),
        format!("f() =>\n    switch\n        close > open => {DAILY}\n        => close\nplot(f())"),
        format!("label.new(bar_index, {DAILY})"),
        format!("log.info(str.tostring({DAILY}))"),
        format!("f() =>\n    label.new(bar_index, {DAILY})\nf()"),
        format!("a = array.new<float>(1, {DAILY})\narray.pop(a)"),
    ] {
        assert!(codes(&body).is_empty(), "{body}: {:?}", diagnostics(&body));
    }
}

/// Other values that nothing reads keep `W0002`, also where a request is an argument.
#[test]
fn another_unused_value_keeps_its_warning() {
    for body in [
        "close + 1".to_owned(),
        format!("math.max({DAILY}, 1)"),
        format!("v = {DAILY}\nv"),
        format!("f() =>\n    v = {DAILY}\n    v + 1\nf()"),
        format!("f() => {DAILY}\nf(int n) => n\nf(1)"),
        format!("v = {DAILY}\nclose > v ? 1 : 0"),
    ] {
        assert_eq!(codes(&body), ["W0002"], "{body}");
    }
}

#[test]
fn a_library_function_that_ends_in_a_request_is_found() {
    let compiled = |library: &str, script: &str| {
        let libraries = [(
            "me/Data/1".to_owned(),
            format!("//@version=6\nlibrary(\"Data\")\n{library}"),
        )];
        let source = format!("//@version=6\nindicator(\"T\")\n{script}\nplot(close)\n");
        let result = compile_with_libraries(&source, &libraries, CompileOptions::default());
        let codes = result.diagnostics.into_iter().filter_map(|d| d.code);
        codes.collect::<Vec<_>>()
    };
    let inner = format!("inner() => {DAILY}\nexport daily() => inner()\n");
    assert_eq!(
        compiled(&inner, "import me/Data/1 as d\nd.daily()"),
        ["W0017"]
    );
    // The library's function takes the place of the built-in.
    let other = "export security(string s) => str.length(s)\n";
    let script = "import me/Data/1 as request\nrequest.security(\"A\")";
    assert_eq!(compiled(other, script), ["W0002"]);
    let bare = format!("export daily() =>\n    {DAILY}\n    close\n");
    let script = "import me/Data/1 as d\nplot(d.daily())";
    assert_eq!(compiled(&bare, script), ["E0242"]);
}

/// A tuple in the statement itself stays the error that it is without a request.
#[test]
fn a_request_of_a_tuple_needs_names_for_its_values() {
    let request = "request.security(syminfo.tickerid, \"D\", [open, close])";
    let found = diagnostics(request);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].code.as_deref(), Some("E0225"));
    assert!(codes(&format!("[_, _] = {request}")).is_empty());
}

/// The object hides the namespace, so the call is no request.
#[test]
fn a_call_through_an_object_named_request_is_no_unused_request() {
    let object = "type R\n    float value\nR request = R.new(1.0)";
    for call in [DAILY.to_owned(), format!("f() =>\n    {DAILY}\n    1")] {
        let found = diagnostics(&format!("{object}\n{call}"));
        let codes: Vec<_> = found.iter().filter_map(|d| d.code.as_deref()).collect();
        assert_eq!(codes[0], "E0211", "{call}");
        assert!(!codes[1..]
            .iter()
            .any(|code| ["E0242", "W0017"].contains(code)));
    }
}

/// The warning leaves the run as it is: the host still learns what the call asks for.
#[test]
fn an_unused_request_still_runs() {
    let data = MarketData {
        open: vec![1.0; 3],
        high: vec![1.0; 3],
        low: vec![1.0; 3],
        close: vec![1.0, 2.0, 3.0],
        volume: vec![1.0; 3],
        time: vec![0, 60_000, 120_000],
        ..MarketData::default()
    };
    let source = "//@version=6\nindicator(\"T\")\nif bar_index >= 0\n    request.economic(close > 1 ? \"US\" : \"EU\", \"GDP\")\nplot(close)\n";
    let result = compile_and_run(
        source,
        &data,
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        result.runtime_errors.is_empty(),
        "{:?}",
        result.runtime_errors
    );
    let names: Vec<_> = result
        .requested_data
        .iter()
        .map(|data| data.name.as_str())
        .collect();
    assert_eq!(names, ["economic/EU/GDP", "economic/US/GDP"]);
}
