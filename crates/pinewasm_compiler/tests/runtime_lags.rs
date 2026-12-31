//! Numeric offsets use chart bars for change and observed values for momentum and ROC.
use pinewasm_compiler::{
    compile, compile_and_run, CompileOptions, MarketData, RunOptions, RuntimeErrorKind, Value,
};

const FUNCTIONS: [&str; 3] = ["change", "mom", "roc"];

fn market(n: usize) -> MarketData {
    let v: Vec<_> = (0..n).map(|i| (i as f64 + 1.0) / 7.0).collect();
    MarketData {
        open: v.clone(),
        high: v.clone(),
        low: v.clone(),
        close: v.clone(),
        volume: v,
        ..MarketData::default()
    }
}

fn bits(value: &Value) -> Option<u64> {
    match value {
        Value::Float(x) => Some(x.to_bits()),
        Value::Na => None,
        other => panic!("unexpected lag result {other:?}"),
    }
}

#[test]
fn changing_offsets_select_the_requested_endpoint() {
    for f in FUNCTIONS {
        let source =
            format!("//@version=6\nindicator('Lag')\nplot(ta.{f}(close, bar_index % 3 + 1))\n");
        let data = market(15);
        let result = compile_and_run(
            &source,
            &data,
            CompileOptions::default(),
            &RunOptions::default(),
        );
        assert!(
            result.compile.as_ref().unwrap().success,
            "{:?}",
            result.diagnostics
        );
        assert!(
            result.runtime_errors.is_empty(),
            "{:?}",
            result.runtime_errors
        );
        for (i, value) in result.plots[0].values.iter().enumerate() {
            let length = i % 3 + 1;
            let expected = i.checked_sub(length).map(|past| {
                let delta = data.close[i] - data.close[past];
                if f == "roc" {
                    100.0 * delta / data.close[past]
                } else {
                    delta
                }
            });
            assert_eq!(bits(value), expected.map(f64::to_bits), "{f} on bar {i}");
        }
    }
}

#[test]
fn varying_lags_match_fixed_calls_through_missing_and_skipped_bars() {
    const LENGTHS: [usize; 6] = [1, 2, 3, 7, 16, 31];
    let mut data = market(521);
    for (bar, close) in data.close.iter_mut().enumerate() {
        if bar % 13 == 3 {
            *close = 0.0;
        }
        if bar % 17 == 5 {
            *close = -1.25;
        }
    }
    for f in FUNCTIONS {
        let mut source = format!(
            "//@version=6
indicator('Observed lags')
i = bar_index % 6
n = i == 0 ? 1 : i == 1 ? 2 : i == 2 ? 3 : i == 3 ? 7 : i == 4 ? 16 : 31
x = bar_index % 11 == 4 ? na : close
run = bar_index % 5 != 2
plot(run ? ta.{f}(x, n) : na)
"
        );
        for length in LENGTHS {
            source.push_str(&format!("plot(run ? ta.{f}(x, {length}) : na)\n"));
        }
        let result = compile_and_run(
            &source,
            &data,
            CompileOptions::default(),
            &RunOptions::default(),
        );
        assert!(
            result.compile.as_ref().unwrap().success,
            "{:?}",
            result.diagnostics
        );
        assert!(
            result.runtime_errors.is_empty(),
            "{:?}",
            result.runtime_errors
        );
        for (bar, value) in result.plots[0].values.iter().enumerate() {
            let index = bar % LENGTHS.len();
            assert_eq!(
                bits(value),
                bits(&result.plots[1 + index].values[bar]),
                "{f} lag {} on bar {bar}",
                LENGTHS[index]
            );
        }
    }
}

#[test]
fn lags_validate_the_length_on_the_executing_bar() {
    for f in FUNCTIONS {
        for invalid in ["0", "-1", "100001", "int(na)"] {
            let source = format!("//@version=6\nindicator('Lag bound')\nn = bar_index == 2 ? {invalid} : 100000\nplot(ta.{f}(close, n))\n");
            let result = compile_and_run(
                &source,
                &market(4),
                CompileOptions::default(),
                &RunOptions::default(),
            );
            assert!(
                result.compile.as_ref().unwrap().success,
                "{source}: {:?}",
                result.diagnostics
            );
            let [error] = result.runtime_errors.as_slice() else {
                panic!("{source}: {:?}", result.runtime_errors)
            };
            assert_eq!(error.kind, RuntimeErrorKind::InvalidTaLength);
            assert_eq!(error.bar_index, Some(2));
        }
        for invalid in ["0", "-1", "100001", "close"] {
            let source =
                format!("//@version=6\nindicator('Bad lag')\nplot(ta.{f}(close, {invalid}))\n");
            assert!(
                !compile(&source, CompileOptions::default()).success,
                "{source}"
            );
        }
    }
}

#[test]
fn lag_lengths_follow_requested_bars_and_input_overrides() {
    let data = market(23);
    for f in FUNCTIONS {
        let source = format!(
            "//@version=6
indicator('Requested lag')
k = input.int(1)
n = k + bar_index % 3
plot(request.security(syminfo.tickerid, timeframe.period, ta.{f}(close, n)))
plot(ta.{f}(close, n))
"
        );
        let result = compile_and_run(
            &source,
            &data,
            CompileOptions::default(),
            &RunOptions {
                inputs: std::collections::HashMap::from([(
                    0,
                    pinewasm_compiler::InputValue::Int(4),
                )]),
                ..RunOptions::default()
            },
        );
        assert!(
            result.compile.as_ref().unwrap().success,
            "{source}: {:?}",
            result.diagnostics
        );
        assert!(
            result.runtime_errors.is_empty(),
            "{source}: {:?}",
            result.runtime_errors
        );
        assert_eq!(result.plots[0].values, result.plots[1].values, "{f}");
        assert_eq!(bits(&result.plots[0].values[3]), None);
        assert!(bits(&result.plots[0].values[6]).is_some());
    }
}

/// Int and bool sources keep their type at a changing length, as at a fixed
/// one: exact ints above 2^53, `na` for a missing endpoint or an overflow, and
/// false for a missing bool endpoint.
#[test]
fn typed_changes_match_fixed_calls_at_changing_offsets() {
    const LENGTHS: [usize; 4] = [1, 2, 5, 16];
    const SOURCES: [(&str, &str, &str); 5] = [
        (
            "int",
            "bar_index % 11 == 4 ? na : 9007199254740992 + bar_index * bar_index",
            "V",
        ),
        ("int", "bar_index % 3 == 0 ? -2 : 9223372036854775807", "V"),
        ("int", "bar_index / 2", "V"),
        ("bool", "bar_index % 7 < 3", "V ? 1 : 0"),
        ("bool", "close > close[2]", "V ? 1 : 0"),
    ];
    for (ty, source, shown) in SOURCES {
        let mut script = format!(
            "//@version=6
indicator('Typed lags')
i = bar_index % 4
{ty} x = {source}
run = bar_index % 5 != 2
"
        );
        let missing = if ty == "int" { "na" } else { "false" };
        for (index, length) in
            std::iter::once("i == 0 ? 1 : i == 1 ? 2 : i == 2 ? 5 : 16".to_owned())
                .chain(LENGTHS.map(|length| length.to_string()))
                .enumerate()
        {
            script.push_str(&format!(
                "{ty} v{index} = run ? ta.change(x, {length}) : {missing}\nplot({})\n",
                shown.replace('V', &format!("v{index}"))
            ));
        }
        let result = compile_and_run(
            &script,
            &market(97),
            CompileOptions::default(),
            &RunOptions::default(),
        );
        assert!(
            result.compile.as_ref().unwrap().success,
            "{script}: {:?}",
            result.diagnostics
        );
        assert!(
            result.runtime_errors.is_empty(),
            "{script}: {:?}",
            result.runtime_errors
        );
        let mut present = 0;
        for (bar, value) in result.plots[0].values.iter().enumerate() {
            let fixed = &result.plots[1 + bar % LENGTHS.len()].values[bar];
            assert_eq!(value, fixed, "{source} on bar {bar}");
            present += usize::from(!matches!(value, Value::Na));
        }
        assert!(present > 5, "{source}");
    }
}

#[test]
fn a_typed_change_checks_its_changing_offset_and_its_result_type() {
    for source in ["bar_index", "bar_index % 2 == 0"] {
        for invalid in ["0", "100001", "int(na)"] {
            let script = format!("//@version=6\nindicator('Lag bound')\nn = bar_index == 2 ? {invalid} : 1\nx = ta.change({source}, n)\nplot(na(x ? 1 : 0) ? 1 : 0)\n");
            let script = if source == "bar_index" {
                script.replace("na(x ? 1 : 0) ? 1 : 0", "x")
            } else {
                script
            };
            let result = compile_and_run(
                &script,
                &market(4),
                CompileOptions::default(),
                &RunOptions::default(),
            );
            let [error] = result.runtime_errors.as_slice() else {
                panic!("{script}: {:?}", result.diagnostics)
            };
            assert_eq!(error.kind, RuntimeErrorKind::InvalidTaLength);
            assert_eq!(error.bar_index, Some(2));
        }
    }
    let n = "//@version=6\nindicator('Types')\nn = bar_index % 2 + 1\n";
    for (body, accepted) in [
        ("int d = ta.change(bar_index, n)\nplot(d)", true),
        ("bool b = ta.change(close > open, n)\nplot(b ? 1 : 0)", true),
        ("int d = ta.change(close, n)\nplot(d)", false),
        ("plot(ta.change(close > open, n))", false),
        ("bool b = ta.change(color.red, n)\nplot(b ? 1 : 0)", false),
    ] {
        let result = compile(&format!("{n}{body}\n"), CompileOptions::default());
        assert_eq!(result.success, accepted, "{body}: {:?}", result.diagnostics);
    }
}

#[test]
fn typed_changes_read_requested_bars_at_changing_offsets() {
    let source = "//@version=6
indicator('Requested typed lags')
n = 1 + bar_index % 3
[d, b] = request.security(syminfo.tickerid, timeframe.period, [ta.change(9007199254740992 + bar_index, n), ta.change(bar_index % 4 == 0, n)])
int e = ta.change(9007199254740992 + bar_index, n)
bool c = ta.change(bar_index % 4 == 0, n)
plot(d)
plot(b ? 1 : 0)
plot(e)
plot(c ? 1 : 0)
";
    let result = compile_and_run(
        source,
        &market(23),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(result.runtime_errors.is_empty() && !result.plots.is_empty());
    assert_eq!(result.plots[0].values, result.plots[2].values);
    assert_eq!(result.plots[1].values, result.plots[3].values);
    assert_eq!(bits(&result.plots[2].values[8]), Some(3.0f64.to_bits()));
}
