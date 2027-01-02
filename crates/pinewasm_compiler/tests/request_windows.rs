//! `calc_bars_count`: a request reads only the last bars of its history.
//!
//! The chart of these tests has the daily closes 1 to 28, from a Monday on, so the four
//! weekly closes are 7, 14, 21 and 28. The expected numbers are worked out by hand from
//! that. The other tests compare with a request without a count on a chart that starts
//! with the window.

use pinewasm_compiler::{
    compile, compile_with_libraries, run_program, CompileOptions, CompileResult,
    IncrementalSession, InputValue, MarketData, Program, RequestTimeframeBars, RunOptions,
    RunResult, RuntimeError, RuntimeErrorKind, Tick, Value,
};
use pinewasm_csil::CsilInstr;

const DAY: i64 = 86_400_000;
/// Monday, January 1, 2024, 00:00 UTC.
const START: i64 = 1_704_067_200_000;

type Row = Vec<Option<f64>>;

/// Daily bars with the closes 1, 2, 3 and so on.
fn days(bars: usize) -> MarketData {
    let close = |add: f64| (1..=bars).map(|day| day as f64 + add).collect();
    MarketData {
        open: close(-0.5),
        high: close(1.0),
        low: close(-1.0),
        close: close(0.0),
        volume: (1..=bars).map(|day| (day * 7 % 5) as f64 + 1.0).collect(),
        time: (0..bars).map(|bar| START + bar as i64 * DAY).collect(),
        timeframe: "1D".into(),
        ..MarketData::default()
    }
}

/// The bars of `data` in `range`.
fn cut(data: &MarketData, range: std::ops::Range<usize>) -> MarketData {
    let lane = |lane: &[f64]| lane[range.clone()].to_vec();
    let times = |lane: &[i64]| lane.get(range.clone()).unwrap_or_default().to_vec();
    MarketData {
        open: lane(&data.open),
        high: lane(&data.high),
        low: lane(&data.low),
        close: lane(&data.close),
        volume: lane(&data.volume),
        time: times(&data.time),
        time_close: times(&data.time_close),
        trading_day: times(&data.trading_day),
        timeframe: data.timeframe.clone(),
        ..MarketData::default()
    }
}

/// `R(` in `code` stands for a request of the chart's symbol, and `L(` for one of its
/// lower-timeframe bars.
fn source(code: &str) -> String {
    let code = code.replace("R(", "request.security(syminfo.tickerid, ");
    let code = code.replace("L(", "request.security_lower_tf(syminfo.tickerid, ");
    format!("//@version=6\nindicator(\"t\")\n{code}\n")
}

fn checked(code: &str) -> CompileResult {
    compile(&source(code), CompileOptions::default())
}

fn program(code: &str) -> Program {
    let result = checked(code);
    assert!(result.success, "{code}\n{:?}", result.diagnostics);
    result.program.expect("a compiled program")
}

fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Float(value) => Some(*value),
        Value::Int(value) => Some(*value as f64),
        Value::Na => None,
        other => panic!("a plot of {other:?}"),
    }
}

fn plots(run: &RunResult) -> Vec<Row> {
    let plots = run.plots.iter();
    plots
        .map(|plot| plot.values.iter().map(number).collect())
        .collect()
}

fn run_with(code: &str, data: &MarketData, options: &RunOptions) -> Vec<Row> {
    let run = run_program(&program(code), data, options);
    assert!(
        run.runtime_errors.is_empty(),
        "{code}\n{:?}",
        run.runtime_errors
    );
    plots(&run)
}

fn run(code: &str, data: &MarketData) -> Vec<Row> {
    run_with(code, data, &RunOptions::default())
}

fn failure(code: &str, data: &MarketData, options: &RunOptions) -> RuntimeError {
    let errors = run_program(&program(code), data, options).runtime_errors;
    assert_eq!(errors.len(), 1, "{code}\n{errors:?}");
    errors[0].clone()
}

/// The codes and the messages of the errors of `code`.
fn refused(code: &str) -> Vec<(String, String)> {
    let result = checked(code);
    assert!(!result.success, "accepted: {code}");
    let errors = result.diagnostics.iter().filter(|error| error.is_error());
    errors
        .map(|error| {
            let notes = error.notes.concat();
            let code = error.code.clone().unwrap_or_default();
            (code, format!("{} {notes}", error.message))
        })
        .collect()
}

fn inputs(chosen: &[(u32, InputValue)]) -> RunOptions {
    let mut options = RunOptions::default();
    options.inputs.extend(chosen.iter().cloned());
    options
}

/// 28 values: `runs` has each value with how many bars it holds.
fn held(runs: &[(usize, Option<f64>)]) -> Row {
    let row: Row = runs
        .iter()
        .flat_map(|(bars, value)| vec![*value; *bars])
        .collect();
    assert_eq!(row.len(), 28);
    row
}

#[test]
fn a_count_limits_the_requested_bars_not_the_chart_bars() {
    let data = days(28);
    let weekly = |count: &str| run(&format!("plot(R(\"1W\", close{count}))"), &data)[0].clone();
    assert_eq!(
        weekly(", calc_bars_count = 2"),
        held(&[(20, None), (7, Some(21.0)), (1, Some(28.0))])
    );
    assert_eq!(
        weekly(", calc_bars_count = 3"),
        held(&[
            (13, None),
            (7, Some(14.0)),
            (7, Some(21.0)),
            (1, Some(28.0))
        ])
    );
    // The same as the eighth argument, and for an expression and a calculation.
    let bool = "ignore_invalid_symbol";
    for code in [
        "plot(R(\"1W\", close, barmerge.gaps_off, barmerge.lookahead_off, false, currency.NONE, 2))".to_owned(),
        "plot(R(\"1W\", close * 2, calc_bars_count = 2) / 2)".to_owned(),
        "f() =>\n    float x = 0\n    x += close\n    x\nplot(R(\"1W\", f(), calc_bars_count = 2))".to_owned(),
        format!("plot(request.security(calc_bars_count = 2, expression = close, timeframe = \"1W\", symbol = syminfo.tickerid, {bool} = true))"),
        "[a, b] = R(\"1W\", [close, open], calc_bars_count = 2)\nplot(a)".to_owned(),
        "f() => R(\"1W\", [close, open], calc_bars_count = 2)\n[a, b] = f()\nplot(a)".to_owned(),
    ] {
        assert_eq!(run(&code, &data)[0], weekly(", calc_bars_count = 2"), "{code}");
    }
    // Daily bars are the chart's own here.
    let daily = run("plot(R(\"1D\", close, calc_bars_count = 3))", &data);
    assert_eq!(
        daily[0],
        held(&[
            (25, None),
            (1, Some(26.0)),
            (1, Some(27.0)),
            (1, Some(28.0))
        ])
    );
}

#[test]
fn the_first_bar_of_the_window_is_bar_zero() {
    let code = "f() =>\n    var n = 0\n    n += 1\n    n\nr(x) => R(\"1W\", x, calc_bars_count = 2)\n\
        plot(r(bar_index))\nplot(r(close[1]))\nplot(r(ta.sma(close, 2)))\nplot(r(ta.cum(1)))\nplot(r(f()))\n\
        plot(r(last_bar_index))\nplot(r(barstate.isfirst ? 1 : 0))\nplot(r(nz(close[1], -1)))";
    let plots = run(code, &days(28));
    let at = |bar: usize| -> Row { plots.iter().map(|plot| plot[bar]).collect() };
    let some = |values: &[f64]| -> Row { values.iter().copied().map(Some).collect() };
    assert_eq!(at(19), vec![None; 8]);
    let mut first = some(&[0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, -1.0]);
    first[1] = None;
    first[2] = None;
    assert_eq!(at(20), first);
    assert_eq!(at(27), some(&[1.0, 21.0, 24.5, 2.0, 2.0, 1.0, 0.0, 21.0]));
}

#[test]
fn every_gap_and_lookahead_mode_keeps_its_mapping() {
    let data = days(28);
    let weekly = |gaps: &str, lookahead: &str| {
        let code = format!("plot(R(\"1W\", close, barmerge.gaps_{gaps}, barmerge.lookahead_{lookahead}, calc_bars_count = 2))");
        run(&code, &data)[0].clone()
    };
    let gap = |bars| (bars, None);
    assert_eq!(
        weekly("on", "off"),
        held(&[gap(20), (1, Some(21.0)), gap(6), (1, Some(28.0))])
    );
    assert_eq!(
        weekly("off", "on"),
        held(&[gap(14), (7, Some(21.0)), (7, Some(28.0))])
    );
    assert_eq!(
        weekly("on", "on"),
        held(&[gap(14), (1, Some(21.0)), gap(6), (1, Some(28.0)), gap(6)])
    );
}

/// The merge modes in the order of the arguments.
const MODES: [&str; 4] = [
    "barmerge.gaps_off, barmerge.lookahead_off",
    "barmerge.gaps_off, barmerge.lookahead_on",
    "barmerge.gaps_on, barmerge.lookahead_off",
    "barmerge.gaps_on, barmerge.lookahead_on",
];

/// Functions and expressions of every form that a request takes.
const FORMS: &str = "n = input.int(3)\nf() =>\n    var float t = 0\n    var a = array.new_float()\n    t += close\n    a.push(high)\n    if a.size() > 3\n        a.shift()\n    t + a.sum() + nz(close[2])\n";
const EXPRESSIONS: [&str; 14] = [
    "close",
    "hl2",
    "volume",
    "close * 2 - open[1]",
    "ta.sma(close, n)",
    "ta.ema(close, 3)",
    "ta.rsi(close, 2)",
    "ta.atr(2)",
    "ta.highest(3)",
    "f()",
    "bar_index",
    "time",
    "timeframe.change(\"1M\") ? 1 : 0",
    "ta.change(close) > 0 ? dayofmonth : ta.barssince(close > 20)",
];

/// The oracle is a request without a count, on a chart that starts where the window does.
#[test]
fn a_counted_request_equals_the_request_on_a_shortened_chart() {
    let data = days(120);
    // The first chart bar of the last `count` bars: weeks start on Mondays, and the 120
    // days are January to April 29. Every bar of a week or month before is complete.
    let cuts = [
        ("1W", 5, 91),
        ("1W", 18, 0),
        ("1M", 2, 60),
        ("1M", 3, 31),
        ("1D", 9, 111),
        ("", 9, 111),
        ("timeframe.period", 40, 80),
    ];
    let shown = |timeframe: &str, count: &str| {
        let timeframe = if timeframe.contains('.') {
            timeframe.to_owned()
        } else {
            format!("\"{timeframe}\"")
        };
        let mut code = FORMS.to_owned();
        for modes in MODES {
            for expression in EXPRESSIONS {
                code += &format!("plot(R({timeframe}, {expression}, {modes}{count}))\n");
            }
            code += &format!("[a, b, c] = R({timeframe}, [close + f(), bar_index, close > 100], {modes}{count})\nplot(a)\nplot(b)\nplot(c ? 1 : 0)\n");
        }
        code
    };
    for (timeframe, count, first) in cuts {
        for chosen in [2, 3] {
            let options = inputs(&[(0, InputValue::Int(chosen))]);
            let mut counted = Vec::new();
            let mut whole = Vec::new();
            let texts = [
                shown(timeframe, &format!(", calc_bars_count = {count}")),
                shown(timeframe, ""),
            ];
            // A tuple of the same names in one scope is an error, so each mode runs alone.
            for text in texts.iter().zip([true, false]) {
                let (text, is_counted) = text;
                let body = text.strip_prefix(FORMS).expect("the functions");
                let per_mode = body.lines().count() / MODES.len();
                let lines: Vec<&str> = body.lines().collect();
                for lines in lines.chunks(per_mode) {
                    let code = format!("{FORMS}{}", lines.join("\n"));
                    if is_counted {
                        counted.extend(run_with(&code, &data, &options));
                    } else {
                        whole.extend(run_with(&code, &cut(&data, first..120), &options));
                    }
                }
            }
            assert_eq!(counted.len(), MODES.len() * (EXPRESSIONS.len() + 3));
            for (at, (counted, whole)) in counted.iter().zip(&whole).enumerate() {
                let what = format!("plot {at} on {timeframe:?} with {count}");
                assert_eq!(&counted[first..], &whole[..], "{what}");
                // `c ? 1 : 0` shows a missing bool as 0.
                let before = &counted[..first];
                let empty =
                    |value: &Option<f64>| value.is_none() || (*value == Some(0.0) && at % 17 == 16);
                assert!(before.iter().all(empty), "{what}");
            }
        }
    }
}

#[test]
fn a_count_works_with_host_bars() {
    let mut data = days(28);
    let weeks = |values: [f64; 4]| values.to_vec();
    data.request_bars.insert(
        "1W".into(),
        RequestTimeframeBars {
            time: (0..4).map(|week| START + week * 7 * DAY).collect(),
            open: weeks([1.0, 2.0, 3.0, 4.0]),
            high: weeks([900.0; 4]),
            low: weeks([0.0; 4]),
            close: weeks([100.0, 200.0, 300.0, 400.0]),
            volume: weeks([1.0; 4]),
            time_close: (1..5).map(|week| START + week * 7 * DAY).collect(),
        },
    );
    let code = "plot(R(\"1W\", close, calc_bars_count = 2))\nplot(R(\"1W\", nz(close[1]) + bar_index, calc_bars_count = 2))\nplot(R(\"1W\", time_close, calc_bars_count = 2))";
    let plots = run(code, &data);
    assert_eq!(
        plots[0],
        held(&[(20, None), (7, Some(300.0)), (1, Some(400.0))])
    );
    assert_eq!(
        plots[1],
        held(&[(20, None), (7, Some(0.0)), (1, Some(301.0))])
    );
    let close = |week: i64| Some((START + week * 7 * DAY) as f64);
    assert_eq!(plots[2], held(&[(20, None), (7, close(3)), (1, close(4))]));
}

/// Lanes that the host leaves out are empty, and none of them has a part to cut off.
#[test]
fn a_window_needs_no_optional_lane() {
    let mut data = days(28);
    let code = "plot(R(\"1W\", close, calc_bars_count = 1))\nplot(R(\"\", close, calc_bars_count = 1))\nplot(R(\"\", timenow - time, calc_bars_count = 1))\nplot(R(\"1W\", timenow - time, calc_bars_count = 1))";
    let expected = run(code, &data);
    assert_eq!(expected[0][27], Some(28.0));
    assert_eq!(expected[0][26], None);
    assert_eq!(expected[1][26..], [None, Some(28.0)]);
    data.trading_day = data.time.clone();
    assert_eq!(run(code, &data), expected);
    data.trading_day.clear();
    data.time_close = data.time.iter().map(|time| time + DAY).collect();
    assert_eq!(run(code, &data), expected);
}

/// A host's bar can open before the first chart bar, and then no trading day is known for
/// it. Before the window that does not matter.
#[test]
fn a_bar_before_the_window_needs_no_trading_day() {
    const HOUR: i64 = 3_600_000;
    // Hourly bars from hour 28 on, in trading days that start at 05:00.
    let hours: Vec<i64> = (28..96).map(|hour| START + hour * HOUR).collect();
    let day = |open: &i64| (open - 5 * HOUR).div_euclid(DAY) * DAY;
    let mut data = days(hours.len());
    data.timeframe = "60".into();
    data.time_close = hours.iter().map(|open| open + HOUR).collect();
    data.trading_day = hours.iter().map(day).collect();
    data.time = hours;
    data.syminfo.session_hours = "24x7".into();
    let opens = (0..24).map(|bar| START + bar * 4 * HOUR);
    let lane: Vec<f64> = (0..24).map(f64::from).collect();
    data.request_bars.insert(
        "240".into(),
        RequestTimeframeBars {
            time: opens.clone().collect(),
            time_close: opens.map(|open| open + 4 * HOUR).collect(),
            open: lane.clone(),
            high: lane.clone(),
            low: lane.clone(),
            close: lane.clone(),
            volume: lane,
        },
    );
    let code = |count: usize| {
        format!(
            "plot(R(\"240\", ta.barssince(timeframe.change(\"1D\")), calc_bars_count = {count}))"
        )
    };
    // Bar 7 opens with the first chart bar, at 04:00 on the first trading day. The next
    // one, at 08:00, is the first that opens on the second.
    let plots = run(&code(17), &data);
    let shown: Vec<_> = plots[0]
        .iter()
        .skip(3)
        .step_by(4)
        .copied()
        .take(4)
        .collect();
    assert_eq!(shown, [None, Some(0.0), Some(1.0), Some(2.0)]);
    let error = failure(&code(18), &data, &RunOptions::default());
    assert!(
        error
            .message
            .contains("the trading day of the requested bar"),
        "{error:?}"
    );
}

#[test]
fn a_count_follows_inputs_and_simple_values() {
    let data = days(28);
    let weekly = |count: usize| {
        let code = format!("plot(R(\"1W\", close, calc_bars_count = {count}))");
        run(&code, &data)[0].clone()
    };
    let all = run("plot(R(\"1W\", close))", &data)[0].clone();
    assert_ne!(weekly(2), all);
    let counted = |code: &str, count: &str, options: &RunOptions| {
        let code = format!("{code}\nplot(R(\"1W\", close, calc_bars_count = {count}))");
        run_with(&code, &data, options)[0].clone()
    };
    let default = RunOptions::default();
    let chosen = |bars: i64| inputs(&[(0, InputValue::Int(bars))]);
    for (code, count, bars) in [
        ("n = input.int(2)", "n", 2),
        ("", "input.int(2)", 2),
        ("n = input.int(1)\nm = n + 1", "m", 2),
        ("", "timeframe.isdaily ? 2 : 1", 2),
        ("", "timeframe.isweekly ? 2 : 1", 1),
        ("", "int(28 * 86400 / timeframe.in_seconds(\"1W\")) - 2", 2),
        ("", "math.max(1, input.int(2))", 2),
        // The whole part counts.
        ("", "7 / 3", 2),
        ("n = input.int(7)", "n / 3", 2),
        ("const int N = 2", "N", 2),
        ("int n = str.length(syminfo.timezone) > 0 ? 2 : 1", "n", 2),
    ] {
        assert_eq!(
            counted(code, count, &default),
            weekly(bars),
            "{code} {count}"
        );
    }
    let code = "n = input.int(2)";
    assert_eq!(counted(code, "n", &chosen(1)), weekly(1));
    assert_eq!(counted(code, "n", &chosen(3)), weekly(3));
    assert_eq!(counted(code, "n", &chosen(0)), all);
    // A half is no bar, which is the same as zero.
    assert_eq!(counted("", "1 / 2", &default), all);
    assert_eq!(counted("", "-1 / 2", &default), all);
    assert_eq!(counted(code, "n / 2", &chosen(1)), all);

    // Through a function, and one function with several counts.
    let code = "f(simple int bars) => R(\"1W\", close, calc_bars_count = bars)\nplot(f(2))\ng(bars) => R(\"1W\", close * 2, calc_bars_count = bars)\nplot(g(input.int(3)))\nplot(R(\"1W\", low))";
    let plots = run(code, &data);
    assert_eq!(plots[0], weekly(2));
    let doubled: Row = weekly(3).iter().map(|x| x.map(|x| x * 2.0)).collect();
    assert_eq!(plots[1], doubled);
}

#[test]
fn a_library_function_can_state_a_count() {
    let library = "//@version=6\nlibrary(\"Weeks\")\nexport weekly(simple int bars) => request.security(syminfo.tickerid, \"1W\", close + 0, calc_bars_count = bars)\n";
    let libraries = [("user/Weeks/1".to_owned(), library.to_owned())];
    let source = source("import user/Weeks/1 as w\nplot(w.weekly(2))");
    let result = compile_with_libraries(&source, &libraries, CompileOptions::default());
    assert!(result.success, "{:?}", result.diagnostics);
    let program = result.program.expect("a program");
    let run = run_program(&program, &days(28), &RunOptions::default());
    assert_eq!(
        plots(&run)[0],
        held(&[(20, None), (7, Some(21.0)), (1, Some(28.0))])
    );
}

#[test]
fn zero_and_a_large_count_mean_all_bars() {
    let data = days(28);
    let code = |count: &str| {
        format!("n = input.int(0)\nplot(n)\nplot(R(\"1W\", close{count}))\nplot(R(\"1W\", ta.sma(close, 2) + bar_index{count}))\nplot(R(\"1W\", nz(close[bar_index % 2]){count}))\nx = L(\"60\", close{count})\nplot(x.size())")
    };
    let whole = program(&code(""));
    let text = |program: &Program| {
        let code = &program.main().code;
        format!("{code:?}{}", program.request_programs.len())
    };
    // A constant zero compiles like no count at all, also through a function.
    for zero in ["0", "1 - 1", "false ? 1 : 0", "1 / 2"] {
        let counted = program(&code(&format!(", calc_bars_count = {zero}")));
        assert_eq!(text(&counted), text(&whole), "{zero}");
    }
    let nested = |count: &str| program(&format!("f(n) => R(\"1W\", close{count})\nplot(f(0))"));
    assert_eq!(text(&nested(", calc_bars_count = n")), text(&nested("")));
    let expected = run(&code(""), &data);
    for count in ["n", "1000", "4", "4294967296 * 8"] {
        let counted = run(&code(&format!(", calc_bars_count = {count}")), &data);
        assert_eq!(counted, expected, "{count}");
    }
}

/// A call with a count and one without it keep their own form in one function.
#[test]
fn a_count_in_one_call_leaves_the_other_calls_of_a_function_alone() {
    let kinds = |code: &str| {
        let program = program(code);
        let count = |of: fn(&CsilInstr) -> bool| {
            let code = &program.main().code;
            code.iter().filter(|instr| of(instr)).count()
        };
        (
            count(|instr| matches!(instr, CsilInstr::ReadSecurity { .. })),
            count(|instr| matches!(instr, CsilInstr::ReadSecurityExpr { .. })),
            count(|instr| matches!(instr, CsilInstr::ReadRequestProgram { .. })),
            count(|instr| matches!(instr, CsilInstr::LimitRequest { .. })),
        )
    };
    let f = "f(x, n) => R(\"1W\", x, calc_bars_count = n)\n";
    assert_eq!(
        kinds(&format!("{f}plot(f(close, 5) + f(close, 0))")),
        (1, 0, 1, 1)
    );
    assert_eq!(
        kinds(&format!("{f}plot(f(close, 0) + f(close, 5))")),
        (1, 0, 1, 1)
    );
    assert_eq!(
        kinds(&format!("{f}plot(f(close * 2, 5) + f(close * 2, 0))")),
        (0, 1, 1, 1)
    );
}

#[test]
fn a_bad_count_is_refused() {
    for request in [
        "R(\"1W\", close, calc_bars_count = {})",
        "L(\"60\", close, calc_bars_count = {}).size()",
        "L(\"60\", close * 2, calc_bars_count = {}).size()",
    ] {
        for (code, count, error, message) in [
            (
                "",
                "bar_index",
                "E0219",
                "must be a simple int, found series int",
            ),
            (
                "int n = 2\nif close > 3\n    n := 3",
                "n",
                "E0219",
                "must be a simple int, found series int",
            ),
            (
                "n = close > open ? 2 : 3",
                "n",
                "E0219",
                "must be a simple int, found series int",
            ),
            ("", "-1", "E0219", "must be 0 or more, found -1"),
            (
                "const int N = -4",
                "N",
                "E0219",
                "must be 0 or more, found -4",
            ),
            ("", "-7 / 3", "E0219", "must be 0 or more, found -2"),
            ("", "na", "E0219", "found na"),
            ("", "1.5", "E0205", "must be int, found float"),
            ("", "true", "E0205", "must be int, found bool"),
            ("", "\"all\"", "E0205", "must be int, found string"),
        ] {
            let request = request.replace("{}", count);
            let errors = refused(&format!("{code}\nplot({request})"));
            assert_eq!(errors.len(), 1, "{request}: {errors:?}");
            assert_eq!(errors[0].0, error, "{request}: {errors:?}");
            assert!(errors[0].1.contains(message), "{request}: {errors:?}");
        }
    }
    let errors = refused("f(n) => R(\"1W\", close, calc_bars_count = n)\nplot(f(bar_index))");
    assert_eq!(errors[0].0, "E0219");
}

#[test]
fn a_negative_count_from_an_input_stops_the_run() {
    let data = days(28);
    let options = inputs(&[(0, InputValue::Int(-3))]);
    let code = "n = input.int(1)\nfloat x = 0\nif bar_index > 4\n    x := R(\"1W\", close, calc_bars_count = n)\nplot(x)";
    let error = failure(code, &data, &options);
    assert_eq!(error.kind, RuntimeErrorKind::Unsupported);
    assert_eq!(error.bar_index, Some(5));
    assert!(
        error
            .message
            .contains("`calc_bars_count` must be 0 or more, found -3"),
        "{error:?}"
    );
    // A request that never runs reads no count.
    run_with(&code.replace("> 4", "> 99"), &data, &options);
    // Another call's count would be used, but this one is still wrong.
    let code = "n = input.int(1)\nplot(R(\"1W\", close, calc_bars_count = 2))\nplot(R(\"1W\", close, calc_bars_count = n))";
    assert_eq!(failure(code, &data, &options).bar_index, Some(0));
    // This value is only known to be missing when the script runs.
    let error = failure(
        "int n = na\nplot(R(\"1W\", close, calc_bars_count = n))",
        &data,
        &RunOptions::default(),
    );
    assert!(error.message.contains("found na"), "{error:?}");
}

#[test]
fn the_first_call_decides_the_count() {
    let data = days(28);
    let two = held(&[(20, None), (7, Some(21.0)), (1, Some(28.0))]);
    let one = held(&[(27, None), (1, Some(28.0))]);
    let both = |code: &str, expected: &Row| {
        let plots = run(code, &data);
        assert_eq!(&plots[0], expected, "{code}");
        assert_eq!(&plots[1], expected, "{code}");
    };
    both(
        "plot(R(\"1W\", close, calc_bars_count = 2))\nplot(R(\"1W\", close, calc_bars_count = 1))",
        &two,
    );
    both(
        "plot(R(\"1W\", close, calc_bars_count = 1))\nplot(R(\"1W\", close, calc_bars_count = 2))",
        &one,
    );
    // Variables, brackets and the way to the timeframe do not matter.
    both("a = close\nb = close\nw = input.timeframe(\"1W\")\nplot(R(\"1W\", a, calc_bars_count = 2))\nplot(R(w, (b), calc_bars_count = 1))", &two);
    both("f(x) =>\n    y = x + 1\n    y - 1\ng(z) =>\n    other = z + 1\n    other - 1\nplot(R(\"1W\", f(close), calc_bars_count = 2))\nplot(R(\"W\", g(close), calc_bars_count = 1))", &two);
    // The merge modes are not part of the expression.
    let plots = run("plot(R(\"1W\", close, calc_bars_count = 2))\nplot(R(\"1W\", close, lookahead = barmerge.lookahead_on, calc_bars_count = 1))", &data);
    assert_eq!(
        plots[1],
        held(&[(14, None), (7, Some(21.0)), (7, Some(28.0))])
    );
    // Neither are the names of the variables that a script keeps.
    both("f() =>\n    var float a = 0\n    a += 1\n    close + a - a\ng() =>\n    var float b = 0\n    b += 1\n    close + b - b\nplot(R(\"1W\", f(), calc_bars_count = 1))\nplot(R(\"1W\", g(), calc_bars_count = 2))", &one);
}

/// A variable or a parameter that passes a value on does not make another expression.
#[test]
fn a_value_in_a_variable_is_the_same_expression() {
    let data = days(28);
    let four = |code: &str, options: &RunOptions| {
        let code = format!("f(x, n) => R(\"1D\", x, calc_bars_count = n)\ng(x, n) => f(x, n)\nh(x, n) => R(\"1D\", x, calc_bars_count = n + 0)\nk(x) =>\n    var float t = 0\n    t += x\n    t\nlen = input.int(2)\nfactor = input.float(1.5)\nfour = input.int(4)\nc = close\nfloat d = c\ni = bar_index\n{code}");
        let plots = run_with(&code, &data, options);
        for plot in &plots {
            let shown = plot.iter().rposition(Option::is_none).map(|last| 27 - last);
            assert_eq!(shown, Some(4), "{code}\n{plot:?}");
        }
    };
    let pairs = [
        ("c", "close"),
        ("d", "close"),
        ("i", "bar_index"),
        ("c[1]", "close[1]"),
        ("nz(c[four])", "nz(close[four])"),
        ("d - c[1]", "close - close[1]"),
        ("c * 2 + 1", "close * 2 + 1"),
        ("c > open ? c : open", "close > open ? close : open"),
        ("nz(ta.sma(c, 2)) + c", "nz(ta.sma(close, 2)) + close"),
        ("nz(ta.sma(c, len))", "nz(ta.sma(close, len))"),
        (
            "nz(ta.ema(d, len + 1)) * factor",
            "nz(ta.ema(close, len + 1)) * factor",
        ),
        ("nz(ta.change(c, len))", "nz(ta.change(close, len))"),
        ("nz(ta.highest(c, 3)[1])", "nz(ta.highest(close, 3)[1])"),
        ("k(c)", "k(close)"),
        ("k(d + 1)", "k(close + 1)"),
        (
            "str.length(str.tostring(c) + \"a\")",
            "str.length(str.tostring(close) + \"a\")",
        ),
    ];
    let options = RunOptions::default();
    let chosen = inputs(&[(0, InputValue::Int(3)), (1, InputValue::Float(0.5))]);
    for (kept, direct) in pairs {
        // Bars of the window without a value would hide where it starts.
        let (kept, direct) = (format!("nz({kept})"), format!("nz({direct})"));
        for (first, second) in [(&kept, &direct), (&direct, &kept)] {
            for (one, two) in [("f", "R"), ("R", "g"), ("g", "h"), ("h", "f")] {
                let call = |by: &str, value: &str, n: &str| match by {
                    "R" => format!("plot(R(\"1D\", {value}, calc_bars_count = {n}))"),
                    _ => format!("plot({by}({value}, {n}))"),
                };
                let (one, two) = (call(one, first, "four"), call(two, second, "2"));
                for options in [&options, &chosen] {
                    four(&format!("{one}\n{two}"), options);
                }
            }
        }
    }
    // In a library too.
    let library = "//@version=6\nlibrary(\"Weeks\")\nexport f(float x, simple int n) => request.security(syminfo.tickerid, \"1W\", x, calc_bars_count = n)\n";
    let code = source(
        "import me/Weeks/1 as w\nplot(w.f(close, 2))\nplot(R(\"1W\", close, calc_bars_count = 1))",
    );
    let libraries = [("me/Weeks/1".to_owned(), library.to_owned())];
    let compiled = compile_with_libraries(&code, &libraries, CompileOptions::default());
    let program = compiled.program.expect("a compiled program");
    let plots = plots(&run_program(&program, &data, &options));
    assert_eq!(
        plots[1],
        held(&[(20, None), (7, Some(21.0)), (1, Some(28.0))])
    );
}

/// What a variable holds is another expression where the price is not the only value of it.
#[test]
fn a_variable_that_is_not_only_a_price_counts_on_its_own() {
    let data = days(28);
    for (expression, before) in [
        ("nz(x)", "var float x = close"),
        ("nz(x)", "float x = close\nif bar_index > 3\n    x := high"),
        ("nz(x)", "float x = na\nif bar_index > 3\n    x := close"),
        ("nz(x[1])", "x = close"),
        ("nz(x)", "x = high"),
        ("nz(x)", "x = input.float(1)"),
    ] {
        let code = format!("{before}\nplot(R(\"1D\", {expression}, calc_bars_count = 4))\nplot(R(\"1D\", nz(close), calc_bars_count = 2))");
        let plots = run(&code, &data);
        let shown = plots.iter().map(|plot| plot.iter().flatten().count());
        assert_eq!(shown.collect::<Vec<_>>(), [4, 2], "{code}");
    }
}

/// A request in an argument of another one runs first, so its count decides. The other one
/// comes first in the script.
#[test]
fn a_request_in_an_argument_decides_the_count() {
    let data = days(28);
    let two = held(&[(20, None), (7, Some(21.0)), (1, Some(28.0))]);
    let function = "g(int n) =>\n    y = R(\"1W\", close, calc_bars_count = n)\n    n\nmethod m(int n) => g(n)\nq() =>\n    var y = R(\"1W\", close, calc_bars_count = 2)\n    barmerge.gaps_off\n";
    for request in [
        "R(\"1W\", close, calc_bars_count = g(2))",
        "R(\"1W\", close, calc_bars_count = g(2) + 1)",
        "R(\"1W\", close, calc_bars_count = (2).m())",
        "R(\"1W\", close, q(), calc_bars_count = 3)",
        "R(timeframe = \"1W\", expression = close, calc_bars_count = g(2) - 1)",
    ] {
        let request = request.replace(
            "R(timeframe",
            "request.security(symbol = syminfo.tickerid, timeframe",
        );
        let code = format!("{function}plot({request})");
        assert_eq!(run(&code, &data)[..], *std::slice::from_ref(&two), "{code}");
    }
    let code = format!("{function}[c, o] = R(\"1W\", [close, open], calc_bars_count = g(2))\nplot(c)\n[d, p] = R(\"1W\", [close, open], calc_bars_count = 1)\nplot(d)");
    assert_eq!(run(&code, &data), [two.clone(), two]);
    let data = with_rows(&[("60/Close", &[&[1.0, 2.0], &[3.0, 4.0], &[5.0, 6.0]])]);
    let code = "g(int n) =>\n    y = L(\"60\", close * 2, calc_bars_count = n)\n    n\nx = L(\"60\", close * 2, calc_bars_count = g(3) - 2)";
    let shown = arrays(code, &data, &RunOptions::default());
    assert_eq!(shown, some(&[&[], &[8.0], &[10.0, 12.0]]));
}

/// The chart's own timeframe is one context, however the call gives it.
#[test]
fn the_charts_timeframe_is_one_context() {
    let weeks = {
        let mut data = days(28);
        data.time = (0..28).map(|bar| START + bar * 7 * DAY).collect();
        data.timeframe = "1W".into();
        data
    };
    let daily = days(28);
    let names = ["\"\"", "timeframe.period", "\"D\"", "\"1D\"", "\"1440\""];
    let weekly = ["\"\"", "timeframe.period", "\"W\"", "\"1W\""];
    for (data, names) in [(&daily, &names[..]), (&weeks, &weekly[..])] {
        for first in names {
            for second in names {
                let code = format!("plot(R({first}, close, calc_bars_count = 3))\nplot(R({second}, close, calc_bars_count = 1))");
                let plots = run(&code, data);
                let shown = |plot: &Row| plot.iter().flatten().count();
                assert_eq!([shown(&plots[0]), shown(&plots[1])], [3, 3], "{code}");
            }
        }
    }
}

#[test]
fn other_expressions_and_timeframes_keep_their_own_count() {
    let data = days(28);
    let bars = |code: &str| -> Vec<usize> {
        let plots = run(code, &data);
        let shown = plots.iter().map(|plot| {
            let mut values: Vec<_> = plot.iter().flatten().map(|x| x.to_bits()).collect();
            values.dedup();
            values.len()
        });
        shown.collect()
    };
    assert_eq!(bars("plot(R(\"1W\", close, calc_bars_count = 2))\nplot(R(\"1W\", high, calc_bars_count = 1))"), [2, 1]);
    assert_eq!(bars("plot(R(\"1W\", close, calc_bars_count = 2))\nplot(R(\"1D\", close, calc_bars_count = 5))"), [2, 5]);
    assert_eq!(bars("plot(R(\"1W\", close + 1, calc_bars_count = 2))\nplot(R(\"1W\", close + 2, calc_bars_count = 1))"), [2, 1]);
    assert_eq!(bars("plot(R(\"1W\", ta.sma(close, 1), calc_bars_count = 3))\nplot(R(\"1W\", ta.sma(close, 2), calc_bars_count = 3))"), [3, 2]);
    // Two inputs can differ, although they start with the same value.
    assert_eq!(bars("a = input.int(1)\nb = input.int(1)\nplot(R(\"1W\", close + a, calc_bars_count = 2))\nplot(R(\"1W\", close + b, calc_bars_count = 1))"), [2, 1]);
    // A price of its own is not a tuple that holds it.
    assert_eq!(bars("[c, h] = R(\"1W\", [close, high], calc_bars_count = 1)\nplot(c)\nplot(R(\"1W\", close, calc_bars_count = 2))"), [1, 2]);
    // A call without a count, or with zero, has all bars and leaves the others alone.
    let zero = "n = input.int(0)\nplot(R(\"1W\", close, calc_bars_count = n))";
    let counted = "plot(R(\"1W\", close, calc_bars_count = 2))";
    let whole = "plot(R(\"1W\", close))";
    assert_eq!(bars(&format!("{zero}\n{counted}\n{whole}")), [4, 2, 4]);
    assert_eq!(bars(&format!("{whole}\n{counted}\n{zero}")), [4, 2, 4]);
}

#[test]
fn the_first_call_is_the_first_one_that_runs() {
    let code = "float x = na\nif bar_index > 5\n    x := R(\"1W\", close, calc_bars_count = 3)\nplot(x)\nplot(R(\"1W\", close, calc_bars_count = 1))";
    let plots = run(code, &days(28));
    let one = held(&[(27, None), (1, Some(28.0))]);
    assert_eq!(plots, [one.clone(), one]);
}

#[test]
fn a_count_for_another_symbol_is_refused() {
    for (request, cause) in [
        ("request.security(\"NASDAQ:AAPL\", \"1W\", close, calc_bars_count = 5)", "with another symbol"),
        ("request.security(\"NASDAQ:AAPL\", \"1W\", ta.sma(close, 3), calc_bars_count = input.int(5))", "with another symbol"),
        ("request.security(input.symbol(\"NASDAQ:AAPL\"), \"1W\", close, calc_bars_count = 5)", "with a symbol that the run works out"),
        ("request.security(bar_index > 3 ? \"NASDAQ:AAPL\" : \"NASDAQ:MSFT\", \"1W\", close, calc_bars_count = 5)", "read each time the call runs"),
        ("request.security(syminfo.tickerid, bar_index > 3 ? \"1W\" : \"1M\", close, calc_bars_count = 5)", "read each time the call runs"),
    ] {
        let errors = refused(&format!("plot({request})"));
        assert_eq!(errors.len(), 1, "{request}: {errors:?}");
        assert_eq!(errors[0].0, "E0242", "{request}: {errors:?}");
        assert!(errors[0].1.contains(cause), "{request}: {errors:?}");
        // Zero asks for nothing that the host's series do not have.
        let zero = request.replace("input.int(5)", "0").replace("= 5", "= 0");
        program(&format!("plot({zero})"));
    }
    program("plot(request.seed(\"seed_a\", \"B\", close, calc_bars_count = 100))");
}

#[test]
fn a_counted_request_in_a_loop_follows_the_rule_for_programs() {
    let data = days(28);
    let plots = run(
        "float s = 0\nfor i = 1 to 3\n    s += nz(R(\"1W\", close, calc_bars_count = 2))\nplot(s)",
        &data,
    );
    assert_eq!(
        plots[0],
        held(&[(20, Some(0.0)), (7, Some(63.0)), (1, Some(84.0))])
    );
    // Published versions take these two without a count.
    let changed = "float k = 1\nfloat s = 0\nfor i = 1 to 3\n    s += nz(R(\"1W\", close * k{}))\n    k += 1\nplot(s)";
    let end = "float s = 0\nfor i = 0 to int(nz(R(\"1W\", close{})))\n    s += 1\nplot(s)";
    let lower = "float s = 0\nfor i = 0 to L(\"60\", close{}).size()\n    s += 1\nplot(s)";
    for (code, error) in [(changed, "E0244"), (end, "E0244"), (lower, "E0246")] {
        program(&code.replace("{}", ""));
        let errors = refused(&code.replace("{}", ", calc_bars_count = 2"));
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].0, error, "{errors:?}");
        assert!(
            errors[0]
                .1
                .contains("`calc_bars_count` makes the request run as a program"),
            "{errors:?}"
        );
    }
}

#[test]
fn max_bars_cuts_before_the_count() {
    let options = RunOptions {
        max_bars: Some(21),
        ..RunOptions::default()
    };
    let code = "plot(R(\"1W\", close, calc_bars_count = 1))\nplot(R(\"1W\", bar_index, calc_bars_count = 2))";
    let plots = run_with(code, &days(28), &options);
    let mut one = vec![None; 21];
    one[20] = Some(21.0);
    assert_eq!(plots[0], one);
    let mut two = vec![None; 13];
    two.extend([Some(0.0); 7]);
    two.push(Some(1.0));
    assert_eq!(plots[1], two);
}

/// The ids of the inputs are their order in the script. A host names its choices with them.
#[test]
fn the_inputs_of_a_call_keep_the_order_of_its_arguments() {
    for request in [
        "R(\"1D\", ta.sma(close, input.int(14, \"length\")), calc_bars_count = input.int(100, \"bars\"))",
        "L(\"60\", ta.sma(close, input.int(14, \"length\")), calc_bars_count = input.int(100, \"bars\")).size()",
    ] {
        let program = program(&format!("plot({request})"));
        let names: Vec<_> = program.inputs.iter().map(|input| input.title.clone()).collect();
        assert_eq!(names, [Some("length".to_owned()), Some("bars".to_owned())], "{request}");
    }
}

/// Each count is looked at before its turn. A count that holds a request must not double
/// that work with each level.
#[test]
fn counts_inside_counts_do_not_multiply_the_work() {
    let mut count = "2".to_owned();
    for _ in 0..24 {
        count = format!("int(R(\"1W\", close, calc_bars_count = {count}))");
    }
    let errors = refused(&format!("plot({count})"));
    assert_eq!(errors[0].0, "E0219", "{errors:?}");
}

/// Every way to give `ta.macd` its lengths means the same with a count, without one and on
/// the chart: one that divides an input keeps its default, and the others follow it.
#[test]
fn a_counted_macd_has_the_lengths_of_the_chart() {
    let data = days(28);
    let options = inputs(&[(0, InputValue::Int(8))]);
    for lengths in ["int(n / 2), n, 2", "2, n, 3", "3, 6, n - 2", "2, 5, 3"] {
        let code = |count: &str| {
            let macd = format!("ta.macd(close * close, {lengths})");
            let value = match count {
                "chart" => macd,
                count => format!("R(\"1D\", {macd}{count})"),
            };
            format!("n = input.int(4)\n[m, s, h] = {value}\nplot(m)\nplot(s)\nplot(h)")
        };
        let chart = run_with(&code("chart"), &data, &options);
        assert_eq!(run_with(&code(""), &data, &options), chart, "{lengths}");
        let counted = run_with(&code(", calc_bars_count = 1000"), &data, &options);
        assert_eq!(counted, chart, "{lengths}");
    }
}

#[test]
fn a_count_saves_instructions() {
    let data = days(1_500);
    let heavy = "f() =>\n    float t = 0\n    for i = 0 to 99\n        t += close * i\n    t\n";
    let code = |count: &str| format!("{heavy}plot(R(\"1D\", f(){count}))");
    let options = RunOptions {
        max_instructions_per_bar: 200_000,
        ..RunOptions::default()
    };
    let error = failure(&code(""), &data, &options);
    assert!(error.message.contains("instruction"), "{error:?}");
    let counted = run_with(&code(", calc_bars_count = 10"), &data, &options);
    assert_eq!(counted[0].iter().flatten().count(), 10);
    assert_eq!(counted[0][1_499], Some(1_500.0 * 4_950.0));
}

/// An error names the bar by its number in the window.
#[test]
fn an_error_in_a_window_counts_from_its_start() {
    let code = "f() =>\n    if bar_index == 1\n        runtime.error(\"one\")\n    close\nplot(R(\"1W\", f(), calc_bars_count = 2))";
    let error = failure(code, &days(28), &RunOptions::default());
    assert!(
        error
            .message
            .contains("`request.security` on timeframe `1W`, bar 1: one"),
        "{error:?}"
    );
}

// ---------------------------------------------------------------------------
// Live ticks
// ---------------------------------------------------------------------------

fn tick(data: &MarketData, bar: usize, close: f64, is_bar_close: bool) -> Tick {
    Tick {
        standard_ohlc: None,
        bar_index: bar,
        open: data.open[bar],
        high: data.open[bar].max(close) + 1.0,
        low: data.open[bar].min(close) - 1.0,
        close,
        volume: data.volume[bar] + close,
        time: data.time[bar],
        trading_day: None,
        is_bar_close,
        time_now: None,
    }
}

/// The plots of the ticked bar after each tick.
fn live(code: &str, history: &MarketData, ticks: &[Tick], options: &RunOptions) -> Vec<Row> {
    let program = program(code);
    let mut session = IncrementalSession::new(&program, history, options).expect("a session");
    let rows = ticks.iter().map(|tick| {
        let run = session.advance(std::slice::from_ref(tick));
        assert!(
            run.runtime_errors.is_empty(),
            "{code}\n{:?}",
            run.runtime_errors
        );
        plots(&run)
            .iter()
            .map(|plot| plot[tick.bar_index])
            .collect()
    });
    rows.collect()
}

/// Live bars follow the window. They do not move its start.
#[test]
fn live_bars_extend_the_window() {
    let data = days(40);
    let code = "plot(R(\"1W\", bar_index, lookahead = barmerge.lookahead_on, calc_bars_count = 1))\nplot(R(\"1W\", ta.cum(close), lookahead = barmerge.lookahead_on, calc_bars_count = 1))\nplot(R(\"1W\", last_bar_index, lookahead = barmerge.lookahead_on, calc_bars_count = 1))";
    let ticks: Vec<Tick> = (28..36)
        .map(|bar| tick(&data, bar, data.close[bar], true))
        .collect();
    let rows = live(code, &cut(&data, 0..28), &ticks, &RunOptions::default());
    for (at, row) in rows.iter().enumerate() {
        // Week 4 closed at 28, and week 5 is bar 1.
        let close = (29 + at) as f64;
        let expected = if at < 7 {
            [1.0, 28.0 + close, 1.0]
        } else {
            [2.0, 28.0 + 35.0 + close, 2.0]
        };
        assert_eq!(row, &expected.map(Some), "tick {at}");
    }
}

/// The oracle is a session without a count whose history starts with the window. The
/// history can end inside a week, its last bar can run again, a request can be read for
/// the first time on a live bar, and the engines can be too large to be kept.
#[test]
fn live_windows_equal_a_session_on_a_shortened_chart() {
    let data = days(60);
    let expressions = [
        "close",
        "f()",
        "ta.ema(close, 3) + f()",
        "bar_index * 100 + last_bar_index",
        "ta.sma(close, 2) + nz(close[1]) + f()",
        "(barstate.isnew ? 1 : 0) + (barstate.isrealtime ? 2 : 0) + (barstate.isfirst ? 4 : 0)",
        "time",
        "timenow - time + nz(timenow[1]) % 1000003",
        "ta.cum(timenow % 1000003 + nz(timenow[2]) % 1009)",
    ];
    for history in [28, 31, 35] {
        for (timeframe, count) in [("1W", 2), ("1D", 5), ("", 5), ("1M", 1)] {
            let first = match timeframe {
                "1W" => (history - 1) / 7 * 7 - 7,
                "1M" => (history - 1) / 31 * 31,
                _ => history - 5,
            };
            for condition in ["true", "bar_index >= 34", "barstate.isrealtime"] {
                for from in [history - 1, history] {
                    let mut ticks = Vec::new();
                    for bar in from..history + 12 {
                        let close = data.close[bar];
                        ticks.extend([
                            tick(&data, bar, close + 3.0, false),
                            tick(&data, bar, close - 4.0, false),
                            tick(&data, bar, close, true),
                        ]);
                    }
                    // A requested bar keeps its own clock: the host's, where it sends one.
                    for (at, tick) in ticks.iter_mut().enumerate().filter(|_| history != 31) {
                        tick.time_now = Some(tick.time + 1_000 + 7_919 * at as i64);
                    }
                    let code = |count: &str, first: usize| {
                        let mut code = FORMS.to_owned();
                        let condition =
                            condition.replace("bar_index", &format!("bar_index + {first}"));
                        for expression in expressions {
                            code += &format!("plot({condition} ? R(\"{timeframe}\", {expression}{count}) : na)\n");
                        }
                        code
                    };
                    let counted = code(&format!(", calc_bars_count = {count}"), 0);
                    let options = RunOptions::default();
                    let rows = live(&counted, &cut(&data, 0..history), &ticks, &options);
                    // The engines of one tick do not all fit in this. Each one fits alone.
                    let crowded = RunOptions {
                        max_collection_elements: 12,
                        ..RunOptions::default()
                    };
                    let again = live(&counted, &cut(&data, 0..history), &ticks, &crowded);
                    assert_eq!(again, rows);
                    let shifted: Vec<Tick> = ticks
                        .iter()
                        .map(|tick| Tick {
                            bar_index: tick.bar_index - first,
                            ..tick.clone()
                        })
                        .collect();
                    let expected = live(
                        &code("", first),
                        &cut(&data, first..history),
                        &shifted,
                        &options,
                    );
                    assert_eq!(
                        rows, expected,
                        "{timeframe:?} from {first}, {history} bars, {condition}, ticks from {from}"
                    );
                }
            }
        }
    }
}

/// A tick takes back what an earlier tick of the bar read first. A read on a closed bar
/// stays.
#[test]
fn a_rolled_back_tick_decides_no_count() {
    let data = days(40);
    let code = "varip int t = 0\nif bar_index == 28\n    t += 1\nfloat x = na\nif bar_index == 28 and t == 1\n    x := R(\"1D\", bar_index, calc_bars_count = 5)\nif bar_index == 28 and t >= 2\n    x := R(\"1D\", bar_index, calc_bars_count = 2)\nif bar_index > 28\n    x := R(\"1D\", bar_index, calc_bars_count = 9)\nplot(x)\nplot(R(\"1D\", bar_index + 0, calc_bars_count = 5))";
    let ticks = [
        tick(&data, 28, 30.0, false),
        tick(&data, 28, 31.0, false),
        tick(&data, 28, 29.0, true),
        tick(&data, 29, 30.0, true),
    ];
    let rows = live(code, &cut(&data, 0..28), &ticks, &RunOptions::default());
    // The live bar follows the 5 or the 2 bars of the window. The other request read its
    // window first on a closed bar.
    let expected = [[5.0, 5.0], [2.0, 5.0], [2.0, 5.0], [3.0, 6.0]];
    assert_eq!(rows, expected.map(|row| row.map(Some).to_vec()));
}

/// An empty history: every bar is live, and all of them belong to the window.
#[test]
fn a_window_of_no_history_has_every_live_bar() {
    let data = days(20);
    let code = "plot(R(\"1D\", bar_index, calc_bars_count = 2))\nx = L(\"60\", close, calc_bars_count = 1)\nplot(x.size())";
    let mut history = cut(&data, 0..0);
    history.security_lower_tf_data.insert(
        "security_lower_tf/syminfo.tickerid/60/Close".into(),
        vec![vec![1.0, 2.0]; 9],
    );
    let ticks: Vec<Tick> = (0..9)
        .map(|bar| tick(&data, bar, data.close[bar], true))
        .collect();
    let rows = live(code, &history, &ticks, &RunOptions::default());
    for (bar, row) in rows.iter().enumerate() {
        assert_eq!(row, &[Some(bar as f64), Some(2.0)]);
    }
}

// ---------------------------------------------------------------------------
// `request.security_lower_tf`
// ---------------------------------------------------------------------------

/// Daily bars with these rows of 60-minute values for each price.
fn with_rows(entries: &[(&str, &[&[f64]])]) -> MarketData {
    let bars = entries.iter().map(|(_, rows)| rows.len()).max();
    let mut data = days(bars.unwrap_or(4));
    for (price, rows) in entries {
        let key = format!("security_lower_tf/syminfo.tickerid/{price}");
        let rows = rows.iter().map(|row| row.to_vec()).collect();
        data.security_lower_tf_data.insert(key, rows);
    }
    data
}

/// The array `x` on each bar, up to four values.
fn arrays(code: &str, data: &MarketData, options: &RunOptions) -> Vec<Vec<Option<f64>>> {
    let mut code = format!("{code}\nplot(x.size())\n");
    for at in 0..4 {
        code += &format!("plot(x.size() > {at} ? x.get({at}) : na)\n");
    }
    let plots = run_with(&code, data, options);
    let sizes = &plots[plots.len() - 5];
    let values = &plots[plots.len() - 4..];
    let bar = |bar: usize| {
        let size = sizes[bar].expect("a size") as usize;
        values[..size].iter().map(|plot| plot[bar]).collect()
    };
    (0..sizes.len()).map(bar).collect()
}

fn some(rows: &[&[f64]]) -> Vec<Vec<Option<f64>>> {
    rows.iter()
        .map(|row| row.iter().copied().map(Some).collect())
        .collect()
}

#[test]
fn an_intrabar_count_cuts_inside_a_row() {
    let data = with_rows(&[("60/Close", &[&[1.0, 2.0], &[3.0, 4.0], &[], &[5.0, 6.0]])]);
    let options = RunOptions::default();
    let last = |count: &str| {
        arrays(
            &format!("x = L(\"60\", close, calc_bars_count = {count})"),
            &data,
            &options,
        )
    };
    assert_eq!(last("1"), some(&[&[], &[], &[], &[6.0]]));
    assert_eq!(last("2"), some(&[&[], &[], &[], &[5.0, 6.0]]));
    assert_eq!(last("3"), some(&[&[], &[4.0], &[], &[5.0, 6.0]]));
    assert_eq!(last("4"), some(&[&[], &[3.0, 4.0], &[], &[5.0, 6.0]]));
    assert_eq!(last("5"), some(&[&[2.0], &[3.0, 4.0], &[], &[5.0, 6.0]]));
    let all = some(&[&[1.0, 2.0], &[3.0, 4.0], &[], &[5.0, 6.0]]);
    for count in ["0", "6", "1000", "input.int(0)"] {
        assert_eq!(last(count), all, "{count}");
    }
    // `maxBars` cuts first.
    let options = RunOptions {
        max_bars: Some(2),
        ..RunOptions::default()
    };
    let code = "x = L(\"60\", close, calc_bars_count = 1)";
    assert_eq!(arrays(code, &data, &options), some(&[&[], &[4.0]]));
    // An entry that is not there has no bars.
    let options = RunOptions::default();
    let code = "x = L(\"60\", high, calc_bars_count = 1)";
    assert_eq!(arrays(code, &data, &options), vec![Vec::new(); 4]);
}

#[test]
fn a_counted_lower_timeframe_expression_starts_in_the_window() {
    let data = with_rows(&[("60/Close", &[&[1.0, 2.0], &[3.0, 4.0], &[5.0, 6.0]])]);
    let options = RunOptions::default();
    let last = |expression: &str| {
        let code = format!("f() =>\n    var float t = 0\n    t += close\n    t\nx = L(\"60\", {expression}, calc_bars_count = 3)");
        arrays(&code, &data, &options)
    };
    assert_eq!(
        last("ta.sma(close, 2)"),
        [vec![], vec![None], vec![Some(4.5), Some(5.5)]]
    );
    assert_eq!(last("bar_index"), some(&[&[], &[0.0], &[1.0, 2.0]]));
    assert_eq!(last("last_bar_index"), some(&[&[], &[2.0], &[2.0, 2.0]]));
    assert_eq!(last("f()"), some(&[&[], &[4.0], &[9.0, 15.0]]));
    assert_eq!(last("nz(close[1], -1)"), some(&[&[], &[-1.0], &[4.0, 5.0]]));
}

#[test]
fn an_intrabar_count_shares_the_first_call() {
    let rows: &[&[f64]] = &[&[1.0, 2.0], &[3.0, 4.0], &[5.0, 6.0]];
    let tens: &[&[f64]] = &[&[10.0, 20.0], &[30.0, 40.0], &[50.0, 60.0]];
    let data = with_rows(&[
        ("60/Close", rows),
        ("60/High", tens),
        ("1H/Close", rows),
        ("3600S/Close", rows),
    ]);
    let options = RunOptions::default();
    let shown = |code: &str| arrays(code, &data, &options);
    let three = some(&[&[], &[4.0], &[5.0, 6.0]]);
    let one = some(&[&[], &[], &[6.0]]);
    assert_eq!(
        shown(
            "y = L(\"60\", close, calc_bars_count = 3)\nx = L(\"60\", close, calc_bars_count = 1)"
        ),
        three
    );
    assert_eq!(
        shown(
            "y = L(\"60\", close, calc_bars_count = 1)\nx = L(\"60\", close, calc_bars_count = 3)"
        ),
        one
    );
    // Also where a variable or a parameter passes the price on.
    for first in [
        "c = close\ny = L(\"60\", c, calc_bars_count = 3)",
        "y = f(close, 3)",
        "y = f(close * 1, 3)\nz = y",
    ] {
        let price = if first.contains("* 1") {
            "close * 1"
        } else {
            "close"
        };
        let code = format!("f(p, n) => L(\"60\", p, calc_bars_count = n)\n{first}\nx = L(\"60\", {price}, calc_bars_count = 1)");
        assert_eq!(shown(&code), three, "{code}");
    }
    // Another price, and a request of the chart's timeframe or above, count on their own.
    assert_eq!(
        shown(
            "y = L(\"60\", high, calc_bars_count = 3)\nx = L(\"60\", close, calc_bars_count = 1)"
        ),
        one
    );
    assert_eq!(
        shown(
            "y = R(\"1D\", close, calc_bars_count = 3)\nx = L(\"60\", close, calc_bars_count = 1)"
        ),
        one
    );
    assert_eq!(shown("y = L(\"60\", close)\nx = L(\"60\", close, calc_bars_count = 1)\nz = L(\"60\", close, calc_bars_count = 0)"), one);
    // A tuple is one expression with one window.
    assert_eq!(
        shown("[y, x] = L(\"60\", [high, close], calc_bars_count = 3)"),
        three
    );
    assert_eq!(shown("[y, x] = L(\"60\", [high, close], calc_bars_count = 3)\nx := L(\"60\", close, calc_bars_count = 1)"), one);
    // The code of a function around a price runs on the chart, as without a count.
    let code = "f() =>\n    m = label.new(bar_index, close)\n    close\nx = L(\"60\", f(), calc_bars_count = 3)";
    assert_eq!(shown(code), three);
}

/// The timeframe that counts is the one that the text means. Each text has rows of its own.
#[test]
fn an_intrabar_count_is_shared_by_the_same_timeframe() {
    let rows: &[&[f64]] = &[&[1.0, 2.0], &[3.0, 4.0], &[5.0, 6.0]];
    let mut data = with_rows(&[("1D/Close", rows), ("1440/Close", rows), ("/Close", rows)]);
    data.timeframe = "1W".into();
    data.time = (0..3).map(|bar| START + bar * 7 * DAY).collect();
    let options = RunOptions::default();
    let code =
        "y = L(\"1D\", close, calc_bars_count = 3)\nx = L(\"1440\", close, calc_bars_count = 1)";
    assert_eq!(
        arrays(code, &data, &options),
        some(&[&[], &[4.0], &[5.0, 6.0]])
    );
}

/// A suppressed call reads no count, and the guard comes before it.
#[test]
fn a_suppressed_intrabar_request_reads_no_count() {
    let data = with_rows(&[("60/Close", &[&[1.0], &[2.0]])]);
    let options = inputs(&[(0, InputValue::Int(-1))]);
    let code = "n = input.int(1)\nx = L(\"1W\", close, ignore_invalid_timeframe = true, calc_bars_count = n)\nplot(na(x) ? 1 : 0)";
    assert_eq!(run_with(code, &data, &options)[0], [Some(1.0), Some(1.0)]);
    let error = failure(&code.replace("1W", "60"), &data, &options);
    assert!(error.message.contains("found -1"), "{error:?}");
}

/// Rows after the history belong to live bars, and those read them whole.
#[test]
fn live_intrabars_extend_the_window() {
    let rows: Vec<Vec<f64>> = (0..9)
        .map(|bar| (0..bar % 4).map(|at| f64::from(bar * 10 + at)).collect())
        .collect();
    let rows: Vec<&[f64]> = rows.iter().map(Vec::as_slice).collect();
    let data = with_rows(&[("60/Close", &rows)]);
    let mut history = cut(&data, 0..6);
    history.security_lower_tf_data = data.security_lower_tf_data.clone();
    let code = "x = L(\"60\", close, calc_bars_count = 2)\nplot(x.size())\nplot(x.size() > 0 ? x.last() : na)\ny = L(\"60\", bar_index, calc_bars_count = 2)\nplot(y.size())\nplot(y.size() > 0 ? y.last() : na)";
    // The history has the rows 0, 1, 2, 3, 0 and 1 bars long, so the window starts at 32.
    let batch = run(code, &history);
    assert_eq!(batch[0], [0.0, 0.0, 0.0, 1.0, 0.0, 1.0].map(Some));
    assert_eq!(batch[2], batch[0]);
    assert_eq!(batch[3], [None, None, None, Some(0.0), None, Some(1.0)]);
    let mut ticks = Vec::new();
    for bar in 5..9 {
        let close = data.close[bar];
        ticks.extend([
            tick(&data, bar, close + 1.0, false),
            tick(&data, bar, close, true),
        ]);
    }
    let rows = live(code, &history, &ticks, &RunOptions::default());
    let expected = [
        [Some(1.0), Some(50.0), Some(1.0), Some(1.0)],
        [Some(2.0), Some(61.0), Some(2.0), Some(3.0)],
        [Some(3.0), Some(72.0), Some(3.0), Some(6.0)],
        [Some(0.0), None, Some(0.0), None],
    ];
    for (at, row) in rows.iter().enumerate() {
        assert_eq!(row, &expected[at / 2], "tick {at}");
    }
}

/// The script's own `calc_bars_count` moves its first bar. The window of a request stays
/// where the chart puts it, and a tick still takes back what it read first.
#[test]
fn a_window_of_the_script_keeps_the_windows_of_its_requests() {
    let data = days(40);
    let row = |bar: usize| vec![bar as f64, bar as f64 + 0.5, bar as f64 + 0.25];
    let mut history = cut(&data, 0..28);
    history.security_lower_tf_data.insert(
        "security_lower_tf/syminfo.tickerid/60/Close".into(),
        (0..40).map(row).collect(),
    );
    let code = "varip int t = 0\nfirst = dayofmonth == 29\nif first\n    t += 1\nfloat x = na\nfloat y = na\nif first and t == 1\n    x := R(\"1D\", bar_index, calc_bars_count = 5)\n    y := L(\"60\", bar_index * 1, calc_bars_count = 50).sum()\nif first and t >= 2\n    x := R(\"1D\", bar_index, calc_bars_count = 2)\n    y := L(\"60\", bar_index * 1, calc_bars_count = 20).sum()\nif dayofmonth > 29\n    x := R(\"1D\", bar_index, calc_bars_count = 9)\n    y := L(\"60\", bar_index * 1, calc_bars_count = 70).sum()\nplot(x)\nplot(y)\nplot(R(\"1W\", ta.cum(close), lookahead = barmerge.lookahead_on, calc_bars_count = 3))\nplot(L(\"60\", ta.cum(close), calc_bars_count = 11).sum())";
    let declared = |count: &str| {
        let source = source(code).replace("\"t\"", &format!("\"t\"{count}"));
        let result = compile(&source, CompileOptions::default());
        assert!(result.success, "{source}\n{:?}", result.diagnostics);
        result.program.expect("a compiled program")
    };
    let rows = |count: &str| -> Vec<Row> {
        let program = declared(count);
        let options = RunOptions::default();
        let mut session = IncrementalSession::new(&program, &history, &options).expect("a session");
        let ticks = [
            tick(&data, 27, 27.5, true),
            tick(&data, 28, 30.0, false),
            tick(&data, 28, 31.0, false),
            tick(&data, 28, 29.0, true),
            tick(&data, 29, 30.0, true),
        ];
        let rows = ticks.iter().map(|tick| {
            let run = session.advance(std::slice::from_ref(tick));
            assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
            let plots = plots(&run);
            plots.iter().map(|plot| plot[tick.bar_index]).collect()
        });
        rows.collect()
    };
    let whole = rows("");
    assert_eq!(whole[1][..2], [Some(5.0), Some(153.0)]);
    assert_eq!(whole[3][..2], [Some(2.0), Some(63.0)]);
    assert_eq!(whole[4][..2], [Some(3.0), Some(72.0)]);
    for count in [1, 3, 27] {
        assert_eq!(
            rows(&format!(", calc_bars_count = {count}")),
            whole,
            "{count}"
        );
    }
}
