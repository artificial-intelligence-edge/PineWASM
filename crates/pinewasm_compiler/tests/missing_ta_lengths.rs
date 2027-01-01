//! A window length that is `na` on a bar gives `na` on that bar. A pivot width
//! that is `na` counts as 0. The run goes on, and the source of the bar stays
//! in the window.
//!
//! The expected values come from the definitions of the functions, worked out
//! here over plain lists of observations.

use pinewasm_compiler::{
    compile, compile_and_run, compile_and_run_with_libraries, CompileOptions, IncrementalSession,
    InputValue, MarketData, RunOptions, RunResult, RuntimeErrorKind, Tick, Value,
};
use std::collections::HashMap;

const BARS: usize = 90;

fn market() -> MarketData {
    let close: Vec<f64> = (0..BARS)
        .map(|i| (i * 7 % 11 + i * i % 5 + 1) as f64)
        .collect();
    MarketData {
        open: close.iter().map(|x| x - 0.5).collect(),
        high: close.iter().map(|x| x + 1.0).collect(),
        low: close.iter().map(|x| x - 1.0).collect(),
        volume: (0..BARS).map(|i| (i % 4 + 1) as f64).collect(),
        time: (0..BARS)
            .map(|i| 1_704_067_200_000 + i as i64 * 300_000)
            .collect(),
        timeframe: "5".into(),
        close,
        ..MarketData::default()
    }
}

/// The length on a bar: missing on the first three bars, on every seventh bar
/// and on a long run of bars.
fn length(bar: usize) -> Option<usize> {
    let missing = bar < 3 || bar % 7 == 5 || (40..52).contains(&bar);
    (!missing).then_some(bar % 4 + 1)
}

const LENGTH: &str = "int n = bar_index < 3 or bar_index % 7 == 5 or \
                      (bar_index >= 40 and bar_index < 52) ? na : bar_index % 4 + 1\n";

/// The source: close, but missing on every ninth bar.
const SOURCE: &str = "float x = bar_index % 9 == 4 ? na : close\n";

/// Bars on which a guarded call runs.
fn runs(bar: usize) -> bool {
    bar % 5 != 2
}

const CALLS: [&str; 17] = [
    "ta.sma(x, n)",
    "ta.wma(x, n)",
    "ta.vwma(x, n)",
    "ta.highest(x, n)",
    "ta.lowest(x, n)",
    "ta.highest(n)",
    "ta.lowest(n)",
    "ta.median(x, n)",
    "ta.mode(x, n)",
    "ta.range(x, n)",
    "ta.change(x, n)",
    "ta.mom(x, n)",
    "ta.roc(x, n)",
    "ta.pivothigh(x, n, 1)",
    "ta.pivotlow(x, 1, n)",
    "ta.pivothigh(n, n)",
    "ta.pivotlow(n, n)",
];

fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len() as f64
}

/// What `call` gives on every bar. With `guarded`, it runs on some bars only.
fn expected(
    call: &str,
    data: &MarketData,
    guarded: bool,
    length: impl Fn(usize) -> Option<usize>,
) -> Vec<Option<f64>> {
    // One entry for each bar the call ran on: the bar, the source, the volume.
    let mut ran: Vec<(usize, Option<f64>, f64)> = Vec::new();
    (0..BARS)
        .map(|bar| {
            if guarded && !runs(bar) {
                return None;
            }
            let lane = match call {
                "ta.highest(n)" | "ta.pivothigh(n, n)" => Some(data.high[bar]),
                "ta.lowest(n)" | "ta.pivotlow(n, n)" => Some(data.low[bar]),
                _ => (bar % 9 != 4).then_some(data.close[bar]),
            };
            ran.push((bar, lane, data.volume[bar]));
            let n = if call.contains("pivot") {
                length(bar).unwrap_or(0)
            } else {
                length(bar)?
            };
            let (left, right) = match call {
                "ta.pivothigh(x, n, 1)" => (n, 1),
                "ta.pivotlow(x, 1, n)" => (1, n),
                _ => (n, n),
            };
            let present: Vec<(usize, f64)> = ran
                .iter()
                .filter_map(|(bar, value, _)| value.map(|value| (*bar, value)))
                .collect();
            let newest = |count: usize| -> Option<Vec<f64>> {
                let start = present.len().checked_sub(count)?;
                Some(present[start..].iter().map(|(_, value)| *value).collect())
            };
            let most = |values: &[f64], high: bool| {
                values
                    .iter()
                    .copied()
                    .reduce(|a, b| if high { a.max(b) } else { a.min(b) })
            };
            let name = &call[3..call.find('(').unwrap()];
            match name {
                "sma" => newest(n).map(|window| mean(&window)),
                "wma" => newest(n).map(|window| {
                    let sum: f64 = (1..).zip(&window).map(|(w, x)| f64::from(w) * x).sum();
                    sum / (n * (n + 1) / 2) as f64
                }),
                "vwma" => {
                    let weighted: Vec<f64> = ran
                        .iter()
                        .filter_map(|(_, value, volume)| value.map(|value| value * volume))
                        .collect();
                    let volumes: Vec<f64> = ran.iter().map(|(.., volume)| *volume).collect();
                    let tail = |values: &[f64]| {
                        let start = values.len().checked_sub(n)?;
                        Some(mean(&values[start..]))
                    };
                    Some(tail(&weighted)? / tail(&volumes)?)
                }
                "highest" | "lowest" => {
                    if bar + 1 < n {
                        return None;
                    }
                    most(&newest(n.min(present.len()))?, name == "highest")
                }
                "median" => newest(n).map(|mut window| {
                    window.sort_by(f64::total_cmp);
                    f64::midpoint(window[(n - 1) / 2], window[n / 2])
                }),
                "mode" => newest(n).map(|window| {
                    let count = |x: f64| window.iter().filter(|y| **y == x).count();
                    let top = window.iter().map(|x| count(*x)).max().unwrap();
                    window
                        .iter()
                        .copied()
                        .filter(|x| count(*x) == top)
                        .reduce(f64::min)
                        .unwrap()
                }),
                "range" => newest(n)
                    .map(|window| most(&window, true).unwrap() - most(&window, false).unwrap()),
                "change" => {
                    // Chart bars. A bar on which the call did not run is a gap.
                    let past = bar.checked_sub(n)?;
                    let (_, past, _) = ran.iter().find(|(bar, ..)| *bar == past)?;
                    Some(lane? - (*past)?)
                }
                "mom" | "roc" => {
                    let past = ran[(ran.len() - 1).checked_sub(n)?].1?;
                    let delta = lane? - past;
                    Some(if name == "roc" {
                        100.0 * delta / past
                    } else {
                        delta
                    })
                }
                _ => {
                    let high = name == "pivothigh";
                    if bar < left + right {
                        return None;
                    }
                    let start = present.len().saturating_sub(left + right + 1);
                    let window = &present[start..];
                    let values: Vec<f64> = window.iter().map(|(_, value)| *value).collect();
                    let best = most(&values, high)?;
                    let (at, _) = window.iter().rev().find(|(_, value)| *value == best)?;
                    (*at == bar - right).then_some(best)
                }
            }
        })
        .collect()
}

fn run(source: &str, data: &MarketData, options: &RunOptions) -> RunResult {
    let result = compile_and_run(source, data, CompileOptions::default(), options);
    let compiled = result.compile.as_ref().expect("a compile result");
    assert!(compiled.success, "{source}\n{:?}", result.diagnostics);
    result
}

fn completed(source: &str, data: &MarketData) -> RunResult {
    let result = run(source, data, &RunOptions::default());
    assert!(
        result.runtime_errors.is_empty(),
        "{source}\n{:?}",
        result.runtime_errors
    );
    result
}

fn numbers(values: &[Value]) -> Vec<Option<f64>> {
    values
        .iter()
        .map(|value| match value {
            Value::Na => None,
            Value::Float(value) => Some(*value),
            Value::Int(value) => Some(*value as f64),
            other => panic!("unexpected plot value {other:?}"),
        })
        .collect()
}

fn assert_close(actual: &[Option<f64>], expected: &[Option<f64>], context: &str) {
    assert_eq!(actual.len(), expected.len(), "{context}");
    for (bar, pair) in actual.iter().zip(expected).enumerate() {
        match pair {
            (None, None) => {}
            (Some(a), Some(b)) if (a - b).abs() < 1e-9 => {}
            _ => panic!(
                "{context}: bar {bar}: got {:?}, expected {:?}",
                pair.0, pair.1
            ),
        }
    }
}

#[test]
fn a_missing_length_gives_na_and_keeps_the_source_in_the_window() {
    let data = market();
    for call in CALLS {
        for guarded in [false, true] {
            let body = if guarded {
                format!("plot(bar_index % 5 != 2 ? {call} : na)\n")
            } else {
                format!("plot({call})\n")
            };
            let source = format!("//@version=6\nindicator(\"T\")\n{SOURCE}{LENGTH}{body}");
            let want = expected(call, &data, guarded, length);
            let found = want.iter().flatten().count();
            assert!(found >= 5, "{call}: {found} values test too little");
            let got = numbers(&completed(&source, &data).plots[0].values);
            assert_close(&got, &want, &source);
        }
    }
}

/// Widths and sources written out, with the pivots worked out by hand.
#[test]
fn a_missing_pivot_width_counts_as_zero() {
    let price = [4.0, 2.0, 5.0, 9.0, 6.0, 3.0, 7.0, 8.0, 7.5, 1.0, 2.0, 3.0];
    let data = MarketData {
        open: price.to_vec(),
        high: price.to_vec(),
        low: price.to_vec(),
        close: price.to_vec(),
        volume: vec![1.0; price.len()],
        time: (0..price.len() as i64).map(|i| i * 300_000).collect(),
        timeframe: "5".into(),
        ..MarketData::default()
    };
    let at = |found: &[(usize, f64)]| {
        let mut values = vec![None; price.len()];
        for (bar, value) in found {
            values[*bar] = Some(*value);
        }
        values
    };
    for (widths, call, want) in [
        // Both are missing on the first four bars, then both are 3. The pivot
        // on bar 3 needs the sources of the bars without a width.
        (
            "int n = bar_index < 4 ? na : 3",
            "ta.pivothigh(n, n)",
            at(&[(0, 4.0), (1, 2.0), (2, 5.0), (3, 9.0), (6, 9.0), (10, 8.0)]),
        ),
        // Only the newer side: a bar above the next two bars.
        (
            "int n = bar_index < 99 ? na : 3",
            "ta.pivothigh(close, n, 2)",
            at(&[(5, 9.0), (9, 8.0), (10, 7.5)]),
        ),
        // Only the older side: the bar is the lowest of the last three.
        (
            "int n = bar_index < 99 ? na : 3",
            "ta.pivotlow(close, 2, n)",
            at(&[(5, 3.0), (9, 1.0)]),
        ),
        // A missing source is still missing.
        (
            "int n = na",
            "ta.pivotlow(bar_index == 1 ? na : close, n, n)",
            (0..price.len())
                .map(|bar| (bar != 1).then_some(price[bar]))
                .collect(),
        ),
        // The guard that the docs name for a bar without a pivot.
        (
            "int n = bar_index < 2 ? na : 1",
            "na(n) ? na : ta.pivothigh(n, n)",
            at(&[(4, 9.0), (8, 8.0)]),
        ),
        // A calculation that overflows is missing too.
        (
            "int n = (bar_index + 2) * 9223372036854775807",
            "ta.pivothigh(n, n)",
            price.iter().copied().map(Some).collect(),
        ),
    ] {
        let source = format!("//@version=6\nindicator(\"T\")\n{widths}\nplot({call})\n");
        let got = numbers(&completed(&source, &data).plots[0].values);
        assert_eq!(got, want, "{source}");
    }
}

/// The same lengths through an input, a parameter, a field, a library, a
/// request and a prepared call in a block.
#[test]
fn a_missing_length_is_read_the_same_way_everywhere() {
    let data = market();
    let library = (
        "me/Windows/1".to_owned(),
        "//@version=6\nlibrary(\"Windows\")\nexport f(series float x, series int n) => CALL\n",
    );
    for call in CALLS {
        for body in [
            format!("k = input.int(1)\nint m = n * k\nf(series int n) => {call}\nplot(f(m))\n"),
            format!("method f(int n) => {call}\nplot(n.f())\n"),
            format!(
                "type T\n    int n = na\nt = T.new()\nt.n := n\nplot({})\n",
                call.replace("n)", "t.n)").replace("n, ", "t.n, ")
            ),
            format!("f(float w) =>\n    int n = math.round(w)\n    {call}\nplot(f(n * 1.0))\n"),
            format!("float y = na\nif bar_index >= 0\n    y := {call}\nplot(y)\n"),
            format!("plot(request.security(syminfo.tickerid, timeframe.period, {call}))\n"),
            "import me/Windows/1 as w\nplot(w.f(x, n))\n".to_owned(),
        ] {
            let source = format!("//@version=6\nindicator(\"T\")\n{SOURCE}{LENGTH}{body}");
            let libraries = [(library.0.clone(), library.1.replace("CALL", call))];
            let result = compile_and_run_with_libraries(
                &source,
                &libraries,
                &data,
                CompileOptions::default(),
                &RunOptions::default(),
            );
            assert!(
                result.compile.as_ref().is_some_and(|c| c.success)
                    && result.runtime_errors.is_empty(),
                "{source}\n{:?}\n{:?}",
                result.diagnostics,
                result.runtime_errors
            );
            let got = numbers(&result.plots[0].values);
            assert_close(
                &got,
                &expected(call, &data, false, length),
                &format!("{call}\n{source}"),
            );
        }
    }
}

/// An int and a bool source of `ta.change` keep their types: `na` for an int,
/// `false` for a bool.
#[test]
fn a_typed_change_without_a_length_is_na_or_false() {
    let source = format!(
        "//@version=6\nindicator(\"T\")\n{LENGTH}int d = ta.change(bar_index * bar_index, n)\n\
         bool b = ta.change(bar_index % 3 == 0, n)\nplot(d)\nplot(b ? 1 : 0)\n"
    );
    let result = completed(&source, &market());
    let (ints, bools) = (
        numbers(&result.plots[0].values),
        numbers(&result.plots[1].values),
    );
    for bar in 0..BARS {
        let past = length(bar).and_then(|n| bar.checked_sub(n));
        let delta = past.map(|past| (bar * bar - past * past) as f64);
        assert_eq!(ints[bar], delta, "bar {bar}");
        let changed = past.is_some_and(|past| (bar % 3 == 0) != (past % 3 == 0));
        assert_eq!(bools[bar], Some(f64::from(u8::from(changed))), "bar {bar}");
    }
}

/// Each iteration replaces the bar's observation, also one without a length.
#[test]
fn a_missing_length_in_a_loop_records_the_bar_once() {
    let data = market();
    for (call, last) in [
        ("ta.sma(close + i, n)", "ta.sma(close + 2, 3)"),
        ("ta.wma(close + i, n)", "ta.wma(close + 2, 3)"),
        ("ta.highest(close + i, n)", "ta.highest(close + 2, 3)"),
        ("ta.lowest(close + i, n)", "ta.lowest(close + 2, 3)"),
        ("ta.change(close + i, n)", "ta.change(close + 2, 3)"),
    ] {
        // The length is missing in the iteration `gone`, and on every fourth
        // bar in the last one.
        for gone in 0..3 {
            let source = format!(
                "//@version=6\nindicator(\"T\")\nfloat y = na\nfor i = 0 to 2\n    \
                 int n = i == {gone} or (i == 2 and bar_index % 4 == 1) ? na : 3\n    \
                 y := {call}\nplot(y)\nplot({last})\n"
            );
            let result = completed(&source, &data);
            let (got, mut want) = (
                numbers(&result.plots[0].values),
                numbers(&result.plots[1].values),
            );
            for (bar, want) in want.iter_mut().enumerate() {
                if gone == 2 || bar % 4 == 1 {
                    *want = None;
                }
            }
            assert_close(&got, &want, &source);
        }
    }
}

/// The result on a live bar depends on its last tick only.
#[test]
fn live_ticks_replace_a_bar_without_a_length() {
    let data = market();
    let history = 30;
    let mut source = format!(
        "//@version=6\nindicator(\"T\")\n{SOURCE}\
         int n = volume == 77 ? na : bar_index % 4 + 1\n"
    );
    for call in CALLS {
        source.push_str(&format!("plot({call})\n"));
    }
    // The closing tick of every third bar has no length, and the tick before
    // the closing one of every other bar has none.
    let mut closed = data.clone();
    for bar in history..BARS {
        if bar % 3 == 0 {
            closed.volume[bar] = 77.0;
        }
    }
    let mut start = data.clone();
    for lane in [
        &mut start.open,
        &mut start.high,
        &mut start.low,
        &mut start.close,
        &mut start.volume,
    ] {
        lane.truncate(history);
    }
    start.time.truncate(history);
    let program = compile(&source, CompileOptions::default())
        .program
        .expect("a compiled program");
    let mut session =
        IncrementalSession::new(&program, &start, &RunOptions::default()).expect("a session");
    let whole = completed(&source, &closed);
    for bar in history..BARS {
        for (add, volume, is_bar_close) in [
            (5.0, 2.0, false),
            (-3.0, 77.0, false),
            (0.0, closed.volume[bar], true),
        ] {
            let live = session.advance(&[Tick {
                bar_index: bar,
                open: data.open[bar],
                high: data.high[bar] + add,
                low: data.low[bar] + add,
                close: data.close[bar] + add,
                volume,
                time: data.time[bar],
                trading_day: None,
                is_bar_close,
            }]);
            assert!(live.runtime_errors.is_empty(), "{:?}", live.runtime_errors);
            for (index, call) in CALLS.iter().enumerate() {
                let value = live.plots[index].values.last().unwrap();
                if volume == 77.0 {
                    // Both widths count as 0, so the bar is its own pivot.
                    let missing = match *call {
                        "ta.pivothigh(n, n)" => Some(Value::Float(data.high[bar] + add)),
                        "ta.pivotlow(n, n)" => Some(Value::Float(data.low[bar] + add)),
                        _ => (!call.contains("pivot")).then_some(Value::Na),
                    };
                    if let Some(missing) = missing {
                        assert_eq!(*value, missing, "{call} on bar {bar}");
                    }
                }
                if is_bar_close {
                    assert_eq!(
                        *value, whole.plots[index].values[bar],
                        "{call} on bar {bar}"
                    );
                }
            }
        }
    }
}

/// A `simple` value can be missing for the whole run. The functions that take
/// a length of each bar give `na` on every bar, and the widths of a pivot count
/// as 0 on every bar. `ta.ema` needs one length for
/// the run, so it stops, as for 0.
#[test]
fn a_simple_length_can_be_missing_for_the_whole_run() {
    let data = market();
    for call in CALLS {
        let source = format!(
            "//@version=6\nindicator(\"T\")\n{SOURCE}\
             simple int n = timeframe.isdaily ? 5 : na\nplot({call})\n"
        );
        let values = numbers(&completed(&source, &data).plots[0].values);
        assert_close(&values, &expected(call, &data, false, |_| None), call);
    }
    let source = "//@version=6\nindicator(\"T\")\n\
                  simple int n = timeframe.isdaily ? 5 : na\nplot(ta.ema(close, n))\n";
    let result = run(source, &data, &RunOptions::default());
    assert_eq!(result.runtime_errors.len(), 1);
    assert_eq!(
        result.runtime_errors[0].kind,
        RuntimeErrorKind::InvalidTaLength
    );
}

/// Only `na` is a missing length. A number outside the range still stops the
/// run, also beside a missing width and where an input selects it, and a
/// literal `na` is still refused.
#[test]
fn a_length_outside_the_range_still_stops_the_run() {
    let data = market();
    for call in CALLS {
        let least = if call.contains("pivot") { "-1" } else { "0" };
        for illegal in [least, "-9", "100001"] {
            let source = format!(
                "//@version=6\nindicator(\"T\")\n{SOURCE}k = input.int(1)\n\
                 int n = bar_index < 4 ? na : bar_index == 6 ? {illegal} * k : 2\nplot({call})\n"
            );
            let error = &run(&source, &data, &RunOptions::default()).runtime_errors[0];
            assert_eq!(error.kind, RuntimeErrorKind::InvalidTaLength, "{source}");
            assert_eq!(error.bar_index, Some(6), "{source}");
        }
        let source = format!(
            "//@version=6\nindicator(\"T\")\n{SOURCE}plot({})\n",
            call.replace("n)", "na)").replace("n, ", "na, ")
        );
        let refused = compile(&source, CompileOptions::default());
        assert!(!refused.success, "{source}");
    }
    for call in ["ta.pivothigh(close, n, m)", "ta.pivotlow(m, n)"] {
        let source = format!(
            "//@version=6\nindicator(\"T\")\nint n = bar_index > 2 ? na : 1\n\
             int m = bar_index > 2 ? -1 : 1\nplot({call})\n"
        );
        let error = &run(&source, &data, &RunOptions::default()).runtime_errors[0];
        assert_eq!(error.bar_index, Some(3), "{source}");
        assert!(error.message.contains("-1 is outside"), "{}", error.message);
    }
    // A selected input makes the length 0 on the first bar that has one.
    let source = format!(
        "//@version=6\nindicator(\"T\")\n{LENGTH}k = input.int(1)\nplot(ta.sma(close, n * k))\n"
    );
    let zero = RunOptions {
        inputs: HashMap::from([(0, InputValue::Int(0))]),
        ..RunOptions::default()
    };
    let error = &run(&source, &data, &zero).runtime_errors[0];
    assert_eq!(error.bar_index, Some(3));
}

/// A width worked out from averages that are missing on the first bars.
#[test]
fn a_pivot_width_can_follow_an_average_that_warms_up() {
    let source = "//@version=6\nindicator(\"T\")\n\
                  w = math.round(ta.atr(5) / ta.sma(ta.tr, 9) * 3)\n\
                  width = math.max(1, math.min(4, w))\nplot(ta.pivothigh(width, width))\n\
                  plot(width)\n";
    let data = market();
    let result = completed(source, &data);
    let (pivots, widths) = (
        numbers(&result.plots[0].values),
        numbers(&result.plots[1].values),
    );
    assert!(widths[0].is_none() && widths[20].is_some());
    let mut found = 0;
    for bar in 0..BARS {
        let width = widths[bar].unwrap_or(0.0) as usize;
        let want = bar.checked_sub(2 * width).and_then(|first| {
            let middle = data.high[bar - width];
            let older = data.high[first..bar - width].iter().all(|x| *x <= middle);
            let newer = data.high[bar - width + 1..=bar].iter().all(|x| *x < middle);
            (older && newer).then_some(middle)
        });
        found += usize::from(want.is_some() && widths[bar].is_some());
        assert_eq!(pivots[bar], want, "bar {bar}");
    }
    assert!(found >= 5, "{found} pivots");
}

/// A length that a selected input leaves without a value keeps its check, in a
/// skipped call too. The same value as the input's default gives `na`.
#[test]
fn a_selected_input_without_a_length_still_stops_the_run() {
    let data = market();
    let selected = RunOptions {
        inputs: HashMap::from([(0, InputValue::Int(0))]),
        ..RunOptions::default()
    };
    for call in ["ta.sma(close, 5 % m)", "ta.highest(5 % m)"] {
        for body in [
            format!("plot({call})\n"),
            format!("plot(bar_index > 2 ? {call} : na)\n"),
        ] {
            let source =
                |value| format!("//@version=6\nindicator(\"T\")\nm = input.int({value})\n{body}");
            let error = &run(&source(3), &data, &selected).runtime_errors[0];
            assert_eq!(error.kind, RuntimeErrorKind::InvalidTaLength, "{body}");
            assert!(error.message.contains("calculated length from inputs {0}"));
            let values = numbers(&completed(&source(0), &data).plots[0].values);
            assert_eq!(values, vec![None; BARS], "{body}");
        }
    }
    // Two fixed pivot widths keep the check. Beside a width of each bar, a
    // width from an input is read on each bar too, and counts as 0.
    let pivot = |right: &str| {
        format!(
            "//@version=6\nindicator(\"T\")\nm = input.int(3)\n\
             plot(ta.pivothigh(5 % m, {right}))\n"
        )
    };
    let error = &run(&pivot("0"), &data, &selected).runtime_errors[0];
    assert_eq!(error.kind, RuntimeErrorKind::InvalidTaLength);
    let result = run(&pivot("bar_index < 0 ? 1 : 0"), &data, &selected);
    assert!(result.runtime_errors.is_empty());
    let highs: Vec<_> = data.high.iter().copied().map(Some).collect();
    assert_eq!(numbers(&result.plots[0].values), highs);
}

/// The smallest budget for each bar that completes a run with this length.
fn least_budget(call: &str, length: &str, data: &MarketData) -> u64 {
    let source = format!(
        "//@version=6\nindicator(\"T\")\nint n = bar_index < 0 ? 7 : {length}\nplot({call})\n"
    );
    (1..1000)
        .find(|budget| {
            let options = RunOptions {
                max_instructions_per_bar: *budget,
                ..RunOptions::default()
            };
            let errors = run(&source, data, &options).runtime_errors;
            assert!(errors
                .iter()
                .all(|error| error.kind == RuntimeErrorKind::InstructionLimitExceeded));
            errors.is_empty()
        })
        .expect("a budget that is enough")
}

/// A window without a length costs one instruction: as much as a window of
/// length 1. A pivot without widths costs what one with both widths 0 does.
#[test]
fn a_missing_length_costs_as_much_as_the_smallest_one() {
    let data = market();
    for call in CALLS {
        let length = if call.contains("pivot") { "0" } else { "1" };
        let call = call.replace("x, 1, n", "x, n, n").replace("n, 1)", "n, n)");
        let call = call.replace("(x,", "(close,");
        assert_eq!(
            least_budget(&call, "na", &data),
            least_budget(&call, length, &data),
            "{call}"
        );
    }
}
