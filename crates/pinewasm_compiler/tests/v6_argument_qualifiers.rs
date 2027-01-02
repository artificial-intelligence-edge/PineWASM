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
    MarketData, RunOptions, Severity, Value,
};

/// The codes and messages of the errors of `body`, an indicator without its
/// first two lines. Warnings are left out.
fn errors(body: &str) -> Vec<String> {
    let source = format!("//@version=6\nindicator(\"Q\")\n{body}\nplot(close)\n");
    let result = compile(&source, CompileOptions::default());
    let errors: Vec<String> = result
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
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
    let send = "send(freq) =>\n    alert(\"m\", freq)\n    0\n";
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

    // An exported parameter has a type and is `simple` or `series`, so it can
    // never be the frequency. A constant in the library can.
    for (freq, accepted) in [("freq", false), ("alert.freq_all", true)] {
        let library = format!("//@version=6\nlibrary(\"L\")\nexport send(string freq) =>\n    alert(freq, {freq})\n    0\n");
        let source = "//@version=6\nindicator(\"I\")\nimport user/L/1 as lib\nx = lib.send(alert.freq_all)\nplot(close)\n";
        let result = compile_with_libraries(
            source,
            &[("user/L/1".to_string(), library)],
            CompileOptions::default(),
        );
        assert_eq!(result.success, accepted, "{freq}: {:?}", result.diagnostics);
        let refused = |d: &Diagnostic| d.code.as_deref() == Some("E0206");
        assert_eq!(result.diagnostics.iter().any(refused), !accepted, "{freq}");
    }
}

/// A variable that a block declares starts again whenever the block runs. The
/// condition around that block does not decide which value the variable has.
#[test]
fn a_local_variable_does_not_take_the_condition_around_its_block() {
    let pick = "pick(s) =>\n    r = alert.freq_all\n    if s == \"Bar\"\n        r := alert.freq_once_per_bar\n    r\n";
    for body in [
        &format!("{pick}if close > 1\n    alert(\"m\", pick(input.string(\"Bar\")))"),
        &format!("{pick}if close > 1\n    alert(\"m\", pick(\"Bar\"))"),
        "on = input.bool(true)\nif close > 1\n    f = alert.freq_all\n    if on\n        f := alert.freq_once_per_bar\n    alert(\"m\", f)",
        "if close > 1\n    f = alert.freq_all\n    f := alert.freq_once_per_bar\n    alert(\"m\", f)",
        "switch\n    close > 1 =>\n        f = alert.freq_all\n        f := alert.freq_once_per_bar\n        alert(\"m\", f)",
        "for i = 0 to 0\n    if close > 1\n        f = alert.freq_all\n        f := alert.freq_once_per_bar\n        alert(\"m\", f)",
        "x = if close > 1\n    f = alert.freq_all\n    f := alert.freq_once_per_bar\n    alert(\"m\", f)\n    1\nelse\n    2",
    ] {
        assert_accepted(body);
        let source = format!("//@version=6\nindicator(\"Q\")\n{body}\nplot(close)\n");
        let result = compile_and_run(
            &source,
            &market(&[1.0, 2.0, 1.0, 3.0]),
            CompileOptions::default(),
            &RunOptions::default(),
        );
        let events: Vec<_> = result
            .alerts
            .iter()
            .map(|event| (event.bar, event.freq.as_str()))
            .collect();
        let once = "alert.freq_once_per_bar";
        assert_eq!(events, [(1, once), (3, once)], "{body}");
    }
    assert_accepted(
        "if close > 1\n    flag = true\n    flag := false\n    x = request.economic(\"US\", \"GDP\", ignore_invalid_symbol = flag)",
    );
}

/// The same rule serves every argument with a fixed qualifier.
#[test]
fn a_length_set_in_the_block_of_its_call_is_fixed() {
    let plot = |set: &str| {
        let source = format!(
            "//@version=6\nindicator(\"Q\")\nlong = input.bool(true)\nx = 0.0\nif close > 1\n{set}    x := ta.ema(close, n)\nplot(x)\n"
        );
        let result = compile_and_run(
            &source,
            &market(&[1.0, 2.0, 4.0, 3.0, 7.0, 5.0]),
            CompileOptions::default(),
            &RunOptions::default(),
        );
        assert!(result.runtime_errors.is_empty(), "{set}");
        result.plots.first().expect("compiles").values.clone()
    };
    // The bars with a price above 1: a mean of three, then a factor of 1/2.
    let expected = [0.0, f64::NAN, f64::NAN, 3.0, 5.0, 5.0].map(|value: f64| {
        if value.is_nan() {
            Value::Na
        } else {
            Value::Float(value)
        }
    });
    for set in [
        "    n = 3\n",
        "    n = 2\n    n := 3\n",
        "    n = 2\n    if long\n        n := 3\n",
    ] {
        assert_eq!(plot(set), expected, "{set}");
    }
}

/// What decides the write itself still counts.
#[test]
fn a_local_variable_takes_the_conditions_inside_its_block() {
    let refused = |body: &str| assert_refused(body, "alert", "freq", "input", "series");
    refused("if close > 1\n    f = alert.freq_all\n    if close > 2\n        f := alert.freq_once_per_bar\n    alert(\"m\", f)");
    refused(
        "if close > 1\n    f = alert.freq_all\n    f := str.tostring(close)\n    alert(\"m\", f)",
    );
    refused("if close > 1\n    f = alert.freq_all\n    for i = 0 to 1\n        f := alert.freq_once_per_bar\n    alert(\"m\", f)");
    // `on` is true only for the first pass, or for the first bar.
    let choose = "    f = alert.freq_all\n    if on\n        f := alert.freq_once_per_bar\n    alert(\"m\", f)\n    on := false";
    refused(&format!("on = true\nfor i = 0 to 1\n{choose}"));
    refused(&format!("var on = true\nif close > 1\n{choose}"));
    refused(&format!("if close > 1\n    var on = true\n{choose}"));
    assert_eq!(
        errors(&format!(
            "send() =>\n    var on = true\n{choose}\n    1\nif close > 1\n    send()"
        )),
        ["E0252: cannot prove that this persistent value is fixed for `alert` argument `freq`"]
    );
}

/// The next pass of a loop reads what a later statement of the loop assigns.
#[test]
fn a_value_that_changes_later_in_the_loop_is_refused() {
    let send = "send(string s) =>\n    alert(\"m\", s)\n    0\n";
    for value in [
        "str.tostring(close)",
        "alert.freq_once_per_bar",
        "input.string(\"alert.freq_once_per_bar\")",
    ] {
        for body in [
            format!("for i = 0 to 1\n    alert(\"m\", f)\n    f := {value}"),
            format!("for v in array.from(1, 2)\n    alert(\"m\", f)\n    f := {value}"),
            format!("n = 0\nwhile n < 2\n    alert(\"m\", f)\n    f := {value}\n    n += 1"),
            format!("for i = 0 to 1\n    alert(\"m\", f)\n    if close > 1\n        f := {value}"),
            format!(
                "for i = 0 to 1\n    for j = 0 to 1\n        alert(\"m\", f)\n    f := {value}"
            ),
            format!("for i = 0 to 1\n    g = f\n    x = send(g)\n    f := {value}"),
        ] {
            assert_refused(
                &format!("{send}f = alert.freq_all\n{body}"),
                "alert",
                "freq",
                "input",
                "series",
            );
        }
    }
    for (name, required, _) in REQUESTS {
        let call = format!("request.{name}");
        for value in ["close > 1", "false"] {
            assert_refused(
                &format!("flag = true\nfor i = 0 to 1\n    x = {call}({required}, ignore_invalid_symbol = flag)\n    flag := {value}"),
                &call,
                "ignore_invalid_symbol",
                "input",
                "series",
            );
        }
    }
    // A loop that changes something else, and a copy from before the loop.
    assert_accepted("f = input.string(\"alert.freq_all\")\nn = 0\nfor i = 0 to 1\n    alert(\"m\", f)\n    n += 1");
    assert_accepted("f = alert.freq_all\ng = f\nfor i = 0 to 1\n    alert(\"m\", g)\n    f := alert.freq_once_per_bar");
}

/// A parameter with a type and no qualifier is `series` or `simple`, as in a
/// plot title.
#[test]
fn a_typed_parameter_supplies_no_const_or_input_argument() {
    for (ty, argument, body) in [
        ("string", ("alertcondition", "title", "const"), "alertcondition(true, pass(\"a\"), \"b\")"),
        ("string", ("alertcondition", "message", "const"), "alertcondition(true, \"a\", pass(\"b\"))"),
        ("string", ("alert", "freq", "input"), "alert(\"a\", pass(alert.freq_all))"),
        (
            "bool",
            ("request.security", "ignore_invalid_symbol", "input"),
            "x = request.security(syminfo.tickerid, \"1D\", close, ignore_invalid_symbol = pass(true))",
        ),
    ] {
        let (call, name, allowed) = argument;
        let typed = format!("pass({ty} v) => v\n{body}");
        assert_refused(&typed, call, name, allowed, "series");
        assert_accepted(&typed.replace(&format!("{ty} v"), &format!("const {ty} v")));
        assert_accepted(&typed.replace(&format!("{ty} v"), "v"));
    }
}
