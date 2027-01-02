//! A non-constant timestamp string is read on the executing bar. It follows
//! other rules than a constant one.
use pinewasm_compiler::{
    compile, run_program, CompileOptions, InputValue, MarketData, PreparedProgram, Program,
    RunOptions, RunResult, RuntimeErrorKind, Value,
};

fn program(body: &str) -> Program {
    let src = format!("//@version=6\nindicator('Dates')\n{body}\n");
    let c = compile(&src, CompileOptions::default());
    assert!(c.success, "{src}: {:?}", c.diagnostics);
    c.program.unwrap()
}
fn run(p: &Program, options: &RunOptions) -> RunResult {
    let mut data = MarketData {
        open: vec![1.; 4],
        high: vec![2.; 4],
        low: vec![0.; 4],
        close: vec![1.; 4],
        volume: vec![1.; 4],
        ..MarketData::default()
    };
    data.syminfo.timezone = "America/New_York".into();
    data.syminfo.ticker = "1970-01-03".into();
    let out = run_program(p, &data, options);
    let decoded = Program::from_json(&p.to_json()).unwrap();
    let replay = PreparedProgram::new(decoded)
        .unwrap()
        .run_profiled(&data, options, None);
    assert_eq!(out.plots, replay.plots);
    assert_eq!(out.runtime_errors, replay.runtime_errors);
    out
}

#[test]
fn date_string_input_is_resolved_at_execution_and_uses_utc_by_default() {
    let p = program("s=input.string('2024-01-01T00:00:00Z')\nplot(timestamp(dateString=s))");
    for (text, millis) in [
        (None, 1_704_067_200_000i64),
        (Some("2024-01-01"), 1_704_067_200_000),
        (Some("2024"), 1_704_067_200_000),
        (Some("2024-01-01T00:00:00+00:00"), 1_704_067_200_000),
        (Some("01 Jan 2024 00:00:00 +0000"), 1_704_067_200_000),
        (Some("01 Jan 1970 00:00:00 +0530"), -19_800_000),
        (Some("2024-01-01T12:34:56-05:00"), 1_704_130_496_000),
        (Some("10 Mar 2024 02:30 GMT-5"), 1_710_055_800_000),
    ] {
        let mut opts = RunOptions::default();
        if let Some(text) = text {
            opts.inputs.insert(0, InputValue::String(text.into()));
        }
        let out = run(&p, &opts);
        assert!(out.runtime_errors.is_empty(), "{:?}", out.runtime_errors);
        assert_eq!(out.plots[0].values, vec![Value::Float(millis as f64); 4]);
    }
}

#[test]
fn a_date_string_stays_on_utc_where_numeric_fields_use_the_exchange_clock() {
    // The feed is in New York, five hours behind UTC in January 1970.
    let p = program(
        r#"
s = input.string("1970-01-02")
plot(timestamp(1970, 1, 2) - timestamp(s))
plot(timestamp(1970, 1, 2) - timestamp("1970-01-02"))
plot(timestamp("UTC", 1970, 1, 2) - timestamp(s))
plot(timestamp(1970, 1, 2) - timestamp(s + "T00:00-05:00"))
"#,
    );
    let out = run(&p, &RunOptions::default());
    assert!(out.runtime_errors.is_empty(), "{:?}", out.runtime_errors);
    for (plot, want) in [18_000_000., 18_000_000., 0., 0.].into_iter().enumerate() {
        assert_eq!(
            out.plots[plot].values,
            vec![Value::Float(want); 4],
            "plot {plot}"
        );
    }
}

#[test]
fn a_clock_without_a_zone_uses_utc_for_runtime_text() {
    let p = program(
        r#"
s = input.string("2025-03-24T10:00")
text = bar_index % 2 == 0 ? s : "1969-12-31T23:59"
plot(timestamp(dateString = text))
"#,
    );
    for (text, expected) in [
        (None, 1_742_810_400_000.),
        (Some("1970-01-01T00:01"), 60_000.),
    ] {
        let mut opts = RunOptions::default();
        if let Some(text) = text {
            opts.inputs.insert(0, InputValue::String(text.into()));
        }
        let out = run(&p, &opts);
        assert!(out.runtime_errors.is_empty(), "{:?}", out.runtime_errors);
        assert_eq!(
            out.plots[0].values,
            [expected, -60_000., expected, -60_000.].map(Value::Float)
        );
    }
}

#[test]
fn aliases_and_mixed_string_choices_follow_the_current_bar() {
    let p = program(
        r#"
const string prefix="1970-01-"
const string epoch=prefix+"01"
base=input.time(timestamp(epoch))
s=input.string("1970-01-02")
simple string day=syminfo.ticker
alias=bar_index==0 ? epoch : s
plot(timestamp(alias)-base)
plot(timestamp(bar_index%2==0 ? "1970-01-01" : s))
plot(timestamp(prefix+"0"+str.tostring(bar_index+1)))
plot(timestamp(day))
plot(timestamp(bar_index==0 ? na : s))
"#,
    );
    let out = run(&p, &RunOptions::default());
    assert!(out.runtime_errors.is_empty(), "{:?}", out.runtime_errors);
    let [zero, one, two, three] = [0., 86_400_000., 172_800_000., 259_200_000.].map(Value::Float);
    assert_eq!(
        out.plots[0].values,
        vec![zero.clone(), one.clone(), one.clone(), one.clone()]
    );
    assert_eq!(
        out.plots[1].values,
        vec![zero.clone(), one.clone(), zero.clone(), one.clone()]
    );
    assert_eq!(
        out.plots[2].values,
        vec![zero, one.clone(), two.clone(), three]
    );
    assert_eq!(out.plots[3].values, vec![two; 4]);
    assert_eq!(
        out.plots[4].values,
        vec![Value::Na, one.clone(), one.clone(), one]
    );
}

#[test]
fn constant_text_that_is_not_folded_is_parsed_by_the_run() {
    let p = program(
        r#"
const string slashes="1970-01/02"
fixed=str.replace(slashes, "/", "-")
d=false ? "" : na
const int day=timestamp(fixed)
parse(string text) => timestamp(text)
plot(timestamp(str.replace("1970-01/02", "/", "-")))
plot(day)
plot(timestamp(dateString=str.substring("on 1970-01-03", 3)))
plot(parse(str.trim(" 1970-01-02 ")))
plot(timestamp(d))
plot(na(parse(d)) ? 1 : 0)
"#,
    );
    let out = run(&p, &RunOptions::default());
    assert!(out.runtime_errors.is_empty(), "{:?}", out.runtime_errors);
    let day = Value::Float(86_400_000.);
    for (plot, want) in [
        day.clone(),
        day.clone(),
        Value::Float(172_800_000.),
        day,
        Value::Na,
        Value::Float(1.),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(out.plots[plot].values, vec![want; 4], "plot {plot}");
    }
}

#[test]
fn unfolded_constant_text_reports_errors_where_they_are_known() {
    let source = |body: &str| format!("//@version=6\nindicator('dates')\n{body}\n");
    // The run parses the text, so the run reports a bad date.
    let p = program("simple string s = '2023-02-29'\nplot(timestamp(s))");
    let out = run(&p, &RunOptions::default());
    assert_eq!(out.runtime_errors[0].kind, RuntimeErrorKind::Unsupported);
    assert_eq!(out.runtime_errors[0].bar_index, Some(0));
    for (body, code) in [
        // The compiler knows these texts.
        ("plot(timestamp('2023-02-' + '29'))", "E0204"),
        (
            "plot(timestamp(str.replace('2023-02/29', '/', '-')))",
            "E0204",
        ),
        // An input default needs the value, not only a constant qualifier.
        (
            "plot(input.time(timestamp(str.replace_all('1970-01/02', '/', '-'))))",
            "E0230",
        ),
        (
            "d = false ? '' : na\nplot(input.time(timestamp(d)))",
            "E0230",
        ),
        // A string declared as `na` is empty text, which is not a date.
        ("string d = na\nplot(timestamp(d))", "E0204"),
    ] {
        let result = compile(&source(body), CompileOptions::default());
        let codes: Vec<_> = result
            .diagnostics
            .iter()
            .filter_map(|d| d.code.as_deref())
            .collect();
        assert!(!result.success && codes == [code], "{body}: {codes:?}");
    }
}

#[test]
fn a_reassigned_series_and_its_history_flow_through_a_function() {
    let p = program(
        r#"
parse(string text) => timestamp(dateString=text)
var string d="1970-01-01"
d:=bar_index==0 ? "1970-01-02" : "1970-01-01"
plot(parse(d[1]))
"#,
    );
    let out = run(&p, &RunOptions::default());
    assert!(out.runtime_errors.is_empty(), "{:?}", out.runtime_errors);
    assert_eq!(
        out.plots[0].values,
        vec![
            Value::Na,
            Value::Float(86_400_000.),
            Value::Float(0.),
            Value::Float(0.)
        ]
    );
}

#[test]
fn runtime_dates_cannot_initialize_weaker_qualifiers() {
    for (expr, code) in [
        (
            "t = input.time(timestamp(input.string('1970-01-01')))",
            "E0230",
        ),
        ("simple int t = timestamp(syminfo.ticker)", "E0226"),
        (
            "const int t = timestamp(input.string('1970-01-01'))",
            "E0226",
        ),
    ] {
        let source = format!("//@version=6\nindicator('dates')\n{expr}\nplot(t)\n");
        let result = compile(&source, CompileOptions::default());
        assert!(
            !result.success
                && result
                    .diagnostics
                    .iter()
                    .any(|d| d.code.as_deref() == Some(code)),
            "{expr}: {:?}",
            result.diagnostics
        );
    }
}

/// Milliseconds of midnight UTC on the first of January.
const JAN_2024: i64 = 1_704_067_200_000;
const JAN_24: i64 = -61_409_836_800_000;
const MINUTE: i64 = 60_000;

/// Runs each text through one program and compares the plotted times.
fn assert_series_dates(texts: &[(&str, Option<i64>)]) {
    let p = program("plot(timestamp(input.string('1970-01-01')))");
    for (text, want) in texts {
        let mut opts = RunOptions::default();
        opts.inputs.insert(0, InputValue::String((*text).into()));
        let out = run(&p, &opts);
        assert!(
            out.runtime_errors.is_empty(),
            "{text}: {:?}",
            out.runtime_errors
        );
        let want = want.map_or(Value::Na, |want| Value::Float(want as f64));
        assert_eq!(out.plots[0].values, vec![want; 4], "{text}");
    }
}

#[test]
fn a_year_in_series_text_is_read_as_it_is_written() {
    assert_series_dates(&[
        ("1 Jan 24", Some(JAN_24)),
        ("1 Jan 024", Some(JAN_24)),
        ("24-01-01", Some(JAN_24)),
        ("0024-1-1", Some(JAN_24)),
        ("24", Some(JAN_24)),
        ("1 Jan 2024", Some(JAN_2024)),
        ("1 Jan +2024", Some(JAN_2024)),
        ("+2024-01-01", Some(JAN_2024)),
        ("02024", Some(JAN_2024)),
        ("-100-01-01", Some(-65_322_892_800_000)),
        ("1 Jan -100", Some(-65_322_892_800_000)),
        ("1 Jan 12024", Some(317_273_587_200_000)),
        ("1 Jan 4", Some(-62_040_988_800_000)),
        ("20240101", Some(638_653_728_556_800_000)),
        // The time does not fit.
        ("999999999", None),
        ("9999999999", None),
        ("1 Jan -9223372036854775808", None),
    ]);
}

#[test]
fn series_text_takes_iso_dates_with_a_t_before_the_clock() {
    let half_past_nine = JAN_2024 + 570 * MINUTE;
    assert_series_dates(&[
        ("2024", Some(JAN_2024)),
        ("2024-1", Some(JAN_2024)),
        ("2024-01-01T", Some(JAN_2024)),
        ("2024-01-01T09", Some(JAN_2024 + 540 * MINUTE)),
        ("2024-01-01T09+05", Some(JAN_2024 + 240 * MINUTE)),
        ("2024-01-01T09:30", Some(half_past_nine)),
        ("2024-01-01t9:30z", Some(half_past_nine)),
        ("2024-01T09:30", Some(half_past_nine)),
        ("2024T09:30", Some(half_past_nine)),
        ("2024-01-01T9:5", Some(JAN_2024 + 545 * MINUTE)),
        ("2024-01-01T09:30:5", Some(half_past_nine + 5_000)),
        ("2024-01-01T09:30:15.5", Some(half_past_nine + 15_500)),
        ("2024-01-01T09:30:15.123456Z", Some(half_past_nine + 15_123)),
        ("2024-01-01T09:30-00:00", Some(half_past_nine)),
        ("2024-01-01T09:30+0530", Some(JAN_2024 + 240 * MINUTE)),
        ("2024-01-01T09:30+1500", Some(JAN_2024 - 330 * MINUTE)),
        ("2024-01-01T09:30+2359", Some(JAN_2024 - 869 * MINUTE)),
    ]);
}

#[test]
fn series_text_takes_a_month_name_with_single_spaces() {
    let half_past_nine = JAN_2024 + 570 * MINUTE;
    assert_series_dates(&[
        ("Jan 1 2024", Some(JAN_2024)),
        ("1 January 2024", Some(JAN_2024)),
        ("01 JAN 2024 9:30", Some(half_past_nine)),
        ("Jan 1 2024 09:30:00 Z", Some(half_past_nine)),
        ("1 Jan 2024 09:30 +05:30", Some(JAN_2024 + 240 * MINUTE)),
        ("1 Jan 2024 09:30 +05", Some(JAN_2024 + 270 * MINUTE)),
        ("1 Jan 2024 09:30 +1500", Some(JAN_2024 - 330 * MINUTE)),
        ("1 Jan 2024 09:30 GMT+3", Some(JAN_2024 + 390 * MINUTE)),
        ("1 Jan 2024 09:30 GMT-5:30", Some(JAN_2024 + 900 * MINUTE)),
        ("1 Jan 2024 09:30 UTC+0300", Some(JAN_2024 + 390 * MINUTE)),
        ("1 Jan 2024 09:30 UTC+18", Some(JAN_2024 - 510 * MINUTE)),
    ]);
}

#[test]
fn series_text_that_is_not_a_date_gives_na() {
    assert_series_dates(
        &[
            "",
            "bad",
            "AAPL",
            "🙂",
            "2024-01-01T00:00+🙂",
            // Dates that do not exist.
            "2023-02-29",
            "2024-02-30",
            "31 Feb 2024",
            "32 Jan 2024",
            "2024-13",
            "2024-00-01",
            // ISO dates need T before the clock and the zone right after it.
            "2024-01-01 09:30",
            "2024-01-01 09:30:00",
            "2024-01-01 09:30 +0000",
            "2024-01-01T09:30 +0530",
            "2024-01-01T09:30 GMT+3",
            "2024-01-01T09:30UTC",
            "2024-01-01Z",
            "2024-01-01+0530",
            "2024-01-01T09:30+5",
            "2024-01-01T09:30+0560",
            "2024-01-01T09:30+2400",
            "2024-01-01T24:00",
            "2024-01-01T09:30:60",
            "2024-01-01T09:30:15.",
            "2024-01-01T009:30",
            "2024-001-01",
            "2024-01-001",
            " 2024-01-01",
            "2024-01-01 ",
            // Other orders and separators.
            "2024 01 01",
            "2024/01/01",
            "2024.01.01",
            "01/02/2024",
            "2024 Jan 1",
            "Jan 2024",
            "1 Jan",
            "1-Jan-2024",
            "1,Jan,2024",
            "1  Jan  2024",
            "Jan 1, 2024",
            "January 1 2024",
            "1 Sept 2024",
            "Mon, 01 Jan 2024 00:00:00 +0000",
            // The clock and the zone after a month name.
            "1 Jan 2024 9",
            "1 Jan 2024 24:00",
            "1 Jan 2024 09:60",
            "1 Jan 2024 09:30:15.5",
            "1 Jan 2024 09:30+0000",
            "1 Jan 2024 09:30 +5",
            "1 Jan 2024 09:30 GMT",
            "1 Jan 2024 09:30 UTC",
            "1 Jan 2024 09:30 gmt+3",
            "1 Jan 2024 09:30 EST",
            "1 Jan 2024 09:30 America/New_York",
        ]
        .map(|text| (text, None)),
    );
}

#[test]
fn an_offset_from_gmt_that_does_not_exist_stops_the_run_only_when_selected() {
    let p =
        program("s=input.string('1970-01-02')\nplot(timestamp(bar_index<2 ? '1970-01-01' : s))");
    for zone in ["GMT+19", "UTC-18:01", "GMT+3:60", "GMT+12345"] {
        let mut opts = RunOptions::default();
        let text = format!("1 Jan 2024 09:30 {zone}");
        opts.inputs.insert(0, InputValue::String(text));
        let out = run(&p, &opts);
        let err = &out.runtime_errors[0];
        assert_eq!(err.kind, RuntimeErrorKind::Unsupported);
        assert_eq!(err.bar_index, Some(2));
        assert!(err.span.is_some());
        assert!(err.message.contains(zone), "{}", err.message);
    }
}

/// One constant text follows the rules for constants, whatever holds it. Text
/// that depends on the run does not.
#[test]
fn the_rules_follow_the_text_and_not_its_declaration() {
    for body in [
        "simple string s = '1 Jan 24'\nplot(timestamp(s))",
        "series string s = '1 Jan 24'\nplot(timestamp(s))",
        "simple string s = '1 Jan 24'\nseries string r = s\nplot(timestamp(r))",
        "string s = '2024-01-01'\ns := '1 Jan 24'\nplot(timestamp(s))",
        "var string s = '1 Jan 24'\nplot(timestamp(s))",
        "f(series string s) => timestamp(s)\nplot(f('1 Jan 24'))",
        "f(simple string s) => timestamp(s)\nplot(f('1 Jan 24'))",
        "f() => '1 Jan 24'\nplot(timestamp(f()))",
    ] {
        let out = run(&program(body), &RunOptions::default());
        let want = vec![Value::Float(JAN_2024 as f64); 4];
        assert_eq!(out.plots[0].values, want, "{body}");
    }
    for body in [
        "simple string s = input.string('1 Jan 24')\nplot(timestamp(s))",
        "series string s = '2024-01-01'\ns := input.string('1 Jan 24')\nplot(timestamp(s))",
        "series string s = '1 Jan 24'\nif bar_index > 9\n    s := '2024'\nplot(timestamp(s))",
        "f(series string s) => timestamp(s)\nplot(f(input.string('1 Jan 24')))",
        "type T\n    string s = '1 Jan 24'\nplot(timestamp(T.new().s))",
        "plot(timestamp(array.from('1 Jan 24').get(0)))",
    ] {
        let out = run(&program(body), &RunOptions::default());
        let want = vec![Value::Float(JAN_24 as f64); 4];
        assert_eq!(out.plots[0].values, want, "{body}");
    }
}

/// A choice between literals is no constant, so it follows the same rules.
#[test]
fn a_choice_between_literal_dates_reads_them_as_series_text() {
    let p = program(
        "bool odd = bar_index % 2 == 1\n\
         plot(timestamp(odd ? '1 Jan 24' : '2024'))\n\
         plot(timestamp(odd ? 'hello' : '2024-01-01'))\n\
         plot(timestamp(odd ? '2024-01-01 09:30' : 'hello'))\n\
         plot(timestamp(odd ? '2024' : bar_index == 2 ? '1 Jan 2024 00:00 GMT+19' : 'x'))",
    );
    let out = run(&p, &RunOptions::default());
    let [old, new] = [JAN_24, JAN_2024].map(|time| Value::Float(time as f64));
    assert_eq!(out.runtime_errors[0].bar_index, Some(2));
    assert_eq!(out.plots[0].values[..2], [new.clone(), old]);
    assert_eq!(out.plots[1].values[..2], [new.clone(), Value::Na]);
    assert_eq!(out.plots[2].values[..2], [Value::Na, Value::Na]);
    assert_eq!(out.plots[3].values[..2], [Value::Na, new]);
}

#[test]
fn string_scans_spend_the_instruction_budget() {
    let p = program("plot(timestamp(input.string('1 Jan 1970')))");
    let mut opts = RunOptions {
        max_instructions_per_bar: 200,
        ..RunOptions::default()
    };
    assert!(run(&p, &opts).runtime_errors.is_empty());
    opts.inputs.insert(
        0,
        InputValue::String(format!("{}1 Jan 1970", " ".repeat(1000))),
    );
    assert_eq!(
        run(&p, &opts).runtime_errors[0].kind,
        RuntimeErrorKind::InstructionLimitExceeded
    );
}

#[test]
fn prepared_artifacts_require_one_string_operand() {
    use pinewasm_csil::CsilInstr;
    use pinewasm_hir::PureFunc;
    for (text, func) in [
        (
            "input.string('1970-01-01')",
            PureFunc::TimestampSeriesString,
        ),
        ("'1970-01-01'", PureFunc::TimestampString),
    ] {
        let p = program(&format!("simple string s = {text}\nplot(timestamp(s))"));
        let pc = p
            .main()
            .code
            .iter()
            .position(|op| *op == CsilInstr::CallPure { func, argc: 1 })
            .unwrap();
        for argc in [0, 2, 255] {
            let mut broken = p.clone();
            broken.functions[0].code[pc] = CsilInstr::CallPure { func, argc };
            assert!(PreparedProgram::new(broken).is_err());
        }
        let mut broken = p;
        broken.functions[0].code[pc - 1] = CsilInstr::PushI64(1);
        assert!(PreparedProgram::new(broken).is_err());
    }
}
