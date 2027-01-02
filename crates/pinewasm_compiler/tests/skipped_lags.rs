//! `ta.change`, `ta.mom` and `ta.roc` in code that skips bars. The earlier
//! value is the last one the call stored as of `length` bars ago.
use pinewasm_compiler::{
    compile, compile_and_run_with_libraries, run_program, CompileOptions, InputValue, MarketData,
    RunOptions, RunResult, RuntimeErrorKind, Value,
};
use std::collections::HashMap;

const CLOSE: [f64; 9] = [10.0, 11.5, 13.0, 13.0, 14.5, 16.0, 16.0, 17.5, 19.0];
const HEAD: &str = "//@version=6\nindicator('Skipped lags')\nE = bar_index % 2 == 0\n";
const FUNCTIONS: [&str; 3] = ["change", "mom", "roc"];

fn market() -> MarketData {
    let v = CLOSE.to_vec();
    MarketData {
        open: v.clone(),
        high: v.clone(),
        low: v.clone(),
        close: v.clone(),
        volume: v,
        ..MarketData::default()
    }
}

fn run_with(source: &str, inputs: &[i64], libraries: &[(String, String)]) -> RunResult {
    let inputs = (0..).zip(inputs.iter().map(|&n| InputValue::Int(n)));
    let result = compile_and_run_with_libraries(
        source,
        libraries,
        &market(),
        CompileOptions::default(),
        &RunOptions {
            inputs: inputs.collect::<HashMap<_, _>>(),
            ..RunOptions::default()
        },
    );
    let compiled = result.compile.as_ref().unwrap();
    assert!(compiled.success, "{source}: {:?}", result.diagnostics);
    result
}

fn plots(source: &str, inputs: &[i64]) -> Vec<Vec<Option<f64>>> {
    let result = run_with(source, inputs, &[]);
    let errors = &result.runtime_errors;
    assert!(errors.is_empty(), "{source}: {errors:?}");
    floats(&result)
}

fn floats(result: &RunResult) -> Vec<Vec<Option<f64>>> {
    let float = |value: &Value| match value {
        Value::Float(x) => Some(*x),
        Value::Na => None,
        other => panic!("unexpected {other:?}"),
    };
    let values = |plot: &pinewasm_compiler::PlotSeries| plot.values.iter().map(float).collect();
    result.plots.iter().map(values).collect()
}

/// The rule itself: the newest run on or before `bar - length`.
fn model(
    function: &str,
    length: usize,
    runs: impl Fn(usize) -> bool,
    source: impl Fn(usize) -> Option<f64>,
) -> Vec<Option<f64>> {
    let at = |bar: usize| {
        let earlier = (0..=bar.checked_sub(length)?).rev().find(|&b| runs(b))?;
        let (now, past) = (source(bar)?, source(earlier)?);
        let change = now - past;
        let value = if function == "roc" {
            100.0 * change / past
        } else {
            change
        };
        value.is_finite().then_some(value)
    };
    let value = |bar| runs(bar).then(|| at(bar)).flatten();
    (0..CLOSE.len()).map(value).collect()
}

fn even(function: &str, length: usize) -> Vec<Option<f64>> {
    model(function, length, |bar| bar % 2 == 0, |bar| Some(CLOSE[bar]))
}

fn on_even_bars(values: [Option<f64>; 5]) -> Vec<Option<f64>> {
    let mut all = vec![None; 9];
    for (index, value) in values.into_iter().enumerate() {
        all[index * 2] = value;
    }
    all
}

#[test]
fn skipped_calls_read_the_last_commit_as_of_the_offset() {
    let near = on_even_bars([None, Some(3.0), Some(1.5), Some(1.5), Some(3.0)]);
    let far = on_even_bars([None, None, Some(4.5), Some(3.0), Some(4.5)]);
    let near_rate = [
        None,
        Some(30.0),
        Some(150.0 / 13.0),
        Some(150.0 / 14.5),
        Some(18.75),
    ];
    let far_rate = [
        None,
        None,
        Some(45.0),
        Some(300.0 / 13.0),
        Some(450.0 / 14.5),
    ];
    for (call, expected) in [
        ("ta.change(close)", &near),
        ("ta.change(close, 2)", &near),
        ("ta.change(close, 3)", &far),
        ("ta.mom(close, 1)", &near),
        ("ta.mom(close, 2)", &near),
        ("ta.mom(close, 3)", &far),
        ("ta.roc(close, 1)", &on_even_bars(near_rate)),
        ("ta.roc(close, 2)", &on_even_bars(near_rate)),
        ("ta.roc(close, 3)", &on_even_bars(far_rate)),
    ] {
        let script = format!("{HEAD}float a = na\nif E\n    a := {call}\nplot(a)\n");
        assert_eq!(&plots(&script, &[])[0], expected, "{call}");
        // The compiled program keeps the rule through JSON.
        let program = compile(&script, CompileOptions::default()).program.unwrap();
        let json = serde_json::to_string(&program).unwrap();
        let back = serde_json::from_str(&json).unwrap();
        let options = RunOptions::default();
        assert_eq!(
            run_program(&program, &market(), &options).plots,
            run_program(&back, &market(), &options).plots,
            "{call}"
        );
    }
    // The model of the other tests gives the values written out here.
    assert_eq!(even("mom", 3), far);
    assert_eq!(even("roc", 1), on_even_bars(near_rate));
}

#[test]
fn every_kind_of_skip_uses_the_same_rule() {
    for function in FUNCTIONS {
        for length in [1, 2, 3] {
            let call = format!("ta.{function}(close, {length})");
            let expected = even(function, length);
            for body in [
                format!("plot(E ? {call} : na)"),
                format!("plot(E ? ta.{function}(length = {length}, source = close) : na)"),
                format!("z = switch\n    bar_index < 0 => 0.\n    E => {call}\n    => na\nplot(z)"),
                format!("f(s) => ta.{function}(s, {length})\nplot(E ? f(close) : na)"),
                format!("f(s) => ta.{function}(s, {length})\ng(s) => f(s) + 0\nplot(E ? g(close) : na)"),
                format!("f(float l) => ta.{function}(close, l)\nplot(E ? f({length}) : na)"),
                format!("var bool go = input.bool(true)\nfloat a = na\nif go\n    a := {call}\ngo := not go\nplot(a)"),
                format!("plot(request.security(syminfo.tickerid, timeframe.period, E ? {call} : na))"),
                format!("f() => E ? {call} : na\nplot(request.security(syminfo.tickerid, timeframe.period, f()))"),
            ] {
                assert_eq!(plots(&format!("{HEAD}{body}\n"), &[])[0], expected, "{body}");
            }
            let library = format!(
                "//@version=6\nlibrary('L')\nexport lag(float s) => ta.{function}(s, {length})\n"
            );
            let script = format!("{HEAD}import u/L/1 as l\nplot(E ? l.lag(close) : na)\n");
            let result = run_with(&script, &[], &[("u/L/1".to_owned(), library)]);
            assert_eq!(floats(&result)[0], expected, "library {call}");
        }
    }
}

/// The right side of `and` and `or` has no branch of its own in the compiled
/// program, so its store must not count as one that runs on every bar. This
/// holds for a written history reference too.
#[test]
fn a_call_after_and_or_or_can_become_true() {
    let bools = |values: Vec<bool>| -> Vec<Option<f64>> {
        values
            .into_iter()
            .map(|value| Some(f64::from(u8::from(value))))
            .collect()
    };
    let after_first = bools((0..9).map(|bar| bar % 2 == 0 && bar > 0).collect());
    let all_but_first = bools((0..9).map(|bar| bar > 0).collect());
    for call in [
        "ta.change(close)",
        "ta.change(close, bar_index % 2 + 1)",
        "ta.mom(close, 1)",
        "ta.mom(close, 2)",
        "ta.roc(close, 1)",
        "ta.roc(close, bar_index % 2 + 1)",
        "(close + 0)[1]",
        "(close > 5 ? ta.change(close) : na)",
    ] {
        for (guard, expected) in [("E and", &after_first), ("not E or", &all_but_first)] {
            let script = format!("{HEAD}plot({guard} {call} > 0 ? 1 : 0)\n");
            assert_eq!(&plots(&script, &[])[0], expected, "{guard} {call}");
        }
        // A `while` condition can run twice on a bar. The second run replaces
        // the value of the first.
        let script = format!(
            "{HEAD}i = 0\nwhile E and i < 2 and {call} > 0\n    i += 1\nplot(i > 0 ? 1 : 0)\n"
        );
        assert_eq!(plots(&script, &[])[0], after_first, "while {call}");
    }
}

#[test]
fn the_length_can_come_from_anywhere() {
    for function in FUNCTIONS {
        for (setup, length, inputs, expected) in [
            ("", "3", &[][..], 3),
            ("k = 2", "k + 1", &[], 3),
            ("n = input.int(3)", "n", &[], 3),
            ("n = input.int(1)", "n", &[3], 3),
            ("n = input.int(1)", "n + 1", &[2], 3),
            ("n = input.int(-1)", "-n", &[-3], 3),
            ("n = input.int(1)", "math.max(n, 1)", &[3], 3),
            ("n = input.int(1)\nseries int m = n", "m", &[], 1),
            ("n = 2 + bar_index % 1", "n + 1", &[], 3),
        ] {
            let script = format!("{HEAD}{setup}\nplot(E ? ta.{function}(close, {length}) : na)\n");
            let got = &plots(&script, inputs)[0];
            assert_eq!(*got, even(function, expected), "{script}");
        }
        for (ty, argument) in [
            ("float", "n"),
            ("float", "n + 1"),
            ("series float", "n"),
            ("", "n + 1"),
        ] {
            let script = format!(
                "{HEAD}n = input.int(1)\nf({ty} l) => ta.{function}(close, l)\nplot(E ? f({argument}) : na)\n"
            );
            let expected = if argument == "n" { 3 } else { 4 };
            assert_eq!(
                plots(&script, &[3])[0],
                even(function, expected),
                "{script}"
            );
        }
        // Each call reads a length that the program cannot carry, skipped or
        // on every bar.
        let script = format!(
            "{HEAD}n = input.int(2)\nplot(E ? ta.{function}(close, n / 2) : na)\nplot(ta.{function}(close, n / 2))\n"
        );
        let result = run_with(&script, &[6], &[]);
        let got = floats(&result);
        assert_eq!(got[0], even(function, 3), "{script}");
        let every_bar = model(function, 3, |_| true, |bar| Some(CLOSE[bar]));
        assert_eq!(got[1], every_bar, "{script}");
        let codes = result.diagnostics.iter().map(|d| d.code.as_deref());
        assert!(!codes.into_iter().any(|code| code == Some("W0010")));
    }
}

#[test]
fn missing_values_first_runs_and_separate_sites_follow_the_rule() {
    for function in FUNCTIONS {
        for length in [1, 2, 4] {
            let script = format!(
                "{HEAD}x = bar_index == 2 ? na : close
late = bar_index == 3 or bar_index == 4 or bar_index == 7
zero = bar_index == 4 ? 0. : close
plot(E ? ta.{function}(x, {length}) : na)
plot(late ? ta.{function}(close, {length}) : na)
plot(E ? na : ta.{function}(close, {length}))
plot(E ? ta.{function}(zero, {length}) : na)
"
            );
            let close = |bar: usize| Some(CLOSE[bar]);
            let is_even = |bar: usize| bar % 2 == 0;
            let expected = [
                model(function, length, is_even, |bar| {
                    close(bar).filter(|_| bar != 2)
                }),
                model(function, length, |bar| [3, 4, 7].contains(&bar), close),
                model(function, length, |bar| bar % 2 == 1, close),
                model(function, length, is_even, |bar| {
                    if bar == 4 {
                        Some(0.0)
                    } else {
                        close(bar)
                    }
                }),
            ];
            assert_eq!(plots(&script, &[]), expected, "{function} {length}");
        }
    }
}

/// An int or bool source of `ta.change` follows the same rule in its own type.
#[test]
fn skipped_typed_changes_carry_too() {
    let script = format!(
        "{HEAD}int big = 9007199254740993 + bar_index * bar_index
float d = na
bool b = false
if E
    d := ta.change(big)
    b := ta.change(bar_index >= 4)
plot(d)
plot(b ? 1 : 0)
"
    );
    let got = plots(&script, &[]);
    assert_eq!(
        got[0],
        on_even_bars([None, Some(4.0), Some(12.0), Some(20.0), Some(28.0)])
    );
    let changed = (0..9).map(|bar| Some(f64::from(u8::from(bar == 4))));
    assert_eq!(got[1], changed.collect::<Vec<_>>());
}

/// A call that runs on every bar, or on every bar or none, keeps its program.
#[test]
fn calls_on_every_bar_keep_their_program() {
    let compiled = |body: &str| {
        let script = format!("{HEAD}{body}\n");
        let result = compile(&script, CompileOptions::default());
        assert!(result.success, "{script}: {:?}", result.diagnostics);
        result.program.unwrap()
    };
    for body in [
        "plot(ta.change(close))\nplot(ta.mom(close, 2))\nplot(ta.roc(close, 2))",
        "z = 0\nif E\n    z := 1\nplot(z + ta.change(close))\nplot(ta.mom(close, 2))\nplot(ta.roc(close, 2))",
        "plot(ta.change(close) > 0 and E ? 1 : 0)\nplot(ta.mom(close, 2) > 0 and E ? 1 : 0)\nplot(ta.roc(close, 2))",
    ] {
        let program = compiled(body);
        let slots = &program.series_slots;
        assert!(slots.iter().all(|slot| !slot.persistent), "{body}");
        assert_eq!(program.ta_states.len(), 2, "{body}");
    }
    for function in ["mom", "roc"] {
        let input =
            format!("float a = na\nif input.bool(true)\n    a := ta.{function}(close, 2)\nplot(a)");
        assert_eq!(compiled(&input).ta_states.len(), 1, "{input}");
        assert_eq!(
            plots(&format!("{HEAD}{input}\n"), &[])[0],
            model(function, 2, |_| true, |bar| Some(CLOSE[bar]))
        );
        let skipped = format!("plot(E ? ta.{function}(close, 2) : na)");
        assert_eq!(compiled(&skipped).ta_states.len(), 0);
    }
}

#[test]
fn skipped_lags_keep_their_warnings_and_length_checks() {
    let codes = |body: &str| -> Vec<String> {
        let result = compile(&format!("{HEAD}{body}\n"), CompileOptions::default());
        result
            .diagnostics
            .iter()
            .map(|d| d.code.clone().unwrap())
            .collect()
    };
    for function in FUNCTIONS {
        let call = format!("ta.{function}(close, 2)");
        let branch = format!("float a = na\nif E\n    a := {call}\nplot(a)");
        assert_eq!(codes(&branch), ["W0004"]);
        assert_eq!(codes(&format!("plot(E and {call} > 0 ? 1 : 0)")), ["W0008"]);
        assert_eq!(codes(&format!("plot(E ? {call} : na)")), ["W0009", "W0004"]);
        for bad in ["0", "-1", "100001"] {
            let found = codes(&format!("plot(E ? ta.{function}(close, {bad}) : na)"));
            assert_eq!(
                found.iter().filter(|code| *code == "E0219").count(),
                1,
                "{bad}"
            );
        }
        // The call checks an input that can turn it off, when it runs.
        for (guard, stops) in [("bar_index == 5", Some(5)), ("bar_index > 50", None)] {
            let script =
                format!("{HEAD}n = input.int(2)\nplot({guard} ? ta.{function}(close, n) : na)\n");
            let result = run_with(&script, &[0], &[]);
            let errors = &result.runtime_errors;
            assert_eq!(errors.first().and_then(|e| e.bar_index), stops, "{script}");
            assert!(errors
                .iter()
                .all(|e| e.kind == RuntimeErrorKind::InvalidTaLength));
        }
    }
}

/// The functions with a window or a running state still count the bars that
/// ran the call, and the crossing functions compare with the previous run.
#[test]
fn windows_and_counters_still_count_runs() {
    let script = format!(
        "{HEAD}plot(E ? ta.barssince(bar_index == 0) : na)
plot(E ? ta.sma(close, 2) : na)
plot(E ? (ta.crossover(close, 13.5) ? 1 : 0) : na)
plot(E ? (ta.rising(close, 2) ? 1 : 0) : na)
"
    );
    let some = |values: [f64; 5]| on_even_bars(values.map(Some));
    let got = plots(&script, &[]);
    assert_eq!(got[0], some([0.0, 1.0, 2.0, 3.0, 4.0]));
    let mean = [None, Some(11.5), Some(13.75), Some(15.25), Some(17.5)];
    assert_eq!(got[1], on_even_bars(mean));
    assert_eq!(got[2], some([0.0, 0.0, 1.0, 0.0, 0.0]));
    assert_eq!(got[3], some([0.0, 0.0, 1.0, 1.0, 1.0]));
}

/// A request takes the call into a program of its own, with the length that
/// an input selects.
#[test]
fn a_request_keeps_the_input_length_of_a_skipped_call() {
    let request = |timeframe: &str, value: &str| {
        format!("request.security(syminfo.tickerid, {timeframe}, {value})")
    };
    for function in FUNCTIONS {
        for (inputs, length) in [(&[][..], 2), (&[3][..], 3)] {
            let expected = even(function, length);
            let positive = expected
                .iter()
                .map(|value| Some(f64::from(u8::from(value.is_some_and(|v| v > 0.0)))))
                .collect::<Vec<_>>();
            for timeframe in ["timeframe.period", "'3D'"] {
                let script = |n: &str| {
                    let call = format!("ta.{function}(close, {n})");
                    let plain = request(timeframe, &format!("E ? {call} : na"));
                    let lazy = request(timeframe, &format!("E and {call} > 0 ? 1 : 0"));
                    let tuple = request(timeframe, &format!("[close, E ? {call} : na]"));
                    let branch = request(timeframe, "f()");
                    let passed = request(timeframe, &format!("g({n})"));
                    let looped = request(timeframe, "h()");
                    format!(
                        "{HEAD}n = input.int(2)
f() =>
    float r = na
    if E
        r := {call}
    r
g(simple int l) => E ? ta.{function}(close, l) : na
h() =>
    i = 0
    while E and i < 2 and {call} > 0
        i += 1
    i > 0 ? 1 : 0
[_, t] = {tuple}
plot({plain})
plot(t)
plot({branch})
plot({passed})
plot({lazy})
plot({looped})
unused = {plain}
"
                    )
                };
                let got = plots(&script("n"), inputs);
                assert_eq!(got, plots(&script(&length.to_string()), &[]), "{timeframe}");
                assert_eq!(got[0], got[1], "{function} {timeframe}");
                assert_eq!(got[0], got[2], "{function} {timeframe}");
                assert_eq!(got[0], got[3], "{function} {timeframe}");
                assert_eq!(got[4], got[5], "{function} {timeframe}");
                if timeframe == "timeframe.period" {
                    assert_eq!(got[0], expected, "{function}");
                    assert_eq!(got[4], positive, "{function}");
                }
            }
        }
    }
}

/// A counted loop uses its end for the direction and for each test. The call
/// runs once, ahead of the loop.
#[test]
fn a_skipped_call_in_the_end_of_a_for_runs_once() {
    for function in FUNCTIONS {
        for (length, inputs, expected) in [
            ("2", &[][..], 2),
            ("n", &[], 2),
            ("n", &[3], 3),
            ("n + 1", &[2], 3),
            ("bar_index % 1 + 3", &[], 3),
        ] {
            let end = format!("(ta.{function}(close, {length}) > 0 ? 1 : 0)");
            let bodies = [
                format!("if E\n    for i = 0 to {end}\n        s += 1"),
                format!(
                    "f() =>\n    t = 0\n    for i = 0 to {end}\n        t += 1\n    t\nif E\n    s := f()"
                ),
            ];
            let passes = (0..).zip(even(function, expected)).map(|(bar, value)| {
                Some(match value {
                    Some(value) if value > 0.0 => 2.0,
                    _ => f64::from(1 - bar % 2),
                })
            });
            let passes: Vec<_> = passes.collect();
            for body in bodies {
                let script = format!("{HEAD}n = input.int(2)\ns = 0\n{body}\nplot(s)\n");
                assert_eq!(plots(&script, inputs)[0], passes, "{script}");
            }
        }
    }
}

/// A loop test that may skip the call, or that changes its source, would run
/// it again on the same bar.
#[test]
fn a_loop_test_cannot_run_a_skipped_call_again() {
    for function in FUNCTIONS {
        for length in ["2", "n", "bar_index % 2 + 1"] {
            for body in [
                format!("for i = 0 to (E and ta.{function}(close, {length}) > 0 ? 1 : 0)\n    s += 1"),
                format!("g(j) =>\n    x = E ? ta.{function}(close + j, {length}) : na\n    x\nwhile g(s) > s\n    s += 1"),
            ] {
                let script = format!("{HEAD}n = input.int(2)\ns = 0\n{body}\nplot(s)\n");
                let result = compile(&script, CompileOptions::default());
                let errors: Vec<_> = (result.diagnostics.iter())
                    .filter(|d| d.code.as_deref().is_some_and(|code| code.starts_with('E')))
                    .collect();
                assert_eq!(errors.len(), 1, "{script}: {errors:?}");
                assert_eq!(errors[0].code.as_deref(), Some("E0222"), "{script}");
                let call = format!("stateful `ta.{function}` cannot run again");
                assert!(errors[0].message.starts_with(&call), "{errors:?}");
            }
        }
    }
}

/// A skipped call also follows a calculation that the program cannot carry,
/// on the chart and in a request for its symbol.
#[test]
fn a_skipped_call_follows_every_calculation_of_an_input() {
    for function in FUNCTIONS {
        for (setup, length) in [("", "n / 2"), ("half(series int l) => l / 2\n", "half(n)")] {
            let call = format!("E ? ta.{function}(close, {length}) : na");
            let script = format!(
                "{HEAD}n = input.int(4)\n{setup}plot({call})\nplot(request.security(syminfo.tickerid, timeframe.period, {call}))\n"
            );
            for (inputs, length) in [(&[][..], 2), (&[6][..], 3)] {
                let expected = even(function, length);
                assert_eq!(
                    plots(&script, inputs),
                    [expected.clone(), expected],
                    "{script}"
                );
            }
            let illegal = run_with(&script, &[0], &[]);
            let kinds: Vec<_> = illegal.runtime_errors.iter().map(|e| e.kind).collect();
            assert_eq!(kinds, [RuntimeErrorKind::InvalidTaLength], "{script}");
        }
    }
}
