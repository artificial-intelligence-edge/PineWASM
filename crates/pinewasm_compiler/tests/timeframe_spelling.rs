//! Script operands are validated before converting them to durations. Chart
//! metadata has its own nominal defaults, including an unknown unit.

use pinewasm_compiler::{
    compile, run_program, CompileOptions, InputValue, MarketData, Program, RunOptions,
    RuntimeErrorKind, Value,
};

const CALLS: &[&str] = &[
    "request.security(syminfo.tickerid, TF, close)",
    "request.security(\"X:Y\", TF, close)",
    "time(TF)",
    "time_close(TF)",
    "timeframe.change(TF) ? 1 : 0",
    "timeframe.in_seconds(TF)",
];

fn script(body: &str) -> String {
    format!("//@version=6\nindicator(\"Timeframes\")\n{body}\n")
}

fn program(body: &str) -> Program {
    let built = compile(&script(body), CompileOptions::default());
    assert!(built.success, "{body}\n{:?}", built.diagnostics);
    built.program.unwrap()
}

fn chart() -> MarketData {
    let close = vec![11.0, 13.0, 14.0, 15.0, 16.0, 17.0];
    MarketData {
        open: close.clone(),
        high: close.clone(),
        low: close.clone(),
        volume: close.clone(),
        close,
        time: (0..6).map(|i| 1_704_067_200_000 + i * 900_000).collect(),
        timeframe: "15".into(),
        ..MarketData::default()
    }
}

fn check_message(message: &str, text: &str) {
    assert!(
        message.contains(&format!("invalid timeframe \"{text}\"")),
        "{message}"
    );
    let minutes = match text {
        "4H" => "240",
        "H" | "1h" => "60",
        _ => return,
    };
    assert!(message.contains(&format!("\"{minutes}\"")), "{message}");
}

#[test]
fn literals_and_folded_timeframes_are_checked_before_lowering() {
    for call in CALLS {
        for text in [
            "4H",
            "1h",
            "H",
            "Daily",
            "abc",
            "0",
            "0M",
            "0W",
            "-1",
            "1.2",
            "12QQ",
            "1t",
            "1日",
            "9223372036854775808M",
        ] {
            let body = format!("plot({})", call.replace("TF", &format!("\"{text}\"")));
            let built = compile(&script(&body), CompileOptions::default());
            assert!(!built.success, "{body}");
            let errors: Vec<_> = built.diagnostics.iter().filter(|d| d.is_error()).collect();
            assert_eq!(errors.len(), 1, "{body}\n{errors:?}");
            let code = if call.starts_with("request.") {
                "E0242"
            } else {
                "E0219"
            };
            assert_eq!(errors[0].code.as_deref(), Some(code), "{body}\n{errors:?}");
            check_message(&errors[0].message, text);
        }
        let body = format!(
            "const string tf = \"4\" + \"H\"\nplot({})",
            call.replace("TF", "tf")
        );
        let built = compile(&script(&body), CompileOptions::default());
        assert!(!built.success, "{body}");
        check_message(
            &built
                .diagnostics
                .iter()
                .find(|d| d.is_error())
                .unwrap()
                .message,
            "4H",
        );
    }
}

#[test]
fn a_string_input_is_checked_at_the_call_that_uses_the_selected_value() {
    let data = chart();
    for call in CALLS {
        for input in ["input.timeframe", "input.string"] {
            let body = format!("tf = {input}(\"4H\")\nplot({})", call.replace("TF", "tf"));
            let program = program(&body);
            for text in ["4H", "240", "0D", "abc", "1h", " +2W "] {
                let mut options = RunOptions::default();
                if text != "4H" {
                    options.inputs.insert(0, InputValue::String(text.into()));
                }
                let result = run_program(&program, &data, &options);
                if matches!(text, "240" | " +2W ") {
                    assert!(
                        result.runtime_errors.is_empty(),
                        "{body}\n{:?}",
                        result.runtime_errors
                    );
                    assert_eq!(result.bars_executed, 6);
                    continue;
                }
                let [error] = result.runtime_errors.as_slice() else {
                    panic!("{body} {text} {:?}", result.runtime_errors);
                };
                assert_eq!(
                    error.kind,
                    RuntimeErrorKind::Unsupported,
                    "{body}\n{error:?}"
                );
                check_message(&error.message, text);
            }
        }
    }
}

#[test]
fn a_computed_request_cannot_turn_an_invalid_unit_into_the_charts_duration() {
    let mut data = chart();
    data.timeframe = "D".into();
    for symbol in ["syminfo.tickerid", "\"X:Y\""] {
        let body = format!(
            "tf = timeframe.isdaily ? input.string(\"4H\") : \"D\"\nplot(request.security({symbol}, tf, close))"
        );
        let result = run_program(&program(&body), &data, &RunOptions::default());
        check_message(&result.runtime_errors[0].message, "4H");
    }
}

#[test]
fn a_dynamic_timeframe_is_checked_only_when_read() {
    let data = chart();
    let body = "tf = input.timeframe(\"4H\")\nplot(bar_index >= 3 ? timeframe.in_seconds(tf) : 0)";
    let result = run_program(&program(body), &data, &RunOptions::default());
    assert_eq!(result.runtime_errors[0].bar_index, Some(3));
    check_message(&result.runtime_errors[0].message, "4H");
}

#[test]
fn existing_month_forms_and_the_hosts_nominal_defaults_still_work() {
    let mut data = chart();
    data.timeframe = "  unknown  ".into();
    let built = program(
        r#"
plot(timeframe.in_seconds())
plot(timeframe.in_seconds(timeframe.period))
plot(timeframe.in_seconds("60m"))
plot(timeframe.in_seconds(" 3M "))
plot(timeframe.in_seconds("W"))
plot(timeframe.in_seconds("+2D"))
plot(timeframe.in_seconds("240"))
plot(timeframe.in_seconds("S"))
plot(request.security(syminfo.tickerid, "", close))
"#,
    );
    let result = run_program(&built, &data, &RunOptions::default());
    assert!(
        result.runtime_errors.is_empty(),
        "{:?}",
        result.runtime_errors
    );
    for (i, seconds) in [
        86_400,
        86_400,
        60 * 2_628_003,
        3 * 2_628_003,
        604_800,
        172_800,
        14_400,
        1,
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(
            result.plots[i].values,
            vec![Value::Float(f64::from(seconds)); 6]
        );
    }
    assert_eq!(
        result.plots[8].values,
        data.close.into_iter().map(Value::Float).collect::<Vec<_>>()
    );
}
