//! `request.footprint(ticks_per_row, va_percent, imbalance_percent)`: the
//! argument names, defaults, types and qualifiers of the public manual
//! (<https://www.tradingview.com/pine-script-docs/concepts/other-timeframes-and-data/#requestfootprint>),
//! and the host-table entry that each set of values reads.

use pinewasm_compiler::{
    compile, compile_and_run, CompileOptions, HostFootprint, HostVolumeRow, InputValue, MarketData,
    RunOptions, RunResult, RuntimeErrorKind, Value,
};

const BARS: usize = 3;

fn source(body: &str) -> String {
    format!("//@version=6\nindicator(\"footprint arguments\")\n{body}\n")
}

/// One host entry per `(key, total volume)`, with data on every bar but the
/// last one.
fn data(entries: &[(&str, f64)]) -> MarketData {
    let series = |total_volume| {
        let sample = HostFootprint {
            total_volume,
            ..HostFootprint::default()
        };
        vec![Some(sample.clone()), Some(sample), None]
    };
    MarketData {
        open: vec![10.0; BARS],
        high: vec![11.0; BARS],
        low: vec![9.0; BARS],
        close: vec![10.0; BARS],
        volume: vec![35.0; BARS],
        timeframe: "1D".into(),
        footprint_data: entries
            .iter()
            .map(|(key, total)| ((*key).to_owned(), series(*total)))
            .collect(),
        ..MarketData::default()
    }
}

fn run_with(body: &str, data: &MarketData, options: &RunOptions) -> RunResult {
    let result = compile_and_run(&source(body), data, CompileOptions::default(), options);
    assert!(
        !result
            .diagnostics
            .iter()
            .any(pinewasm_compiler::Diagnostic::is_error),
        "{body}: {:?}",
        result.diagnostics
    );
    result
}

fn numbers(values: &[Value]) -> Vec<Option<f64>> {
    let number = |value: &Value| match value {
        Value::Na => None,
        Value::Int(value) => Some(*value as f64),
        Value::Float(value) => Some(*value),
        other => panic!("{other:?} is not a number"),
    };
    values.iter().map(number).collect()
}

/// The first plot of `body` on every bar.
fn plotted(body: &str, data: &MarketData) -> Vec<Option<f64>> {
    let result = run_with(body, data, &RunOptions::default());
    assert!(
        result.runtime_errors.is_empty(),
        "{:?}",
        result.runtime_errors
    );
    numbers(&result.plots[0].values)
}

fn total(call: &str) -> String {
    format!("plot(footprint.total_volume({call}))")
}

fn rejected(body: &str, code: &str) {
    let result = compile(&source(body), CompileOptions::default());
    assert!(!result.success, "{body} compiled");
    let codes: Vec<_> = result
        .diagnostics
        .iter()
        .filter(|d| d.is_error())
        .map(|d| d.code.as_deref().unwrap_or_default())
        .collect();
    assert_eq!(codes, [code], "{body}: {:?}", result.diagnostics);
}

const TEN: &str = "footprint:ticks_per_row=10,va_percent=70,imbalance_percent=300";

#[test]
fn positional_named_and_default_arguments_read_one_entry() {
    let data = data(&[(TEN, 5.0), ("footprint", 99.0)]);
    for call in [
        "request.footprint(10)",
        "request.footprint(10, 70)",
        "request.footprint(10, 70, 300)",
        "request.footprint(10, 70.0, 300.0)",
        "request.footprint(ticks_per_row = 10)",
        "request.footprint(ticks_per_row = 10, va_percent = 70, imbalance_percent = 300)",
        "request.footprint(imbalance_percent = 300, ticks_per_row = 10)",
        "request.footprint(10, imbalance_percent = 300)",
    ] {
        assert_eq!(
            plotted(&total(call), &data),
            [Some(5.0), Some(5.0), None],
            "{call}"
        );
    }
}

#[test]
fn different_arguments_read_different_entries() {
    let data = data(&[
        (TEN, 1.0),
        (
            "footprint:ticks_per_row=20,va_percent=70,imbalance_percent=300",
            2.0,
        ),
        (
            "footprint:ticks_per_row=10,va_percent=68.5,imbalance_percent=300",
            3.0,
        ),
        (
            "footprint:ticks_per_row=10,va_percent=70,imbalance_percent=0",
            4.0,
        ),
    ]);
    for (call, expected) in [
        ("request.footprint(10)", 1.0),
        ("request.footprint(20)", 2.0),
        ("request.footprint(10, 68.5)", 3.0),
        ("request.footprint(10, imbalance_percent = -0.0)", 4.0),
    ] {
        assert_eq!(plotted(&total(call), &data)[0], Some(expected), "{call}");
    }
}

#[test]
fn an_input_chooses_the_entry_in_the_run() {
    let body = "ticks = input.int(10, \"Ticks\", minval = 1)\n\
                plot(footprint.total_volume(request.footprint(ticks * 2, imbalance_percent = 300)))";
    let data = data(&[
        (
            "footprint:ticks_per_row=20,va_percent=70,imbalance_percent=300",
            2.0,
        ),
        (
            "footprint:ticks_per_row=50,va_percent=70,imbalance_percent=300",
            5.0,
        ),
    ]);
    assert_eq!(plotted(body, &data)[0], Some(2.0));
    let options = RunOptions {
        inputs: [(0, InputValue::Int(25))].into(),
        ..RunOptions::default()
    };
    assert_eq!(
        numbers(&run_with(body, &data, &options).plots[0].values)[0],
        Some(5.0)
    );
}

#[test]
fn a_value_of_the_chart_and_a_function_parameter_are_accepted() {
    let data = data(&[(TEN, 1.0)]);
    for body in [
        "f(simple int ticks) => footprint.total_volume(request.footprint(ticks))\nplot(f(10))",
        "plot(footprint.total_volume(request.footprint(timeframe.multiplier * 10)))",
    ] {
        assert_eq!(plotted(body, &data)[0], Some(1.0), "{body}");
    }
}

/// A host that supplies one entry without arguments answers every request
/// that has no entry of its own. An entry of its own answers for all bars,
/// also for those without data.
#[test]
fn the_entry_without_arguments_answers_other_requests() {
    let shared = data(&[("footprint", 7.0)]);
    for call in [
        "request.footprint(10)",
        "request.footprint(33, 50, 200)",
        "request.footprint()",
    ] {
        assert_eq!(plotted(&total(call), &shared)[0], Some(7.0), "{call}");
    }
    let mut both = data(&[(TEN, 1.0), ("footprint", 7.0)]);
    both.footprint_data.get_mut(TEN).expect("entry").truncate(1);
    assert_eq!(
        plotted(&total("request.footprint(10)"), &both),
        [Some(1.0), None, None]
    );
}

#[test]
fn a_missing_entry_builds_an_empty_footprint() {
    for data in [data(&[]), data(&[("footprint/XYZ", 1.0)])] {
        let body = "fp = request.footprint(10)\n\
                    plot(na(fp) ? 1 : 0)\n\
                    plot(footprint.total_volume(fp))\n\
                    plot(array.size(footprint.rows(fp)))";
        let result = run_with(body, &data, &RunOptions::default());
        assert!(
            result.runtime_errors.is_empty(),
            "{:?}",
            result.runtime_errors
        );
        assert_eq!(numbers(&result.plots[0].values), [Some(0.0); BARS]);
        assert_eq!(numbers(&result.plots[1].values), [None; BARS]);
        assert_eq!(numbers(&result.plots[2].values), [Some(0.0); BARS]);
    }
}

/// The form that starts with a string keeps its keys and still ignores what
/// follows the strings. No key of one form is a key of the other.
#[test]
fn the_form_with_a_leading_string_keeps_its_keys() {
    let data = data(&[
        ("footprint", 1.0),
        ("footprint/XYZ", 2.0),
        ("footprint/XYZ/1D", 3.0),
        (TEN, 4.0),
    ]);
    for (call, expected) in [
        ("request.footprint()", 1.0),
        ("request.footprint(syminfo.tickerid)", 1.0),
        ("request.footprint(\"XYZ\")", 2.0),
        ("request.footprint(\"XYZ\", 10, 70, 300, close)", 2.0),
        ("request.footprint(\"XYZ\", \"1D\", 10)", 3.0),
        ("request.footprint(10)", 4.0),
    ] {
        assert_eq!(plotted(&total(call), &data)[0], Some(expected), "{call}");
    }
    rejected(
        "plot(footprint.delta(request.footprint(\"XYZ\", ticks_per_row = 10)))",
        "E0245",
    );
}

#[test]
fn wrong_arguments_are_rejected() {
    for (arguments, code) in [
        // The row size has no default.
        ("va_percent = 70", "E0204"),
        ("10, 70, 300, 1", "E0204"),
        ("10, ticks_per_row = 10", "E0228"),
        ("10, value_area = 70", "E0228"),
        // Types.
        ("10.5", "E0205"),
        ("true", "E0205"),
        ("ticks_per_row = \"XYZ\"", "E0205"),
        ("10, \"70\"", "E0205"),
        // Every parameter is `simple`.
        ("bar_index + 1", "E0206"),
        ("10, close", "E0206"),
        ("10, imbalance_percent = volume", "E0206"),
        // Ranges of values that the compiler knows.
        ("0", "E0248"),
        ("-5", "E0248"),
        ("na", "E0248"),
        ("10, -1", "E0248"),
        ("10, 100.5", "E0248"),
        ("10, imbalance_percent = -1", "E0248"),
        ("10, imbalance_percent = na", "E0248"),
    ] {
        rejected(
            &format!("plot(footprint.delta(request.footprint({arguments})))"),
            code,
        );
    }
}

#[test]
fn a_value_out_of_range_in_the_run_is_an_error() {
    for (arguments, name) in [
        ("input.int(0)", "ticks_per_row"),
        ("10, input.float(100.5)", "va_percent"),
        ("10, 70, input.float(-1)", "imbalance_percent"),
    ] {
        let result = run_with(
            &total(&format!("request.footprint({arguments})")),
            &data(&[]),
            &RunOptions::default(),
        );
        let error = result.runtime_errors.first().expect(name);
        assert_eq!(error.kind, RuntimeErrorKind::Unsupported);
        assert!(error.message.contains(name), "{}", error.message);
    }
}

/// The levels are rows of the entry that the arguments choose, as in the form
/// that starts with a string. An entry of its own and the entry `footprint`
/// both give rows.
#[test]
fn levels_are_rows_of_the_chosen_entry() {
    let row = |down_price: f64, total_volume| HostVolumeRow {
        total_volume,
        down_price,
        up_price: down_price + 1.0,
        ..HostVolumeRow::default()
    };
    let sample = |scale: f64| HostFootprint {
        poc: 11.5,
        vah: 12.0,
        val: 11.0,
        rows: vec![
            row(10.0, 10.0 * scale),
            row(11.0, 20.0 * scale),
            row(12.0, 5.0 * scale),
        ],
        ..HostFootprint::default()
    };
    let mut data = data(&[]);
    for (key, scale) in [(TEN, 1.0), ("footprint", 2.0)] {
        data.footprint_data
            .insert(key.to_owned(), vec![Some(sample(scale)), None]);
    }
    for (call, scale) in [
        ("request.footprint(10)", 1.0),
        ("request.footprint(ticks_per_row = input.int(10))", 1.0),
        ("request.footprint(33)", 2.0),
        ("request.footprint()", 2.0),
    ] {
        let body = format!(
            "fp = {call}\n\
             volume_row p = footprint.poc(fp)\n\
             h = footprint.vah(fp)\n\
             l = footprint.val(fp)\n\
             plot(na(p) ? na : volume_row.total_volume(p))\n\
             plot(na(h) ? na : volume_row.up_price(h))\n\
             plot(na(l) ? na : volume_row.down_price(l))"
        );
        let result = run_with(&body, &data, &RunOptions::default());
        assert!(
            result.runtime_errors.is_empty(),
            "{call}: {:?}",
            result.runtime_errors
        );
        for (plot, expected) in result.plots.iter().zip([20.0 * scale, 12.0, 11.0]) {
            assert_eq!(
                numbers(&plot.values),
                [Some(expected), None, None],
                "{call}"
            );
        }
    }
    // A level is not a number in this form either.
    rejected("plot(footprint.poc(request.footprint(10)))", "E0205");
}
