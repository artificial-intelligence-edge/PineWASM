//! `request.security_lower_tf` with an expression that runs as a program of its own.
//!
//! The rows of all chart bars, one after the other, are the bars of one calculation. So
//! the values must be the ones that the same code plots on a chart of those bars. That
//! chart runs without a request, and most tests compare with it.

use pinewasm_compiler::{
    compile, compile_with_libraries, run_program, CompileOptions, Diagnostic, IncrementalSession,
    InputValue, MarketData, Program, RunOptions, RunResult, RuntimeError, RuntimeErrorKind, Tick,
    Value,
};
use pinewasm_csil::CsilInstr;

#[path = "support/indicators.rs"]
mod indicators;
use indicators::INDICATORS;

const PRICES: [&str; 9] = [
    "Open", "High", "Low", "Close", "Volume", "Hl2", "Hlc3", "Ohlc4", "Hlcc4",
];

/// The host's name for the values of `price`.
fn entry(price: &str) -> String {
    format!("security_lower_tf/syminfo.tickerid/5/{price}")
}

/// 480 five-minute bars, with rises and falls.
fn lower_chart() -> MarketData {
    let n = 480_usize;
    let close: Vec<f64> = (0..n)
        .map(|i| {
            let x = i as f64;
            100.0 + (x / 17.0).sin() * 9.0 + (x / 5.0).cos() * 2.5 + (i * 7 % 11) as f64 * 0.25
        })
        .collect();
    let open: Vec<f64> = (0..n)
        .map(|i| close[i.saturating_sub(1)] + (i * 5 % 7) as f64 * 0.125 - 0.375)
        .collect();
    let mut data = MarketData {
        high: (0..n).map(|i| open[i].max(close[i]) + 0.5).collect(),
        low: (0..n).map(|i| open[i].min(close[i]) - 0.5).collect(),
        volume: (0..n).map(|i| 1000.0 + (i * 37 % 101) as f64).collect(),
        timeframe: "5".into(),
        open,
        close,
        ..MarketData::default()
    };
    // A price can be missing on a bar.
    data.close[100] = f64::NAN;
    data.volume[200] = f64::NAN;
    data
}

/// How many of the 480 bars each hourly chart bar has: none, one, or many.
fn lengths() -> Vec<usize> {
    let mut lengths = vec![0, 0];
    let mut left = 480;
    for length in [12, 0, 7, 1, 20, 12, 3].into_iter().cycle() {
        let length = length.min(left);
        lengths.push(length);
        left -= length;
        if left == 0 {
            break;
        }
    }
    lengths.push(0);
    lengths
}

/// `lane`, cut into rows of these lengths.
fn rows(lane: &[f64], lengths: &[usize]) -> Vec<Vec<f64>> {
    let mut from = 0;
    let rows = lengths.iter().map(|length| {
        from += length;
        lane[from - length..from].to_vec()
    });
    rows.collect()
}

/// An hourly chart whose prices have nothing to do with the rows.
fn hourly(bars: usize) -> MarketData {
    MarketData {
        open: vec![5.0; bars],
        high: vec![9.0; bars],
        low: vec![1.0; bars],
        close: (0..bars).map(|bar| 5.0 + (bar % 3) as f64).collect(),
        volume: vec![3.0; bars],
        time: (0..bars).map(|bar| bar as i64 * 3_600_000).collect(),
        timeframe: "60".into(),
        ..MarketData::default()
    }
}

/// An hourly chart with the bars of `lower` as rows of these lengths, for all prices.
fn chart_of(lower: &MarketData, lengths: &[usize]) -> MarketData {
    let bars = 0..lower.close.len();
    let average = |of: fn(f64, f64, f64, f64) -> f64| -> Vec<f64> {
        let of = |i: usize| of(lower.open[i], lower.high[i], lower.low[i], lower.close[i]);
        bars.clone().map(of).collect()
    };
    let lanes = [
        lower.open.clone(),
        lower.high.clone(),
        lower.low.clone(),
        lower.close.clone(),
        lower.volume.clone(),
        average(|_, h, l, _| f64::midpoint(h, l)),
        average(|_, h, l, c| (h + l + c) / 3.0),
        average(|o, h, l, c| (o + h + l + c) / 4.0),
        average(|_, h, l, c| (h + l + c + c) / 4.0),
    ];
    let mut chart = hourly(lengths.len());
    for (price, lane) in PRICES.iter().zip(&lanes) {
        let rows = rows(lane, lengths);
        chart.security_lower_tf_data.insert(entry(price), rows);
    }
    chart
}

/// An hourly chart with only these entries.
fn chart_with(entries: &[(&str, &[&[f64]])]) -> MarketData {
    let bars = entries.iter().map(|(_, rows)| rows.len()).max();
    let mut chart = hourly(bars.unwrap_or(4));
    for (price, rows) in entries {
        let rows = rows.iter().map(|row| row.to_vec()).collect();
        chart.security_lower_tf_data.insert(entry(price), rows);
    }
    chart
}

fn source(code: &str) -> String {
    let code = code.replace("L(", "request.security_lower_tf(syminfo.tickerid, \"5\", ");
    let declaration = if code.contains("strategy.") {
        "strategy"
    } else {
        "indicator"
    };
    format!("//@version=6\n{declaration}(\"t\")\n{code}\n")
}

fn program(source: &str) -> Program {
    let result = compile(source, CompileOptions::default());
    assert!(result.success, "{source}\n{:?}", result.diagnostics);
    result.program.expect("a compiled program")
}

/// `L(x)` in `code` stands for a request of `x` on five-minute bars.
fn run(code: &str, data: &MarketData, options: &RunOptions) -> RunResult {
    let source = source(code);
    let outcome = run_program(&program(&source), data, options);
    let errors = &outcome.runtime_errors;
    assert!(errors.is_empty(), "{source}\n{errors:?}");
    outcome
}

fn failure(code: &str, data: &MarketData, options: &RunOptions) -> RuntimeError {
    let source = source(code);
    let errors = run_program(&program(&source), data, options).runtime_errors;
    assert_eq!(errors.len(), 1, "{source}\n{errors:?}");
    errors[0].clone()
}

fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Float(value) => Some(*value),
        Value::Int(value) => Some(*value as f64),
        Value::Na => None,
        other => panic!("a plot of {other:?}"),
    }
}

fn plots(outcome: &RunResult) -> Vec<Vec<Option<f64>>> {
    let numbers = |values: &Vec<Value>| values.iter().map(number).collect();
    let plots = outcome.plots.iter();
    plots.map(|plot| numbers(&plot.values)).collect()
}

/// The most elements that [`shown`] plots.
const MOST: usize = 20;

/// Plots of the size of `array` and of its elements.
fn shown(array: &str) -> String {
    let mut code = format!("plot({array}.size())\n");
    for at in 0..MOST {
        code += &format!("plot({array}.size() > {at} ? {array}.get({at}) : na)\n");
    }
    code
}

/// The arrays that [`shown`] plotted from plot `first` on, one for each chart bar.
fn arrays(outcome: &RunResult, first: usize) -> Vec<Vec<Option<f64>>> {
    let plots = &plots(outcome)[first..=first + MOST];
    let sizes = plots[0].iter().map(|size| size.expect("a size") as usize);
    let array = |(bar, size)| (1..=size).map(|at: usize| plots[at][bar]).collect();
    sizes.enumerate().map(array).collect()
}

/// The arrays of a request of `expression` after `code`.
fn requested(code: &str, expression: &str, data: &MarketData) -> Vec<Vec<Option<f64>>> {
    let code = format!("{code}\nxs = L({expression})\n{}", shown("xs"));
    arrays(&run(&code, data, &RunOptions::default()), 0)
}

/// `values`, as they are without the sign of a NaN.
fn bits(values: &[Option<f64>]) -> Vec<Option<u64>> {
    values.iter().map(|value| value.map(f64::to_bits)).collect()
}

/// `expression` after `code`, requested on an hourly chart, against the same code on the
/// five-minute bars themselves.
fn matches_the_lower_chart(code: &str, expression: &str, options: &RunOptions) {
    let (lower, lengths) = (lower_chart(), lengths());
    let direct = run(&format!("{code}\nplot({expression})"), &lower, options);
    let direct = &plots(&direct)[0];
    let code = format!("{code}\nxs = L({expression})\n{}", shown("xs"));
    let outcome = run(&code, &chart_of(&lower, &lengths), options);
    let arrays = arrays(&outcome, 0);
    let sizes: Vec<usize> = arrays.iter().map(Vec::len).collect();
    assert_eq!(sizes, lengths, "{code}");
    assert_eq!(bits(&arrays.concat()), bits(direct), "{code}");
    let any = direct.iter().flatten().any(|value| *value != 0.0);
    assert!(any, "{expression} has no value to compare");
}

fn matches(code: &str, expression: &str) {
    matches_the_lower_chart(code, expression, &RunOptions::default());
}

#[test]
fn every_expression_has_the_values_of_the_lower_chart() {
    for expression in [
        "close * 2",
        "ta.change(close) / (high - low)",
        "close > open ? high : low",
        "close > open and volume > 0 ? 1 : 0",
        "close > open or close[1] > open[1] ? 1 : 0",
        "not (close > open) ? 1 : 0",
        "math.max(close, open)",
        "math.round(close * 10) / 10.0",
        "nz(close[1], open)",
        "na(close) ? 1 : 0",
        "fixnan(close)",
        "close[1]",
        "hl2[3] - ohlc4[1]",
        "hlc3 + hlcc4",
        "close[bar_index % 4]",
        "hlcc4[bar_index % 4]",
        "bar_index",
        "bar_index * 2 + 1",
        "last_bar_index - bar_index",
        "timeframe.isintraday and timeframe.multiplier == 5 ? 1 : 0",
        "barstate.isfirst ? 1 : barstate.islast ? 2 : 0",
        "barstate.isnew and barstate.ishistory and not barstate.isrealtime ? 1 : 0",
        "str.length(str.tostring(bar_index))",
        "ta.kc(close, 5, 1.5, false)",
        "ta.vwap(hlc3, close > open)",
        "ta.tr",
    ] {
        if expression.starts_with("ta.kc(") {
            let tuple = format!("[m, u, l] = {expression}");
            matches(&tuple, "u - l + m");
        } else {
            matches("", expression);
        }
    }
}

#[test]
fn code_that_the_expression_needs_runs_on_the_lower_bars() {
    for (code, expression) in [
        ("x = close", "x * 1"),
        ("x = ta.sma(close, 5)\ny = x > close ? x : close", "y"),
        ("var float total = 0.0\ntotal += nz(close)", "total"),
        ("float x = close\nx := x * 2\nif close > open\n    x := x + 1", "x[2]"),
        ("up = close > open\nint run = 0\nrun := up ? nz(run[1]) + 1 : 0", "run"),
        ("[m, s, h] = ta.macd(close, 3, 6, 4)", "m > s ? h : m"),
        ("float s = 0.0\nfor i = 0 to 9\n    if i == 1\n        continue\n    if i > 3\n        break\n    s += nz(close[i])", "s"),
        ("n = input.int(4)\nsrc = input.source(hl2)", "ta.stdev(src, n)"),
        ("f() =>\n    var float t = 0.0\n    t += nz(close)\n    t", "f() - f()[2]"),
        ("f() =>\n    switch\n        close > open and volume > 1000 => high\n        close > open => close\n        => low", "f()"),
        ("f() =>\n    int n = 0\n    float x = close\n    while x > 90 and n < 50\n        x -= 1\n        n += 1\n    n", "f()"),
        ("f() =>\n    var a = array.new_float(0)\n    if close > open\n        a.push(close)\n    a.size() > 2 ? a.avg() : na", "f()"),
        ("type P\n    float x = 0\n    int n = 0\nf() =>\n    var p = P.new()\n    p.x += nz(close)\n    p.n += 1\n    p.x / p.n", "f()"),
        ("f() =>\n    var m = map.new<int, float>()\n    m.put(bar_index % 4, nz(close))\n    float total = 0.0\n    for [key, value] in m\n        total += key * value\n    total", "f()"),
        ("method twice(float x) => x * 2\nc = close", "c.twice()"),
        ("f(x) =>\n    ta.ema(x, 5)\ng() =>\n    float r = f(close)\n    if close > open\n        r := f(open)\n    r", "g()"),
    ] {
        matches(code, expression);
    }
}

#[test]
fn every_indicator_has_the_values_of_the_lower_chart() {
    for (name, expression) in INDICATORS {
        // Without an anchor it needs the day, which these bars do not have.
        if *name == "ta.vwap" {
            matches("", "ta.vwap(close, bar_index % 7 == 0)");
            continue;
        }
        match expression.split_once('|') {
            // A tuple of the script, and the same tuple inside a function.
            Some((tuple, value)) => {
                matches(tuple, value);
                matches(&format!("f() =>\n    {tuple}\n    {value}"), "f()");
            }
            None => matches("", expression),
        }
    }
}

const FOUR_ROWS: &[&[f64]] = &[&[1.0, 2.0], &[3.0], &[], &[4.0, 5.0, 6.0]];

/// Every value here is worked out by hand.
#[test]
fn hand_calculated_rows() {
    let chart = chart_with(&[("Close", FOUR_ROWS)]);
    type Rows = [&'static [Option<f64>]; 4];
    const NONE: Option<f64> = None;
    let cases: [(&str, Rows); 6] = [
        (
            "close * 2",
            [
                &[Some(2.0), Some(4.0)],
                &[Some(6.0)],
                &[],
                &[Some(8.0), Some(10.0), Some(12.0)],
            ],
        ),
        (
            "close[1]",
            [
                &[NONE, Some(1.0)],
                &[Some(2.0)],
                &[],
                &[Some(3.0), Some(4.0), Some(5.0)],
            ],
        ),
        (
            "ta.sma(close, 3)",
            [
                &[NONE, NONE],
                &[Some(2.0)],
                &[],
                &[Some(3.0), Some(4.0), Some(5.0)],
            ],
        ),
        (
            "ta.cum(close)",
            [
                &[Some(1.0), Some(3.0)],
                &[Some(6.0)],
                &[],
                &[Some(10.0), Some(15.0), Some(21.0)],
            ],
        ),
        (
            "bar_index",
            [
                &[Some(0.0), Some(1.0)],
                &[Some(2.0)],
                &[],
                &[Some(3.0), Some(4.0), Some(5.0)],
            ],
        ),
        // An int array keeps the whole part of a quotient.
        (
            "(bar_index - 3) / 2",
            [
                &[Some(-1.0), Some(-1.0)],
                &[Some(0.0)],
                &[],
                &[Some(0.0), Some(0.0), Some(1.0)],
            ],
        ),
    ];
    for (expression, expected) in cases {
        assert_eq!(requested("", expression, &chart), expected, "{expression}");
    }
}

/// `hl2` is what the app supplies for it, not a calculation from `high` and `low`.
#[test]
fn a_price_reads_its_own_entry() {
    let chart = chart_with(&[
        ("High", &[&[10.0], &[20.0, 30.0]]),
        ("Low", &[&[2.0], &[4.0, 6.0]]),
        ("Hl2", &[&[100.0], &[200.0, 300.0]]),
    ]);
    let hl2 = [vec![Some(100.0)], vec![Some(200.0), Some(300.0)]];
    let before = [vec![None], vec![Some(100.0), Some(200.0)]];
    assert_eq!(requested("", "hl2", &chart), hl2);
    assert_eq!(requested("", "hl2 * 1", &chart), hl2);
    assert_eq!(requested("", "hl2[1]", &chart), before);
    assert_eq!(requested("", "hl2[bar_index > 90 ? 2 : 1]", &chart), before);
    let calculated = [vec![Some(6.0)], vec![Some(12.0), Some(18.0)]];
    assert_eq!(requested("", "(high + low) / 2", &chart), calculated);
}

/// The app can set the source of an input. Only the entry of the chosen price counts.
#[test]
fn an_input_decides_which_entry_is_read() {
    let chart = chart_with(&[("Hl2", &[&[7.0], &[8.0, 9.0]])]);
    for (expression, expected) in [
        ("src * 1", [vec![Some(7.0)], vec![Some(8.0), Some(9.0)]]),
        ("src[1]", [vec![None], vec![Some(7.0), Some(8.0)]]),
        (
            "src[bar_index > 90 ? 2 : 1]",
            [vec![None], vec![Some(7.0), Some(8.0)]],
        ),
        (
            "ta.cum(src)",
            [vec![Some(7.0)], vec![Some(15.0), Some(24.0)]],
        ),
    ] {
        let code = format!(
            "src = input.source(close)\nx = L({expression})\n{}",
            shown("x")
        );
        let volume = chart_with(&[("Volume", &[&[7.0], &[8.0, 9.0]])]);
        for (chosen, chart) in [
            (pinewasm_compiler::BuiltinSeries::Hl2, &chart),
            (pinewasm_compiler::BuiltinSeries::Volume, &volume),
        ] {
            let mut options = RunOptions::default();
            assert_eq!(arrays(&run(&code, chart, &options), 0), [vec![], vec![]]);
            options.inputs.insert(0, InputValue::Source(chosen));
            assert_eq!(
                arrays(&run(&code, chart, &options), 0),
                expected,
                "{expression} {chosen:?}"
            );
        }
        // The default of the input can be the volume too.
        let code = code.replace("(close)", "(volume)");
        assert_eq!(
            arrays(&run(&code, &volume, &RunOptions::default()), 0),
            expected,
            "{expression}"
        );
    }
    // Another script's series has no lower-timeframe values.
    let mut options = RunOptions::default();
    let other = pinewasm_compiler::ExternalSourceRef {
        script_id: "other".into(),
        plot_slot: 0,
        plot_label: "Signal".into(),
    };
    options.inputs.insert(0, InputValue::ExternalSource(other));
    let code = "src = input.source(close)\nx = L(src + 1)\nplot(x.size())";
    let error = failure(code, &chart, &options);
    assert_eq!(error.kind, RuntimeErrorKind::Unsupported);
    assert!(
        error.message.contains("request.security_lower_tf"),
        "{}",
        error.message
    );
    for choice in [2, 7] {
        let mut options = RunOptions::default();
        options.inputs.insert(0, InputValue::Int(choice));
        matches_the_lower_chart("n = input.int(4)", "ta.highest(high, n)", &options);
        matches_the_lower_chart(
            "n = input.int(4)\nm = n * 2 - 1",
            "ta.stdev(open, m)",
            &options,
        );
    }
}

#[test]
fn unequal_rows_name_both_entries() {
    let short: &[&[f64]] = &[&[1.0, 2.0], &[3.0], &[], &[4.0, 5.0]];
    let early: &[&[f64]] = &[&[1.0, 2.0], &[3.0], &[]];
    for (high, has) in [(short, 2), (early, 0)] {
        let chart = chart_with(&[("Close", FOUR_ROWS), ("High", high), ("Low", FOUR_ROWS)]);
        for (code, one, own, other, length) in [
            ("L(close + high)", "High", has, "Close", 3),
            ("L(high - low)", "High", has, "Low", 3),
            ("L(ta.atr(2))", "High", has, "Low", 3),
        ] {
            // The first read calculates every row, so it finds the row of a later bar.
            let error = failure(
                &format!("x = {code}\nplot(x.size())"),
                &chart,
                &RunOptions::default(),
            );
            assert_eq!(error.kind, RuntimeErrorKind::MalformedMarketData);
            assert_eq!(error.bar_index, Some(0));
            assert_eq!(
                error.message,
                format!("`request.security_lower_tf` needs the same number of values of each price on a chart bar: on bar 3 `{}` has {own} and `{}` has {length}", entry(one), entry(other))
            );
        }
        // The values of one expression form a tuple, so its plain prices count too.
        let tuple = "[a, b] = L([close, high * 2])\nplot(a.size() + b.size())";
        let error = failure(tuple, &chart, &RunOptions::default());
        assert_eq!(error.kind, RuntimeErrorKind::MalformedMarketData);
        // An expression that does not read the odd entry runs.
        assert_eq!(requested("", "close * 2", &chart)[3].len(), 3);
        // Plain prices read their own entries, as ever, in every spelling.
        for tuple in ["[close, high]", "([close, high])", "f()"] {
            let code = format!(
                "f() => [close, high]\n[a, b] = L({tuple})\nplot(a.size())\nplot(b.size())"
            );
            let sizes = plots(&run(&code, &chart, &RunOptions::default()));
            assert_eq!(
                [sizes[0][3], sizes[1][3]],
                [Some(3.0), Some(f64::from(has))],
                "{tuple}"
            );
        }
    }
}

/// Bars that the run does not reach count neither for the check nor for the calculation.
#[test]
fn rows_after_the_last_bar_of_the_run_are_not_read() {
    let mut chart = chart_with(&[("Close", FOUR_ROWS), ("High", FOUR_ROWS)]);
    chart
        .security_lower_tf_data
        .get_mut(&entry("High"))
        .expect("an entry")[3]
        .pop();
    let options = RunOptions {
        max_bars: Some(2),
        ..RunOptions::default()
    };
    let code = format!("x = L(last_bar_index + high - close)\n{}", shown("x"));
    let expected = [vec![Some(2.0), Some(2.0)], vec![Some(2.0)]];
    assert_eq!(arrays(&run(&code, &chart, &options), 0), expected);
    // More rows than chart bars are no error either.
    let mut chart = chart_with(&[("Close", FOUR_ROWS)]);
    let rows = chart
        .security_lower_tf_data
        .get_mut(&entry("Close"))
        .expect("an entry");
    rows.push(vec![7.0; 5]);
    assert_eq!(requested("", "last_bar_index", &chart)[3], [Some(5.0); 3]);
}

#[test]
fn a_missing_entry_gives_empty_arrays() {
    // The program does not run at all.
    let stops = "f() =>\n    runtime.error(\"it ran\")\n    close + high\n";
    let nothing = hourly(4);
    let close = chart_with(&[("Close", FOUR_ROWS)]);
    for chart in [&nothing, &close] {
        for expression in [
            "close + high",
            "f()",
            "ta.atr(3)",
            "high",
            "ta.obv",
            "ta.vwap(hlc3, bar_index % 2 == 0)",
        ] {
            let empty: [Vec<Option<f64>>; 4] = Default::default();
            assert_eq!(requested(stops, expression, chart), empty, "{expression}");
        }
        let code = "[a, b] = L([close * 1, high])\nplot(a.size() + b.size())";
        let sizes = plots(&run(code, chart, &RunOptions::default()));
        assert_eq!(sizes[0], [Some(0.0); 4]);
    }
    // An entry that ends early leaves the later bars empty.
    let short = chart_with(&[("Close", &FOUR_ROWS[..2]), ("Open", FOUR_ROWS)]);
    let sizes: Vec<_> = requested("", "close + 1", &short)
        .iter()
        .map(Vec::len)
        .collect();
    assert_eq!(sizes, [2, 1, 0, 0]);
}

/// An indicator needs the entries that it reads itself, and no other.
#[test]
fn an_indicator_needs_only_the_entries_that_it_reads() {
    let rows: &[&[f64]] = &[&[4.0, 6.0], &[9.0], &[5.0, 8.0]];
    let low: &[&[f64]] = &[&[1.0, 5.0], &[2.0], &[3.0, 4.0]];
    for (expression, needed) in [
        ("ta.atr(1)", "High Low Close"),
        ("ta.obv", "Close Volume"),
        ("ta.vwma(open, 1)", "Open Volume"),
        ("ta.kcw(high, 1, 1.0, false)", "High Low"),
        ("ta.kcw(high, 1, 1.0)", "High Low Close"),
        ("ta.wvad", "Open High Low Close Volume"),
        ("ta.sma(high, 1)", "High"),
        ("bar_index", "Close"),
        ("1.5", "Close"),
        ("input.source(low) * 1", "Low"),
        // A source that the call leaves out is a price that it reads.
        ("ta.highest(1)", "High"),
        ("ta.highestbars(1)", "High"),
        ("ta.pivothigh(1, 0)", "High"),
        ("ta.lowest(1)", "Low"),
        ("ta.lowestbars(1)", "Low"),
        ("ta.pivotlow(1, 0)", "Low"),
        (
            "ta.pivot_point_levels(\"Traditional\", bar_index == 1).get(0)",
            "Open High Low Close",
        ),
    ] {
        let needed: Vec<&str> = needed.split(' ').collect();
        let entries = |without: Option<&str>| -> Vec<(&str, &[&[f64]])> {
            let needed = needed.iter().filter(|price| Some(**price) != without);
            let rows = |price: &str| if price == "Low" { low } else { rows };
            needed.map(|price| (*price, rows(price))).collect()
        };
        let sizes = |without| -> Vec<usize> {
            let mut chart = chart_with(&entries(without));
            for lane in [&mut chart.open, &mut chart.high, &mut chart.low] {
                lane.resize(3, 1.0);
            }
            chart.close.resize(3, 1.0);
            chart.volume.resize(3, 1.0);
            chart.time = vec![0, 3_600_000, 7_200_000];
            requested("", expression, &chart)
                .iter()
                .map(Vec::len)
                .collect()
        };
        assert_eq!(sizes(None), [2, 1, 2], "{expression}");
        for price in &needed {
            assert_eq!(
                sizes(Some(*price)),
                [0, 0, 0],
                "{expression} without {price}"
            );
        }
    }
}

#[test]
fn results_keep_their_type() {
    let chart = chart_with(&[("Close", FOUR_ROWS)]);
    let options = RunOptions::default();
    let code = "array<int> ints = L(bar_index)
array<bool> bools = L(close > 4)
array<float> floats = L(close / 2)
int total = 0
for value in ints
    total += value
int trues = 0
for value in bools
    trues += value ? 1 : 0
plot(total)
plot(trues)
plot(floats.sum())
plot(ints.size() > 0 ? ints.last() / 2 : na)
plot(bools.some() ? 1 : 0)
plot(str.length(ints.size() > 0 ? str.tostring(ints.first()) : \"\"))
ints.push(7)
bools.push(true)
plot(ints.last())
plot(bools.last() ? 1 : 0)";
    let expected: [[Option<f64>; 4]; 8] = [
        [Some(1.0), Some(2.0), Some(0.0), Some(12.0)],
        [Some(0.0), Some(0.0), Some(0.0), Some(2.0)],
        [Some(1.5), Some(1.5), None, Some(7.5)],
        [Some(0.5), Some(1.0), None, Some(2.5)],
        [Some(0.0), Some(0.0), Some(0.0), Some(1.0)],
        [Some(1.0), Some(1.0), Some(0.0), Some(1.0)],
        [Some(7.0); 4],
        [Some(1.0); 4],
    ];
    assert_eq!(plots(&run(code, &chart, &options)), expected);
    // An int that a float does not hold stops the run on the chart bar that reads it.
    let code = "x = L(bar_index == 4 ? 9007199254740992 : bar_index)\nplot(x.size())";
    let error = failure(code, &chart, &options);
    assert_eq!(error.kind, RuntimeErrorKind::Unsupported);
    assert_eq!(error.bar_index, Some(3));
    let start = "`request.security_lower_tf` cannot give an int of 2^53 or more";
    assert!(error.message.starts_with(start), "{}", error.message);
    let float = "x = L(float(bar_index == 4 ? 9007199254740992 : bar_index))\nplot(x.size())";
    run(float, &chart, &options);
}

/// The parts of `source` that a warning says lose their fraction.
fn dropped_fractions(source: &str) -> Vec<String> {
    let result = compile(source, CompileOptions::default());
    assert!(result.success, "{source}\n{:?}", result.diagnostics);
    let warnings = result.diagnostics.iter();
    let warnings = warnings.filter(|warning| warning.code.as_deref() == Some("W0012"));
    let parts = warnings.map(|warning| {
        assert!(warning.notes[0].contains("`float(x)`"), "{warning:?}");
        let span = warning.labels[0].span;
        source[span.start as usize..span.end as usize].to_owned()
    });
    parts.collect()
}

/// An int array holds whole parts. The script is told where that can change a value.
#[test]
fn a_dropped_fraction_is_a_warning() {
    for (code, expected) in [
        ("x = L(bar_index / 2)\nplot(x.size())", &["bar_index / 2"][..]),
        ("x = L(7 / 2)\nplot(x.size())", &["7 / 2"]),
        ("n = input.int(7)\nx = L(n / 2 + 1)\nplot(x.size())", &["n / 2 + 1"]),
        (
            "wins = 0\nwins := close > open ? nz(wins[1]) + 1 : nz(wins[1])\nratio = wins / (bar_index + 1)\nx = L(ratio)\nplot(x.size())",
            &["ratio"],
        ),
        ("x = L(close > open ? nz(bar_index / 2) : 0)\nplot(x.size())", &["close > open ? nz(bar_index / 2) : 0"]),
        ("x = L(fixnan(bar_index / 2))\nplot(x.size())", &["fixnan(bar_index / 2)"]),
        (
            "[a, b, c] = L([bar_index, bar_index / 3, close / 3])\nplot(a.size() + b.size() + c.size())",
            &["bar_index / 3"],
        ),
        // One place is reported once, also if the function runs for two calls.
        ("half(n) => L(bar_index / n)\nplot(half(2).size() + half(3).size())", &["bar_index / n"]),
        ("s = 0\nfor i = 1 to 3\n    s += L(bar_index / 2).size()\nplot(s)", &["bar_index / 2"]),
        // The fraction stays, or it is not part of the result.
        ("x = L(float(bar_index / 2))\nplot(x.size())", &[]),
        ("x = L(bar_index / 2.0)\nplot(x.size())", &[]),
        ("float v = bar_index / 2\nx = L(v)\nplot(x.size())", &[]),
        ("x = L(int(bar_index / 2))\nplot(x.size())", &[]),
        ("x = L(math.round(bar_index / 2))\nplot(x.size())", &[]),
        ("x = L(bar_index / 2 > 1)\nplot(x.size())", &[]),
        ("x = L(close[bar_index / 2])\nplot(x.size())", &[]),
        ("x = L(bar_index * 3 % 2)\nplot(x.size() / 2)", &[]),
        // `request.security` keeps the fraction.
        ("plot(request.security(syminfo.tickerid, \"1D\", bar_index / 2))", &[]),
    ] {
        assert_eq!(dropped_fractions(&source(code)), expected, "{code}");
    }
}

#[test]
fn tuples_in_every_spelling() {
    let (lower, lengths) = (lower_chart(), lengths());
    let chart = chart_of(&lower, &lengths);
    let functions = "f() =>\n    var int rises = 0\n    up = close > open\n    if up\n        rises += 1\n    [up ? high : low, rises, up]\ng(float v) => L([v * 1, bar_index, v > open])\nh() => L(f())\ntype T\n    float k = 1\nmethod m(T t) => L([close * t.k, bar_index, close > open])\n";
    let written = "[close * 1, bar_index, close > open]";
    let counted = "f()";
    for (request, direct) in [
        (format!("L({written})"), written),
        (format!("L(({written}))"), written),
        (format!("(L({written}))"), written),
        (format!("request.security_lower_tf(expression = {written}, timeframe = \"5\", symbol = syminfo.tickerid)"), written),
        ("L(f())".into(), counted),
        ("h()".into(), counted),
        ("g(close)".into(), written),
        ("t.m()".into(), written),
        ("L(ta.bb(close, 4, 2))".into(), "ta.bb(close, 4, 2)"),
        ("L(ta.macd(close, 3, 6, 4))".into(), "ta.macd(close, 3, 6, 4)"),
    ] {
        let ta = direct.starts_with("ta.");
        let third = if ta { "c" } else { "(c ? 1 : 0)" };
        let get = if ta { "c.get(i)" } else { "(c.get(i) ? 1 : 0)" };
        // The sums show the order of the values, and the products that of the elements.
        let code = format!("{functions}t = T.new()\n[a, b, c] = {request}\nfloat s = 0\nfor [i, value] in a\n    s += nz(value) * (i + 1) + nz(b.get(i)) * 3 + nz({get}) * 5\nplot(a.size())\nplot(s)");
        let requested = plots(&run(&code, &chart, &RunOptions::default()));
        let direct = if direct == written {
            "a = close * 1\nb = bar_index\nc = close > open".to_owned()
        } else {
            format!("[a, b, c] = {direct}")
        };
        let direct = format!("{functions}{direct}\nplot(nz(a))\nplot(nz(b))\nplot(nz({third}))").replace("L(", "f_unused(");
        let direct = direct.lines().filter(|line| !line.contains("f_unused"));
        let direct = plots(&run(&direct.collect::<Vec<_>>().join("\n"), &lower, &RunOptions::default()));
        let mut from = 0;
        for (bar, length) in lengths.iter().enumerate() {
            let sum = (0..*length).fold(0.0, |sum, at| {
                let of = |plot: usize| direct[plot][from + at].expect("a value");
                sum + (of(0) * (at + 1) as f64 + of(1) * 3.0 + of(2) * 5.0)
            });
            from += length;
            let shown = requested[1][bar].expect("a sum");
            assert_eq!(requested[0][bar], Some(*length as f64), "{request}");
            assert!((shown - sum).abs() < 1e-6, "{request} on bar {bar}: {shown} for {sum}");
        }
    }
    for code in [
        "[a, b] = L(close * 2)",
        "[a, b] = L([close, open, high * 2])",
    ] {
        let errors = errors(&source(code));
        assert_eq!(errors.len(), 1, "{code}: {errors:?}");
        assert_eq!(errors[0].0, "E0225", "{code}: {errors:?}");
    }
}

fn errors(source: &str) -> Vec<(String, String)> {
    let result = compile(source, CompileOptions::default());
    let errors = result.diagnostics.into_iter().filter(Diagnostic::is_error);
    let errors = errors.map(|error| (error.code.unwrap_or_default(), error.message));
    errors.collect()
}

/// What the expression of the only request in `code` that is refused does.
fn refusal(code: &str) -> String {
    let source = source(code);
    let errors = errors(&source);
    assert_eq!(errors.len(), 1, "{source}\n{errors:?}");
    let (code, message) = &errors[0];
    assert_eq!(code, "E0246", "{source}\n{message}");
    let start = "`request.security_lower_tf` cannot evaluate this expression on the lower-timeframe bars: it ";
    let does = message.strip_prefix(start);
    does.unwrap_or_else(|| panic!("{source}\n{message}"))
        .to_owned()
}

const TIME_OPEN: &str = "`time(...)`, `timeframe.change(...)` or a `ta.vwap` without an anchor";

#[test]
fn a_refusal_names_what_needs_the_time_of_a_bar() {
    let no_time = "and the lower-timeframe bars that the app supplies have no time";
    for name in [
        "time",
        "time_close",
        "time_tradingday",
        "timenow",
        "last_bar_time",
        "year",
        "month",
        "weekofyear",
        "dayofmonth",
        "dayofweek",
        "hour",
        "minute",
        "second",
        "session.ismarket",
        "session.ispremarket",
        "session.ispostmarket",
        "session.isfirstbar",
        "session.isfirstbar_regular",
        "session.islastbar",
        "session.islastbar_regular",
        "barstate.isconfirmed",
        "barstate.islastconfirmedhistory",
    ] {
        let flag = name.starts_with("session.") || name.starts_with("barstate.");
        let read = if flag {
            format!("{name} ? 1 : 0")
        } else {
            format!("{name} * 1")
        };
        let uses = format!("uses `{name}`, {no_time}");
        for code in [
            format!("x = L({read})\nplot(x.size())"),
            format!("x = L({name})\nplot(x.size())"),
            format!("f() => {read}\nx = L(close + f())\nplot(x.size())"),
            format!("v = {read}\n[a, b] = L([close, v])\nplot(a.size())"),
            format!("v = {read}\nx = L(v[1])\nplot(x.size())"),
        ] {
            assert_eq!(refusal(&code), uses, "{code}");
        }
    }
    for (expression, name) in [
        ("time(\"60\")", TIME_OPEN),
        ("time(\"60\", \"0930-1600\")", TIME_OPEN),
        ("timeframe.change(\"1D\")", TIME_OPEN),
        ("ta.vwap", TIME_OPEN),
        ("ta.vwap(close)", TIME_OPEN),
        ("time_close(\"60\")", "`time_close(...)`"),
        ("hour(time)", "`time`"),
        ("str.length(str.format_time(time_close))", "`time_close`"),
    ] {
        let code = format!("x = L({expression})\nplot(x.size())");
        assert_eq!(refusal(&code), format!("uses {name}, {no_time}"), "{code}");
    }
    // These work from a time that the script gives.
    let chart = chart_with(&[("Close", FOUR_ROWS)]);
    for expression in [
        "hour(7200000) + 1",
        "timestamp(2024, 1, 1) / 1",
        "str.length(str.format_time(0, \"yyyy\"))",
    ] {
        assert_eq!(
            requested("", expression, &chart)[3].len(),
            3,
            "{expression}"
        );
    }
}

#[test]
fn a_refusal_names_what_the_expression_uses() {
    let result = |ty: &str| format!("uses a result of type `{ty}`");
    let looped = |name: &str| format!("uses `{name}`, which changes in the loop around the call");
    let cases = [
        ("x = L(str.tostring(close))", result("string")),
        ("x = L(close > open ? color.red : color.blue)", result("color")),
        ("type P\n    float v\nx = L(P.new(close))", result("P")),
        ("x = L(array.from(close))", result("array<float>")),
        ("x = L(math.random(0, 1))", "uses `math.random`".into()),
        ("x = L(nz(bid))", "uses `bid`".into()),
        ("x = L(nz(strategy.equity))", "uses `strategy.equity`".into()),
        ("x = L(nz(request.security(syminfo.tickerid, \"D\", close)))", "uses another request".into()),
        ("x = L(L(close).size())", "uses another request".into()),
        ("x = L(L(close * 2).size())", "uses another request".into()),
        ("f() =>\n    varip int n = 0\n    n += 1\n    n\nx = L(f())", "uses the `varip` variable `n`".into()),
        ("type T\n    varip int n = 0\nf() =>\n    var t = T.new()\n    t.n += 1\n    t.n\nx = L(f())", "uses an object with the `varip` field `n`".into()),
        ("f() =>\n    log.info(\"up\")\n    close * 2\nx = L(f())", "uses `log.info`".into()),
        ("f() =>\n    alert(\"up\")\n    close * 2\nx = L(f())", "uses `alert`".into()),
        ("f() =>\n    label.new(bar_index, close)\n    close * 2\nx = L(f())", "uses a `label` drawing".into()),
        // With a plain price the chart runs this push. A program cannot.
        ("var b = array.new_int()\nf() =>\n    b.push(1)\n    close * 2\nx = L(f())", "may change the `array<int>` that the script holds in `b`, and a request can only change objects that it makes itself".into()),
        ("float s = 0\nfor i = 1 to 3\n    s += L(close * i).size()", looped("i")),
        ("float s = 0\nfloat m = 0\nfor i = 1 to 3\n    m += 1\n    s += L(m).size()", looped("m")),
        ("float s = 0\nfor v in array.from(1.0, 2.0)\n    s += L(ta.sma(close * v, 2)).size()", looped("v")),
        ("float s = 0\na = array.new_float(0)\nfor i = 1 to 3\n    a.push(i)\n    s += L(close + a.size()).size()", "uses a value of type `array<float>` that may change in the loop around the call".into()),
    ];
    for (code, does) in cases {
        assert_eq!(refusal(code), does, "{code}");
    }
    let in_end = "float s = 0\nfor i = 0 to L(close * 2).size()\n    s += 1";
    let message =
        "`request.security_lower_tf` cannot evaluate this expression in the end of a `for`";
    assert_eq!(
        errors(&source(in_end)),
        [("E0246".to_owned(), message.to_owned())]
    );
    // The other function keeps its own name and code.
    let other = source("x = request.security(syminfo.tickerid, \"D\", L(close * 2).size())");
    let errors = errors(&other);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].0, "E0244");
    assert!(
        errors[0].1.starts_with("`request.security` cannot"),
        "{errors:?}"
    );
}

/// A loop can hold a request that does not depend on it.
#[test]
fn a_loop_can_request_what_it_does_not_change() {
    let chart = chart_with(&[("Close", FOUR_ROWS)]);
    for (code, expected) in [
        ("float s = 0\nfor i = 1 to 3\n    s += i * L(ta.cum(close)).size()\nplot(s)", [12.0, 6.0, 0.0, 18.0]),
        ("float s = 0\nint n = 0\nwhile n < 2\n    n += 1\n    s += L(close[1]).size()\nplot(s)", [4.0, 2.0, 0.0, 6.0]),
        // A plain price keeps what it could do before.
        ("f(n) =>\n    y = n * 2\n    close\nfloat s = 0\nfor i = 1 to 2\n    s += L(f(i)).size()\nplot(s)", [4.0, 2.0, 0.0, 6.0]),
        ("float s = 0\nfor i = 0 to L(close).size()\n    s += 1\nplot(s)", [3.0, 2.0, 1.0, 4.0]),
    ] {
        let values = plots(&run(code, &chart, &RunOptions::default()));
        assert_eq!(values[0], expected.map(Some), "{code}");
    }
}

/// Unlike a tree of `request.security`, a calculation here never keeps the value that a
/// variable had before the loop.
#[test]
fn a_loop_cannot_request_what_it_changes() {
    let changed =
        "float s = 0\nint k = 2\nfor i = 1 to 3\n    s += L(close * k).size()\n    k += 1\nplot(s)";
    assert_eq!(
        refusal(changed),
        "uses `k`, which changes in the loop around the call"
    );
    let end = source("float s = 0\nfor i = 1 to L(close * 2).size()\n    s += 1\nplot(s)");
    let errors = errors(&end);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].0, "E0246");
    assert_eq!(
        errors[0].1,
        "`request.security_lower_tf` cannot evaluate this expression in the end of a `for`"
    );
}

/// The calculation has every row, whichever chart bars run the call.
#[test]
fn a_call_that_skips_bars_sees_every_row() {
    let chart = chart_of(&lower_chart(), &lengths());
    let all = requested("", "ta.cum(nz(close)) + bar_index", &chart);
    let empty = "x = array.new_float(0)\n";
    let request = "L(ta.cum(nz(close)) + bar_index)";
    type Runs = fn(usize) -> bool;
    let cases: [(String, Runs); 5] = [
        (format!("{empty}if bar_index % 3 == 0\n    x := {request}"), |bar| bar % 3 == 0),
        (format!("{empty}if bar_index == 30\n    x := {request}"), |bar| bar == 30),
        (format!("x = bar_index % 4 == 1 ? {request} : array.new_float(0)"), |bar| bar % 4 == 1),
        (format!("{empty}switch\n    bar_index > 9 => x := {request}\n    => x := array.new_float(0)"), |bar| bar > 9),
        (format!("f() => {request}\nx = bar_index % 5 == 0 ? f() : array.new_float(0)"), |bar| bar % 5 == 0),
    ];
    for (code, runs) in cases {
        let source = source(&format!("{code}\nplot(x.size())"));
        let result = compile(&source, CompileOptions::default());
        assert!(
            result.diagnostics.is_empty(),
            "{source}\n{:?}",
            result.diagnostics
        );
        let shown = arrays(
            &run(
                &format!("{code}\n{}", shown("x")),
                &chart,
                &RunOptions::default(),
            ),
            0,
        );
        for (bar, shown) in shown.iter().enumerate() {
            let expected: &[_] = if runs(bar) { &all[bar] } else { &[] };
            assert_eq!(shown, expected, "bar {bar} of {code}");
        }
    }
}

#[test]
fn each_call_keeps_its_own_state_and_gives_a_new_array() {
    let chart = chart_with(&[("Close", FOUR_ROWS), ("Open", FOUR_ROWS)]);
    let code = "f(float x) =>\n    var float t = 0\n    t += x\n    t\na = L(f(close))\nb = L(f(open * 2))\nplot(a.sum())\nplot(b.sum())";
    let values = plots(&run(code, &chart, &RunOptions::default()));
    assert_eq!(values[0], [Some(4.0), Some(6.0), None, Some(46.0)]);
    assert_eq!(values[1], [Some(8.0), Some(12.0), None, Some(92.0)]);
    // A change to one array is no change to the next one, on this bar or a later one.
    let code = "g() => L(close * 2)\na = g()\na.push(100)\na.set(0, 50)\nb = g()\nplot(a.sum())\nplot(b.sum())\nplot(bar_index > 0 ? a[1].size() : 0)";
    let values = plots(&run(code, &chart, &RunOptions::default()));
    assert_eq!(
        values[0],
        [Some(154.0), Some(150.0), Some(50.0), Some(172.0)]
    );
    assert_eq!(values[1], [Some(6.0), Some(6.0), None, Some(30.0)]);
}

#[test]
fn the_timeframe_guard_applies_to_expressions() {
    let stops = "f() =>\n    runtime.error(\"it ran\")\n    close * 2\n";
    let mut chart = chart_with(&[("Close", FOUR_ROWS), ("High", &[&[1.0]])]);
    chart.timeframe = "1".into();
    let request = |ignore: &str| {
        format!("{stops}x = request.security_lower_tf(syminfo.tickerid, \"5\", f() + high{ignore})\nplot(na(x) ? 1 : 0)")
    };
    let options = RunOptions::default();
    for ignore in ["", ", ignore_invalid_timeframe = false"] {
        let error = failure(&request(ignore), &chart, &options);
        assert_eq!(
            error.message,
            "request.security_lower_tf timeframe is higher than the chart timeframe"
        );
    }
    // An ignored call reads no entry and runs no program.
    let ignored = run(
        &request(", ignore_invalid_timeframe = true"),
        &chart,
        &options,
    );
    assert_eq!(plots(&ignored)[0], [Some(1.0); 4]);
    // The flag is read once, whatever the tuple has.
    let code = "flags = array.from(true, false, true)\n[a, b] = request.security_lower_tf(syminfo.tickerid, \"5\", [close * 2, high], ignore_invalid_timeframe = flags.pop())\nplot(na(a) and na(b) ? flags.size() : -1)";
    assert_eq!(plots(&run(code, &chart, &options))[0], [Some(2.0); 4]);
    // Another timeframe than the one that names the entries stops the run.
    let code = "t = input.timeframe(\"5\")\nx = request.security_lower_tf(syminfo.tickerid, t, close * 2)\nplot(x.size())";
    let mut options = RunOptions::default();
    chart.timeframe = "60".into();
    assert_eq!(plots(&run(code, &chart, &options))[0][3], Some(3.0));
    options.inputs.insert(0, InputValue::String("1".into()));
    let error = failure(code, &chart, &options);
    assert!(
        error.message.contains("changed timeframe input"),
        "{}",
        error.message
    );
}

#[test]
fn the_expression_describes_the_lower_timeframe() {
    let period = |requested: &str, chart_timeframe: &str, period: &str| {
        let mut chart = hourly(2);
        chart.timeframe = chart_timeframe.into();
        let key = format!("security_lower_tf/syminfo.tickerid/{requested}/Close");
        let rows = vec![vec![1.0], vec![2.0, 3.0]];
        chart.security_lower_tf_data.insert(key, rows);
        let code = format!("x = request.security_lower_tf(syminfo.tickerid, \"{requested}\", timeframe.period == \"{period}\" and timeframe.main_period == \"{chart_timeframe}\" ? bar_index : -9)\nplot(x.sum())");
        let sums = plots(&run(&code, &chart, &RunOptions::default()));
        assert_eq!(
            sums[0],
            [Some(0.0), Some(3.0)],
            "{requested} on {chart_timeframe}"
        );
    };
    period("5", "60", "5");
    period("30S", "60", "30S");
    period("1440", "1W", "1D");
    period("60", "1D", "60");
    period("", "60", "60");
    period("1W", "1M", "1W");
}

#[test]
fn a_library_function_runs_on_the_lower_bars() {
    let library = "//@version=6\nlibrary(\"Sums\")\nexport twice(float x) =>\n    var float t = 0\n    t += x * 2\n    t\nexport pair(float x) => [x * 2, bar_index]\n";
    let libraries = [("user/Sums/1".to_owned(), library.to_owned())];
    let chart = chart_with(&[("Close", FOUR_ROWS)]);
    let source = source("import user/Sums/1 as s\nx = L(s.twice(close))\n[a, b] = L(s.pair(close))\nplot(x.sum())\nplot(a.sum())\nplot(b.sum())");
    let result = compile_with_libraries(&source, &libraries, CompileOptions::default());
    assert!(result.success, "{:?}", result.diagnostics);
    let outcome = run_program(
        &result.program.expect("a program"),
        &chart,
        &RunOptions::default(),
    );
    let values = plots(&outcome);
    assert_eq!(values[0], [Some(8.0), Some(12.0), None, Some(92.0)]);
    assert_eq!(values[1], [Some(6.0), Some(6.0), None, Some(30.0)]);
    assert_eq!(values[2], [Some(1.0), Some(2.0), None, Some(12.0)]);
}

/// A plain price keeps its instruction. A tuple with one calculation is one program.
#[test]
fn a_plain_price_reads_its_entry_without_a_program() {
    let kinds = |code: &str| {
        let program = program(&source(code));
        let code = &program.main().code;
        let plain = code
            .iter()
            .filter(|instr| matches!(instr, CsilInstr::ReadSecurityLowerTf { .. }));
        let runs = code
            .iter()
            .filter(|instr| matches!(instr, CsilInstr::ReadLowerTfProgram { .. }));
        (plain.count(), runs.count(), program.request_programs.len())
    };
    assert_eq!(kinds("x = L(close)\nplot(x.size())"), (1, 0, 0));
    assert_eq!(kinds("f() => hl2\nx = L(f())\nplot(x.size())"), (1, 0, 0));
    assert_eq!(
        kinds("g(v) => L(v)\nplot(g(close).size() + g(open).size())"),
        (0, 2, 2)
    );
    assert_eq!(
        kinds("[a, b] = L([close, open])\nplot(a.size() + b.size())"),
        (2, 0, 0)
    );
    assert_eq!(
        kinds("[a, b] = L([close, open * 2])\nplot(a.size() + b.size())"),
        (0, 2, 1)
    );
    // The argument of a plain price's function is the chart's own code, with its requests.
    let code = "var b = array.new_float()\nf(float v) =>\n    b.push(v)\n    close\nx = L(f(request.security(syminfo.tickerid, \"D\", math.max(close, 6))))\nplot(b.last())";
    assert_eq!(kinds(code), (1, 0, 1));
}

/// The compiled form of requests of plain prices, as it was before a request could hold a
/// calculation. What the function around a price does, and the requests in its arguments,
/// stay the chart's own code, in a loop too. Only the third source has another form since:
/// it names the chart `syminfo.ticker`, and its entries are now those of `syminfo.tickerid`.
#[test]
fn plain_requests_keep_their_compiled_form() {
    let pushes = "var b = array.new_float()\nf(float v) =>\n    b.push(v)\n    close\n";
    let arguments = [
        "request.security(syminfo.tickerid, \"D\", close * 2)",
        "request.security(syminfo.tickerid, \"D\", math.max(close, 11))",
        "L(open).size()",
        "L(f(L(open).size())).size()",
    ];
    let mut sources = vec![
        "x = L(close)\nplot(x.size())".to_owned(),
        "[a, b] = L([close, hl2])\nplot(a.size() + b.size())".to_owned(),
        "flags = array.from(true, false)\n[a, b] = request.security_lower_tf(expression = [close, open], timeframe = \"1\", symbol = syminfo.ticker, ignore_invalid_timeframe = flags.pop())\nplot(a.size() + b.size())".to_owned(),
        "f(n) =>\n    y = n * 2\n    close\nfloat s = 0\nfor i = 0 to 3\n    s += L(f(i)).size()\nplot(s)".to_owned(),
        "float s = 0\nfor i = 0 to L(close).size()\n    s += 1\nplot(s)".to_owned(),
        "f() => L((low))\nplot(close > open ? f().size() : 0)".to_owned(),
    ];
    for argument in arguments {
        sources.push(format!(
            "{pushes}x = L(f({argument}))\nplot(x.size() + b.last())"
        ));
        sources.push(format!(
            "{pushes}float s = 0\nfor i = 0 to 2\n    s += L(f({argument})).size()\nplot(s)"
        ));
    }
    // One FNV-1a digest of the compiled text for each source.
    let digests: [u64; 14] = [
        0x7f64_e499_4ef8_2cb7,
        0x6976_3a0b_ef21_2c89,
        0x5314_33b7_3f5c_ebcf,
        0x46ed_081d_dbff_05cb,
        0x18dd_fb13_6365_ef65,
        0xfea7_11a3_dad9_c1e4,
        0xa4f5_2e5c_85a5_ab51,
        0xb867_f22a_9f5a_bf71,
        0x7360_7305_e3d7_fdba,
        0xf676_22ee_fc12_fb38,
        0x290a_de98_c2da_d1b7,
        0xf7a1_2f11_7f48_39f7,
        0x61d6_bd36_bd3d_69bd,
        0x23f7_a6d6_b6b5_cae1,
    ];
    assert_eq!(sources.len(), digests.len());
    for (code, digest) in sources.iter().zip(digests) {
        let source = source(code);
        let program = program(&source);
        let mut text = format!("{source}\n{}\n", pinewasm_csil::dump_csil(&program));
        for request in &program.request_programs {
            text += &format!("REQUEST\n{}\n", pinewasm_csil::dump_csil(&request.program));
        }
        let compiled = text
            .trim_end()
            .bytes()
            .fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
                (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
            });
        assert_eq!(compiled, digest, "{compiled:#x} of\n{text}");
    }
}

/// One analysis of the inner request is enough on every level.
#[test]
fn nested_requests_do_not_double_the_work() {
    let mut expression = "close * 2".to_owned();
    for _ in 0..24 {
        expression = format!("L({expression}).size() + 1");
    }
    let source = source(&format!("x = L({expression})\nplot(x.size())"));
    let errors = errors(&source);
    assert!(errors.iter().all(|(code, _)| code == "E0246"), "{errors:?}");
    assert!(!errors.is_empty());
}

#[test]
fn an_error_of_the_program_names_the_lower_bar() {
    let chart = chart_with(&[("Close", FOUR_ROWS)]);
    let code = "f() =>\n    if bar_index == 4\n        runtime.error(\"four\")\n    close * 2\nx = array.new_float(0)\nif bar_index == 1\n    x := L(f())\nplot(x.size())";
    let error = failure(code, &chart, &RunOptions::default());
    assert_eq!(error.kind, RuntimeErrorKind::UserError);
    assert_eq!(
        error.message,
        "`request.security_lower_tf` on timeframe `5`, bar 4: four"
    );
    assert_eq!(error.bar_index, Some(1));
    let span = error.span.expect("a span");
    let source = source(code);
    assert_eq!(
        &source[span.start as usize..span.end as usize],
        "runtime.error(\"four\")"
    );
}

#[test]
fn a_stored_program_keeps_its_rows() {
    let source = source("f() =>\n    var float t = 0\n    t += close\n    t\n[a, b] = L([f(), bar_index / 2])\nplot(a.sum())\nplot(b.sum())");
    let program = program(&source);
    let feed = program.request_programs[0]
        .intrabars
        .as_ref()
        .expect("rows");
    assert_eq!(
        (feed.symbol.as_str(), feed.timeframe.as_str()),
        ("syminfo.tickerid", "5")
    );
    let stored = serde_json::to_string(&program).expect("a stored program");
    let loaded: Program = serde_json::from_str(&stored).expect("the program again");
    assert_eq!(loaded, program);
    let chart = chart_with(&[("Close", FOUR_ROWS)]);
    let own = run_program(&program, &chart, &RunOptions::default());
    assert_eq!(
        run_program(&loaded, &chart, &RunOptions::default()).plots,
        own.plots
    );
    assert_eq!(plots(&own)[1], [Some(0.0), Some(1.0), None, Some(5.0)]);
    let prepared = pinewasm_compiler::PreparedProgram::new(program).expect("a prepared program");
    for _ in 0..2 {
        assert_eq!(
            prepared
                .run_profiled(&chart, &RunOptions::default(), None)
                .plots,
            own.plots
        );
    }
}

/// The smallest limit that is enough, found by halving. One unit less stops the run with
/// an error of `kind`.
fn least(
    program: &Program,
    chart: &MarketData,
    kind: RuntimeErrorKind,
    set: fn(&mut RunOptions, u64),
) -> u64 {
    let errors = |limit: u64| {
        let mut options = RunOptions::default();
        set(&mut options, limit);
        run_program(program, chart, &options).runtime_errors
    };
    let (mut fails, mut runs) = (0, 1 << 32);
    while runs - fails > 1 {
        let middle = fails + (runs - fails) / 2;
        if errors(middle).is_empty() {
            runs = middle;
        } else {
            fails = middle;
        }
    }
    let errors = errors(fails);
    assert_eq!(errors.len(), 1, "{fails}: {errors:?}");
    assert_eq!(errors[0].kind, kind, "{fails}: {errors:?}");
    runs
}

/// The number of rows is the host's. More of them need more of each limit, although the
/// chart has as many bars.
#[test]
fn rows_spend_the_limits_of_the_script() {
    let chart = |rows: usize| {
        let row: Vec<f64> = (0..rows).map(|at| at as f64).collect();
        let mut chart = hourly(3);
        let rows = vec![row; 3];
        chart
            .security_lower_tf_data
            .insert(entry("Close"), rows.clone());
        chart.security_lower_tf_data.insert(entry("Hl2"), rows);
        chart
    };
    for (code, elements) in [
        ("x = L(close + hl2)\nplot(x.size())", 1_u64),
        ("x = L(1.0)\nplot(x.size())", 1),
        ("f() =>\n    var a = array.new_float(0)\n    a.push(close)\n    a.size()\nx = L(f())\nplot(x.size())", 3),
    ] {
        let program = program(&source(code));
        type Set = fn(&mut RunOptions, u64);
        let limits: [(RuntimeErrorKind, Set, u64); 4] = [
            (RuntimeErrorKind::RunInstructionLimitExceeded, |options, limit| options.max_instructions_per_run = limit, 6),
            (RuntimeErrorKind::InstructionLimitExceeded, |options, limit| options.max_instructions_per_bar = limit, 6),
            // One lane in, one out, and the engine's own.
            (RuntimeErrorKind::VmMemoryLimitExceeded, |options, limit| options.max_vm_bytes_per_run = limit as usize, 3 * 8 * 7),
            (RuntimeErrorKind::CollectionLimitExceeded, |options, limit| options.max_collection_elements = limit as usize, elements),
        ];
        for (kind, set, each) in limits {
            let [few, many] = [1_000, 3_000].map(|rows| least(&program, &chart(rows), kind, set));
            assert!(many - few >= 2_000 * each, "{kind:?} of {code}: {few} and {many}");
        }
    }
    // The rows of all chart bars count on one of them, and the message says so.
    let looped = program(&source("f() =>\n    s = 0.0\n    for i = 0 to 50\n        s += nz(close[i])\n    s\nx = L(f())\nplot(x.size())"));
    let light = program(&source("x = L(close * 2)\nplot(x.size())"));
    for (kind, bar, run) in [
        (RuntimeErrorKind::InstructionLimitExceeded, 10_000, u64::MAX),
        (
            RuntimeErrorKind::RunInstructionLimitExceeded,
            u64::MAX,
            10_000,
        ),
        (RuntimeErrorKind::InstructionLimitExceeded, 100, u64::MAX),
    ] {
        let options = RunOptions {
            max_instructions_per_bar: bar,
            max_instructions_per_run: run,
            ..RunOptions::default()
        };
        let program = if bar == 100 { &light } else { &looped };
        let errors = run_program(program, &chart(1_000), &options).runtime_errors;
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!((errors[0].kind, errors[0].bar_index), (kind, Some(0)));
        let end = "in the program of `request.security_lower_tf`: its first read runs the lower-timeframe bars of all chart bars";
        assert!(errors[0].message.ends_with(end), "{errors:?}");
        assert_eq!(errors[0].message.matches(end).count(), 1, "{errors:?}");
    }
    // Too many rows for the memory of the run stop it before any lane is built.
    let program = program(&source("x = L(close + hl2)\nplot(x.size())"));
    let chart = chart(1_000_000);
    let supplied = 2 * 3 * 1_000_000 * 8;
    let options = RunOptions {
        max_vm_bytes_per_run: supplied + 1_000_000,
        ..RunOptions::default()
    };
    let errors = run_program(&program, &chart, &options).runtime_errors;
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].kind, RuntimeErrorKind::VmMemoryLimitExceeded);
}

fn first_bars(data: &MarketData, bars: usize) -> MarketData {
    let mut data = data.clone();
    for lane in [
        &mut data.open,
        &mut data.high,
        &mut data.low,
        &mut data.close,
        &mut data.volume,
    ] {
        lane.truncate(bars);
    }
    data.time.truncate(bars);
    data
}

/// A session can have the rows of its later bars from the start. Its arrays are those of
/// a run over the same bars, also where ticks skip the call or run a bar again.
#[test]
fn a_live_session_matches_a_fresh_run() {
    let code = "f() =>\n    var float t = 0\n    t += nz(close)\n    ta.ema(nz(close), 4) + nz(t[3]) + hl2 + ta.tr(true)\nx = L(f())\nfloat y = na\nif bar_index % 3 != 1\n    y := L(ta.cum(nz(open))).sum()\nplot(x.sum())\nplot(x.size())\nplot(y)";
    let source = source(code);
    let program = program(&source);
    let data = chart_of(&lower_chart(), &lengths());
    let options = RunOptions::default();
    let start = 12;
    let mut session =
        IncrementalSession::new(&program, &first_bars(&data, start), &options).expect("a session");
    // The first ticks run the last bar of the history again.
    for bar in start - 1..start + 20 {
        for (price, is_bar_close) in [(4.0, false), (6.0, false), (5.0, true)] {
            let tick = Tick {
                standard_ohlc: None,
                bar_index: bar,
                open: 5.0,
                high: 9.0,
                low: 1.0,
                close: price,
                volume: 3.0,
                time: data.time[bar],
                trading_day: None,
                is_bar_close,
                time_now: None,
            };
            let live = session.advance(&[tick]);
            assert!(live.runtime_errors.is_empty(), "{:?}", live.runtime_errors);
            let fresh = run_program(&program, &first_bars(&data, bar + 1), &options);
            for plot in 0..3 {
                let value = |run: &RunResult| number(&run.plots[plot].values[bar]);
                assert_eq!(value(&live), value(&fresh), "plot {plot} of bar {bar}");
            }
        }
    }
}

/// Rows for the history alone leave the live bars empty, without an error.
#[test]
fn a_live_bar_without_rows_gives_empty_arrays() {
    let program = program(&source("x = L(close + open)\nplot(x.size())"));
    let data = chart_with(&[("Close", FOUR_ROWS), ("Open", FOUR_ROWS)]);
    let mut session =
        IncrementalSession::new(&program, &data, &RunOptions::default()).expect("a session");
    for bar in 4..7 {
        let tick = Tick {
            standard_ohlc: None,
            bar_index: bar,
            open: 5.0,
            high: 9.0,
            low: 1.0,
            close: 5.0,
            volume: 3.0,
            time: bar as i64 * 3_600_000,
            trading_day: None,
            is_bar_close: true,
            time_now: None,
        };
        let live = session.advance(&[tick]);
        assert!(live.runtime_errors.is_empty(), "{:?}", live.runtime_errors);
        assert_eq!(number(&live.plots[0].values[bar]), Some(0.0));
    }
}

/// Chart bars that a strategy skips still have rows for the calculation.
#[test]
fn a_strategy_that_skips_bars_calculates_every_row() {
    let chart = chart_with(&[("Close", FOUR_ROWS)]);
    let code =
        "x = request.security_lower_tf(syminfo.tickerid, \"5\", ta.cum(close))\nplot(x.sum())";
    let source = format!("//@version=6\nstrategy(\"t\", calc_bars_count = 1)\n{code}\n");
    let outcome = run_program(&program(&source), &chart, &RunOptions::default());
    assert!(
        outcome.runtime_errors.is_empty(),
        "{:?}",
        outcome.runtime_errors
    );
    assert_eq!(plots(&outcome)[0], [None, None, None, Some(46.0)]);
}

/// The values stay the same where a strategy runs a bar more than once.
#[test]
fn a_strategy_that_runs_a_bar_again_keeps_the_values() {
    let chart = chart_of(&lower_chart(), &lengths());
    let body = "x = request.security_lower_tf(syminfo.tickerid, \"5\", ta.cum(nz(close)))\nif bar_index % 4 == 0\n    strategy.entry(\"L\", strategy.long)\nif bar_index % 4 == 2\n    strategy.close(\"L\")\nplot(x.sum())\n";
    let values = |declaration: &str| {
        let source = format!("//@version=6\nstrategy(\"t\"{declaration})\n{body}");
        let outcome = run_program(&program(&source), &chart, &RunOptions::default());
        assert!(
            outcome.runtime_errors.is_empty(),
            "{:?}",
            outcome.runtime_errors
        );
        plots(&outcome).remove(0)
    };
    let once = values("");
    assert_eq!(values(", calc_on_every_history_tick = true"), once);
    assert_eq!(values(", calc_on_order_fills = true"), once);
}

/// The script begins on a later chart bar, and its requests do not.
#[test]
fn a_calculation_window_of_the_script_does_not_limit_the_rows() {
    let lower = lower_chart();
    let lengths = lengths();
    let chart = chart_of(&lower, &lengths);
    let code = format!(
        "xs = L(ta.ema(close, 9) + bar_index)\n{}ys = L(close)\n{}",
        shown("xs"),
        shown("ys")
    );
    let whole = program(&source(&code));
    let counted = source(&code).replace("\"t\"", "\"t\", calc_bars_count = 5");
    let counted = program(&counted);
    let start = lengths.len() - 5;
    let expected = plots(&run_program(&whole, &chart, &RunOptions::default()));
    let outcome = run_program(&counted, &chart, &RunOptions::default());
    assert!(
        outcome.runtime_errors.is_empty(),
        "{:?}",
        outcome.runtime_errors
    );
    for (own, all) in plots(&outcome).iter().zip(&expected) {
        assert_eq!(bits(&own[start..]), bits(&all[start..]));
        assert_eq!(own[..start], vec![None; start]);
    }

    // A session that begins with fewer bars goes on over the rows of its live ones.
    let history = lengths.len() - 3;
    let options = RunOptions::default();
    let values = |program: &Program| {
        let mut session =
            IncrementalSession::new(program, &first_bars(&chart, history), &options).unwrap();
        let mut values = Vec::new();
        // The first ticks run the last bar of the history again.
        for bar in history - 1..lengths.len() {
            for is_bar_close in [false, true] {
                let tick = Tick {
                    standard_ohlc: None,
                    bar_index: bar,
                    open: 5.0,
                    high: 9.0,
                    low: 1.0,
                    close: 5.0,
                    volume: 3.0,
                    time: chart.time[bar],
                    trading_day: None,
                    is_bar_close,
                    time_now: None,
                };
                let live = session.advance(&[tick]);
                assert!(live.runtime_errors.is_empty(), "{:?}", live.runtime_errors);
                values.push(plots(&live));
            }
        }
        values
    };
    for (own, all) in values(&counted).iter().zip(&values(&whole)) {
        for (own, all) in own.iter().zip(all) {
            assert_eq!(bits(&own[history - 5..]), bits(&all[history - 5..]));
        }
    }
}

/// A read past the history buffer starts the program again with a larger one.
#[test]
fn a_history_buffer_of_the_rows_grows() {
    let bars = 1_300_usize;
    let close: Vec<f64> = (0..bars).map(|bar| (bar * 7 % 101) as f64).collect();
    let mut chart = hourly(4);
    let rows = rows(&close, &[400, 400, 480, 20]);
    chart.security_lower_tf_data.insert(entry("Close"), rows);
    let code = "x = close * 2\nxs = L(x[int(bar_index * 0.9)])\nplot(xs.size())\nplot(xs.last())";
    for code in [code.to_owned(), code.replace("x[", "(close * 2)[")] {
        let outcome = run(&code, &chart, &RunOptions::default());
        let values = &plots(&outcome)[1];
        for (at, last) in values.iter().zip([399_usize, 799, 1279, 1299]) {
            let offset = (last as f64 * 0.9) as usize;
            assert_eq!(*at, Some(close[last - offset] * 2.0), "{code}");
        }
    }
}
