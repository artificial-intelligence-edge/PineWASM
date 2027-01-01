//! Targeted overload coverage for TA windows that take series
//! integer lengths and type-preserving integer results.
use pinewasm_compiler::{
    compile, compile_and_run, CompileOptions, InputValue, MarketData, RunOptions, RuntimeErrorKind,
};
use std::collections::HashMap;

fn accepts(body: &str) {
    let source = format!("//@version=6\nindicator(\"TA overloads\")\n{body}\n");
    let result = compile(&source, CompileOptions::default());
    assert!(result.success, "{body}: {:?}", result.diagnostics);
}

fn rejects(body: &str) {
    let source = format!("//@version=6\nindicator(\"TA overloads\")\n{body}\n");
    let result = compile(&source, CompileOptions::default());
    assert!(!result.success, "unexpectedly accepted {body}");
}

fn changes(body: &str, options: &RunOptions) -> Vec<serde_json::Value> {
    let market = MarketData {
        open: vec![1.; 6],
        high: vec![7.; 6],
        low: vec![0.; 6],
        close: vec![2., 2., 3., 4., 1., 2.],
        volume: vec![1.; 6],
        time: (0..6).map(|i| i * 60_000).collect(),
        timeframe: "1".into(),
        ..MarketData::default()
    };
    let source = format!("//@version=6\nindicator(\"Changes\")\n{body}\n");
    let result = compile_and_run(&source, &market, CompileOptions::default(), options);
    assert!(
        result.diagnostics.iter().all(|d| !d.is_error()),
        "{source}: {:?}",
        result.diagnostics
    );
    assert!(
        result.runtime_errors.is_empty(),
        "{source}: {:?}",
        result.runtime_errors
    );
    result
        .plots
        .iter()
        .map(|p| serde_json::to_value(&p.values).unwrap())
        .collect()
}

#[test]
fn typed_change_observes_missing_endpoints_and_the_selected_length() {
    let source = r"n = input.int(1)
int x = bar_index == 2 ? na : bar_index
int d = ta.change(length=n, source=x)
bool b = ta.change(bar_index % 3 == 0, n)
plot(d)
plot(b ? 1 : 0)
plot(b[1] ? 1 : 0)";
    for (n, expected) in [
        (
            1,
            serde_json::json!([
                [null, 1., null, null, 1., 1.],
                [0., 1., 0., 1., 1., 0.],
                [0., 0., 1., 0., 1., 1.]
            ]),
        ),
        (
            2,
            serde_json::json!([
                [null, null, null, 2., null, 2.],
                [0., 0., 1., 1., 0., 1.],
                [0., 0., 0., 1., 1., 0.]
            ]),
        ),
    ] {
        let options = RunOptions {
            inputs: HashMap::from([(0, InputValue::Int(n))]),
            ..RunOptions::default()
        };
        assert_eq!(serde_json::json!(changes(source, &options)), expected);
    }
}

#[test]
fn typed_change_retains_integer_overflow_and_fraction_rules() {
    let source = r"int x = bar_index == 0 ? -2 : 9223372036854775807
int d = ta.change(x)
int half = ta.change(bar_index / 2)
plot(d)
plot(half)
plot(ta.change(true) ? 1 : 0)";
    let values = changes(source, &RunOptions::default());
    assert_eq!(values[0], serde_json::json!([null, null, 0., 0., 0., 0.]));
    assert_eq!(
        values[1],
        serde_json::json!([null, 0.5, 0.5, 0.5, 0.5, 0.5])
    );
    assert_eq!(values[2], serde_json::json!([0., 0., 0., 0., 0., 0.]));
}

#[test]
fn typed_change_retains_qualifiers_and_rejects_unsupported_sources() {
    accepts("int d = ta.change(1)\nbool b = ta.change(true)\nplot(b ? d : 0)");
    accepts("int n = ta.valuewhen(true, bar_index, 0)\nint d = fixnan(n)\nplot(d)");
    for body in [
        "simple int x = ta.change(1)\nplot(x)",
        "simple bool x = ta.change(true)\nplot(x ? 1 : 0)",
        "bool x = ta.change(color.red)\nplot(x ? 1 : 0)",
        "bool x = fixnan(true)\nplot(x ? 1 : 0)",
        "simple color x = fixnan(color.red)\nplot(close, color=x)",
        "int x = ta.change(close)\nplot(x)",
        "plot(ta.change(bar_index, 0))",
    ] {
        rejects(body);
    }
}

#[test]
fn typed_change_runs_on_requested_bars_and_preserves_safe_external_integers() {
    let source = r#"[d, b] = request.security(syminfo.tickerid, "2", [ta.change(9007199254740992 + bar_index), ta.change(bar_index % 2 == 0)])
plot(d)
plot(b ? 1 : 0)
plot(request.security(syminfo.tickerid, "1", ta.change(bar_index)[1]))"#;
    let values = changes(source, &RunOptions::default());
    assert_eq!(values[0], serde_json::json!([null, null, null, 1., 1., 1.]));
    assert_eq!(values[1], serde_json::json!([0., 0., 0., 1., 1., 1.]));
    assert_eq!(values[2], serde_json::json!([null, null, 1., 1., 1., 1.]));
    accepts("int d = request.security(\"MARKET:ACME\", \"60\", ta.change(1))\nplot(d)");
    rejects("plot(request.security(\"MARKET:ACME\", \"60\", ta.change(9007199254740993)))");
}

#[test]
fn color_fixnan_evaluates_once_and_preserves_exact_independent_colors() {
    let source = r#"var calls = array.new_int()
nextColor() =>
    calls.push(bar_index)
    bar_index == 1 ? color.rgb(18,52,86,35.5) : bar_index == 4 ? color.red : na
color saved = fixnan(nextColor())
color other = fixnan(source=bar_index == 3 ? color.blue : na)
plot(calls.size())
plot(color.t(saved))
plot(other == color.blue ? 1 : 0)
plot(request.security(syminfo.tickerid, "1", color.t(fixnan(bar_index == 2 ? color.red : na))))"#;
    let values = changes(source, &RunOptions::default());
    assert_eq!(values[0], serde_json::json!([1., 2., 3., 4., 5., 6.]));
    assert_eq!(
        values[1],
        serde_json::json!([null, 35.5, 35.5, 35.5, 0., 0.])
    );
    assert_eq!(values[2], serde_json::json!([0., 0., 0., 1., 1., 1.]));
    assert_eq!(values[3], serde_json::json!([null, null, 0., 0., 0., 0.]));
}

#[test]
fn median_mode_and_range_accept_the_integer_result_overloads() {
    accepts("int median = ta.median(bar_index, 1)\nplot(median)");
    accepts("int mode = ta.mode(bar_index, 1)\nplot(mode)");
    accepts("int span = ta.range(bar_index, 1)\nplot(span)");
}

#[test]
fn median_mode_and_range_accept_series_int_lengths() {
    for call in [
        "ta.median(close, bar_index % 3 + 1)",
        "ta.mode(close, bar_index % 3 + 1)",
        "ta.range(close, bar_index % 3 + 1)",
    ] {
        accepts(&format!("plot({call})"));
    }
}

#[test]
fn dynamic_median_mode_and_range_match_multibar_windows() {
    let source = r#"//@version=6
indicator("dynamic statistic windows")
int mode_value = ta.mode(bar_index, bar_index % 3 + 1)
int range_value = ta.range(bar_index, bar_index % 3 + 1)
float median_value = ta.median(close, bar_index % 3 + 1)
plot(mode_value)
plot(range_value)
plot(median_value)
"#;
    let market = MarketData {
        open: vec![2.0, 4.0, 2.0, 3.0],
        high: vec![3.0, 5.0, 3.0, 4.0],
        low: vec![1.0, 3.0, 1.0, 2.0],
        close: vec![2.0, 4.0, 1.0, 3.0],
        volume: vec![10.0; 4],
        ..MarketData::default()
    };
    let result = compile_and_run(
        source,
        &market,
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        result
            .compile
            .as_ref()
            .is_some_and(|compile| compile.success),
        "{:?}",
        result.compile.as_ref().map(|c| &c.diagnostics)
    );
    assert!(
        result.runtime_errors.is_empty(),
        "{:?}",
        result.runtime_errors
    );
    let values: Vec<_> = result
        .plots
        .iter()
        .map(|plot| serde_json::to_value(&plot.values).unwrap())
        .collect();
    assert_eq!(
        values,
        vec![
            serde_json::json!([0.0, 0.0, 0.0, 3.0]),
            serde_json::json!([0.0, 1.0, 2.0, 0.0]),
            serde_json::json!([2.0, 3.0, 2.0, 3.0]),
        ]
    );
}

#[test]
fn dynamic_statistic_lengths_enforce_the_window_bounds_at_runtime() {
    let source =
        "//@version=6\nindicator(\"invalid dynamic length\")\nplot(ta.range(close, bar_index))\n";
    let market = MarketData {
        open: vec![1.0],
        high: vec![2.0],
        low: vec![0.0],
        close: vec![1.0],
        volume: vec![1.0],
        ..MarketData::default()
    };
    let result = compile_and_run(
        source,
        &market,
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(result
        .compile
        .as_ref()
        .is_some_and(|compile| compile.success));
    assert_eq!(result.runtime_errors.len(), 1);
    assert!(result.runtime_errors[0]
        .message
        .contains("int from 1 to 100000"));
}

#[test]
fn window_length_overloads_still_reject_non_integer_lengths() {
    rejects("plot(ta.median(close, 2.5))");
    rejects("plot(ta.mode(close, true))");
    rejects("plot(ta.range(close, \"3\"))");
    rejects("plot(ta.median(close, close))");
}

#[test]
fn valuewhen_accepts_bool_and_color_source_overloads() {
    accepts(
        "bool remembered = ta.valuewhen(close > open, close > open, 0)\nplot(remembered ? 1 : 0)",
    );
    accepts(
        "color remembered = ta.valuewhen(close > open, close > open ? color.red : color.blue, 0)\nplot(close, color=remembered)",
    );
}

#[test]
fn valuewhen_bool_and_color_overloads_preserve_runtime_values() {
    let source = r#"//@version=6
indicator("valuewhen bool and color")
bool remembered_bool = ta.valuewhen(close > open, close > 2, 0)
color remembered_color = ta.valuewhen(close > open, close > 2 ? color.red : color.blue, 0)
plot(remembered_bool ? 1 : 0)
plot(close, color=remembered_color)
"#;
    let market = MarketData {
        open: vec![0.0, 4.0, 4.0, 3.0],
        high: vec![2.0, 5.0, 6.0, 4.0],
        low: vec![0.0, 2.0, 3.0, 1.0],
        close: vec![1.0, 3.0, 5.0, 2.0],
        volume: vec![1.0; 4],
        ..MarketData::default()
    };
    let result = compile_and_run(
        source,
        &market,
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        result
            .compile
            .as_ref()
            .is_some_and(|compile| compile.success),
        "{:?}",
        result.compile.as_ref().map(|compile| &compile.diagnostics)
    );
    assert!(
        result.runtime_errors.is_empty(),
        "{:?}",
        result.runtime_errors
    );
    let bool_values: Vec<_> = result.plots[0]
        .values
        .iter()
        .map(|value| serde_json::to_value(value).unwrap())
        .collect();
    assert_eq!(bool_values, [0.0, 0.0, 1.0, 1.0]);
    assert_eq!(
        result.plots[1].colors[0].values,
        [
            pinewasm_compiler::Value::Color {
                r: 41,
                g: 98,
                b: 255,
                t: 0.0,
                input_origin: None
            },
            pinewasm_compiler::Value::Color {
                r: 41,
                g: 98,
                b: 255,
                t: 0.0,
                input_origin: None
            },
            pinewasm_compiler::Value::Color {
                r: 242,
                g: 54,
                b: 69,
                t: 0.0,
                input_origin: None
            },
            pinewasm_compiler::Value::Color {
                r: 242,
                g: 54,
                b: 69,
                t: 0.0,
                input_origin: None
            },
        ]
    );
}

const WMA_CLOSE: [f64; 10] = [1.0, 8.5, 5.0, 12.5, 9.0, 5.5, 7.0, 3.0, 11.0, 4.0];

fn wma_market(close: &[f64]) -> MarketData {
    MarketData {
        open: close.iter().map(|c| c - 0.5).collect(),
        high: close.iter().map(|c| c + 1.0).collect(),
        low: close.iter().map(|c| c - 1.0).collect(),
        close: close.to_vec(),
        volume: vec![1.0; close.len()],
        ..MarketData::default()
    }
}

fn csil_compile(body: &str) -> pinewasm_compiler::CompileResult {
    let source = format!("//@version=6\nindicator(\"WMA lengths\")\n{body}\n");
    compile(
        &source,
        CompileOptions {
            emit_csil: true,
            ..CompileOptions::default()
        },
    )
}

fn diagnostic_codes(result: &pinewasm_compiler::CompileResult) -> Vec<String> {
    result
        .diagnostics
        .iter()
        .map(|d| d.code.clone().unwrap_or_default())
        .collect()
}

fn is_runtime_wma(result: &pinewasm_compiler::CompileResult) -> bool {
    result
        .csil_text
        .as_deref()
        .expect("CSIL requested")
        .contains("WINDOW_TA.WMA_DYNAMIC")
}

fn has_dynamic_window(result: &pinewasm_compiler::CompileResult) -> bool {
    result
        .csil_text
        .as_deref()
        .expect("CSIL requested")
        .contains("_DYNAMIC")
}

/// Run `body`, require a clean compile and run, and return the plots.
fn wma_plots(body: &str, close: &[f64]) -> Vec<Vec<pinewasm_compiler::Value>> {
    let source = format!("//@version=6\nindicator(\"WMA lengths\")\n{body}\n");
    let result = compile_and_run(
        &source,
        &wma_market(close),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    let compiled = result.compile.as_ref().expect("compiled");
    assert!(compiled.success, "{body}: {:?}", compiled.diagnostics);
    assert!(
        result.runtime_errors.is_empty(),
        "{body}: {:?}",
        result.runtime_errors
    );
    result
        .plots
        .iter()
        .map(|plot| plot.values.clone())
        .collect()
}

fn bits(values: &[pinewasm_compiler::Value]) -> Vec<Option<u64>> {
    values
        .iter()
        .map(|value| match value {
            pinewasm_compiler::Value::Float(v) => Some(v.to_bits()),
            pinewasm_compiler::Value::Int(v) => Some((*v as f64).to_bits()),
            pinewasm_compiler::Value::Na => None,
            other => panic!("unexpected plot value {other:?}"),
        })
        .collect()
}

fn floats(values: &[pinewasm_compiler::Value]) -> Vec<Option<f64>> {
    bits(values)
        .into_iter()
        .map(|b| b.map(f64::from_bits))
        .collect()
}

fn assert_close(actual: &[Option<f64>], expected: &[Option<f64>]) {
    assert_eq!(actual.len(), expected.len(), "{actual:?} vs {expected:?}");
    for (bar, (a, e)) in actual.iter().zip(expected).enumerate() {
        match (a, e) {
            (Some(a), Some(e)) => assert!((a - e).abs() < 1e-9, "bar {bar}: {a} vs {e}"),
            (None, None) => {}
            _ => panic!("bar {bar}: {a:?} vs {e:?}"),
        }
    }
}

/// The values of `ta.wma(close, bar_index % 3 + 2)` over the first six
/// `WMA_CLOSE` bars (lengths 2, 3, 4, 2, 3, 4).
const VARYING_WMA: [Option<f64>; 6] = [None, None, None, Some(10.0), Some(9.5), Some(7.9)];

#[test]
fn wma_accepts_a_bar_varying_length() {
    for body in [
        "plot(ta.wma(close, bar_index % 3 + 2))",
        "plot(ta.wma(source = close, length = bar_index % 3 + 2))",
        "f(float src, int len) =>\n    ta.wma(src, len)\nplot(f(close, bar_index % 3 + 2))",
    ] {
        let plots = wma_plots(body, &WMA_CLOSE[..6]);
        assert_close(&floats(&plots[0]), &VARYING_WMA);
    }
}

#[test]
fn wma_routes_lengths_without_a_compile_time_value_to_run_time() {
    for body in [
        "plot(ta.wma(close, bar_index % 3 + 2))",
        "plot(ta.wma(source = close, length = bar_index % 3 + 2))",
    ] {
        let result = csil_compile(body);
        assert!(result.success, "{body}: {:?}", result.diagnostics);
        assert!(is_runtime_wma(&result), "{body}");
        assert!(diagnostic_codes(&result).is_empty(), "{body}");
    }
    // A length calculated from an input keeps the fixed engine call. Integer
    // arithmetic follows the selected input through a formula row.
    let result = csil_compile("len = input.int(4)\nplot(ta.wma(close, len * 2))");
    assert!(result.success, "{:?}", result.diagnostics);
    assert!(!has_dynamic_window(&result));
    assert!(result.csil_text.as_deref().unwrap().contains("CALL_TA"));
    assert!(diagnostic_codes(&result).is_empty());
    assert_eq!(result.program.as_ref().unwrap().ta_input_formulas.len(), 1);
    // A division folds at the input default instead, with its W0010 warning.
    let result = csil_compile("len = input.int(4)\nplot(ta.wma(close, int(len / 2)))");
    assert!(result.success, "{:?}", result.diagnostics);
    assert!(!has_dynamic_window(&result));
    assert!(result.csil_text.as_deref().unwrap().contains("CALL_TA"));
    assert_eq!(diagnostic_codes(&result), ["W0010"]);
    assert!(result
        .program
        .as_ref()
        .unwrap()
        .ta_input_formulas
        .is_empty());
}

/// Every length with a compile-time value takes the fixed engine route,
/// including a calculated one that folds at compile time.
#[test]
fn wma_compile_time_lengths_take_the_fixed_route() {
    for body in [
        "plot(ta.wma(close, 3))",
        "n = 3\nplot(ta.wma(close, n))",
        "n = 4\nplot(ta.wma(close, n * 2))",
        "n = 20\nplot(ta.wma(close, n / 2))",
    ] {
        let result = csil_compile(body);
        assert!(result.success, "{body}: {:?}", result.diagnostics);
        assert!(diagnostic_codes(&result).is_empty(), "{body}");
        assert!(!has_dynamic_window(&result), "{body}");
        assert!(
            result.csil_text.as_deref().unwrap().contains("CALL_TA"),
            "{body}"
        );
    }
}

#[test]
fn wma_selected_input_lengths_keep_the_fixed_route_and_binding() {
    for (body, inputs) in [
        ("plot(ta.wma(close, input.int(3)))", 1),
        ("plot(ta.wma(close, (input.int(3))))", 1),
        ("plot(ta.wma(close, -input.int(-3)))", 1),
        (
            "plot(ta.wma(close, input.int(3, \"Length\", minval = 1)))",
            1,
        ),
        ("plot(ta.wma(close, input(3)))", 1),
        ("plot(ta.wma(close, true ? input.int(3) : input.int(5)))", 2),
        (
            "len = true ? input.int(3) : input.int(5)\nplot(ta.wma(close, len))",
            2,
        ),
        (
            "f(float src, int len) =>\n    ta.wma(src, len)\nplot(f(close, input.int(3)))",
            1,
        ),
    ] {
        let result = csil_compile(body);
        assert!(result.success, "{body}: {:?}", result.diagnostics);
        assert!(diagnostic_codes(&result).is_empty(), "{body}");
        assert!(!has_dynamic_window(&result), "{body}");
        let program = result.program.as_ref().unwrap();
        assert_eq!(program.inputs.len(), inputs, "{body}");
        assert_eq!(program.ta_input_bindings.len(), 1, "{body}");
        assert!(
            matches!(
                program.ta_input_bindings[0].target,
                pinewasm_compiler::TaInputTarget::State { .. }
            ),
            "{body}"
        );
    }
    // A literal out-of-range length stays a compile-time rejection.
    let result = csil_compile("plot(ta.wma(close, -3))");
    assert!(!result.success);
    assert_eq!(diagnostic_codes(&result), ["E0219"]);
    assert!(
        result.diagnostics[0]
            .message
            .contains("must be at least 1, found -3"),
        "{:?}",
        result.diagnostics
    );

    for (length, input) in [("input.int(3)", -3), ("-input.int(-3)", 3)] {
        let source =
            format!("//@version=6\nindicator(\"WMA bounds\")\nplot(ta.wma(close, {length}))\n");
        let result = compile_and_run(
            &source,
            &wma_market(&WMA_CLOSE[..3]),
            CompileOptions::default(),
            &RunOptions {
                inputs: HashMap::from([(0, InputValue::Int(input))]),
                ..RunOptions::default()
            },
        );
        let compiled = result.compile.as_ref().expect("compiled");
        assert!(compiled.success, "{length}: {:?}", compiled.diagnostics);
        let [error] = result.runtime_errors.as_slice() else {
            panic!(
                "{length}: expected one TA length error: {:?}",
                result.runtime_errors
            );
        };
        assert_eq!(error.kind, RuntimeErrorKind::InvalidTaLength, "{length}");
        assert_eq!(error.bar_index, Some(0), "{length}");
    }
}

/// A run-time length that always equals 3 gives the bits of `ta.wma(x, 3)`.
#[test]
fn runtime_wma_length_matches_the_literal_length_bit_for_bit() {
    let n = "n = bar_index >= 0 ? 3 : 2\n";
    let cases: Vec<(&str, String, Vec<f64>)> = vec![
        (
            "every bar",
            format!("{n}plot(ta.wma(close, n))\nplot(ta.wma(close, 3))"),
            WMA_CLOSE.to_vec(),
        ),
        (
            "even bars only",
            format!(
                "{n}float a = na\nfloat b = na\nif bar_index % 2 == 0\n    a := ta.wma(close, n)\n    b := ta.wma(close, 3)\nplot(a)\nplot(b)"
            ),
            WMA_CLOSE.to_vec(),
        ),
        (
            "na source",
            format!(
                "{n}src = bar_index == 4 ? na : close\nplot(ta.wma(src, n))\nplot(ta.wma(src, 3))"
            ),
            WMA_CLOSE.to_vec(),
        ),
        (
            "overflow",
            format!(
                "{n}w = ta.wma(close, n)\nplot(w)\nplot(ta.wma(close, 3))\nplot(na(w) ? 1 : 0)"
            ),
            vec![1.0, 2.0, 1e308, 1e308, 1e308, 3.0, 4.0, 5.0, 6.0, 7.0],
        ),
        (
            "int source",
            format!("{n}plot(ta.wma(bar_index, n))\nplot(ta.wma(bar_index, 3))"),
            WMA_CLOSE.to_vec(),
        ),
        (
            "int quotient source",
            format!("{n}plot(ta.wma(bar_index / 2, n))\nplot(ta.wma(bar_index / 2, 3))"),
            WMA_CLOSE.to_vec(),
        ),
    ];
    for (name, body, close) in cases {
        let routed = csil_compile(&body);
        assert!(is_runtime_wma(&routed), "{name}");
        let plots = wma_plots(&body, &close);
        assert_eq!(bits(&plots[0]), bits(&plots[1]), "{name}");
        match name {
            "even bars only" => assert_close(
                &floats(&plots[0]),
                &[
                    None,
                    None,
                    None,
                    None,
                    Some(38.0 / 6.0),
                    None,
                    Some(44.0 / 6.0),
                    None,
                    Some(56.0 / 6.0),
                    None,
                ],
            ),
            "na source" => {
                let values = floats(&plots[0]);
                assert_eq!(values[4], values[3]);
                assert_eq!(values[5], Some((5.0 + 2.0 * 12.5 + 3.0 * 5.5) / 6.0));
                assert_eq!(values[6], Some((12.5 + 2.0 * 5.5 + 3.0 * 7.0) / 6.0));
            }
            "overflow" => {
                // Every window with two or three 1e308 cells overflows, and
                // the infinite mean is `na` to the script, not only on the plot.
                let values = floats(&plots[0]);
                assert_eq!(&values[2..6], &[None, None, None, None]);
                assert!(values[6].is_some() && values[9].is_some());
                assert_eq!(
                    floats(&plots[2]),
                    [1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0].map(Some)
                );
            }
            _ => {}
        }
    }
}

#[test]
fn runtime_wma_length_bounds_are_checked_at_run_time() {
    for length in [
        "bar_index - 1",
        "bar_index == 1 ? 0 : 1",
        "bar_index == 1 ? 100001 : 1",
    ] {
        let source =
            format!("//@version=6\nindicator(\"WMA bounds\")\nplot(ta.wma(close, {length}))\n");
        let result = compile_and_run(
            &source,
            &wma_market(&WMA_CLOSE[..3]),
            CompileOptions::default(),
            &RunOptions::default(),
        );
        assert!(
            result.compile.as_ref().is_some_and(|c| c.success),
            "{length}: {:?}",
            result.compile.as_ref().map(|c| &c.diagnostics)
        );
        assert_eq!(result.runtime_errors.len(), 1, "{length}");
        assert!(
            result.runtime_errors[0]
                .message
                .contains("int from 1 to 100000"),
            "{length}: {:?}",
            result.runtime_errors
        );
    }
    // `na` is no length for that bar, and the run goes on.
    let plots = wma_plots(
        "plot(ta.wma(close, bar_index == 1 ? int(na) : 1))",
        &WMA_CLOSE,
    );
    let mut without_bar_1: Vec<_> = WMA_CLOSE.iter().map(|c| Some(*c)).collect();
    without_bar_1[1] = None;
    assert_eq!(floats(&plots[0]), without_bar_1);
    // Length 1 returns the source.
    let plots = wma_plots("plot(ta.wma(close, bar_index >= 0 ? 1 : 2))", &WMA_CLOSE);
    assert_eq!(
        floats(&plots[0]),
        WMA_CLOSE.iter().map(|c| Some(*c)).collect::<Vec<_>>()
    );
}

#[test]
fn runtime_wma_in_a_conditional_warns_once() {
    let result = csil_compile(
        "float a = na\nif bar_index % 2 == 0\n    a := ta.wma(close, bar_index % 3 + 2)\nplot(a)",
    );
    assert!(result.success, "{:?}", result.diagnostics);
    assert!(is_runtime_wma(&result));
    assert_eq!(diagnostic_codes(&result), ["W0004"]);
    // A loop may repeat the window on a bar.
    let result = csil_compile(
        "float a = na\nfor i = 0 to 2\n    a := ta.wma(close, bar_index % 3 + 2)\nplot(a)",
    );
    assert!(result.success, "{:?}", result.diagnostics);
    assert_eq!(diagnostic_codes(&result), ["W0004"]);
}

/// A request of the chart's own timeframe reads the chart's bars, so a length
/// that varies by bar gives the chart's values there.
#[test]
fn runtime_wma_length_varies_by_requested_bar() {
    let result = csil_compile(
        "n = bar_index % 3 + 2\nplot(request.security(syminfo.tickerid, timeframe.period, ta.wma(close, n)))\nplot(ta.wma(close, n))",
    );
    assert!(result.success, "{:?}", result.diagnostics);
    let close: Vec<f64> = (0..20).map(|bar| f64::from(bar * 7 % 11)).collect();
    let market = MarketData {
        open: close.clone(),
        high: close.clone(),
        low: close.clone(),
        volume: vec![1.0; close.len()],
        close,
        ..MarketData::default()
    };
    let outcome = pinewasm_vm::run(
        result.program.as_ref().expect("a program"),
        &market,
        &RunOptions::default(),
    );
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(outcome.plots[0].values, outcome.plots[1].values);
}

/// A bar-varying choice between two overridden `input.int`s is a run-time
/// length that follows the selected input on each bar.
#[test]
fn runtime_wma_length_follows_the_selected_input_per_bar() {
    let close = WMA_CLOSE.to_vec();
    let up = [
        true, false, true, true, false, false, true, false, true, false,
    ];
    let market = MarketData {
        open: close
            .iter()
            .zip(up)
            .map(|(c, up)| if up { c - 0.5 } else { c + 0.5 })
            .collect(),
        ..wma_market(&close)
    };
    let body = "a = input.int(3)\nb = input.int(5)\nplot(ta.wma(close, close > open ? a : b))\nplot(ta.wma(close, 2))\nplot(ta.wma(close, 4))";
    assert!(is_runtime_wma(&csil_compile(body)));
    let source = format!("//@version=6\nindicator(\"WMA lengths\")\n{body}\n");
    let result = compile_and_run(
        &source,
        &market,
        CompileOptions::default(),
        &RunOptions {
            inputs: HashMap::from([(0, InputValue::Int(2)), (1, InputValue::Int(4))]),
            ..RunOptions::default()
        },
    );
    assert!(result.compile.as_ref().is_some_and(|c| c.success));
    assert!(
        result.runtime_errors.is_empty(),
        "{:?}",
        result.runtime_errors
    );
    let selected = bits(&result.plots[0].values);
    let two = bits(&result.plots[1].values);
    let four = bits(&result.plots[2].values);
    let expected: Vec<_> = up
        .iter()
        .enumerate()
        .map(|(bar, up)| if *up { two[bar] } else { four[bar] })
        .collect();
    assert_eq!(selected, expected);
    // Both lengths are exercised after warm-up.
    assert!(expected[3].is_some() && expected[4].is_some() && expected[3] != four[3]);
}
