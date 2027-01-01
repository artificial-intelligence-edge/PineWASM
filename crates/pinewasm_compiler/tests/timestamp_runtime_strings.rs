//! A non-constant timestamp string is read on the executing bar.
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
        (Some("2024 01 01"), 1_704_067_200_000),
        (Some("2024-01-01T00:00:00+00:00"), 1_704_067_200_000),
        (Some("Mon, 01 Jan 2024 00:00:00 +0000"), 1_704_067_200_000),
        (Some("3 Nov 2024 01:30 America/New_York"), 1_730_611_800_000),
        (Some("Thu, 01 Jan 1970 00:00:00 +0530"), -19_800_000),
        (Some("2024-01-01T12:34:56-05:00"), 1_704_130_496_000),
        (
            Some("10 Mar 2024 02:30 America/New_York"),
            1_710_055_800_000,
        ),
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
fn a_space_before_a_minute_clock_uses_utc_for_runtime_text() {
    let p = program(
        r#"
s = input.string("2025-03-24 10:00")
text = bar_index % 2 == 0 ? s : "1969-12-31 23:59"
plot(timestamp(dateString = text))
"#,
    );
    for (text, expected) in [
        (None, 1_742_810_400_000.),
        (Some("1970-01-01 00:01"), 60_000.),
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
    let p = program("plot(timestamp(str.replace('2023-02/29', '/', '-')))");
    let out = run(&p, &RunOptions::default());
    assert_eq!(out.runtime_errors[0].kind, RuntimeErrorKind::Unsupported);
    assert_eq!(out.runtime_errors[0].bar_index, Some(0));
    for (body, code) in [
        // The compiler knows this text.
        ("plot(timestamp('2023-02-' + '29'))", "E0204"),
        // An input default needs the value, not only a constant qualifier.
        (
            "plot(input.time(timestamp(str.replace('1970-01/02', '/', '-'))))",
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

#[test]
fn malformed_runtime_strings_stop_only_when_selected() {
    let p =
        program("s=input.string('1970-01-02')\nplot(timestamp(bar_index<2 ? '1970-01-01' : s))");
    for text in [
        "",
        "2023-02-29",
        "2023-02-29 10:00",
        "2024-01-01 10:00Z",
        "2024-01-01 10:00:00",
        "Sun, 01 Jan 2024 00:00:00 +0000",
        "1 Jan 2024 00:00 Area/Unknown",
        "1 Jan -9223372036854775808",
        "31 Dec 9223372036854775807",
        "2024-01-01T00:00+05:60",
        "2024-01-01T00:00+🙂",
        "bad",
    ] {
        let mut opts = RunOptions::default();
        opts.inputs.insert(0, InputValue::String(text.into()));
        let out = run(&p, &opts);
        let err = &out.runtime_errors[0];
        assert_eq!(err.kind, RuntimeErrorKind::Unsupported);
        assert_eq!(err.bar_index, Some(2));
        assert!(err.span.is_some());
        assert!(text.is_empty() || !err.message.contains(text));
    }
}

#[test]
fn a_runtime_date_needs_a_year_with_four_digits() {
    let p =
        program("s=input.string('1970-01-02')\nplot(timestamp(bar_index<2 ? '1970-01-01' : s))");
    for text in [
        "1 Jan 4",
        "01 Jan 024 00:00 +0000",
        "Jan 1, 024",
        "1 Jan 12024",
        "1 Jan -100",
        "1 Jan +2024",
        "Jan 1, +2024",
        "Mon, 1 Jan 024 00:00 +0000",
        "24-01-01",
        "24-01-01 09:30",
        "24-01-01T09:30:00Z",
        "24 01 01",
        "+024 01 01",
        "+2024 01 01",
    ] {
        let mut opts = RunOptions::default();
        opts.inputs.insert(0, InputValue::String(text.into()));
        let out = run(&p, &opts);
        let err = &out.runtime_errors[0];
        assert_eq!(err.kind, RuntimeErrorKind::Unsupported, "{text}");
        assert_eq!(err.bar_index, Some(2), "{text}");
        assert_eq!(
            err.message, "timestamp date string needs a four-digit year without a sign",
            "{text}"
        );
    }
    // Constant text that only the run computes follows the same rule.
    let p = program("plot(timestamp(str.replace('1 Jan_024', '_', ' ')))");
    let out = run(&p, &RunOptions::default());
    assert_eq!(
        out.runtime_errors[0].message,
        "timestamp date string needs a four-digit year without a sign"
    );
    // After a month name, two digits follow RFC 2822.
    let p = program("plot(timestamp(input.string('1 Jan 24')))");
    let out = run(&p, &RunOptions::default());
    assert!(out.runtime_errors.is_empty(), "{:?}", out.runtime_errors);
    assert_eq!(
        out.plots[0].values,
        vec![Value::Float(19_723. * 86_400_000.); 4]
    );
    // A leading zero makes the year 24 explicit.
    let p = program("plot(timestamp(input.string('1 Jan 0024')))");
    let out = run(&p, &RunOptions::default());
    assert!(out.runtime_errors.is_empty(), "{:?}", out.runtime_errors);
    assert_eq!(
        out.plots[0].values,
        vec![Value::Float(-710_762. * 86_400_000.); 4]
    );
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
    let p = program("plot(timestamp(input.string('1970-01-01')))");
    let pc = p
        .main()
        .code
        .iter()
        .position(|op| {
            matches!(
                op,
                CsilInstr::CallPure {
                    func: PureFunc::TimestampString,
                    argc: 1
                }
            )
        })
        .unwrap();
    for argc in [0, 2, 255] {
        let mut broken = p.clone();
        broken.functions[0].code[pc] = CsilInstr::CallPure {
            func: PureFunc::TimestampString,
            argc,
        };
        assert!(PreparedProgram::new(broken).is_err());
    }
    let mut broken = p;
    broken.functions[0].code[pc - 1] = CsilInstr::PushI64(1);
    assert!(PreparedProgram::new(broken).is_err());
}
