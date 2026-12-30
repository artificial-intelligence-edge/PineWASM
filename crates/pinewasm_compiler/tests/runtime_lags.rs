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
