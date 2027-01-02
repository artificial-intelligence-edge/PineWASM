//! A history buffer grows when a historical bar reads past it, up to the most
//! history that a series can have. The rule is the description of
//! `max_bars_back` in the Pine reference
//! (<https://www.tradingview.com/pine-script-reference/v6/#fun_max_bars_back>).
//!
//! On bar `b` of the test data `close` is `100 + b`, so every expected value
//! comes from that formula.

use pinewasm_compiler::{
    compile, compile_and_run, compile_and_run_with_libraries, run_program, CompileOptions,
    Diagnostic, IncrementalSession, InputValue, MarketData, PreparedProgram, RealtimeSim,
    RunOptions, RunResult, RuntimeErrorKind, Tick, Value,
};

fn bars(count: usize) -> MarketData {
    let close: Vec<f64> = (0..count).map(|bar| 100.0 + bar as f64).collect();
    MarketData {
        open: close.clone(),
        high: close.iter().map(|close| close + 1.0).collect(),
        low: close.iter().map(|close| close - 1.0).collect(),
        volume: (0..count).map(|bar| 1.0 + bar as f64).collect(),
        close,
        time: (0..count).map(|bar| bar as i64 * 60_000).collect(),
        timeframe: "1".to_owned(),
        ..MarketData::default()
    }
}

fn script(arguments: &str, body: &str) -> String {
    format!("//@version=6\nindicator(\"H\"{arguments})\n{body}\n")
}

fn run_with(source: &str, data: &MarketData, options: &RunOptions) -> RunResult {
    let run = compile_and_run(source, data, CompileOptions::default(), options);
    let errors: Vec<_> = (run.diagnostics.iter())
        .filter(|diagnostic| Diagnostic::is_error(diagnostic))
        .collect();
    assert!(errors.is_empty(), "{source}: {errors:?}");
    run
}

fn finish(source: &str, count: usize) -> RunResult {
    let run = run_with(source, &bars(count), &RunOptions::default());
    assert!(
        run.runtime_errors.is_empty(),
        "{source}: {:?}",
        run.runtime_errors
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

/// Every bar of every plot is `expected(bar)`.
fn assert_plots(source: &str, run: &RunResult, expected: impl Fn(usize) -> Option<f64>) {
    assert!(!run.plots.is_empty(), "{source}");
    for (plot, series) in run.plots.iter().enumerate() {
        for (bar, value) in series.values.iter().enumerate() {
            assert_eq!(
                number(value),
                expected(bar),
                "{source}: plot {plot}, bar {bar}"
            );
        }
    }
}

fn buffer(source: &str) -> u32 {
    let result = compile(source, CompileOptions::default());
    let program = result.program.unwrap_or_else(|| {
        panic!("{source}: {:?}", result.diagnostics);
    });
    program.metadata.max_bars_back
}

#[test]
fn a_built_in_series_needs_no_buffer() {
    let run = finish(&script("", "plot(close[bar_index])"), 700);
    assert_plots("close[bar_index]", &run, |_| Some(100.0));

    for body in [
        "n = input.int(600)\nplot(close[n])",
        "LEN = 600\nplot(close[LEN])",
        "const int LEN = 600\nplot(close[LEN])",
        "plot(close[2 * 300])",
        "plot(close[600.9])",
        "n = 599\nn += 1\nplot(close[n])",
        "f(n) => close[n]\nplot(f(600))",
    ] {
        let source = script("", body);
        let run = finish(&source, 700);
        assert_plots(&source, &run, |bar| {
            bar.checked_sub(600).map(|back| 100.0 + back as f64)
        });
        assert_plots(&source, &finish(&source, 20), |_| None);
    }

    // The host's choice for the input counts, not its default.
    let source = script("", "n = input.int(1)\nplot(close[n])");
    let options = RunOptions {
        inputs: [(0, InputValue::Int(600))].into(),
        ..RunOptions::default()
    };
    let run = run_with(&source, &bars(700), &options);
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    assert_plots(&source, &run, |bar| {
        bar.checked_sub(600).map(|back| 100.0 + back as f64)
    });
}

#[test]
fn a_loop_reads_as_far_back_as_it_counts() {
    // The sum of the last 601 values of `bar_index + 1`, and of `close`.
    let sum = |first: usize, last: usize| ((first + last) * (last - first + 1)) as f64 / 2.0;
    for (series, base) in [
        ("y", 1),
        ("close", 100),
        ("(bar_index + 1)", 1),
        ("bar_index", 0),
    ] {
        let source = script(
            "",
            &format!(
                "y = bar_index + 1\nsum = 0.0\nfor i = 0 to 600\n    sum += nz({series}[i])\nplot(sum)"
            ),
        );
        let run = finish(&source, 700);
        assert_plots(&source, &run, |bar| {
            Some(sum(base + bar.saturating_sub(600), base + bar))
        });
    }
}

#[test]
fn a_series_of_the_script_grows_its_buffer() {
    for body in [
        "x = close * 2\nplot(x[bar_index])",
        "plot((close * 2)[bar_index])",
        "f(s, n) => s[n]\nx = close * 2\nplot(f(x, bar_index))",
        "f(s, n) => s[n]\nplot(f(close * 2, bar_index))",
        "f(s, n) =>\n    y = s + s\n    y[n]\nplot(f(close, bar_index))",
        "pair() => [close * 2, open]\n[x, y] = pair()\nplot(x[bar_index])",
        "method back(float s, int n) => s[n]\nx = close * 2\nplot(x.back(bar_index))",
        "var x = 0.0\nx := close * 2\nplot(x[bar_index])",
        "varip x = 0.0\nx := close * 2\nplot(x[bar_index])",
        "x = close == 100\nplot(x[bar_index] ? 200 : 0)",
        "x = str.tostring(close * 2)\nplot(str.tonumber(x[bar_index]))",
        "src = input.source(close)\nx = src * 2\nplot(x[bar_index])",
        "a = array.from(close * 2)\nold = a[bar_index]\nplot(old.first())",
        "x = close * 2\ny = switch\n    bar_index > 550 => x[bar_index]\n    => 200.0\nplot(y)",
        "x = close * 2\ny = 0.0\nif bar_index >= 0\n    y := x[bar_index]\nplot(y)",
        "x = close * 2\ny = 0.0\nfor i = bar_index to bar_index\n    y := x[i]\nplot(y)",
    ] {
        let source = script("", body);
        assert_eq!(buffer(&source), 500, "{source}");
        assert_plots(&source, &finish(&source, 700), |_| Some(200.0));
    }
    let source = script("", "src = input.source(close)\nplot(src[bar_index])");
    assert_plots(&source, &finish(&source, 700), |_| Some(100.0));

    let library =
        "//@version=6\nlibrary(\"Lib\")\nexport back(float s, int n) =>\n    y = s * 2\n    y[n]\n";
    let source = script(
        "",
        "import user/Lib/1 as lib\nplot(lib.back(close, bar_index))",
    );
    let run = compile_and_run_with_libraries(
        &source,
        &[("user/Lib/1".to_owned(), library.to_owned())],
        &bars(700),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    assert_eq!(run.bars_executed, 700, "{:?}", run.diagnostics);
    assert_plots(&source, &run, |_| Some(200.0));
}

/// 1023, 2047, 4095 and 5000 bars, and then no more.
#[test]
fn a_buffer_grows_up_to_the_most_history_of_a_series() {
    let source = script("", "x = close * 2\nplot(x[bar_index])");
    let run = run_with(&source, &bars(6_000), &RunOptions::default());
    let error = &run.runtime_errors[0];
    assert_eq!(error.kind, RuntimeErrorKind::HistoryBufferLimitExceeded);
    assert_eq!(error.bar_index, Some(5_001));
    assert_eq!(
        error.message,
        "history offset 5001 exceeds the max_bars_back limit of 5000"
    );
    assert_eq!(run.plots[0].values.len(), 5_001);
    assert_plots(&source, &run, |_| Some(200.0));
}

#[test]
fn an_offset_past_every_buffer_names_the_most_history_of_its_series() {
    for (series, limit) in [
        ("close", 10_000usize),
        ("time", 10_000),
        ("volume", 5_000),
        ("hl2", 5_000),
        ("x", 5_000),
        ("(close * 2)", 5_000),
    ] {
        for arguments in ["", ", max_bars_back = 100", ", max_bars_back = 5000"] {
            for (offset, stops) in [(limit, false), (limit + 1, true)] {
                let body = format!(
                    "x = close * 2\nplot({series}[bar_index < 10040 ? 0 : {offset}] == {series}[{limit}] ? 1 : 0)"
                );
                let source = script(arguments, &body);
                let run = run_with(&source, &bars(10_050), &RunOptions::default());
                if stops {
                    let error = &run.runtime_errors[0];
                    assert_eq!(error.bar_index, Some(10_040), "{source}");
                    assert_eq!(
                        error.message,
                        format!(
                            "history offset {offset} exceeds the max_bars_back limit of {limit}"
                        ),
                        "{source}"
                    );
                } else {
                    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
                    let last = run.plots[0].values.last().unwrap();
                    assert_eq!(number(last), Some(1.0), "{source}");
                }
            }
        }
    }
}

#[test]
fn a_declared_length_is_a_minimum() {
    for declaration in ["indicator", "strategy"] {
        let source = format!(
            "//@version=6\n{declaration}(\"H\", max_bars_back = 100)\nx = close * 2\nplot(x[bar_index])\nplot(close[bar_index] * 2)\n"
        );
        assert_eq!(buffer(&source), 100);
        assert_plots(&source, &finish(&source, 300), |_| Some(200.0));
    }
}

#[test]
fn strategy_values_read_far_back() {
    let source = "//@version=6\nstrategy(\"S\")\nif bar_index == 10\n    strategy.entry(\"L\", strategy.long, qty = 3)\nplot(strategy.position_size[bar_index < 600 ? 0 : 580])\n";
    let run = finish(source, 700);
    // The entry fills on bar 11.
    assert_plots(source, &run, |bar| {
        let read = if bar < 600 { bar } else { bar - 580 };
        Some(if read < 11 { 0.0 } else { 3.0 })
    });
}

#[test]
fn a_constant_offset_counts_like_a_literal() {
    for offset in [
        "600",
        "LEN",
        "2 * 300",
        "LEN + 0",
        "600.9",
        "int(600.5)",
        "TYPED",
    ] {
        for target in ["x", "(close * 2)"] {
            let source = script(
                "",
                &format!(
                    "LEN = 600\nconst int TYPED = 600\nx = close * 2\nplot({target}[{offset}])"
                ),
            );
            assert_eq!(buffer(&source), 600, "{source}");
            assert_plots(&source, &finish(&source, 700), |bar| {
                bar.checked_sub(600).map(|back| 200.0 + 2.0 * back as f64)
            });
        }
    }
    for body in [
        // The bars of the run hold these.
        "LEN = 600\nplot(close[LEN])",
        // Not known before the run.
        "x = close * 2\nn = input.int(600)\nplot(x[n])",
        "x = close * 2\nLEN = -600\nplot(x[LEN])",
        "x = close * 2\nLEN = -0.5\nplot(x[LEN])",
        "x = close * 2\nLEN = 10\nplot(x[LEN])",
        // No buffer holds it.
        "x = close * 2\nLEN = 5001\nplot(x[LEN])",
        "x = close * 2\nLEN = 1e300\nplot(x[LEN])",
        "x = close * 2\nLEN = 4294967296\nplot(x[LEN])",
    ] {
        let source = script("", body);
        assert_eq!(buffer(&source), 500, "{source}");
    }
    let source = script("", "x = close * 2\nconst int N = 5001\nplot(x[N])");
    let run = run_with(&source, &bars(20), &RunOptions::default());
    assert_eq!(
        run.runtime_errors[0].message,
        "history offset 5001 exceeds the max_bars_back limit of 5000"
    );

    // A read that never happens may still raise the buffer. The result is the same.
    let source = script(
        "",
        "x = close * 2\nLEN = 600\ny = 0.0\nif bar_index < 0\n    y := x[LEN]\nplot(x[bar_index % 3])",
    );
    assert_eq!(buffer(&source), 600);
    assert_plots(&source, &finish(&source, 700), |bar| {
        Some(2.0 * (100 + bar - bar % 3) as f64)
    });
}

/// Every output of a run that starts again, against the same script with the
/// larger buffer from the start.
#[test]
fn a_run_that_starts_again_leaves_nothing_behind() {
    let indicator = |arguments: &str| {
        script(
            arguments,
            "x = close * 2\nvar count = 0\ncount += 1\nvarip ticks = 0\nticks += 1\n\
             var kept = array.new_float()\nkept.push(close)\n\
             if bar_index % 100 == 0\n    log.info(str.tostring(bar_index))\n    alert(str.tostring(bar_index), alert.freq_all)\n    label.new(bar_index, high, str.tostring(count))\n\
             plot(x[bar_index])\nplot(count)\nplot(ticks)\nplot(kept.size())\nplot(math.random())\nplot(ta.ema(close, 9))\n\
             bgcolor(bar_index % 2 == 0 ? color.red : na)",
        )
    };
    let strategy = |arguments: &str| {
        format!(
            "//@version=6\nstrategy(\"S\"{arguments})\nx = close * 2\nif bar_index == 10\n    strategy.entry(\"L\", strategy.long)\nif bar_index == 20\n    strategy.close(\"L\")\nplot(x[bar_index])\nplot(strategy.closedtrades)\n"
        )
    };
    let outcome = |source: &str| {
        let result = compile(source, CompileOptions::default());
        let program = result.program.expect("compiles");
        let mut run = run_program(&program, &bars(1_500), &RunOptions::default());
        run.run_ms = None;
        run
    };
    for source in [&indicator as &dyn Fn(&str) -> String, &strategy] {
        // The default, written so that every source location stays the same.
        let grown = outcome(&source(", max_bars_back =  500"));
        let declared = outcome(&source(", max_bars_back = 2047"));
        assert!(
            grown.runtime_errors.is_empty(),
            "{:?}",
            grown.runtime_errors
        );
        assert_eq!(
            serde_json::to_value(&grown).unwrap(),
            serde_json::to_value(&declared).unwrap()
        );
    }
    let run = outcome(&indicator(""));
    let messages: Vec<_> = run.logs.iter().map(|log| log.message.clone()).collect();
    let expected: Vec<_> = (0..15).map(|step| (step * 100).to_string()).collect();
    assert_eq!(messages, expected);
    let alerts: Vec<_> = run
        .alerts
        .iter()
        .map(|alert| alert.message.clone())
        .collect();
    assert_eq!(alerts, expected);
    assert_eq!(run.drawings.labels.len(), 15);
    for plot in &run.plots[1..4] {
        assert_eq!(number(&plot.values[1_499]), Some(1_500.0));
    }
    let run = outcome(&strategy(""));
    assert_eq!(run.strategy.expect("strategy").closed_trades, 1);
}

/// The least limit under which a run finishes, by bisection.
fn least(finishes: impl Fn(usize) -> bool) -> usize {
    let (mut short, mut enough) = (0, 1 << 30);
    while enough - short > 1 {
        let limit = usize::midpoint(short, enough);
        if finishes(limit) {
            enough = limit;
        } else {
            short = limit;
        }
    }
    enough
}

/// The instructions that a script needs.
fn cost(source: &str, data: &MarketData) -> usize {
    least(|limit| {
        let options = RunOptions {
            max_instructions_per_run: limit as u64,
            ..RunOptions::default()
        };
        let run = run_with(source, data, &options);
        run.runtime_errors.is_empty()
    })
}

/// The limit of a run is a limit of all its work. A run that starts again on
/// its first bar needs the work of the declared run and less than one bar more.
#[test]
fn a_run_that_starts_again_shares_its_instruction_limit() {
    let data = bars(50);
    let body = "x = close * 2\nn = input.int(600)\nplot(x[n])";
    let grown = script("", body);
    let declared = script(", max_bars_back = 1023", body);
    let whole = cost(&declared, &data);
    let bar = whole / 50;
    let needed = cost(&grown, &data);
    assert!(
        needed > whole && needed < whole + bar,
        "{needed}, {whole}, {bar}"
    );
    let options = RunOptions {
        max_instructions_per_run: whole as u64,
        ..RunOptions::default()
    };
    let run = run_with(&grown, &data, &options);
    assert_eq!(
        run.runtime_errors[0].kind,
        RuntimeErrorKind::RunInstructionLimitExceeded
    );
}

/// The limit of text begins anew: the strings of an earlier start do not count.
#[test]
fn a_run_that_starts_again_does_not_count_its_earlier_text() {
    let body = "x = str.tostring(close * 2)\nplot(str.tonumber(x[bar_index]))";
    let grown = script("", body);
    let declared = script(", max_bars_back = 2047", body);
    let data = bars(1_100);
    let run = |source: &str, limit: usize| {
        let options = RunOptions {
            max_string_bytes_per_run: limit,
            ..RunOptions::default()
        };
        run_with(source, &data, &options)
    };
    let limit = least(|limit| run(&declared, limit).runtime_errors.is_empty());
    assert_plots(&grown, &run(&grown, limit), |_| Some(200.0));
    let error = &run(&grown, limit - 1).runtime_errors[0];
    assert_eq!(error.kind, RuntimeErrorKind::StringLimitExceeded);
}

#[test]
fn a_larger_buffer_stays_within_the_memory_limit() {
    let data = bars(3_000);
    let body = "x = close * 2\nplot(x[bar_index < 2900 ? 0 : 2000])";
    let (grown, declared) = (script("", body), script(", max_bars_back = 2047", body));
    let with = |source: &str, limit: usize| {
        let options = RunOptions {
            max_vm_bytes_per_run: limit,
            ..RunOptions::default()
        };
        run_with(source, &data, &options)
    };
    let enough = least(|limit| with(&declared, limit).runtime_errors.is_empty());
    let run = with(&grown, enough + 64);
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    let run = with(&grown, enough - 1024);
    assert_eq!(
        run.runtime_errors[0].kind,
        RuntimeErrorKind::VmMemoryLimitExceeded
    );
}

fn tick(bar: usize, close: f64, last: bool) -> Tick {
    Tick {
        bar_index: bar,
        time: bar as i64 * 60_000,
        open: close,
        high: close + 1.0,
        low: close - 1.0,
        close,
        volume: 1.0 + bar as f64,
        standard_ohlc: None,
        trading_day: None,
        is_bar_close: last,
        time_now: None,
    }
}

/// Two forming ticks and a closing one for each of the bars.
fn ticks(range: std::ops::Range<usize>) -> Vec<Tick> {
    range
        .flat_map(|bar| {
            let close = 100.0 + bar as f64;
            [
                tick(bar, 7.0, false),
                tick(bar, 8.0, false),
                tick(bar, close, true),
            ]
        })
        .collect()
}

/// The same live bars in one run and in a session. Both give one result.
fn live(source: &str, history: usize, to: usize) -> RunResult {
    let program = compile(source, CompileOptions::default())
        .program
        .expect("compiles");
    let ticks = ticks(history..to);
    let mut session = IncrementalSession::new(&program, &bars(history), &RunOptions::default())
        .expect("history finishes");
    let mut last = session.result();
    for tick in &ticks {
        last = session.advance(std::slice::from_ref(tick));
    }
    let failed = session.is_failed();
    let options = RunOptions {
        realtime: Some(RealtimeSim { ticks }),
        ..RunOptions::default()
    };
    let once = run_program(&program, &bars(history), &options);
    assert_eq!(once.runtime_errors, last.runtime_errors, "{source}");
    let committed = once.bars_executed as usize;
    for (one, other) in once.plots.iter().zip(&last.plots) {
        assert_eq!(
            one.values[..committed],
            other.values[..committed],
            "{source}"
        );
    }
    assert_eq!(once.logs, last.logs, "{source}");
    assert_eq!(failed, !once.runtime_errors.is_empty());
    once
}

#[test]
fn a_live_bar_keeps_the_buffer_that_history_settled() {
    let body = "x = close * 2\nplot(x[bar_index])";
    let run = live(&script("", body), 700, 1_024);
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    assert_eq!(run.plots[0].values.len(), 1_024);
    assert!(run.plots[0]
        .values
        .iter()
        .all(|value| number(value) == Some(200.0)));

    let run = live(&script("", body), 700, 1_026);
    let error = &run.runtime_errors[0];
    assert_eq!(error.kind, RuntimeErrorKind::HistoryBufferLimitExceeded);
    assert_eq!(error.bar_index, Some(1_024));
    assert_eq!(
        error.message,
        "history offset 1024 exceeds the max_bars_back limit of 1023, which the historical bars settled. It does not grow on a live bar: declare a larger max_bars_back"
    );
    let run = live(&script(", max_bars_back = 5000", body), 700, 1_026);
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    assert_eq!(number(&run.plots[0].values[1_025]), Some(200.0));

    // A read that only a live bar makes.
    let source = script("", "x = close * 2\nplot(barstate.isrealtime ? x[600] : 0)");
    assert!(
        live(&source, 700, 702).runtime_errors.is_empty(),
        "a literal counts"
    );
    let source = script(
        "",
        "x = close * 2\nn = input.int(600)\nplot(barstate.isrealtime ? x[n] : 0)",
    );
    let run = live(&source, 700, 702);
    assert_eq!(run.runtime_errors[0].bar_index, Some(700));
    assert!(
        run.runtime_errors[0]
            .message
            .contains("limit of 500, which"),
        "{:?}",
        run.runtime_errors
    );
    // Past every buffer, a larger declaration does not help.
    let source = script(
        "",
        "x = close * 2\nn = input.int(5001)\nplot(barstate.isrealtime ? x[n] : 0)",
    );
    assert_eq!(
        live(&source, 700, 702).runtime_errors[0].message,
        "history offset 5001 exceeds the max_bars_back limit of 5000"
    );
}

#[test]
fn live_bars_read_built_in_series_without_a_buffer() {
    let source = script("", "plot(close[bar_index])\nplot(close[input.int(600)])");
    let run = live(&source, 1_020, 1_030);
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    for bar in 1_020..1_030 {
        assert_eq!(number(&run.plots[0].values[bar]), Some(100.0));
        assert_eq!(
            number(&run.plots[1].values[bar]),
            Some(100.0 + (bar - 600) as f64)
        );
    }
}

/// The first historical bar settles the buffer, although the bar it asks for
/// comes only with the live ones.
#[test]
fn a_short_history_settles_the_buffer_for_live_bars() {
    let source = script("", "x = close * 2\nn = input.int(600)\nplot(x[n])");
    let run = live(&source, 20, 605);
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    for (bar, value) in run.plots[0].values.iter().enumerate() {
        let expected = bar.checked_sub(600).map(|back| 200.0 + 2.0 * back as f64);
        assert_eq!(number(value), expected, "bar {bar}");
    }
}

fn request(expression: &str) -> String {
    format!("request.security(syminfo.tickerid, timeframe.period, {expression})")
}

#[test]
fn a_request_reads_as_far_back_as_the_chart() {
    let own = "f() =>\n    x = close * 2\n    x[bar_index]\n";
    for (body, value) in [
        (format!("plot({})", request("close[bar_index]")), 100.0),
        (format!("{own}plot({})", request("f()")), 200.0),
        (
            format!("plot({})", request("(close * 2)[bar_index]")),
            200.0,
        ),
    ] {
        let source = script("", &body);
        assert_plots(&source, &finish(&source, 1_100), |_| Some(value));
    }
    for (expression, factor) in [("close[n]", 1.0), ("(close * 2)[n]", 2.0)] {
        let source = script(
            "",
            &format!("n = input.int(600)\nplot({})", request(expression)),
        );
        assert_plots(&source, &finish(&source, 700), |bar| {
            bar.checked_sub(600)
                .map(|back| factor * (100.0 + back as f64))
        });
    }
    // Two timeframes of one program, which need different buffers.
    let source = script(
        "",
        &format!(
            "{own}plot(request.security(syminfo.tickerid, \"2\", f()))\nplot({})\nplot(request.security(syminfo.tickerid, \"3\", f()))",
            request("f()")
        ),
    );
    let run = finish(&source, 3_000);
    let values: Vec<_> = (run.plots.iter())
        .map(|plot| number(&plot.values[2_999]))
        .collect();
    // The first requested bar closes with chart bar 1, 0 and 2.
    assert_eq!(values, [Some(202.0), Some(200.0), Some(204.0)]);
}

/// The tree of a requested expression reads a constant offset without a limit.
/// The same offset from an input, or in a program, stops at the limit.
#[test]
fn a_constant_name_in_a_requested_expression_has_no_limit() {
    let data = bars(10_050);
    for (series, limit, value) in [
        ("close", 10_000, 100.0),
        ("volume", 5_000, 1.0),
        ("(close * 2)", 5_000, 200.0),
    ] {
        let past = limit + 1;
        let read = request(&format!("{series}[n]"));
        for constant in [format!("{past}"), format!("{limit} + 1")] {
            let source = script("", &format!("n = {constant}\nplot({read})"));
            let run = run_with(&source, &data, &RunOptions::default());
            assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
            let factor = if series == "(close * 2)" { 2.0 } else { 1.0 };
            assert_plots(&source, &run, |bar| {
                (bar.checked_sub(past)).map(|back| value + factor * back as f64)
            });
        }
        let program = format!(
            "n = {past}\nf() =>\n    x = 0.0\n    x := {series}[n]\n    x\nplot({})",
            request("f()")
        );
        for body in [format!("n = input.int({past})\nplot({read})"), program] {
            let source = script("", &body);
            let run = run_with(&source, &data, &RunOptions::default());
            let message = &run.runtime_errors[0].message;
            let expected =
                format!("history offset {past} exceeds the max_bars_back limit of {limit}");
            assert!(message.ends_with(&expected), "{source}\n{message}");
        }
    }
}

/// A program that starts again has on the chart's bar what it would have with
/// the larger buffer from the start: the limit of a bar and the text it made
/// do not count what it gave up.
#[test]
fn a_request_that_starts_again_keeps_the_limits_of_its_bar() {
    let body = |text: &str| {
        format!(
            "f() =>\n    x = close * 2\n    s = 0.0\n    for i = 0 to 40\n        s += i\n    t = {text}\n    x[bar_index] + s + str.length(t)\nplot({})",
            request("f()")
        )
    };
    let body = body("str.tostring(close) + \"abcdefgh\"");
    let grown = script("", &body);
    let declared = script(", max_bars_back = 2047", &body);
    let data = bars(1_100);
    let per_bar = |options: &mut RunOptions, limit: usize| {
        options.max_instructions_per_bar = limit as u64;
    };
    let strings = |options: &mut RunOptions, limit: usize| {
        options.max_string_bytes_per_run = limit;
    };
    for change in [&per_bar as &dyn Fn(&mut RunOptions, usize), &strings] {
        let limit = least(|limit| {
            let mut options = RunOptions::default();
            change(&mut options, limit);
            let run = run_with(&declared, &data, &options);
            run.runtime_errors.is_empty()
        });
        for (limit, finishes) in [(limit, true), (limit - 1, false)] {
            let mut options = RunOptions::default();
            change(&mut options, limit);
            let one = run_with(&grown, &data, &options);
            let other = run_with(&declared, &data, &options);
            assert_eq!(one.runtime_errors.is_empty(), finishes, "{limit}");
            assert_eq!(one.plots, other.plots);
            assert_eq!(
                one.runtime_errors.first().map(|error| error.kind),
                other.runtime_errors.first().map(|error| error.kind)
            );
        }
    }
    // The run as a whole counts it.
    let short = bars(700);
    assert!(cost(&grown, &short) > cost(&declared, &short));
}

/// A request runs over its own bars, so it can start again on a live bar too.
#[test]
fn a_request_grows_its_buffer_on_a_live_bar() {
    let source = script(
        "",
        &format!(
            "f() =>\n    x = close * 2\n    x[bar_index]\nplot({})",
            request("f()")
        ),
    );
    let run = live(&source, 498, 504);
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    assert_eq!(run.plots[0].values.len(), 504);
    assert!(run.plots[0]
        .values
        .iter()
        .all(|value| number(value) == Some(200.0)));
}

/// Each start of the script begins with the declared buffers of its requests.
#[test]
fn the_chart_and_a_request_can_both_start_again() {
    let source = script(
        "",
        &format!(
            "f() =>\n    x = close * 2\n    x[bar_index]\ny = close * 3\nplot({} + y[bar_index])",
            request("f()")
        ),
    );
    assert_plots(&source, &finish(&source, 3_000), |_| Some(500.0));
}

/// The compiled program does not change when a run grows its buffers.
#[test]
fn a_prepared_program_starts_each_run_with_its_own_buffer() {
    let source = script("", "x = close * 2\nn = input.int(1)\nplot(x[n])");
    let program = compile(&source, CompileOptions::default())
        .program
        .expect("compiles");
    let read = serde_json::from_str(&program.to_json()).unwrap();
    for program in [program, read] {
        assert_eq!(program.metadata.max_bars_back, 500);
        let prepared = PreparedProgram::new(program).expect("valid");
        for offset in [1usize, 600, 600, 2_500, 1] {
            let options = RunOptions {
                inputs: [(0, InputValue::Int(offset as i64))].into(),
                ..RunOptions::default()
            };
            let outcome = prepared.run_profiled(&bars(2_600), &options, None);
            assert!(
                outcome.runtime_errors.is_empty(),
                "{:?}",
                outcome.runtime_errors
            );
            for (bar, value) in outcome.plots[0].values.iter().enumerate() {
                let expected = bar.checked_sub(offset);
                assert_eq!(
                    number(value),
                    expected.map(|back| 200.0 + 2.0 * back as f64),
                    "{offset}, bar {bar}"
                );
            }
        }
    }
}

/// An indicator length from an input makes the run copy the program again.
#[test]
fn a_changed_indicator_length_survives_a_new_start() {
    let source = script(
        "",
        "n = input.int(5)\nx = close * 2\nplot(ta.sma(close, n))\nplot(x[bar_index])",
    );
    let options = RunOptions {
        inputs: [(0, InputValue::Int(11))].into(),
        ..RunOptions::default()
    };
    let run = run_with(&source, &bars(700), &options);
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    // The mean of the last 11 closes is the close 5 bars back.
    assert_eq!(number(&run.plots[0].values[699]), Some(100.0 + 694.0));
    assert_eq!(number(&run.plots[1].values[699]), Some(200.0));
}

/// The profile counts the run that gives the result.
#[test]
fn a_profile_covers_the_last_start() {
    let source = script("", "x = close * 2\nplot(x[bar_index])");
    let options = RunOptions {
        profile: true,
        ..RunOptions::default()
    };
    let run = run_with(&source, &bars(700), &options);
    let profile = run.profile.expect("profile");
    assert_eq!(profile.count.iter().copied().fold(0.0, f64::max), 700.0);
}
