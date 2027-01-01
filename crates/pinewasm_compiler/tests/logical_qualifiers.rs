//! `and` and `or` whose right side needs statements of its own, such as the
//! body of a user function. Those statements run only when the left side does
//! not decide the result, so the compiler keeps the result in a hidden
//! variable. The result must still be as fixed for the run as its two sides,
//! exactly as when the right side is stored in a variable first.
use pinewasm_compiler::{
    compile, compile_and_run, run_program, CompileOptions, IncrementalSession, InputValue,
    MarketData, RunOptions, RunResult, Tick, Value,
};
use std::collections::HashMap;

const DEFINITIONS: &str = "f(x) =>\n    y = x * 2\n    y\nshort(x) => x * 2\n\
    method twice(simple int x) =>\n    y = x * 2\n    y\n\
    int three = 3\nshown = input.bool(true)\n";

fn market() -> MarketData {
    market_of(40)
}

fn market_of(bars: usize) -> MarketData {
    let close: Vec<f64> = (0..bars as u32)
        .map(|bar| 100.0 + f64::from(bar % 7) * 1.5 - f64::from(bar % 3))
        .collect();
    MarketData {
        open: close.clone(),
        high: close.clone(),
        low: close.clone(),
        volume: vec![1.0; close.len()],
        time: (0..close.len() as i64)
            .map(|bar| 1_700_000_000_000 + bar * 86_400_000)
            .collect(),
        timeframe: "1D".into(),
        close,
        ..MarketData::default()
    }
}

fn source(body: &str) -> String {
    format!("//@version=6\nindicator(\"Logical qualifiers\")\n{DEFINITIONS}{body}")
}

fn run(body: &str) -> RunResult {
    run_script(&source(body))
}

fn run_script(script: &str) -> RunResult {
    compile_and_run(
        script,
        &market(),
        CompileOptions::default(),
        &RunOptions::default(),
    )
}

fn error_codes(body: &str) -> Vec<String> {
    script_error_codes(&source(body))
}

fn script_error_codes(script: &str) -> Vec<String> {
    let mut codes: Vec<String> = compile(script, CompileOptions::default())
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.is_error())
        .filter_map(|diagnostic| diagnostic.code.clone())
        .collect();
    codes.sort();
    codes
}

fn first_plot(case: &str, run: &RunResult) -> Vec<Value> {
    assert!(
        run.runtime_errors.is_empty(),
        "{case}: {:?}",
        run.runtime_errors
    );
    run.plots[0].values.clone()
}

const SERIES_LEFT: &str = "close > 0";
const SERIES_RIGHT: &str = "f(close) > 0";

/// Every side that can be const, input, simple or series, with each shape of
/// call that brings statements, in places that need a value fixed for the run.
/// Each script and the same script with the right side in a variable must be
/// accepted or rejected alike, for the same reasons, and plot the same.
#[test]
fn a_right_side_with_statements_is_as_fixed_as_the_same_value_in_a_variable() {
    let mut accepted = 0;
    for left in [
        "true",
        "false",
        "shown",
        "not shown",
        "timeframe.isdaily",
        SERIES_LEFT,
    ] {
        for op in ["and", "or"] {
            for right in [
                "f(3) > 0",
                "short(-3) > 0",
                "three.twice() > 0",
                "(three > 2 ? f(3) : f(-3)) > 0",
                "f(shown ? 3 : -3) > 0",
                SERIES_RIGHT,
            ] {
                for (place, uses) in [
                    ("declaration", "simple bool b = VALUE\nplot(b ? 1 : 0)\n"),
                    ("length", "b = VALUE\nplot(ta.ema(close, b ? 2 : 5))\n"),
                    (
                        "timeframe",
                        "b = VALUE\nplot(request.security(syminfo.tickerid, b ? \"1W\" : \"1M\", close))\n",
                    ),
                    ("reassigned", "b = VALUE\nb := close > 101\nplot(ta.ema(close, b ? 2 : 5))\n"),
                    ("nested", "b = VALUE and f(1) > 0 or f(-2) > 0\nplot(ta.ema(close, b ? 2 : 5))\n"),
                ] {
                    let case = format!("{place}: {left} {op} {right}");
                    let direct = uses.replace("VALUE", &format!("{left} {op} {right}"));
                    let stored =
                        format!("g = {right}\n{}", uses.replace("VALUE", &format!("{left} {op} g")));
                    let codes = error_codes(&direct);
                    assert_eq!(codes, error_codes(&stored), "{case}");
                    let series = left == SERIES_LEFT || right == SERIES_RIGHT;
                    match place {
                        // The later assignment makes `b` a series.
                        "reassigned" => assert!(!codes.is_empty(), "{case}"),
                        // A timeframe must also be worked out before the run,
                        // which not every fixed value can be yet; matching
                        // the stored form is all that is required.
                        "timeframe" => {}
                        _ => assert_eq!(codes.is_empty(), !series, "{case}: {codes:?}"),
                    }
                    // A refused declaration also leaves `b` unknown to the
                    // plot, so E0226 is not the only error.
                    if place == "declaration" {
                        assert_eq!(codes.contains(&"E0226".to_string()), series, "{case}");
                    }
                    if codes.is_empty() {
                        accepted += 1;
                        assert_eq!(
                            first_plot(&case, &run(&direct)),
                            first_plot(&case, &run(&stored)),
                            "{case}"
                        );
                    }
                }
            }
        }
    }
    // 150 from the three places above, 12 timeframes.
    assert!(accepted >= 162, "only {accepted} scripts ran");
}

/// One compiled program, run with each choice of its input: the length follows
/// the input of the run, not its default.
#[test]
fn a_length_chosen_through_a_function_follows_the_input_of_each_run() {
    let compiled = compile(
        &source("b = shown and f(3) > 0\nplot(ta.ema(close, b ? 2 : 5))\n"),
        CompileOptions::default(),
    );
    let program = compiled.program.expect("compiles");
    for (shown, length) in [(true, 2), (false, 5), (true, 2)] {
        let options = RunOptions {
            inputs: HashMap::from([(0, InputValue::Bool(shown))]),
            ..RunOptions::default()
        };
        let actual = run_program(&program, &market(), &options);
        let literal = run(&format!("plot(ta.ema(close, {length}))\n"));
        assert_eq!(
            first_plot("input", &actual),
            first_plot("literal", &literal),
            "shown = {shown}"
        );
    }
}

/// The right side still runs only when the left side does not decide.
#[test]
fn a_skipped_right_side_has_no_effect() {
    for (value, calls) in [
        ("false and push()", 0.0),
        ("true or push()", 0.0),
        ("true and push()", 1.0),
        ("false or push()", 1.0),
    ] {
        let body = format!(
            "var pushed = array.new_int()\npush() =>\n    array.push(pushed, 1)\n    true\n\
             simple bool b = {value}\nplot(bar_index == 0 and not b ? 0 : array.size(pushed))\n"
        );
        let values = first_plot(value, &run(&body));
        let last = market().close.len() as f64;
        assert_eq!(values.last(), Some(&Value::Float(calls * last)), "{value}");
    }
}

/// A value that reads a loop variable is worked out on every pass. Nothing
/// known before the loop may stand in for it.
#[test]
fn a_value_in_a_loop_follows_the_loop() {
    let counted = run(
        "int hits = 0\nfor i = 0 to 4\n    b = i < 2 and f(1) > 0\n    if b\n        hits += 1\n\
         int i = 0\nwhile i < 3 and f(1) > 0\n    i += 1\nplot(hits * 10 + i)\n",
    );
    assert_eq!(first_plot("loops", &counted), vec![Value::Float(23.0); 40]);
}

/// Inside a loop, a request reads a variable that a later line of the loop
/// changes at the value it had when the loop started; only the loop counter
/// changes it from one pass to the next. A timeframe chosen through `and` does
/// the same as the same value in a variable.
#[test]
fn a_timeframe_chosen_in_a_loop_reads_values_from_the_loop_start() {
    for (start, later, left, op, timeframe) in [
        (0, 1, "k < 1", "and", "1W"),
        (1, 0, "k < 1", "and", "1M"),
        (0, 1, "true", "and", "1W"),
        (0, 1, "k > 0", "or", "1M"),
    ] {
        let right = if op == "and" { "f(1) > 0" } else { "f(-1) > 0" };
        let loop_body = |stored: &str, condition: &str| {
            format!(
                "float v = na\nint k = {start}\nfor i = 0 to 1\n{stored}    b = {condition}\n    \
                 v := request.security(syminfo.tickerid, b ? \"1W\" : \"1M\", close)\n    \
                 k := {later}\nplot(v)\n"
            )
        };
        let direct = loop_body("", &format!("{left} {op} {right}"));
        let stored = loop_body(&format!("    g = {right}\n"), &format!("{left} {op} g"));
        let literal = format!("plot(request.security(syminfo.tickerid, \"{timeframe}\", close))\n");
        let expected = first_plot("literal", &run(&literal));
        for script in [&direct, &stored] {
            assert_eq!(error_codes(script), Vec::<String>::new(), "{script}");
            assert_eq!(first_plot(script, &run(script)), expected, "{script}");
        }
    }
}

/// A side that a later line changes to a series is a series from the start,
/// whether the line changes the left side or a value the right side reads.
#[test]
fn a_side_changed_later_is_a_series_too() {
    for (state, left, op, right, change) in [
        (
            "var int n = 1",
            "n > 0",
            "and",
            "f(3) > 0",
            "n := int(close)",
        ),
        (
            "var int n = 1",
            "n > 5",
            "or",
            "f(3) > 0",
            "n := int(close)",
        ),
        (
            "var int n = 1",
            "true",
            "and",
            "f(n) > 0",
            "n := int(close)",
        ),
        (
            "var int n = 1",
            "false",
            "or",
            "f(n) > 0",
            "n := int(close)",
        ),
        (
            "var bool on = true",
            "on",
            "and",
            "f(3) > 0",
            "on := close > 101",
        ),
    ] {
        let tail = format!("plot(ta.ema(close, b ? 10 : 20))\n{change}\n");
        let direct = format!("{state}\nb = {left} {op} {right}\n{tail}");
        let stored = format!("{state}\ng = {right}\nb = {left} {op} g\n{tail}");
        let codes = error_codes(&direct);
        assert_eq!(codes, ["E0219"], "{direct}");
        assert_eq!(codes, error_codes(&stored), "{direct}");
        // The same, with the result used where it is written.
        let inline =
            format!("{state}\nplot(ta.ema(close, {left} {op} {right} ? 10 : 20))\n{change}\n");
        assert_eq!(error_codes(&inline), ["E0219"], "{inline}");
    }
}

/// Ticks that re-run the forming bar, then the tick that closes it, give the
/// values of a run over the finished bars. The length chosen through `and`
/// stays fixed, and a series result follows each tick.
#[test]
fn live_ticks_give_the_values_of_a_run_over_the_finished_bars() {
    let program = compile(
        &source(
            "b = shown and f(3) > 0\nplot(ta.ema(close, b ? 2 : 5))\n\
             c = close > 101 and f(1) > 0\nplot(c ? 1 : 0)\n",
        ),
        CompileOptions::default(),
    )
    .program
    .expect("compiles");
    let mut finished = market();
    let last = finished.close.len() - 1;
    let close = finished.close[last];
    // Close 106 on the last bar: above 101, then not, then above again.
    assert_eq!(close, 106.0);
    finished.high[last] = close + 5.0;
    finished.low[last] = close - 5.0;
    let mut session = IncrementalSession::new(&program, &market_of(last), &RunOptions::default())
        .expect("session starts");
    for (price, closes_bar, above) in [
        (close + 5.0, false, 1.0),
        (close - 5.0, false, 0.0),
        (close, true, 1.0),
    ] {
        let result = session.advance(&[Tick {
            bar_index: last,
            open: finished.open[last],
            high: finished.high[last],
            low: finished.low[last],
            close: price,
            volume: 1.0,
            time: finished.time[last],
            trading_day: None,
            time_now: None,
            is_bar_close: closes_bar,
            standard_ohlc: None,
        }]);
        assert!(
            result.runtime_errors.is_empty(),
            "{:?}",
            result.runtime_errors
        );
        assert_eq!(
            result.plots[1].values.last(),
            Some(&Value::Float(above)),
            "close {price}"
        );
    }
    let batch = run_program(&program, &finished, &RunOptions::default());
    assert!(
        batch.runtime_errors.is_empty(),
        "{:?}",
        batch.runtime_errors
    );
    let live = session.result();
    for plot in 0..2 {
        assert_eq!(
            live.plots[plot].values, batch.plots[plot].values,
            "plot {plot}"
        );
    }
}

/// With `dynamic_requests = false`, a request may sit under an `if` only when
/// the script's own values fix the condition for the run. The result of `and`
/// and `or` does when both sides do, as when the right side is stored in a
/// variable first. It does not when a side reads a series, a value that a
/// later line changes, an input or a property of the chart.
#[test]
fn a_request_under_the_result_is_allowed_as_under_the_same_value_in_a_variable() {
    let prelude = format!(
        "//@version=6\nindicator(\"Requests under a condition\", dynamic_requests=false)\n\
         {DEFINITIONS}simple int s = 3\nvar int n = 1\nfloat v = na\n"
    );
    let request = "    v := request.security(syminfo.tickerid, \"1D\", close)\n";
    let tail = "plot(v)\nn := int(close)\n";
    for (left, op, right, allowed) in [
        ("s > 2", "and", "f(3) > 0", true),
        ("s > 5", "or", "f(3) > 0", true),
        ("true", "and", "f(s) > 0", true),
        ("s > 2", "and", "three.twice() > 0", true),
        ("close > 0", "and", "f(3) > 0", false),
        ("s > 2", "and", "f(close) > 0", false),
        ("n > 0", "and", "f(3) > 0", false),
        // Fixed for the run, but by an input or the chart, not by the script.
        ("shown", "and", "f(3) > 0", false),
        ("timeframe.isdaily", "or", "f(3) > 0", false),
        ("chart.is_standard", "and", "f(3) > 0", false),
    ] {
        let case = format!("{left} {op} {right}");
        let stored = format!("{prelude}g = {right}\nb = {left} {op} g\nif b\n{request}{tail}");
        let named = format!("{prelude}b = {case}\nif b\n{request}{tail}");
        let inline = format!("{prelude}if {case}\n{request}{tail}");
        let expected: &[&str] = if allowed { &[] } else { &["E0242"] };
        for script in [&stored, &named, &inline] {
            assert_eq!(script_error_codes(script), expected, "{script}");
        }
        if allowed {
            let values = first_plot(&case, &run_script(&stored));
            assert!(values.iter().all(|value| value != &Value::Na), "{case}");
            for script in [&named, &inline] {
                assert_eq!(first_plot(&case, &run_script(script)), values, "{script}");
            }
        }
    }
}

/// A helper that keeps a `var` gives another value on each bar. Through `and`
/// and `or` that is a series, wherever a value fixed for the run is needed.
/// The same call written alone passes a declared `simple`, which is a limit
/// of the check on declarations and not of the operators.
#[test]
fn a_helper_that_counts_bars_is_a_series_through_and_or() {
    for state in ["var", "varip"] {
        let count = format!(
            "count() =>\n    {state} int bars = 0\n    r = bars\n    bars += 1\n    r\n\
             nested(x) =>\n    y = count() + x\n    y\n"
        );
        for value in [
            "true and count() > 0",
            "shown and count() > 0",
            "false or count() > 0",
            "count() > 0 and f(3) > 0",
            "true and nested(1) > 1",
            "true and f(count()) > 0",
            "true and (f(1) > 0 and count() > 0)",
        ] {
            for (uses, code) in [
                ("simple bool b = VALUE\n", "E0226"),
                ("b = VALUE\nplot(ta.ema(close, b ? 2 : 5))\n", "E0219"),
                ("x = input.int(1, active = VALUE)\nplot(x)\n", "E0230"),
                (
                    "fixed(simple bool q) => q ? 1 : 0\nplot(fixed(VALUE))\n",
                    "E0206",
                ),
            ] {
                let body = format!("{count}{}", uses.replace("VALUE", value));
                assert_eq!(error_codes(&body), [code], "{state}: {body}");
            }
        }
        // As a series it still counts.
        let counted = run(&format!(
            "{count}b = true and count() > 2\nplot(b ? 1 : 0)\n"
        ));
        let expected: Vec<Value> = (0..40)
            .map(|bar| Value::Float(f64::from(u8::from(bar > 2))))
            .collect();
        assert_eq!(first_plot(state, &counted), expected);
    }
    // A `var` that nothing changes is as fixed as its initializer.
    let kept = "limit() =>\n    var int most = 4\n    r = most\n    r\n";
    assert_eq!(
        error_codes(&format!(
            "{kept}simple bool b = true and limit() > 3\nplot(b ? 1 : 0)\n"
        )),
        Vec::<String>::new()
    );
}

/// Every step reads the result of the step before twice. What is recorded
/// about each value has a size limit, so the work does not double at each step.
#[test]
fn a_long_chain_that_reads_each_result_twice_compiles() {
    for step in [
        "PREV and f(PREV ? 1 : 2) > 0",
        "(PREV or f(1) > 5) and not (PREV and f(1) > 5)",
        "PREV and (PREV ? 1 : 2) > 0",
        "f(PREV ? 1 : 2) > 0 and PREV",
    ] {
        let mut body = String::from("b0 = shown\n");
        for i in 1..=120 {
            let step = step.replace("PREV", &format!("b{}", i - 1));
            body.push_str(&format!("b{i} = {step}\n"));
        }
        body.push_str("plot(ta.ema(close, b120 ? 2 : 5))\n");
        let literal = first_plot("literal", &run("plot(ta.ema(close, 2))\n"));
        assert_eq!(first_plot(step, &run(&body)), literal, "{step}");
    }
}

#[test]
fn a_skipped_read_still_contributes_to_the_result_qualifier() {
    for value in [
        "true or w > 0",
        "false and w > 0",
        "three > 2 or (w + 0) * 2 > 0",
        "false and int(w) > 0",
    ] {
        let body = format!("var int w = 1\nsimple bool b = {value}\nplot(close)\n");
        assert!(error_codes(&body).is_empty(), "{body}");
        assert_eq!(
            error_codes(&format!("{body}w := int(close)\n")),
            ["E0226"],
            "{body}"
        );
    }
    let script = "//@version=6\nindicator(\"Skipped\", dynamic_requests=false)\n\
        var int w = 1\nfloat x = na\nif true or (w + 0) * 2 > 0\n    x := request.security(syminfo.tickerid, \"1D\", close)\nplot(x)\nw := int(close)\n";
    assert_eq!(script_error_codes(script), ["E0242"]);
}
