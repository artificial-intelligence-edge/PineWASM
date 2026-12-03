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

#[test]
fn checked_integer_negation_is_not_baked_as_float_negation() {
    for helper in ["flip_int", "flip_int_direct"] {
        let main = format!("{IMPORTER}plot(filter.{helper}(close, 5))");
        let compiled = compile_with_libraries(&main, &library(), CompileOptions::default());
        assert!(!compiled.success);
        let errors: Vec<_> = compiled
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.is_error())
            .collect();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].code.as_deref(), Some("E0219"));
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
fn imported_alma_preserves_validation_of_fixed_and_host_dependent_values() {
    for (offset, sigma, expected_error) in [
        (
            "syminfo.type == \"forex\" ? 0.4 : 0.6",
            "4",
            "must be a number literal or unchanged numeric input",
        ),
        ("0.6", "0", "must be greater than zero"),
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
        assert_eq!(errors[0].code.as_deref(), Some("E0219"));
        assert!(errors[0].message.contains(expected_error), "{errors:?}");
    }
}

#[test]
fn a_constant_return_with_side_effects_is_not_a_baked_argument() {
    let main = format!(
        "{IMPORTER}var values = array.from(1.0)\n\
         effect() =>\n    array.pop(values)\n    0.6\n\
         plot(filter.inferred(close, effect(), 4))"
    );
    let compiled = compile_with_libraries(&main, &library(), CompileOptions::default());
    assert!(!compiled.success);
    let errors: Vec<_> = compiled
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.is_error())
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code.as_deref(), Some("E0219"));
    assert!(errors[0].message.contains("offset"), "{errors:?}");
}
