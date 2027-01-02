use pinewasm_compiler::{
    compile_and_run_with_libraries, compile_with_libraries, CompileOptions, MarketData, RunOptions,
};

const IMPORTER: &str = r#"//@version=6
indicator("ALMA forwarding")
import audit/Filter/1 as filter
"#;

const LIBRARY: &str = r#"//@version=6
library("Filter")

export smooth(series float data, simple float center, simple float spread) =>
    ta.alma(data, 3, center, spread)

export forward(series float data, simple float center, simple int spread) =>
    inferred(data, center, spread)

export inferred(series float data, float center, float spread) =>
    smooth(data, center, spread)

export flip(series float data, simple float center) =>
    smooth(data, -center, 4)

export flip_int(series float data, simple int center) =>
    smooth(data, -center, 4)

export flip_int_direct(series float data, simple int center) =>
    ta.alma(data, 3, -center, 4)
"#;

fn library() -> [(String, String); 1] {
    [("audit/Filter/1".into(), LIBRARY.into())]
}

/// An int is negated as an int, which can overflow, so the call reads the
/// negated value instead of a value folded as a float.
#[test]
fn checked_integer_negation_is_not_baked_as_float_negation() {
    let close: Vec<f64> = (0..12).map(|bar| f64::from(bar * bar % 7)).collect();
    let market = MarketData {
        open: close.clone(),
        high: close.clone(),
        low: close.clone(),
        volume: vec![1.0; close.len()],
        close,
        ..MarketData::default()
    };
    for helper in ["flip_int", "flip_int_direct"] {
        let main = format!(
            "{IMPORTER}plot(filter.{helper}(close, 5))\nplot(ta.alma(close, 3, -5.0, 4))\n\
             plot(filter.{helper}(close, int(-9223372036854775807) - 1))"
        );
        let run = compile_and_run_with_libraries(
            &main,
            &library(),
            &market,
            CompileOptions::default(),
            &RunOptions::default(),
        );
        assert!(run.diagnostics.is_empty(), "{:?}", run.diagnostics);
        assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
        assert_eq!(run.plots[0].values, run.plots[1].values);
        assert!(run.plots[1].values.iter().any(|value| !value.is_na()));
        // The negation overflows, which gives `na`.
        assert!(!run.plots[2].values.iter().any(|value| !value.is_na()));
    }
}

#[test]
fn compile_time_alma_arguments_survive_imported_helpers() {
    let main = format!(
        "{IMPORTER}plot(filter.forward(close, -0.25, 4))\n\
         plot(ta.alma(close, 3, -0.25, 4))\n\
         plot(filter.inferred(close, 0.7, 3.5))\n\
         plot(ta.alma(close, 3, 0.7, 3.5))\n\
         plot(filter.flip(close, 0.25))"
    );
    let close = vec![1.0, 4.0, 9.0, 3.0, 8.0, 2.0];
    let market = MarketData {
        open: close.clone(),
        high: close.clone(),
        low: close.clone(),
        volume: vec![1.0; close.len()],
        close,
        ..MarketData::default()
    };
    let run = compile_and_run_with_libraries(
        &main,
        &library(),
        &market,
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(run.diagnostics.is_empty(), "{:?}", run.diagnostics);
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    assert_eq!(run.plots[0].values, run.plots[1].values);
    assert_eq!(run.plots[2].values, run.plots[3].values);
    assert_eq!(run.plots[4].values, run.plots[1].values);
    assert_ne!(run.plots[0].values, run.plots[2].values);
}

#[test]
fn imported_alma_preserves_validation_of_fixed_and_changing_values() {
    for (offset, sigma, code, expected_error) in [
        ("close > open ? 0.4 : 0.6", "4", "E0206", "simple"),
        ("0.6", "0", "E0219", "must be greater than zero"),
    ] {
        let main = format!("{IMPORTER}plot(filter.forward(close, {offset}, {sigma}))");
        let compiled = compile_with_libraries(&main, &library(), CompileOptions::default());
        assert!(!compiled.success);
        let errors: Vec<_> = compiled
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.is_error())
            .collect();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].code.as_deref(), Some(code));
        assert!(errors[0].message.contains(expected_error), "{errors:?}");
    }
}

/// A helper that returns a constant is still called on each bar: its value is
/// read by the call and not taken from the source.
#[test]
fn a_constant_return_with_side_effects_is_not_a_baked_argument() {
    let main = format!(
        "{IMPORTER}var values = array.from(1.0)\n\
         effect() =>\n    array.push(values, 2.0)\n    0.6\n\
         plot(filter.inferred(close, effect(), 4))\n\
         plot(filter.inferred(close, 0.6, 4))\nplot(array.size(values))"
    );
    let close: Vec<f64> = (0..12).map(|bar| f64::from(bar * bar % 7)).collect();
    let market = MarketData {
        open: close.clone(),
        high: close.clone(),
        low: close.clone(),
        volume: vec![1.0; close.len()],
        close,
        ..MarketData::default()
    };
    let run = compile_and_run_with_libraries(
        &main,
        &library(),
        &market,
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(run.diagnostics.is_empty(), "{:?}", run.diagnostics);
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    assert_eq!(run.plots[0].values, run.plots[1].values);
    let sizes: Vec<_> = (0..12).map(|bar| f64::from(bar + 2)).collect();
    assert_eq!(
        format!("{:?}", run.plots[2].values),
        format!(
            "{:?}",
            sizes
                .into_iter()
                .map(pinewasm_compiler::Value::Float)
                .collect::<Vec<_>>()
        )
    );
}
