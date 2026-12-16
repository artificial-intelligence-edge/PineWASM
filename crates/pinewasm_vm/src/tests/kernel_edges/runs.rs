use super::super::{compile, data_from_close, floats, run, tick, RunOptions, RuntimeErrorKind};
use crate::RealtimeSim;
use pinewasm_hir::{BuiltinSeries, ExternalSourceRef, InputValue};

/// An int override replaces an `input.int` default, and widens to a float on
/// an `input.float`.
#[test]
fn int_overrides_replace_int_and_float_inputs() {
    let program =
        compile("indicator(\"I\")\na = input.int(3)\nb = input.float(1.5)\nplot(a)\nplot(b)\n");
    let data = data_from_close(&[1.0, 2.0]);
    let mut options = RunOptions::default();
    options.inputs.insert(0, InputValue::Int(7));
    options.inputs.insert(1, InputValue::Int(2));
    let outcome = run(&program, &data, &options);
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(floats(&outcome.plots[0].values), vec![Some(7.0), Some(7.0)]);
    assert_eq!(floats(&outcome.plots[1].values), vec![Some(2.0), Some(2.0)]);
}

/// An enum override on an input that is not an enum is ignored: the input
/// keeps its declared default.
#[test]
fn an_enum_override_on_a_non_enum_input_falls_back_to_the_default() {
    let program = compile("indicator(\"I\")\na = input.int(3)\nplot(a)\n");
    let mut options = RunOptions::default();
    options.inputs.insert(
        0,
        InputValue::Enum {
            name: "Mode".to_string(),
            index: 1,
            member: "fast".to_string(),
            title: None,
        },
    );
    assert!(!crate::input_value_matches_decl(
        &options.inputs[&0],
        &program.inputs[0]
    ));
    let outcome = run(&program, &data_from_close(&[1.0]), &options);
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(floats(&outcome.plots[0].values), vec![Some(3.0)]);
}

/// An external-source override matches an `input.source` declaration exactly
/// when its identity is valid, and never matches another input kind.
#[test]
fn external_source_overrides_match_only_valid_source_inputs() {
    let program =
        compile("indicator(\"I\")\ns = input.source(close)\nn = input.int(1)\nplot(s + n)\n");
    let valid = InputValue::ExternalSource(ExternalSourceRef {
        script_id: "upstream".to_string(),
        plot_slot: 0,
        plot_label: "Signal".to_string(),
    });
    let blank = InputValue::ExternalSource(ExternalSourceRef {
        script_id: "  ".to_string(),
        plot_slot: 0,
        plot_label: "Signal".to_string(),
    });
    let source = &program.inputs[0];
    let int = &program.inputs[1];
    assert!(crate::input_value_matches_decl(&valid, source));
    assert!(!crate::input_value_matches_decl(&blank, source));
    assert!(!crate::input_value_matches_decl(&valid, int));
    assert!(crate::input_value_matches_decl(
        &InputValue::Source(BuiltinSeries::Open),
        source
    ));
}

/// A program that reads an input it does not declare fails with a
/// structured `InvalidProgram` error rather than panicking.
#[test]
fn reading_an_undeclared_input_is_an_invalid_program() {
    let mut program = compile("indicator(\"I\")\na = input.int(3)\nplot(a)\n");
    program.inputs.clear();
    let outcome = crate::run(&program, &data_from_close(&[1.0]), &RunOptions::default());
    assert_eq!(outcome.errors.len(), 1, "{:?}", outcome.errors);
    assert_eq!(outcome.errors[0].kind, RuntimeErrorKind::InvalidProgram);
    assert_eq!(outcome.errors[0].message, "input 0 out of range");
}

/// A source input whose declared default is itself an external source (a
/// tampered program; compiled defaults are builtin series) reads `na`.
#[test]
fn an_external_source_default_without_an_override_reads_na() {
    let mut program = compile("indicator(\"I\")\ns = input.source(close)\nplot(s)\n");
    program.inputs[0].defval = InputValue::ExternalSource(ExternalSourceRef {
        script_id: "upstream".to_string(),
        plot_slot: 0,
        plot_label: "Signal".to_string(),
    });
    let outcome = crate::run(
        &program,
        &data_from_close(&[1.0, 2.0]),
        &RunOptions::default(),
    );
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(floats(&outcome.plots[0].values), vec![None, None]);
}

/// A realtime tick that opens a new bar grows the visual and fill color
/// lanes with it; the committed colors match a run that saw the bar as
/// history.
#[test]
fn a_realtime_append_grows_visual_and_fill_color_lanes() {
    let program = compile(concat!(
        "indicator(\"RT\")\n",
        "a = plot(close)\n",
        "b = plot(0)\n",
        "bgcolor(close > 2 ? color.red : color.blue)\n",
        "fill(a, b, color = close > 2 ? color.green : color.orange)\n",
    ));
    let options = RunOptions {
        realtime: Some(RealtimeSim {
            ticks: vec![tick(2, 5.0, false), tick(2, 1.0, true)],
        }),
        ..RunOptions::default()
    };
    let realtime = run(&program, &data_from_close(&[1.0, 3.0]), &options);
    assert!(realtime.errors.is_empty(), "{:?}", realtime.errors);
    assert_eq!(realtime.bars_executed, 3);
    let expected = run(
        &program,
        &data_from_close(&[1.0, 3.0, 1.0]),
        &RunOptions::default(),
    );
    assert_eq!(realtime.visuals.len(), 1);
    assert_eq!(realtime.fills.len(), 1);
    for (got, want) in [
        (&realtime.visuals[0].colors, &expected.visuals[0].colors),
        (&realtime.fills[0].colors, &expected.fills[0].colors),
    ] {
        assert_eq!(got.len(), want.len());
        for (got, want) in got.iter().zip(want) {
            assert_eq!(got.values.len(), 3);
            assert_eq!(got.values, want.values);
        }
    }
    // The closing tick (close 1) chose the `close <= 2` colors on bar 2.
    assert_ne!(
        realtime.visuals[0].colors[0].values[2],
        realtime.visuals[0].colors[0].values[1]
    );
    assert_ne!(
        realtime.fills[0].colors[0].values[2],
        realtime.fills[0].colors[0].values[1]
    );
}
