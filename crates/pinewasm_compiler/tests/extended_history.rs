//! `open`, `high`, `low`, `close` and `time` keep 10,000 bars of history and
//! every other series 5,000. The rule is the "Maximum bars back" section of
//! <https://www.tradingview.com/pine-script-docs/writing/limitations/>.

use pinewasm_compiler::{
    compile, compile_and_run, CompileOptions, Diagnostic, MarketData, RealtimeSim, RunOptions,
    RunResult, RuntimeErrorKind, Tick, Value,
};

const EXTENDED: [&str; 5] = ["open", "high", "low", "close", "time"];
const BOUNDARIES: [usize; 6] = [4_999, 5_000, 5_001, 9_999, 10_000, 10_001];

/// Bars whose series each name their own bar, so that a read of the wrong bar
/// or of the wrong series shows.
fn bars(count: usize) -> MarketData {
    let lane = |base: f64| (0..count).map(|bar| base + bar as f64).collect::<Vec<_>>();
    MarketData {
        open: lane(200_000.0),
        high: lane(400_000.0),
        low: lane(100_000.0),
        close: lane(300_000.0),
        volume: lane(1.0),
        time: (0..count).map(|bar| bar as i64 * 60_000).collect(),
        timeframe: "1".to_owned(),
        ..MarketData::default()
    }
}

fn value(series: &str, bar: usize) -> f64 {
    let bar = bar as f64;
    match series {
        "open" => 200_000.0 + bar,
        "high" => 400_000.0 + bar,
        "low" => 100_000.0 + bar,
        "close" => 300_000.0 + bar,
        "time" => bar * 60_000.0,
        other => panic!("{other}"),
    }
}

fn script(arguments: &str, body: &str) -> String {
    format!("//@version=6\nindicator(\"H\"{arguments})\n{body}\n")
}

fn codes(source: &str) -> Vec<String> {
    compile(source, CompileOptions::default())
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.is_error())
        .map(|diagnostic| diagnostic.code.clone().unwrap_or_default())
        .collect()
}

fn execute(source: &str, data: &MarketData, options: &RunOptions) -> RunResult {
    let run = compile_and_run(source, data, CompileOptions::default(), options);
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

#[test]
fn literal_offsets_reach_ten_thousand_bars_on_the_named_series_only() {
    for offset in BOUNDARIES {
        for series in EXTENDED {
            let expected: &[&str] = if offset <= 10_000 { &[] } else { &["E0233"] };
            for target in [series.to_owned(), format!("({series})")] {
                let source = script("", &format!("plot({target}[{offset}])"));
                assert_eq!(codes(&source), expected, "{source}");
            }
        }
        // Everything else keeps 5,000: other built-ins, a variable or a
        // parameter that holds one of the five, and any calculation.
        let expected: &[&str] = if offset <= 5_000 { &[] } else { &["E0233"] };
        for body in [
            format!("plot(volume[{offset}])"),
            format!("plot(hl2[{offset}])"),
            format!("plot(hlc3[{offset}])"),
            format!("plot(ohlc4[{offset}])"),
            format!("plot(hlcc4[{offset}])"),
            format!("plot(bar_index[{offset}])"),
            format!("plot(time_close[{offset}])"),
            format!("plot((close * 2)[{offset}])"),
            format!("plot((+close)[{offset}])"),
            format!("plot((close[0])[{offset}])"),
            format!("x = close\nplot(x[{offset}])"),
            format!("close = open\nplot(close[{offset}])"),
            format!("f(src) => src[{offset}]\nplot(f(close))"),
            format!("src = input.source(close)\nplot(src[{offset}])"),
        ] {
            let source = script("", &body);
            assert_eq!(codes(&source), expected, "{source}");
        }
    }
}

#[test]
fn the_error_names_the_limit_of_the_series_it_reads() {
    for (body, limit) in [
        ("plot(close[10001])", "10000"),
        ("plot(volume[10001])", "5000"),
    ] {
        let result = compile(&script("", body), CompileOptions::default());
        let error = &result.diagnostics[0];
        assert_eq!(
            error.message,
            format!("history offset 10001 exceeds the max_bars_back limit of {limit}")
        );
        assert!(error.labels[0].message.contains(limit), "{error:?}");
    }
}

#[test]
fn a_deep_literal_raises_the_ceiling_of_other_series_to_theirs() {
    for (offset, ceiling) in [
        (4_999, 4_999),
        (5_000, 5_000),
        (5_001, 5_000),
        (10_000, 5_000),
    ] {
        let source = script("", &format!("plot(close[{offset}])"));
        let program = compile(&source, CompileOptions::default()).program.unwrap();
        assert_eq!(program.metadata.max_bars_back, ceiling, "{offset}");
        // A read of the bars themselves needs no history slot.
        assert_eq!(program.history_depth(), 1, "{offset}");
    }
}

#[test]
fn deep_literals_read_the_right_bar_with_fewer_and_more_bars() {
    for count in [4_000, 10_000, 10_050] {
        let body: String = EXTENDED
            .iter()
            .flat_map(|series| {
                BOUNDARIES[..5]
                    .iter()
                    .map(move |offset| format!("plot({series}[{offset}])\n"))
            })
            .collect();
        let run = execute(&script("", &body), &bars(count), &RunOptions::default());
        assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
        let mut plots = run.plots.iter();
        for series in EXTENDED {
            for offset in &BOUNDARIES[..5] {
                let plot = plots.next().unwrap();
                assert_eq!(plot.values.len(), count);
                for (bar, read) in plot.values.iter().enumerate() {
                    let expected = bar.checked_sub(*offset).map(|back| value(series, back));
                    assert_eq!(number(read), expected, "{series}[{offset}] on bar {bar}");
                }
            }
        }
    }
}

/// An offset known only while the script runs. The named series answer up to
/// 10,000 bars and every other one up to 5,000, without a declaration.
#[test]
fn changing_offsets_reach_ten_thousand_bars_on_the_named_series_only() {
    const COUNT: usize = 10_050;
    let data = bars(COUNT);
    for offset in BOUNDARIES {
        for (target, limit) in EXTENDED.map(|series| (series, 10_000)).into_iter().chain([
            ("volume", 5_000),
            ("hl2", 5_000),
            ("(close * 2)", 5_000),
            ("copy", 5_000),
        ]) {
            let body = format!(
                "copy = close\noffset = bar_index < 10040 ? bar_index % 3 : {offset}\nplot({target}[offset])"
            );
            let run = execute(&script("", &body), &data, &RunOptions::default());
            if offset > limit {
                let error = &run.runtime_errors[0];
                assert_eq!(error.kind, RuntimeErrorKind::HistoryBufferLimitExceeded);
                assert_eq!(error.bar_index, Some(10_040), "{target}[{offset}]");
                assert_eq!(
                    error.message,
                    format!("history offset {offset} exceeds the max_bars_back limit of {limit}")
                );
            } else {
                assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
                if limit == 10_000 {
                    for bar in 10_040..COUNT {
                        assert_eq!(
                            number(&run.plots[0].values[bar]),
                            Some(value(target, bar - offset)),
                            "{target}[{offset}] on bar {bar}"
                        );
                    }
                }
            }
        }
    }
}

/// A fraction rounds down before the depth is checked, so 10,000.5 bars back is
/// still the deepest bar there is, and -0.5 is -1, a bar that does not exist.
#[test]
fn a_fractional_offset_rounds_down_on_the_named_series() {
    const COUNT: usize = 10_050;
    let data = bars(COUNT);
    for (offset, bars_back) in [
        ("9999.5", Some(9_999)),
        ("10000.5", Some(10_000)),
        ("-0.5", None),
    ] {
        for target in EXTENDED {
            for read in [
                format!("plot({target}[bar_index < 10040 ? 0 : {offset}])"),
                format!(
                    "n = input.float({offset})\nplot(request.security(syminfo.tickerid, \"1\", {target}[n]))"
                ),
            ] {
                let source = script(", max_bars_back = 5000", &read);
                let run = execute(&source, &data, &RunOptions::default());
                assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
                assert_eq!(
                    number(run.plots[0].values.last().unwrap()),
                    bars_back.map(|back| value(target, COUNT - 1 - back)),
                    "{source}"
                );
            }
        }
    }
}

/// What a script declares is the least it keeps. It does not bound a changing
/// offset, and it does not add to the most history that a series can have.
#[test]
fn a_declaration_does_not_change_how_far_a_changing_offset_reaches() {
    let data = bars(6_100);
    for (arguments, extra) in [
        ("", ""),
        (", max_bars_back = 0", ""),
        (", max_bars_back = 4999", ""),
        (", max_bars_back = 5000", ""),
        ("", "max_bars_back(close, 5000)\n"),
        ("", "plot(open[10000])\n"),
    ] {
        for (target, limit) in [("close", 10_000), ("copy", 5_000)] {
            let source = script(
                arguments,
                &format!("{extra}copy = close\nplot({target}[bar_index < 6050 ? 0 : 6000])"),
            );
            let run = execute(&source, &data, &RunOptions::default());
            if limit < 6_000 {
                assert_eq!(
                    run.runtime_errors[0].message,
                    format!("history offset 6000 exceeds the max_bars_back limit of {limit}"),
                    "{source}"
                );
            } else {
                assert!(run.runtime_errors.is_empty(), "{source}");
            }
        }
    }
}

#[test]
fn a_request_reads_the_same_depth() {
    let data = bars(10_050);
    let options = RunOptions::default();
    for offset in BOUNDARIES {
        // A literal in the requested expression.
        let request = |expression: &str| {
            format!("plot(request.security(syminfo.tickerid, \"1\", {expression}))")
        };
        let source = script("", &request(&format!("close[{offset}]")));
        if offset > 10_000 {
            assert_eq!(codes(&source), ["E0233"], "{source}");
        } else {
            let run = execute(&source, &data, &options);
            assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
            assert_eq!(
                number(run.plots[0].values.last().unwrap()),
                Some(value("close", 10_049 - offset)),
                "{source}"
            );
        }
        let source = script("", &request(&format!("(close * 2)[{offset}]")));
        let expected: &[&str] = if offset <= 5_000 { &[] } else { &["E0233"] };
        assert_eq!(codes(&source), expected, "{source}");

        // An offset from an input.
        for (target, limit) in [("close", 10_000), ("volume", 5_000), ("(close * 2)", 5_000)] {
            let source = script(
                "",
                &format!(
                    "n = input.int({offset})\n{}",
                    request(&format!("{target}[n]"))
                ),
            );
            let run = execute(&source, &data, &options);
            if offset > limit {
                assert_eq!(
                    run.runtime_errors[0].message,
                    format!("history offset {offset} exceeds the max_bars_back limit of {limit}"),
                    "{source}"
                );
            } else {
                assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
            }
        }
    }
}

/// Every tick of an open bar reads the same committed bar, and the bar being
/// revised is never the one read.
#[test]
fn realtime_ticks_read_committed_bars_at_full_depth() {
    const HISTORY: usize = 10_000;
    let tick = |bar: usize, close: f64, last: bool| Tick {
        bar_index: bar,
        time: bar as i64 * 60_000,
        open: value("open", bar),
        high: 900_000.0,
        low: 1.0,
        close,
        volume: 1.0,
        trading_day: None,
        time_now: None,
        is_bar_close: last,
        standard_ohlc: None,
    };
    let mut ticks = Vec::new();
    for bar in HISTORY..HISTORY + 3 {
        ticks.push(tick(bar, 7.0, false));
        ticks.push(tick(bar, 8.0, false));
        ticks.push(tick(bar, value("close", bar), true));
    }
    let options = RunOptions {
        realtime: Some(RealtimeSim { ticks }),
        ..RunOptions::default()
    };
    let source = script(
        "",
        "n = barstate.isrealtime ? 10000 : 0\nplot(close[10000])\nplot(close[n])\nif barstate.isrealtime\n    log.info(str.tostring(close[n]))",
    );
    let run = execute(&source, &bars(HISTORY), &options);
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    for bar in HISTORY..HISTORY + 3 {
        for plot in &run.plots {
            assert_eq!(
                number(&plot.values[bar]),
                Some(value("close", bar - 10_000)),
                "bar {bar}"
            );
        }
    }
    let logged: Vec<_> = run
        .logs
        .iter()
        .map(|entry| entry.message.as_str())
        .collect();
    assert_eq!(
        logged,
        [
            "300000", "300000", "300000", "300001", "300001", "300001", "300002", "300002",
            "300002"
        ]
    );
}

#[test]
fn a_zero_max_bars_back_asks_for_nothing_and_the_range_is_checked() {
    for declaration in ["indicator", "strategy"] {
        let source = |value: &str| {
            format!("//@version=6\n{declaration}(\"H\", max_bars_back = {value})\nplot(close[1])\n")
        };
        let program = compile(&source("0"), CompileOptions::default())
            .program
            .expect("zero is accepted");
        assert_eq!(program.metadata.max_bars_back, 500);
        for value in ["-1", "5001", "10000"] {
            assert_eq!(codes(&source(value)), ["E0219"], "{declaration} {value}");
        }
    }
    for series in ["close", "volume"] {
        for value in ["-1", "0", "5001", "10000"] {
            let source = script(
                "",
                &format!("max_bars_back({series}, {value})\nplot(close)"),
            );
            assert_eq!(codes(&source), ["E0219"], "{source}");
        }
    }
}
