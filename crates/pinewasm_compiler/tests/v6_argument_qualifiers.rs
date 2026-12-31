//! Built-in arguments that must keep one value for the whole script or run:
//!
//! - the `title` and `message` of `alertcondition()` are `const string`;
//! - the `freq` of `alert()` is `input string`;
//! - `ignore_invalid_symbol` is `input bool` in `request.security()` and in
//!   the requests that return one number. It is `series bool` in
//!   `request.security_lower_tf()`.
//!
//! See <https://www.tradingview.com/pine-script-docs/concepts/alerts/> and the
//! argument types in <https://www.tradingview.com/pine-script-reference/v6/>.

use pinewasm_compiler::{
    compile, compile_and_run, compile_with_libraries, CompileOptions, Diagnostic, InputValue,
    MarketData, RunOptions,
};

/// The codes and messages of the errors of `body`, an indicator without its
/// first two lines.
fn errors(body: &str) -> Vec<String> {
    let source = format!("//@version=6\nindicator(\"Q\")\n{body}\nplot(close)\n");
    let result = compile(&source, CompileOptions::default());
    let errors: Vec<String> = result
        .diagnostics
        .iter()
        .map(|d| format!("{}: {}", d.code.as_deref().unwrap_or(""), d.message))
        .collect();
    assert_eq!(result.success, errors.is_empty(), "{source}\n{errors:?}");
    errors
}

fn assert_accepted(body: &str) {
    assert_eq!(errors(body), Vec::<String>::new(), "{body}");
}

fn assert_refused(body: &str, call: &str, argument: &str, allowed: &str, found: &str) {
    assert_eq!(
        errors(body),
        [format!(
            "E0206: `{call}` argument `{argument}` must be {allowed} or weaker, found {found}"
        )],
        "{body}"
    );
}

fn market(close: &[f64]) -> MarketData {
    MarketData {
        open: close.to_vec(),
        high: close.to_vec(),
        low: close.to_vec(),
        close: close.to_vec(),
        volume: vec![1.0; close.len()],
        time: (0..close.len() as i64).map(|bar| bar * 60_000).collect(),
        ..MarketData::default()
    }
}

/// The scalar requests with an `ignore_invalid_symbol` argument: the name, the
/// required arguments, and the place of the argument when it is positional.
const REQUESTS: [(&str, &str, &str); 8] = [
    (
        "security",
        "syminfo.tickerid, \"1D\", close",
        "barmerge.gaps_off, barmerge.lookahead_off, ",
    ),
    (
        "dividends",
        "\"X:A\", dividends.gross",
        "barmerge.gaps_off, barmerge.lookahead_off, ",
    ),
    (
        "splits",
        "\"X:A\", splits.numerator",
        "barmerge.gaps_off, barmerge.lookahead_off, ",
    ),
    (
        "earnings",
        "\"X:A\", earnings.actual",
        "barmerge.gaps_off, barmerge.lookahead_off, ",
    ),
    (
        "financial",
        "\"X:A\", \"TOTAL_REVENUE\", \"FQ\"",
        "barmerge.gaps_off, ",
    ),
    ("economic", "\"US\", \"GDP\"", "barmerge.gaps_off, "),
    ("seed", "\"source\", \"A\", close", ""),
    ("quandl", "\"D/S\", barmerge.gaps_off, 0", ""),
];

#[test]
fn an_alert_condition_takes_a_const_title_and_message() {
    for (setup, text, found) in [
        ("", "str.tostring(close)", "series"),
        ("", "\"at \" + str.tostring(close)", "series"),
        ("", "close > open ? \"up\" : \"down\"", "series"),
        ("", "syminfo.ticker", "simple"),
        ("", "input.string(\"m\")", "input"),
        ("text = input.string(\"m\")", "text", "input"),
        (
            "text = \"a\"\nif close > open\n    text := \"b\"",
            "text",
            "series",
        ),
        (
            "var string text = \"a\"\nif close > open\n    text := \"b\"",
            "text",
            "series",
        ),
        (
            "type T\n    string text = \"a\"\nt = T.new()",
            "t.text",
            "series",
        ),
        (
            "l = label.new(bar_index, 1, \"a\")",
            "l.get_text()",
            "series",
        ),
    ] {
        for (argument, call) in [
            (
                "title",
                format!("alertcondition(close > open, {text}, \"m\")"),
            ),
            (
                "title",
                format!("alertcondition(close > open, title = {text})"),
            ),
            (
                "message",
                format!("alertcondition(close > open, \"t\", {text})"),
            ),
            (
                "message",
                format!("alertcondition(close > open, message = {text})"),
            ),
        ] {
            assert_refused(
                &format!("{setup}\n{call}"),
                "alertcondition",
                argument,
                "const",
                found,
            );
        }
    }
}

/// A `var` that a later statement changes has another value on the next bar.
#[test]
fn a_persistent_value_that_changes_later_is_refused() {
    assert_refused(
        "var string text = \"a\"\nalertcondition(close > open, message = text)\ntext := \"b\"",
        "alertcondition",
        "message",
        "const",
        "series",
    );
    assert_refused(
        "var string freq = alert.freq_all\nalert(\"m\", freq)\nfreq := alert.freq_once_per_bar",
        "alert",
        "freq",
        "input",
        "series",
    );
    assert_refused(
        "var bool flag = true\nx = request.economic(\"US\", \"GDP\", ignore_invalid_symbol = flag)\nflag := false",
        "request.economic",
        "ignore_invalid_symbol",
        "input",
        "series",
    );
    assert_accepted("var string text = \"a\"\nalertcondition(close > open, text, text)");
    // In a function the change is found after the call has been read.
    let send = "send() =>\n    var string freq = alert.freq_all\n    alert(\"m\", freq)\n";
    assert_accepted(&format!("{send}    1\nx = send()"));
    assert_eq!(
        errors(&format!(
            "{send}    freq := alert.freq_once_per_bar\n    1\nx = send()"
        )),
        ["E0252: cannot prove that this persistent value is fixed for `alert` argument `freq`"]
    );
}

#[test]
fn both_texts_of_an_alert_condition_are_reported() {
    assert_eq!(
        errors("alertcondition(close > open, str.tostring(close), syminfo.ticker)"),
        [
            "E0206: `alertcondition` argument `title` must be const or weaker, found series",
            "E0206: `alertcondition` argument `message` must be const or weaker, found simple",
        ]
    );
}

#[test]
fn an_alert_condition_accepts_every_const_text() {
    for call in [
        "alertcondition(close > open)",
        "alertcondition(close > open, \"t\", \"{{ticker}} at {{close}}\")",
        "alertcondition(close > open, message = \"m\")",
        "alertcondition(close > open, \"a\" + \"b\", \"c\" + \"d\")",
        "text = \"a\"\nother = text + \"b\"\nalertcondition(close > open, text, other)",
        "const string text = \"a\"\nalertcondition(close > open, text, text)",
        "alertcondition(close > open, true ? \"a\" : \"b\", \"m\")",
        "string none = na\nalertcondition(close > open, na, none)",
    ] {
        assert_accepted(call);
    }
}

#[test]
fn an_alert_takes_an_input_frequency_or_weaker() {
    for (setup, freq, found) in [
        ("", "str.tostring(close)", "series"),
        (
            "",
            "close > open ? alert.freq_all : alert.freq_once_per_bar",
            "series",
        ),
        ("", "syminfo.ticker", "simple"),
        (
            "freq = alert.freq_all\nif close > open\n    freq := alert.freq_once_per_bar",
            "freq",
            "series",
        ),
        (
            "type T\n    string freq = \"alert.freq_all\"\nt = T.new()",
            "t.freq",
            "series",
        ),
    ] {
        for call in [
            format!("alert(\"m\", {freq})"),
            format!("alert(\"m\", freq = {freq})"),
            format!("alert(freq = {freq}, message = \"m\")"),
            format!("if close > open\n    alert(\"m\", {freq})"),
        ] {
            assert_refused(&format!("{setup}\n{call}"), "alert", "freq", "input", found);
        }
    }
    for call in [
        "alert(\"m \" + str.tostring(close))",
        "alert(str.tostring(close), alert.freq_all)",
        "freq = alert.freq_once_per_bar_close\nalert(\"m\", freq)",
        "alert(\"m\", input.string(\"alert.freq_all\"))",
        "on_close = input.bool(true)\nfreq = on_close ? alert.freq_once_per_bar_close : alert.freq_all\nif close > open\n    alert(\"m\", freq)",
        "on_close = input.bool(true)\nfreq = switch\n    on_close => alert.freq_once_per_bar_close\n    => alert.freq_all\nalert(\"m\", freq)",
    ] {
        assert_accepted(call);
    }
}

#[test]
fn a_frequency_follows_the_selected_input() {
    let source = "//@version=6\nindicator(\"F\")\nevery = input.bool(false)\n\
        freq = every ? alert.freq_all : alert.freq_once_per_bar\n\
        for i = 1 to 3\n    alert(\"m\", freq)\nplot(close)\n";
    let program = compile(source, CompileOptions::default())
        .program
        .expect("compiles");
    let every = program.inputs[0].id;
    // Two bars: one event for each bar, or one for each of its three calls.
    for (selected, count, freq) in [
        (false, 2, "alert.freq_once_per_bar"),
        (true, 6, "alert.freq_all"),
    ] {
        let mut options = RunOptions::default();
        options.inputs.insert(every, InputValue::Bool(selected));
        let result = compile_and_run(
            source,
            &market(&[1.0, 2.0]),
            CompileOptions::default(),
            &options,
        );
        assert!(
            result.runtime_errors.is_empty(),
            "{:?}",
            result.runtime_errors
        );
        assert_eq!(result.alerts.len(), count);
        assert!(result.alerts.iter().all(|event| event.freq == freq));
    }
}

#[test]
fn a_request_takes_an_input_ignore_invalid_symbol_or_weaker() {
    for (name, required, before) in REQUESTS {
        let call = format!("request.{name}");
        for (setup, flag, found) in [
            ("", "close > open", "series"),
            ("", "syminfo.ticker == \"A\"", "simple"),
            (
                "flag = true\nif close > open\n    flag := false",
                "flag",
                "series",
            ),
            (
                "type T\n    bool flag = true\nt = T.new()",
                "t.flag",
                "series",
            ),
        ] {
            for argument in [
                format!("ignore_invalid_symbol = {flag}"),
                format!("{before}{flag}"),
            ] {
                assert_refused(
                    &format!("{setup}\nx = {call}({required}, {argument})"),
                    &call,
                    "ignore_invalid_symbol",
                    "input",
                    found,
                );
            }
        }
        for flag in [
            "true",
            "not false",
            "input.bool(true)",
            "input.string(\"a\") == \"a\"",
        ] {
            assert_accepted(&format!(
                "x = {call}({required}, ignore_invalid_symbol = {flag})"
            ));
        }
        // The type is still reported on its own.
        let wrong = errors(&format!(
            "x = {call}({required}, ignore_invalid_symbol = str.tostring(close))"
        ));
        assert_eq!(wrong.len(), 1, "{wrong:?}");
        assert!(wrong[0].starts_with("E0205: "), "{wrong:?}");
    }
}

#[test]
fn a_tuple_request_checks_ignore_invalid_symbol_once() {
    assert_refused(
        "[a, b] = request.security(syminfo.tickerid, \"1D\", [open, close], ignore_invalid_symbol = close > open)",
        "request.security",
        "ignore_invalid_symbol",
        "input",
        "series",
    );
    assert_accepted(
        "[a, b] = request.security(syminfo.tickerid, \"1D\", [open, close], ignore_invalid_symbol = input.bool(true))",
    );
}

#[test]
fn the_series_flags_of_other_requests_stay_accepted() {
    assert_accepted(
        "x = request.security_lower_tf(syminfo.tickerid, \"1\", close, ignore_invalid_symbol = close > open, ignore_invalid_timeframe = close > open)",
    );
    assert_accepted(
        "x = request.currency_rate(\"EUR\", \"USD\", ignore_invalid_currency = close > open)",
    );
}

/// A function argument without a qualifier takes the one of the value that is
/// passed, so the check follows each call.
#[test]
fn the_checks_follow_values_through_functions_and_libraries() {
    let send = "send(string freq) =>\n    alert(\"m\", freq)\n    0\n";
    assert_accepted(&format!("{send}x = send(alert.freq_all)"));
    assert_accepted(&format!("{send}x = send(input.string(\"alert.freq_all\"))"));
    assert_refused(
        &format!("{send}x = send(str.tostring(close))"),
        "alert",
        "freq",
        "input",
        "series",
    );
    let read =
        "read(flag) => request.security(syminfo.tickerid, \"1D\", close, ignore_invalid_symbol = flag)\n";
    assert_accepted(&format!("{read}x = read(input.bool(true))"));
    assert_refused(
        &format!("{read}x = read(close > open)"),
        "request.security",
        "ignore_invalid_symbol",
        "input",
        "series",
    );

    let library = "//@version=6\nlibrary(\"L\")\nexport send(string freq) =>\n    alert(\"m\", freq)\n    0\n";
    let alone = compile(library, CompileOptions::default());
    assert!(alone.success, "{:?}", alone.diagnostics);
    for (freq, accepted) in [
        ("alert.freq_all", true),
        ("input.string(\"alert.freq_all\")", true),
        ("str.tostring(close)", false),
    ] {
        let source = format!(
            "//@version=6\nindicator(\"I\")\nimport user/L/1 as lib\nx = lib.send({freq})\nplot(close)\n"
        );
        let result = compile_with_libraries(
            &source,
            &[("user/L/1".to_string(), library.to_string())],
            CompileOptions::default(),
        );
        assert_eq!(result.success, accepted, "{freq}: {:?}", result.diagnostics);
        let refused = |d: &Diagnostic| d.code.as_deref() == Some("E0206");
        assert_eq!(result.diagnostics.iter().any(refused), !accepted, "{freq}");
    }
}
