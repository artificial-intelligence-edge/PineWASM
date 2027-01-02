//! `max_bars_back(var, num)` takes a `var` of every type that `[]` reads, and
//! can be called anywhere in the script, function bodies included. The rules
//! are in <https://www.tradingview.com/pine-script-reference/v6/#fun_max_bars_back>.

use pinewasm_compiler::{
    compile, compile_and_run_with_libraries, CompileOptions, Diagnostic, MarketData, RealtimeSim,
    RunOptions, RunResult, RuntimeErrorKind, Tick, Value,
};

const BARS: usize = 720;
const BACK: usize = 650;

/// Every third bar rises, and each close names its own bar.
fn rises(bar: usize) -> bool {
    bar % 3 == 0
}

fn close(bar: usize) -> f64 {
    1_000.0 + bar as f64
}

fn open(bar: usize) -> f64 {
    close(bar) + if rises(bar) { -1.0 } else { 1.0 }
}

fn market(bars: usize) -> MarketData {
    MarketData {
        open: (0..bars).map(open).collect(),
        high: (0..bars).map(|bar| close(bar) + 2.0).collect(),
        low: (0..bars).map(|bar| close(bar) - 2.0).collect(),
        close: (0..bars).map(close).collect(),
        volume: vec![1.0; bars],
        time: (0..bars).map(|bar| bar as i64 * 60_000).collect(),
        timeframe: "1".to_owned(),
        ..MarketData::default()
    }
}

fn script(body: &str) -> String {
    format!("//@version=6\nindicator(\"M\")\n{body}\n")
}

fn execute(source: &str, libraries: &[(String, String)], options: &RunOptions) -> RunResult {
    let run = compile_and_run_with_libraries(
        source,
        libraries,
        &market(BARS),
        CompileOptions::default(),
        options,
    );
    assert!(
        !run.diagnostics.iter().any(Diagnostic::is_error),
        "{source}: {:?}",
        run.diagnostics
    );
    run
}

/// [`execute`] with the last bars live. The history ends before the first deep
/// read, and a live bar cannot make a history buffer larger, so only the call
/// makes that read possible.
fn execute_live(source: &str, libraries: &[(String, String)]) -> RunResult {
    const HISTORY: usize = 600;
    let whole = market(BARS);
    let ticks = (HISTORY..BARS)
        .map(|bar| Tick {
            bar_index: bar,
            time: whole.time[bar],
            open: whole.open[bar],
            high: whole.high[bar],
            low: whole.low[bar],
            close: whole.close[bar],
            volume: whole.volume[bar],
            standard_ohlc: None,
            trading_day: None,
            is_bar_close: true,
            time_now: None,
        })
        .collect();
    let run = compile_and_run_with_libraries(
        source,
        libraries,
        &market(HISTORY),
        CompileOptions::default(),
        &RunOptions {
            realtime: Some(RealtimeSim { ticks }),
            ..RunOptions::default()
        },
    );
    assert!(
        !run.diagnostics.iter().any(Diagnostic::is_error),
        "{source}: {:?}",
        run.diagnostics
    );
    run
}

fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Float(value) => Some(*value),
        Value::Int(value) => Some(*value as f64),
        Value::Na => None,
        other => panic!("{other:?}"),
    }
}

/// The first plot holds `expected` of the bar it reads: `BACK` bars ago once
/// there are that many, else the bar itself.
fn assert_reads_back(run: &RunResult, source: &str, expected: impl Fn(usize) -> f64) {
    assert!(
        run.runtime_errors.is_empty(),
        "{source}: {:?}",
        run.runtime_errors
    );
    assert_eq!(run.plots[0].values.len(), BARS, "{source}");
    for (bar, value) in run.plots[0].values.iter().enumerate() {
        let read = if bar >= BACK { bar - BACK } else { bar };
        assert_eq!(number(value), Some(expected(read)), "{source}, bar {bar}");
    }
}

const OFFSET: &str = "var line kept = line.new(0, 1, 1, 1)\nn = bar_index >= 650 ? 650 : 0\n";

/// A declaration of `v`, a plotted read of `v[n]`, and what it gives.
type Kind = (&'static str, &'static str, fn(usize) -> f64);

const KINDS: [Kind; 9] = [
    ("v = close > open", "v[n] ? 1 : 0", |bar| {
        f64::from(u8::from(rises(bar)))
    }),
    ("v = bar_index", "v[n]", |bar| bar as f64),
    ("v = str.tostring(close)", "str.tonumber(v[n])", close),
    (
        "v = close > open ? color.rgb(200, 1, 2) : color.rgb(100, 1, 2)",
        "color.r(v[n])",
        |bar| if rises(bar) { 200.0 } else { 100.0 },
    ),
    (
        "v = close > open ? D.up : D.down",
        "v[n] == D.up ? 1 : 0",
        |bar| f64::from(u8::from(rises(bar))),
    ),
    ("v = P.new(close)", "(v[n]).x", close),
    ("v = array.from(close, open)", "array.get(v[n], 1)", open),
    ("v = chart.point.now(close)", "(v[n]).price", close),
    // One drawing, which the variable names on every third bar.
    (
        "v = close > open ? kept : line(na)",
        "na(v[n]) ? 0 : 1",
        |bar| f64::from(u8::from(rises(bar))),
    ),
];

const TYPES: &str = "type P\n    float x\nenum D\n    up\n    down\n";

#[test]
fn a_variable_of_every_kind_reads_as_far_back_as_the_call_asks() {
    for (declaration, read, expected) in KINDS {
        let body = |call: &str| {
            script(&format!(
                "{TYPES}{OFFSET}{declaration}\n{call}\nplot({read})"
            ))
        };
        let source = body("max_bars_back(v, 650)");
        assert_reads_back(&execute_live(&source, &[]), &source, expected);
        // Without the call, or with a shorter one, the same read stops a live
        // bar. On a historical bar the buffer grows instead.
        for call in ["", "max_bars_back(v, 649)"] {
            let source = body(call);
            let run = execute(&source, &[], &RunOptions::default());
            assert_reads_back(&run, &source, expected);
            let run = execute_live(&source, &[]);
            assert_eq!(run.runtime_errors.len(), 1, "{source}");
            assert_eq!(
                run.runtime_errors[0].kind,
                RuntimeErrorKind::HistoryBufferLimitExceeded,
                "{source}"
            );
            assert_eq!(run.runtime_errors[0].bar_index, Some(650), "{source}");
        }
    }
}

#[test]
fn a_call_in_a_function_reaches_its_parameters_and_locals() {
    for (declaration, read, expected) in KINDS {
        let source = script(&format!(
            "{TYPES}{OFFSET}f() =>\n    {declaration}\n    max_bars_back(v, 650)\n    {read}\nplot(f())"
        ));
        assert_reads_back(&execute_live(&source, &[]), &source, expected);
    }
    for body in [
        "f(float x) =>\n    max_bars_back(x, 650)\n    x[n]\nplot(f(close))",
        // Two calls keep separate histories.
        "f(float x) =>\n    max_bars_back(x, 650)\n    x[n]\nplot(f(close) + f(open) - f(open))",
        // The length comes with the call.
        "f(float x, const int num) =>\n    max_bars_back(x, num)\n    x[n]\nplot(f(close, 650) + 0 * f(open, 700))",
        // In a loop and under a condition that never holds.
        "f(float x) =>\n    s = 0.0\n    for i = 1 to 2\n        max_bars_back(x, 650)\n        s += x[n]\n    s / 2\nplot(f(close))",
        "f(float x) =>\n    if false\n        max_bars_back(x, 650)\n    x[n]\nplot(f(close))",
        // The function only sizes the history; the script reads it.
        "size(float x) => max_bars_back(x, 650)\nsize(close)\nplot(close[n])",
        // A read above the call.
        "f(float x) => max_bars_back(x, 650)\nplot(close[n])\nf(close)",
        // A method.
        "method back(float x) =>\n    max_bars_back(x, 650)\n    x[n]\nc = close\nplot(c.back())",
        "method size(float x) => max_bars_back(x, 650)\nc = close\nc.size()\nplot(c[n])",
        // A requested expression on the chart's own bars.
        "f(float x) =>\n    max_bars_back(x, 650)\n    y = x + 0\n    y[bar_index >= 650 ? 650 : 0]\nplot(request.security(syminfo.tickerid, timeframe.period, f(close)))",
    ] {
        let source = script(&format!("{OFFSET}{body}"));
        assert_reads_back(&execute_live(&source, &[]), &source, close);
    }
}

#[test]
fn a_call_in_a_library_counts_in_the_script_that_imports_it() {
    let library = "//@version=6\nlibrary(\"L\")\n\
        export back(float x, int n) =>\n    max_bars_back(x, 650)\n    x[n]\n\
        export method size(float x) =>\n    max_bars_back(x, 650)\n";
    let libraries = [("me/L/1".to_owned(), library.to_owned())];
    assert!(compile(library, CompileOptions::default()).success);
    for body in [
        "plot(L.back(close, n))",
        "c = close\nc.size()\nplot(c[n])",
        "L.size(close)\nplot(close[n])",
    ] {
        let source =
            format!("//@version=6\nindicator(\"M\")\nimport me/L/1 as L\n{OFFSET}{body}\n");
        assert_reads_back(
            &execute(&source, &libraries, &RunOptions::default()),
            &source,
            close,
        );
    }
}

#[test]
fn live_ticks_read_the_committed_bars() {
    let tick = |bar: usize, close: f64, last: bool| Tick {
        bar_index: bar,
        time: bar as i64 * 60_000,
        open: open(bar),
        high: 9_000.0,
        low: 1.0,
        close,
        volume: 1.0,
        trading_day: None,
        is_bar_close: last,
        time_now: None,
        standard_ohlc: None,
    };
    let ticks = (BARS..BARS + 3)
        .flat_map(|bar| [tick(bar, 7.0, false), tick(bar, close(bar), true)])
        .collect();
    let options = RunOptions {
        realtime: Some(RealtimeSim { ticks }),
        ..RunOptions::default()
    };
    // Only the live bars read far back.
    let source = script(
        "f(bool up) =>\n    max_bars_back(up, 650)\n    up[barstate.isrealtime ? 650 : 0]\nplot(f(close > open) ? 1 : 0)",
    );
    let run = execute(&source, &[], &options);
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    for bar in BARS..BARS + 3 {
        assert_eq!(
            number(&run.plots[0].values[bar]),
            Some(f64::from(u8::from(rises(bar - BACK)))),
            "bar {bar}"
        );
    }
}

/// A variable costs nothing. A `var` that changes something runs once per bar,
/// so what it does is not lost.
#[test]
fn the_call_adds_no_code_for_a_variable_and_loses_no_effect() {
    let code = |body: &str| {
        let program = compile(&script(body), CompileOptions::default()).program;
        program.expect("compiles").functions[0].code.clone()
    };
    let up = "up = close > open\n";
    assert_eq!(
        code(&format!("{up}max_bars_back(up, 700)\nplot(up ? 1 : 0)")),
        code(&format!("{up}\nplot(up ? 1 : 0)"))
    );
    for body in [
        "a = array.from(true, false)\nmax_bars_back(array.pop(a), 9)\nplot(array.size(a))",
        "a = array.from(true, false)\nf() => array.pop(a)\nmax_bars_back(f(), 9)\nplot(array.size(a))",
        "a = array.from(true, false)\nf() =>\n    max_bars_back(array.pop(a), 9)\n    0\nplot(array.size(a) + f())\nplot(array.size(a))",
        "a = array.from(1.0, 2.0)\nf() =>\n    max_bars_back(array.pop(a), 9)\n    0\nx = f()\nplot(array.size(a))",
    ] {
        let source = script(body);
        let run = execute(&source, &[], &RunOptions::default());
        assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
        let last = run.plots.last().expect("a plot");
        assert!(
            last.values.iter().all(|value| number(value) == Some(1.0)),
            "{source}"
        );
    }
}

/// What does not run: a `var` without state or effect, and a number outside a
/// function. The body statements of a function called there do run.
#[test]
fn a_var_that_only_computes_a_value_does_not_run() {
    let last = |body: &str| {
        let source = script(body);
        let run = execute(&source, &[], &RunOptions::default());
        assert!(
            run.runtime_errors.is_empty(),
            "{source}: {:?}",
            run.runtime_errors
        );
        let plot = run.plots.last().expect("a plot");
        number(plot.values.last().expect("a bar"))
    };
    // The unknown timezone would stop the run.
    let bad = "str.format_time(time, \"yyyy\", \"Bad/Zone\")";
    for body in [
        format!("max_bars_back({bad}, 9)\nplot(2)"),
        format!("f() =>\n    max_bars_back({bad}, 9)\n    2\nplot(f())"),
    ] {
        assert_eq!(last(&body), Some(2.0), "{body}");
    }
    for (body, size) in [
        ("max_bars_back(array.pop(a), 9)", 2.0),
        ("f() => array.pop(a)\nmax_bars_back(f(), 9)", 2.0),
        (
            "f() =>\n    x = array.pop(a)\n    x\nmax_bars_back(f(), 9)",
            1.0,
        ),
    ] {
        let body = format!("a = array.from(1.0, 2.0)\n{body}\nplot(array.size(a))");
        assert_eq!(last(&body), Some(size), "{body}");
    }
}
