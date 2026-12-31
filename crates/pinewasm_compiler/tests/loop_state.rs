//! Calls that keep state, and the history of an expression, inside a loop.
//! The script has one state for each written call, and a series has one value
//! per bar. A loop that runs the call again on a bar replaces that value:
//! <https://www.tradingview.com/pine-script-docs/language/execution-model/#time-series-in-scopes>,
//! <https://www.tradingview.com/pine-script-docs/language/user-defined-functions/#function-scopes>.

use pinewasm_compiler::{
    compile, compile_and_run, CompileOptions, IncrementalSession, MarketData, RunOptions, Tick,
    Value,
};

const CLOSE: [f64; 8] = [10.0, 12.0, 15.0, 11.0, 10.0, 13.0, 9.0, 7.0];

fn script(body: &str) -> String {
    format!("//@version=6\nindicator(\"Loop state\")\n{body}\n")
}

fn market(close: &[f64]) -> MarketData {
    MarketData {
        open: close.to_vec(),
        high: close.iter().map(|v| v + 1.0).collect(),
        low: close.iter().map(|v| v - 1.0).collect(),
        volume: vec![100.0; close.len()],
        time: (0..close.len() as i64)
            .map(|i| 1_700_000_000_000 + i * 60_000)
            .collect(),
        timeframe: "1".into(),
        close: close.to_vec(),
        ..MarketData::default()
    }
}

fn floats(values: &[Value]) -> Vec<Option<f64>> {
    let float = |value: &Value| match value {
        Value::Float(value) => Some(*value),
        Value::Int(value) => Some(*value as f64),
        Value::Na => None,
        other => panic!("{other:?}"),
    };
    values.iter().map(float).collect()
}

fn plots(body: &str) -> Vec<Vec<Option<f64>>> {
    let result = compile_and_run(
        &script(body),
        &market(&CLOSE),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        result.compile.as_ref().is_some_and(|r| r.success),
        "{body}\n{:?}",
        result.diagnostics
    );
    assert!(
        result.runtime_errors.is_empty(),
        "{body}\n{:?}",
        result.runtime_errors
    );
    result.plots.iter().map(|p| floats(&p.values)).collect()
}

/// What `at` gives for each bar, and nothing on the first `missing` bars.
fn expect(missing: usize, at: impl Fn(usize) -> f64) -> Vec<Option<f64>> {
    (0..CLOSE.len())
        .map(|bar| (bar >= missing).then(|| at(bar)))
        .collect()
}

#[test]
fn a_loop_repeats_a_window_without_advancing_it() {
    for call in [
        "ta.sma(close, 3)",
        "ta.sma(close, bar_index % 3 + 1)",
        "ta.wma(close, 3)",
        "ta.wma(close, bar_index % 3 + 1)",
        "ta.change(close)",
        "ta.change(close, 2)",
        "ta.highest(close, 3)",
        "ta.highest(3)",
        "ta.lowest(close, 3)",
        "ta.lowest(low, bar_index % 3 + 1)",
    ] {
        for looped in [
            format!("for i = 0 to 3\n    x := {call}"),
            format!("int i = 0\nwhile i < 3\n    i += 1\n    x := {call}"),
            format!("for v in array.from(1, 2)\n    x := {call}"),
            format!("for i = 0 to 1\n    for j = 0 to 1\n        x := {call}"),
            format!("f() => {call}\nfor i = 0 to 3\n    x := f()"),
        ] {
            let body = format!("float x = na\n{looped}\nplot(x)\nplot({call})");
            let result = plots(&body);
            assert_eq!(result[0], result[1], "{body}");
            assert!(result[0].iter().any(Option::is_some), "{body}");
        }
    }
}

/// Each iteration sees its own value for the current bar, and for the bars
/// before it the value of their last iteration.
#[test]
fn past_bars_keep_the_value_of_their_last_iteration() {
    let last = |bar: usize| CLOSE[bar] + 20.0;
    let mean = |bar: usize, now: f64| (CLOSE[bar] + now + last(bar - 1)) / 2.0;
    assert_eq!(
        plots("float first = na\nfloat x = na\nfor i = 0 to 2\n    x := ta.sma(close + i * 10, 2)\n    if i == 0\n        first := x\nplot(first)\nplot(x)"),
        [
            expect(1, |bar| mean(bar, 0.0)),
            expect(1, |bar| mean(bar, 20.0)),
        ]
    );
    assert_eq!(
        plots("float first = na\nfloat x = na\nfor i = 0 to 2\n    x := ta.change(close + i * 10)\n    if i == 0\n        first := x\nplot(first)\nplot(x)"),
        [
            expect(1, |bar| CLOSE[bar] - last(bar - 1)),
            expect(1, |bar| last(bar) - last(bar - 1)),
        ]
    );
    // The current value of an iteration leaves no trace in the next one.
    assert_eq!(
        plots("float x = na\nfor i = 2 to 0\n    x := ta.highest(close + i * 10, 3)\nplot(x)\nplot(ta.highest(close, 3))"),
        vec![expect(2, |bar| CLOSE[bar - 2..=bar].iter().copied().fold(f64::MIN, f64::max)); 2]
    );
    assert_eq!(
        plots("float x = na\nfor i = 2 to 0\n    x := ta.wma(i == 0 ? close : na, 2)\nplot(x)"),
        [expect(1, |bar| (2.0 * CLOSE[bar] + CLOSE[bar - 1]) / 3.0)]
    );
    // A missing value of the last iteration removes the observation.
    let mut seen = Vec::new();
    let skipped = |bar: &usize| CLOSE[*bar] == 11.0;
    for bar in 0..CLOSE.len() {
        let present: Vec<usize> = (0..=bar).filter(|bar| !skipped(bar)).collect();
        seen.push((present.len() > 1).then(|| {
            let end = present.len();
            f64::midpoint(CLOSE[present[end - 1]], CLOSE[present[end - 2]])
        }));
    }
    assert_eq!(
        plots("float x = na\nfor i = 0 to 1\n    x := ta.sma(i == 1 and close == 11 ? na : close, 2)\nplot(x)"),
        [seen]
    );
}

/// A loop used as a value runs its last statement like any other statement.
#[test]
fn a_loop_value_may_end_in_a_window_or_a_history() {
    for (looped, same) in [
        ("for i = 0 to 3\n    ta.sma(close, 3)", "ta.sma(close, 3)"),
        ("for n = 1 to 3\n    ta.sma(close, n)", "ta.sma(close, 3)"),
        (
            "for n in array.from(2, 3)\n    ta.wma(close, n)",
            "ta.wma(close, 3)",
        ),
        (
            "for i = 0 to 3\n    ta.change(close + i)",
            "ta.change(close)",
        ),
        ("for i = 0 to 3\n    (close + i)[1]", "close[1] + 3"),
    ] {
        for body in [
            format!("x = {looped}\nplot(x)"),
            format!("f() =>\n    {}\nplot(f())", looped.replace('\n', "\n    ")),
        ] {
            let result = plots(&format!("{body}\nplot({same})"));
            assert_eq!(result[0], result[1], "{body}");
            assert!(result[0].iter().any(Option::is_some), "{body}");
        }
    }
    // Each calculated length reads the value of its own iteration.
    let result = plots(
        "int n = 1\nx = for i = 0 to 1\n    y = ta.highest(close, n)\n    n := 3\n    y\nplot(x)\nplot(ta.highest(close, 3))",
    );
    assert_eq!(result[0], result[1]);
}

#[test]
fn a_length_can_follow_the_loop() {
    let mean = |bar: usize, n: usize| CLOSE[bar + 1 - n..=bar].iter().sum::<f64>() / n as f64;
    assert_eq!(
        plots("float x = 0\nfor n = 1 to 3\n    x += ta.sma(close, n)\nplot(x)"),
        [expect(2, |bar| mean(bar, 1) + mean(bar, 2) + mean(bar, 3))]
    );
    let highest = |bar: usize, n: usize| {
        CLOSE[bar + 1 - n..=bar]
            .iter()
            .copied()
            .fold(f64::MIN, f64::max)
    };
    assert_eq!(
        plots("float x = 0\nfor n = 1 to 3\n    x += ta.highest(close, n)\nplot(x)"),
        [expect(2, |bar| (1..=3).map(|n| highest(bar, n)).sum())]
    );
}

/// The compiler must not fix a length at the value of the first iteration.
#[test]
fn a_length_that_the_loop_changes_is_read_in_every_iteration() {
    let ways = |name: &str| {
        let call = format!("ta.{name}(close, ");
        [
            format!("int n = 1\nfloat x = na\nfor i = 0 to 1\n    x := {call}n)\n    n := 3"),
            format!("int n = 0\nfloat x = na\nfor i = 0 to 1\n    if i == 1\n        x := {call}n)\n    n := 3"),
            format!("g(k) => {call}k)\nint n = 1\nfloat x = na\nfor i = 0 to 1\n    x := g(n)\n    n := 3"),
            format!("int n = 1\nfloat x = na\nwhile n < 5\n    x := {call}n)\n    n += 2"),
            format!("n = input.int(1)\nfloat x = na\nfor i = 0 to 1\n    x := {call}n)\n    n := 3"),
            format!("int n = 1\nfloat x = na\nfor i = 0 to 1\n    m = n * 1\n    x := {call}m)\n    n := 3"),
            format!("int n = 1\nfloat x = na\nfor j = 0 to 1\n    for i = 0 to 1\n        x := {call}n)\n    n := 3"),
        ]
    };
    for name in ["sma", "wma", "highest", "lowest"] {
        for looped in ways(name) {
            let body = format!("{looped}\nplot(x)\nplot(ta.{name}(close, 3))");
            let result = plots(&body);
            assert_eq!(result[0], result[1], "{body}");
        }
    }
    // `ta.change` needs one length for the whole run.
    for looped in ways("change") {
        let compiled = compile(
            &script(&format!("{looped}\nplot(x)")),
            CompileOptions::default(),
        );
        let error = compiled.diagnostics.iter().find(|d| d.is_error()).unwrap();
        assert_eq!(error.code.as_deref(), Some("E0219"), "{looped}");
        assert!(error
            .message
            .ends_with("must stay the same, but the loop changes it"));
    }
    // A copy from before the loop keeps its value.
    for name in ["sma", "wma", "change", "highest", "lowest"] {
        let result = plots(&format!("int n = 3\nk = n\nfloat x = na\nfor i = 0 to 1\n    x := ta.{name}(close, k)\n    n := 5\nplot(x)\nplot(ta.{name}(close, 3))"));
        assert_eq!(result[0], result[1], "{name}");
    }
}

#[test]
fn the_history_of_an_expression_holds_one_value_per_bar() {
    let previous = expect(1, |bar| CLOSE[bar - 1] + 2.0);
    for read in [
        "(close + i)[1]",
        "(close + i)[one]",
        "f(close + i)",
        "g(close + i)",
    ] {
        let body = format!(
            "int one = bar_index > 0 ? 1 : 1\nf(x) => x[1]\ng(x) => (x * 1)[1]\nfloat x = na\nfor i = 0 to 2\n    x := {read}\nplot(x)"
        );
        assert_eq!(plots(&body), std::slice::from_ref(&previous), "{body}");
    }
    // The same value that a variable of the loop has.
    assert_eq!(
        plots("float x = na\nfor i = 0 to 2\n    y = close + i\n    x := y[1]\nplot(x)"),
        [previous]
    );
    // Offset zero is the value of this iteration.
    assert_eq!(
        plots("float x = 0\nfor i = 0 to 2\n    x += (close + i)[i]\nplot(x)"),
        [expect(2, |bar| {
            CLOSE[bar] + CLOSE[bar - 1] + 2.0 + CLOSE[bar - 2] + 2.0
        })]
    );
    assert_eq!(
        plots("bool x = false\nfor i = 0 to 1\n    x := (close > open - i)[1]\nplot(x ? 1 : 0)"),
        [vec![
            Some(0.0),
            Some(1.0),
            Some(1.0),
            Some(1.0),
            Some(1.0),
            Some(1.0),
            Some(1.0),
            Some(1.0)
        ]]
    );
}

/// The manual's example: a `var` of a function called in a loop advances in
/// every iteration, because every iteration runs the same written call.
#[test]
fn a_function_called_in_a_loop_has_one_scope() {
    assert_eq!(
        plots("accumulate(float source) =>\n    var float total = 0.0\n    total += source\nfloat x = na\nfor i = 1 to 10\n    x := accumulate(1)\nplot(accumulate(1))\nplot(x)"),
        [
            expect(0, |bar| (bar + 1) as f64),
            expect(0, |bar| ((bar + 1) * 10) as f64),
        ]
    );
    // Two written calls keep two series.
    assert_eq!(
        plots("f(x) => ta.sma(x, 2)\nfloat a = na\nfloat b = na\nfor i = 0 to 1\n    a := f(close)\n    b := f(open + 1)\nplot(a)\nplot(b)"),
        [
            expect(1, |bar| f64::midpoint(CLOSE[bar], CLOSE[bar - 1])),
            expect(1, |bar| f64::midpoint(CLOSE[bar], CLOSE[bar - 1]) + 1.0),
        ]
    );
}

#[test]
fn a_bar_on_which_the_loop_does_not_run_records_nothing() {
    // The loop runs on even bars. `ta.sma` reaches back to the last bar that
    // ran it; `ta.change` and `[1]` find no value one bar back.
    let result = plots("float a = na\nfloat b = na\nfloat c = na\nfor i = 1 to 2\n    if bar_index % 2 == 1\n        break\n    a := ta.sma(close, 2)\n    b := ta.change(close)\n    c := (close + 0)[2]\nplot(a)\nplot(b)\nplot(c)");
    let even = |at: &dyn Fn(usize) -> f64| -> Vec<Option<f64>> {
        (0..CLOSE.len())
            .map(|bar| (bar >= 2 && bar % 2 == 0).then(|| at(bar)))
            .collect()
    };
    assert_eq!(
        result,
        [
            even(&|bar| f64::midpoint(CLOSE[bar], CLOSE[bar - 2])),
            vec![None; CLOSE.len()],
            even(&|bar| CLOSE[bar - 2]),
        ]
    );
}

#[test]
fn a_loop_warns_that_the_call_may_not_run_once_per_bar() {
    for call in [
        "ta.sma(close, 2)",
        "ta.change(close)",
        "ta.wma(close, 2)",
        "ta.highest(close, 2)",
        "(close + i)[1]",
        "f(close)",
    ] {
        let compiled = compile(
            &script(&format!(
                "f(x) => ta.lowest(x, 2)\nfloat x = na\nfor i = 0 to 1\n    x := {call}\nplot(x)"
            )),
            CompileOptions::default(),
        );
        assert!(compiled.success, "{call}: {:?}", compiled.diagnostics);
        let [warning] = compiled.diagnostics.as_slice() else {
            panic!("{call}: {:?}", compiled.diagnostics);
        };
        assert_eq!(warning.code.as_deref(), Some("W0004"), "{call}");
        assert!(
            warning.message.ends_with(
                "inside a loop should be executed once on every bar for consistent results"
            ),
            "{}",
            warning.message
        );
    }
}

/// A function that reads its own history stores it when it is called, so the
/// warning is at the call. History that the chart keeps needs none.
#[test]
fn a_loop_warns_once_at_a_call_that_reads_its_own_history() {
    for (body, warns) in [("x[1] + x[2]", true), ("open[1] + x", false)] {
        for looped in [
            "for i = 0 to 1\n    x := f(close)",
            "x := for i = 0 to 1\n    f(close)",
        ] {
            let source = script(&format!("f(x) => {body}\nfloat x = na\n{looped}\nplot(x)"));
            let compiled = compile(&source, CompileOptions::default());
            assert!(compiled.success, "{source}: {:?}", compiled.diagnostics);
            let found: Vec<_> = compiled
                .diagnostics
                .iter()
                .map(|d| {
                    let span = d.primary_span().unwrap();
                    let place = &source[span.start as usize..span.end as usize];
                    (d.code.as_deref().unwrap(), place)
                })
                .collect();
            let expected: &[_] = if warns { &[("W0004", "f(close)")] } else { &[] };
            assert_eq!(found, expected, "{source}");
        }
    }
}

/// These advance their state when they run, so a loop would give a bar
/// several values. They stay refused.
#[test]
fn a_call_whose_state_advances_on_every_run_is_refused() {
    for (call, name) in [
        ("ta.ema(close, 3)", "ta.ema"),
        ("ta.ema(close, bar_index > 0 ? 3 : 3)", ""),
        ("ta.rma(close, 3)", "ta.rma"),
        ("ta.rsi(close, 3)", "ta.rsi"),
        ("ta.cum(close)", "ta.cum"),
        ("ta.obv", "ta.obv"),
        ("ta.obv[1]", "ta.obv"),
        ("ta.mom(close, 1)", "ta.mom"),
        ("ta.stdev(close, 3)", "ta.stdev"),
        ("ta.median(close, 3)", "ta.median"),
        ("ta.vwma(close, 3)", "ta.vwma"),
        ("ta.vwma(close, bar_index + 1)", "ta.vwma"),
        ("ta.highestbars(close, 3)", "ta.highestbars"),
        ("ta.pivothigh(close, 1, 1)", "ta.pivothigh"),
        ("math.sum(close, 3)", "math.sum"),
        ("fixnan(close)", "fixnan"),
        ("ta.barssince(close > open)", "ta.barssince"),
        ("ta.valuewhen(close > open, close, 0)", "ta.valuewhen"),
    ] {
        let source = script(&format!(
            "float x = na\nfor i = 0 to 1\n    x := {call}\nplot(x)"
        ));
        let compiled = compile(&source, CompileOptions::default());
        assert!(!compiled.success, "{call}");
        if name.is_empty() {
            continue;
        }
        let error = compiled.diagnostics.iter().find(|d| d.is_error()).unwrap();
        assert_eq!(error.code.as_deref(), Some("E0222"), "{call}");
        assert_eq!(
            error.message,
            format!("stateful `{name}` is not allowed inside a loop body")
        );
    }
}

#[test]
fn a_constant_length_out_of_range_is_refused_in_a_loop() {
    for call in [
        "ta.sma(close, 0)",
        "ta.wma(close, 0)",
        "ta.highest(close, 0)",
        "ta.lowest(-1)",
        "ta.wma(close, 100001)",
    ] {
        let source = script(&format!(
            "float x = na\nfor i = 0 to 1\n    x := {call}\nplot(x)"
        ));
        let compiled = compile(&source, CompileOptions::default());
        let errors: Vec<_> = compiled
            .diagnostics
            .iter()
            .filter(|d| d.is_error())
            .collect();
        assert_eq!(errors.len(), 1, "{call}: {errors:?}");
        assert_eq!(errors[0].code.as_deref(), Some("E0219"), "{call}");
    }
}

/// An open bar runs the script again for each update. Every run starts from
/// the last closed bar, also after a loop ran a call several times.
#[test]
fn an_open_bar_starts_each_run_from_the_last_closed_bar() {
    let body = "float a = na\nfloat b = na\nfloat c = na\nfloat d = na\nfor i = 0 to 2\n    a := ta.sma(close + i, 2)\n    b := ta.highest(close - i, 3)\n    c := (close * i)[1]\n    d := ta.wma(close, i + 1)\nplot(a)\nplot(b)\nplot(c)\nplot(d)";
    let compiled = compile(&script(body), CompileOptions::default());
    assert!(compiled.success, "{:?}", compiled.diagnostics);
    let expected = plots(body);
    let mut session = IncrementalSession::new(
        compiled.program.as_ref().unwrap(),
        &market(&CLOSE[..3]),
        &RunOptions::default(),
    )
    .unwrap();
    let mut last = None;
    for (bar, close) in CLOSE.iter().enumerate().skip(3) {
        for (update, closing) in [(close + 30.0, false), (close - 30.0, false), (*close, true)] {
            let result = session.advance(&[Tick {
                bar_index: bar,
                open: update,
                high: update + 1.0,
                low: update - 1.0,
                close: update,
                volume: 100.0,
                time: 1_700_000_000_000 + bar as i64 * 60_000,
                trading_day: None,
                is_bar_close: closing,
            }]);
            assert!(
                result.runtime_errors.is_empty(),
                "{:?}",
                result.runtime_errors
            );
            last = Some(result);
        }
    }
    let ticked: Vec<_> = last
        .unwrap()
        .plots
        .iter()
        .map(|p| floats(&p.values))
        .collect();
    assert_eq!(ticked, expected);
}

/// A requested expression runs on the requested bars like a chart script.
#[test]
fn a_requested_function_may_repeat_a_window_in_a_loop() {
    let body = "f() =>\n    float t = 0\n    for n = 1 to 3\n        t += ta.sma(close, n) + (close * n)[1]\n    t\nplot(request.security(syminfo.tickerid, timeframe.period, f()))\nplot(f())";
    let result = plots(body);
    assert_eq!(result[0], result[1]);
    assert_eq!(result[0].iter().flatten().count(), CLOSE.len() - 2);
}
