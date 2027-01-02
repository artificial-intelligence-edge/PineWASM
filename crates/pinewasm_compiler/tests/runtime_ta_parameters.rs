//! Numeric `ta.*` parameters that are not lengths take every value up to the
//! qualifier that the Pine reference gives them: `simple` for the multipliers
//! of the bands and channels, the `ta.alma` and `ta.sar` settings, the
//! percentages and the `ta.linreg` offset, and `series` for the
//! `ta.supertrend` factor (<https://www.tradingview.com/pine-script-reference/v6/>).

use pinewasm_compiler::{
    compile, compile_and_run, compile_with_libraries, run_program, CompileOptions, Diagnostic,
    InputValue, MarketData, Program, RealtimeSim, RunOptions, RunResult, RuntimeErrorKind, Tick,
    Value,
};

/// A call with `{}` in place of one parameter, the parameter's name, and three
/// values it may take. Every call plots all its results.
const CALLS: &[(&str, &str, [&str; 3])] = &[
    (
        "[a, b, c] = ta.bb(close, 5, {})",
        "mult",
        ["2.0", "0.75", "-1.5"],
    ),
    ("a = ta.bbw(close, 5, {})", "mult", ["2.0", "0.75", "-1.5"]),
    (
        "[a, b, c] = ta.kc(close, 5, {})",
        "mult",
        ["2.0", "0.75", "-1.5"],
    ),
    (
        "[a, b, c] = ta.kc(close, 5, {}, false)",
        "mult",
        ["2.0", "0.75", "-1.5"],
    ),
    ("a = ta.kcw(close, 5, {})", "mult", ["2.0", "0.75", "-1.5"]),
    (
        "[a, b] = ta.supertrend({}, 4)",
        "factor",
        ["2.0", "0.75", "-1.5"],
    ),
    (
        "a = ta.alma(close, 6, {}, 4)",
        "offset",
        ["0.85", "0.25", "-1.0"],
    ),
    (
        "a = ta.alma(close, 6, 0.85, {})",
        "sigma",
        ["6.0", "2.5", "0.5"],
    ),
    (
        "a = ta.alma(close, 6, {}, 4, true)",
        "offset",
        ["0.85", "0.25", "-1.0"],
    ),
    (
        "a = ta.sar({}, 0.02, 0.2)",
        "start",
        ["0.02", "0.05", "0.5"],
    ),
    ("a = ta.sar(0.02, {}, 0.2)", "inc", ["0.02", "0.05", "0.5"]),
    ("a = ta.sar(0.02, 0.02, {})", "max", ["0.2", "0.05", "0.5"]),
    (
        "a = ta.percentile_linear_interpolation(close, 7, {})",
        "percentage",
        ["50.0", "12.5", "100.0"],
    ),
    (
        "a = ta.percentile_nearest_rank(close, 7, {})",
        "percentage",
        ["50.0", "12.5", "0.0"],
    ),
];

fn market() -> MarketData {
    let close: Vec<f64> = (0..80)
        .map(|i| {
            100.0
                + ((i * 7) % 13) as f64
                + ((i * i) % 17) as f64 * 0.73
                + (i / 20 % 2) as f64 * 15.0
        })
        .collect();
    MarketData {
        open: close.iter().map(|c| c - 0.5).collect(),
        high: close.iter().map(|c| c + 1.5).collect(),
        low: close.iter().map(|c| c - 1.75).collect(),
        volume: vec![1.0; close.len()],
        time: (0..close.len()).map(|bar| bar as i64 * 1_800_000).collect(),
        timeframe: "30".to_owned(),
        close,
        ..MarketData::default()
    }
}

/// The script of `call` with `value` as its parameter, after `setup`.
fn script(setup: &str, call: &str, value: &str) -> String {
    let outputs: String = ["a", "b", "c"]
        .into_iter()
        .filter(|name| {
            call.starts_with(&format!("{name} ="))
                || call
                    .split(']')
                    .next()
                    .is_some_and(|list| list.starts_with('[') && list.contains(name))
        })
        .map(|name| format!("plot({name})\n"))
        .collect();
    assert!(!outputs.is_empty(), "{call}");
    format!(
        "//@version=6\nindicator(\"P\")\n{setup}\n{}\n{outputs}",
        call.replace("{}", value)
    )
}

fn program(source: &str) -> Program {
    let result = compile(source, CompileOptions::default());
    assert!(
        result.diagnostics.is_empty(),
        "{source}\n{:?}",
        result.diagnostics
    );
    result.program.expect("compiles")
}

fn errors(source: &str) -> Vec<(String, String)> {
    compile(source, CompileOptions::default())
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.is_error())
        .map(|diagnostic| (diagnostic.code.clone().unwrap(), diagnostic.message.clone()))
        .collect()
}

fn run_with(source: &str, options: &RunOptions) -> RunResult {
    run_program(&program(source), &market(), options)
}

/// The plotted values, compared by their bits.
fn plots(run: &RunResult) -> Vec<Vec<Option<u64>>> {
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    run.plots
        .iter()
        .map(|plot| {
            plot.values
                .iter()
                .map(|value| match value {
                    Value::Float(value) => Some(value.to_bits()),
                    Value::Int(value) => Some((*value as f64).to_bits()),
                    Value::Na => None,
                    other => panic!("{other:?}"),
                })
                .collect()
        })
        .collect()
}

fn runs_alike(source: &str, options: &RunOptions, literal: &str) {
    let expected = plots(&run_with(literal, &RunOptions::default()));
    assert!(expected.iter().any(|plot| plot.iter().any(Option::is_some)));
    assert_eq!(plots(&run_with(source, options)), expected, "{source}");
}

fn reads_at_run_time(program: &Program) -> bool {
    program
        .ta_states
        .iter()
        .any(|call| call.runtime_params != 0)
}

#[test]
fn constants_and_unchanged_inputs_keep_the_fixed_call() {
    for (call, _, values) in CALLS {
        for value in values {
            let literal = program(&script("", call, value));
            for (setup, argument) in [
                (String::new(), format!("({value})")),
                (format!("k = {value}"), "k".to_owned()),
                (format!("float k = 2 * ({value})"), "k / 2".to_owned()),
                (format!("k = input.float({value})"), "k".to_owned()),
                (format!("var k = input.float({value})"), "k".to_owned()),
            ] {
                let fixed = program(&script(&setup, call, &argument));
                assert!(!reads_at_run_time(&fixed), "{call} {setup} {argument}");
                assert_eq!(fixed.ta_states, literal.ta_states, "{call} {setup}");
                assert!(fixed.header.runtime_abi_version < 8);
                // The artifact has the form it had before the field existed.
                assert!(!fixed.to_json().contains("runtime_params"));
            }
        }
    }
}

#[test]
fn a_calculated_input_follows_the_selected_value() {
    for (call, _, values) in CALLS {
        for (setup, argument) in [
            (
                format!("x = input.float({})", values[0]),
                "x * 1.0".to_owned(),
            ),
            (
                format!("x = input.float({})\ny = x * 2", values[0]),
                "y / 2".to_owned(),
            ),
            (String::new(), format!("input.float({}) * 1.0", values[0])),
            (
                format!("x = input.float({})\non = input.bool(true)", values[0]),
                "on ? x : 1.0".to_owned(),
            ),
            (
                format!(
                    "x = input.float({})\nf(m) => ta.sma(close, 2) > 0 ? m : m",
                    values[0]
                ),
                "math.max(x, x)".to_owned(),
            ),
        ] {
            let source = script(&setup, call, &argument);
            let compiled = program(&source);
            assert!(reads_at_run_time(&compiled), "{source}");
            assert_eq!(compiled.header.runtime_abi_version, 8);
            runs_alike(
                &source,
                &RunOptions::default(),
                &script("", call, values[0]),
            );
            for value in &values[1..] {
                let options = RunOptions {
                    inputs: [(0, InputValue::Float(value.parse().unwrap()))].into(),
                    ..RunOptions::default()
                };
                runs_alike(&source, &options, &script("", call, value));
            }
        }
    }
}

#[test]
fn a_value_of_the_chart_is_the_one_of_the_run() {
    // The chart's timeframe is 30 minutes.
    for (call, _, values) in CALLS {
        for value in values {
            for argument in [
                format!("float(timeframe.multiplier) / 30.0 * ({value})"),
                format!("timeframe.isintraday ? {value} : 77.0"),
                format!("-(timeframe.multiplier / 30 * (0 - ({value})))"),
            ] {
                runs_alike(
                    &script("", call, &argument),
                    &RunOptions::default(),
                    &script("", call, value),
                );
            }
        }
    }
}

#[test]
fn functions_methods_and_libraries_pass_the_value_on() {
    let expected = |value: &str| {
        plots(&run_with(
            &script("", "[a, b, c] = ta.bb(close, 5, {})", value),
            &RunOptions::default(),
        ))
    };
    for definition in [
        "bands(m) => ta.bb(close, 5, m)",
        "bands(float m) => ta.bb(close, 5, m)",
        "bands(simple float m) => ta.bb(close, 5, m)",
        "bands(simple float m) => ta.bb(close, 5, m * 2 / 2)",
    ] {
        let source = script(
            &format!("x = input.float(3.0)\n{definition}"),
            "[a, b, c] = bands({})",
            "x / 2",
        );
        assert_eq!(
            plots(&run_with(&source, &RunOptions::default())),
            expected("1.5")
        );
    }
    let library =
        "//@version=6\nlibrary(\"L\")\nexport bands(float s, simple float m) => ta.bb(s, 5, m)\n";
    let main = "//@version=6\nindicator(\"P\")\nimport user/L/1 as l\nx = input.float(3.0)\n[a, b, c] = l.bands(close, x / 2)\nplot(a)\nplot(b)\nplot(c)\n";
    let compiled = compile_with_libraries(
        main,
        &[("user/L/1".to_owned(), library.to_owned())],
        CompileOptions::default(),
    );
    assert!(
        compiled.diagnostics.is_empty(),
        "{:?}",
        compiled.diagnostics
    );
    let run = run_program(
        &compiled.program.unwrap(),
        &market(),
        &RunOptions::default(),
    );
    assert_eq!(plots(&run), expected("1.5"));
}

#[test]
fn only_the_supertrend_factor_takes_a_series_value() {
    for (call, name, values) in CALLS {
        for (setup, argument) in [
            (
                String::new(),
                format!("close > open ? {} : {}", values[0], values[1]),
            ),
            (format!("k = close * 0 + {}", values[0]), "k".to_owned()),
            (
                format!("k = {}\nif close > open\n    k := {}", values[0], values[1]),
                "k".to_owned(),
            ),
        ] {
            let source = script(&setup, call, &argument);
            let found = errors(&source);
            if *name == "factor" {
                assert!(found.is_empty(), "{source}\n{found:?}");
                assert!(reads_at_run_time(&program(&source)));
            } else {
                assert_eq!(found.len(), 1, "{source}\n{found:?}");
                assert_eq!(found[0].0, "E0219", "{source}");
                assert!(
                    found[0]
                        .1
                        .contains(&format!("argument `{name}`: must be a simple number")),
                    "{found:?}"
                );
            }
        }
        for argument in ["\"2\"", "true", "1.0 / 0"] {
            let found = errors(&script("", call, argument));
            assert_eq!(found.len(), 1, "{call} {argument} {found:?}");
        }
    }
}

/// `ta.supertrend` as the engine documents it, with the bands carried in
/// variables. A bar whose factor is `na` has no bands and leaves them alone.
const SUPERTREND: &str = "\
trend(float factor, simple int length) =>
    range_now = ta.atr(length)
    before = close[1]
    var float upper = na
    var float lower = na
    var float last = na
    float line = na
    float side = na
    if not na(range_now) and not na(factor)
        up = hl2 + factor * range_now
        down = hl2 - factor * range_now
        old_upper = na(last) ? up : upper
        old_lower = na(last) ? down : lower
        seeded = not na(last)
        new_upper = not na(before) and not (up < old_upper or before > old_upper) ? old_upper : up
        new_lower = not na(before) and not (down > old_lower or before < old_lower) ? old_lower : down
        side := not seeded ? 1.0 : last == upper ? (close > new_upper ? -1.0 : 1.0) : close < new_lower ? 1.0 : -1.0
        line := side == -1.0 ? new_lower : new_upper
        upper := new_upper
        lower := new_lower
        last := line
    [line, side]
";

#[test]
fn a_changing_factor_is_read_on_every_bar() {
    let mut turns = 0;
    for factor in [
        "2.0",
        "bar_index % 3 == 0 ? 1.0 : 2.5",
        "bar_index < 30 ? 3 : 1",
        "(high - low) / ta.atr(3)",
        // Missing in the warm-up of its own calculation, and in the middle.
        "ta.sma(close, 12) / close",
        "bar_index % 5 == 2 ? na : 1.5",
        "bar_index > 20 and bar_index < 40 ? na : 1.5",
        "close > open + 100 ? 1.0 : float(na)",
        // The value of a loop, which starts as `na` before each loop.
        "for i = 1 to 3\n    i * 0.5",
        "for i = 1 to 3\n    if i > bar_index % 4\n        break\n    i * 0.5",
    ] {
        let source = format!(
            "//@version=6\nindicator(\"S\")\n{SUPERTREND}factor = {factor}\n[a, b] = ta.supertrend(factor, 4)\n[c, d] = trend(factor, 4)\nplot(a)\nplot(b)\nplot(c)\nplot(d)\n"
        );
        let run = plots(&run_with(&source, &RunOptions::default()));
        assert_eq!(run[0], run[2], "{factor}");
        assert_eq!(run[1], run[3], "{factor}");
        turns += run[1].windows(2).filter(|pair| pair[0] != pair[1]).count();
    }
    assert!(turns > 20, "the trend turns: {turns}");
}

#[test]
fn a_variable_that_changes_after_the_call_is_read_on_every_bar() {
    let source = "//@version=6\nindicator(\"S\")\nvar k = 1.0\n[a, b] = ta.supertrend(k, 4)\nif bar_index == 30\n    k := 3.0\nplot(a)\nplot(b)\n";
    let same = "//@version=6\nindicator(\"S\")\n[a, b] = ta.supertrend(bar_index <= 30 ? 1.0 : 3.0, 4)\nplot(a)\nplot(b)\n";
    runs_alike(source, &RunOptions::default(), same);
}

#[test]
fn a_missing_multiplier_or_offset_gives_na() {
    for (call, name, _) in CALLS {
        let passes = match *name {
            "mult" | "factor" => true,
            "offset" => call.contains("alma"),
            _ => false,
        };
        if !passes {
            continue;
        }
        for missing in ["float(na)", "timeframe.isdaily ? 1.0 : na"] {
            let run = plots(&run_with(
                &script("", call, missing),
                &RunOptions::default(),
            ));
            // The middle line of the bands does not depend on the multiplier.
            let middle = call.starts_with("[a, b, c]");
            assert_eq!(run[0].iter().any(Option::is_some), middle, "{call}");
            for plot in &run[usize::from(middle)..] {
                assert!(plot.iter().all(Option::is_none), "{call}");
            }
        }
    }
}

#[test]
fn an_illegal_value_stops_the_run_where_the_call_runs() {
    let cases = [
        (
            "a = ta.alma(close, 6, 0.85, {})",
            "0.0",
            "ta.alma sigma must be greater than zero, found 0",
        ),
        (
            "a = ta.alma(close, 6, 0.85, {})",
            "na",
            "ta.alma sigma must be greater than zero, found na",
        ),
        (
            "a = ta.sar({}, 0.02, 0.2)",
            "-0.5",
            "ta.sar start must be greater than zero, found -0.5",
        ),
        (
            "a = ta.sar(0.02, {}, 0.2)",
            "0.0",
            "ta.sar inc must be greater than zero, found 0",
        ),
        (
            "a = ta.sar(0.02, 0.02, {})",
            "na",
            "ta.sar max must be greater than zero, found na",
        ),
        (
            "a = ta.percentile_linear_interpolation(close, 7, {})",
            "100.5",
            "ta.percentile_linear_interpolation percentage must be between 0 and 100, found 100.5",
        ),
        (
            "a = ta.percentile_nearest_rank(close, 7, {})",
            "-1.0",
            "ta.percentile_nearest_rank percentage must be between 0 and 100, found -1",
        ),
        (
            "a = ta.linreg(close, 5, {})",
            "-1",
            "ta.linreg offset must be between 0 and 100000, found -1",
        ),
        (
            "a = ta.linreg(close, 5, {})",
            "int(na)",
            "ta.linreg offset must be between 0 and 100000, found na",
        ),
    ];
    for (call, value, message) in cases {
        let argument = format!("timeframe.isintraday ? {value} : 1");
        let run = run_with(&script("", call, &argument), &RunOptions::default());
        let error = &run.runtime_errors[0];
        assert_eq!(error.kind, RuntimeErrorKind::InvalidTaLength, "{call}");
        assert_eq!(error.message, message);
        assert_eq!(error.bar_index, Some(0));

        // A call that never runs reads nothing.
        let guarded = format!(
            "//@version=6\nindicator(\"P\")\nfloat a = na\nif close < 0\n    a := {}\nplot(a)\nplot(close)\n",
            call.replace("a = ", "").replace("{}", &argument)
        );
        let run = compile_and_run(
            &guarded,
            &market(),
            CompileOptions::default(),
            &RunOptions::default(),
        );
        assert!(!run.diagnostics.iter().any(Diagnostic::is_error));
        assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    }
    // The default is legal and the selected input is not.
    let source = script(
        "x = input.float(3.0)",
        "a = ta.alma(close, 6, 0.85, {})",
        "x - 1",
    );
    let options = RunOptions {
        inputs: [(0, InputValue::Float(1.0))].into(),
        ..RunOptions::default()
    };
    assert_eq!(
        run_with(&source, &options).runtime_errors[0].kind,
        RuntimeErrorKind::InvalidTaLength
    );
}

#[test]
fn a_linreg_offset_takes_every_simple_int() {
    let call = "a = ta.linreg(close, 5, {})";
    for (setup, argument, input, offset) in [
        ("n = input.int(4)", "n / 2", None, "2"),
        ("n = input.int(4)", "n / 2", Some(6), "3"),
        ("n = input.int(4)", "n / 2", Some(7), "3"),
        ("n = input.int(4)", "math.round(n * 0.5)", Some(7), "4"),
        ("n = input.int(1)", "n - 1", Some(4), "3"),
        ("", "timeframe.multiplier / 10", None, "3"),
        ("", "timeframe.isintraday ? 2 : 0", None, "2"),
    ] {
        let options = RunOptions {
            inputs: input
                .map(|value| (0, InputValue::Int(value)))
                .into_iter()
                .collect(),
            ..RunOptions::default()
        };
        runs_alike(
            &script(setup, call, argument),
            &options,
            &script("", call, offset),
        );
    }
    for argument in ["bar_index % 2", "close > open ? 1 : 2"] {
        let found = errors(&script("", call, argument));
        assert_eq!(found.len(), 1, "{argument} {found:?}");
        assert_eq!(found[0].0, "E0219");
        assert!(
            found[0]
                .1
                .contains("must be a simple int, found series int"),
            "{found:?}"
        );
    }
}

#[test]
fn the_arguments_run_in_order_and_once() {
    let setup =
        "var log = array.new<float>()\nnote(simple float x) =>\n    log.push(bar_index)\n    x\n";
    let source = |argument: &str| {
        format!("//@version=6\nindicator(\"P\")\n{setup}[a, b] = ta.supertrend({argument}, 4)\nplot(a)\nplot(b)\nplot(log.size())\n")
    };
    let run = plots(&run_with(&source("note(2.0)"), &RunOptions::default()));
    let fixed = plots(&run_with(&source("2.0"), &RunOptions::default()));
    assert_eq!(run[..2], fixed[..2]);
    for (bar, size) in run[2].iter().enumerate() {
        assert_eq!(*size, Some((bar as f64 + 1.0).to_bits()));
    }
}

#[test]
fn a_request_reads_the_value_on_its_own_bars() {
    for (call, _, values) in CALLS {
        let (names, expression) = call.split_once(" = ").unwrap();
        for timeframe in ["30", "120"] {
            let request = |argument: &str| {
                format!(
                    "{names} = request.security(syminfo.tickerid, \"{timeframe}\", {})",
                    expression.replace("{}", argument)
                )
            };
            for value in &values[..2] {
                let options = RunOptions {
                    inputs: [(0, InputValue::Float(value.parse().unwrap()))].into(),
                    ..RunOptions::default()
                };
                let setup = format!("x = input.float({})", values[2]);
                runs_alike(
                    &script(&setup, &request("x * 1.0"), ""),
                    &options,
                    &script("", &request(value), ""),
                );
            }
        }
    }
    // The factor may change from one requested bar to the next.
    let factor = "bar_index % 2 == 0 ? 1.0 : 3.0";
    let source = script(
        "",
        &format!("[a, b] = request.security(syminfo.tickerid, \"30\", ta.supertrend({factor}, 4), lookahead = barmerge.lookahead_on)"),
        "",
    );
    runs_alike(
        &source,
        &RunOptions::default(),
        &script("", "[a, b] = ta.supertrend({}, 4)", factor),
    );
}

/// Every tick of an open bar reads its own factor and starts from the bands of
/// the last closed bar. The closed bars equal a run over the finished bars.
#[test]
fn a_tick_reads_its_own_factor_and_is_rolled_back() {
    let whole = market();
    let source = "//@version=6\nindicator(\"S\")\n[a, b] = ta.supertrend(close > open + 50 ? na : close > open ? 1.0 : 2.5, 4)\nplot(a)\nplot(b)\n";
    const HISTORY: usize = 60;
    let mut data = whole.clone();
    for lane in [
        &mut data.open,
        &mut data.high,
        &mut data.low,
        &mut data.close,
        &mut data.volume,
    ] {
        lane.truncate(HISTORY);
    }
    data.time.truncate(HISTORY);
    let ticks = (HISTORY..whole.close.len())
        .flat_map(|bar| {
            [
                whole.open[bar] - 9.0,
                whole.open[bar] + 90.0,
                whole.close[bar],
            ]
            .into_iter()
            .enumerate()
            .map(move |(index, close)| (bar, index == 2, close))
        })
        .map(|(bar, last, close)| Tick {
            bar_index: bar,
            open: whole.open[bar],
            high: if last {
                whole.high[bar]
            } else {
                whole.high[bar] + 95.0
            },
            low: if last {
                whole.low[bar]
            } else {
                whole.low[bar] - 95.0
            },
            close,
            volume: 1.0,
            time: whole.time[bar],
            trading_day: None,
            time_now: None,
            is_bar_close: last,
        })
        .collect();
    let options = RunOptions {
        realtime: Some(RealtimeSim { ticks }),
        ..RunOptions::default()
    };
    let live = run_program(&program(source), &data, &options);
    assert_eq!(
        plots(&live),
        plots(&run_with(source, &RunOptions::default()))
    );
}

#[test]
fn a_damaged_program_is_refused() {
    let good = program(&script(
        "x = input.float(2.0)",
        "[a, b, c] = ta.bb(close, 5, {})",
        "x / 2",
    ));
    let refused = |change: &dyn Fn(&mut Program)| {
        let mut damaged = good.clone();
        change(&mut damaged);
        let run = run_program(&damaged, &market(), &RunOptions::default());
        assert_eq!(run.runtime_errors[0].kind, RuntimeErrorKind::InvalidProgram);
    };
    // A length sizes the state, so it is never read on each call.
    refused(&|program| program.ta_states[0].runtime_params = 0b01);
    refused(&|program| program.ta_states[0].runtime_params = 0b11);
    refused(&|program| program.ta_states[0].runtime_params = 0b1000_0000);
    refused(&|program| program.ta_states[0].runtime_params = 0);
    refused(&|program| program.header.runtime_abi_version = 7);
    // The run cannot take one parameter both from an input and from the stack.
    let mut bound = program(&script(
        "x = input.float(2.0)",
        "[a, b, c] = ta.bb(close, 5, {})",
        "x",
    ));
    bound.ta_states[0].runtime_params = 0b10;
    let run = run_program(&bound, &market(), &RunOptions::default());
    assert!(
        run.runtime_errors[0]
            .message
            .contains("both bound to an input and read on each call"),
        "{:?}",
        run.runtime_errors
    );
    let mut fixed = program(&script("", "[a, b, c] = ta.bb(close, 5, {})", "2.0"));
    fixed.header.runtime_abi_version = 8;
    let run = run_program(&fixed, &market(), &RunOptions::default());
    assert_eq!(run.runtime_errors[0].kind, RuntimeErrorKind::InvalidProgram);
}
