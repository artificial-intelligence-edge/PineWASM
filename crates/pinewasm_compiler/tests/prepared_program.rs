use pinewasm_compiler::{
    compile, run_program_profiled, CompileOptions, MarketData, PreparedProgram, RunOptions, Value,
};

/// A saved program gives the same `ta.vwap` as a new one. One compiled when the
/// variable was a running sum keeps that sum.
#[test]
fn a_saved_program_keeps_its_form_of_the_ta_vwap_variable() {
    let compiled = |source: &str| {
        compile(source, CompileOptions::default())
            .program
            .expect("compile")
    };
    let data: MarketData = serde_json::from_value(serde_json::json!({
        "open": [10,20], "high": [10,20], "low": [10,20], "close": [10,20], "volume": [1,3]
    }))
    .unwrap();
    let new = compiled("indicator(\"VW\")\nplot(ta.vwap)\n");
    // Another variable without operands stands in for the earlier call.
    let mut earlier = compiled("indicator(\"VW\")\nplot(ta.obv)\n");
    let mut wire = serde_json::to_value(&earlier).unwrap();
    assert_eq!(wire["ta_states"][0]["func"], "Obv");
    wire["ta_states"][0]["func"] = "Vwap".into();
    earlier = serde_json::from_value(wire).unwrap();
    for (program, expected) in [(new, [10.0, 20.0]), (earlier, [10.0, 17.5])] {
        let restored = serde_json::from_str(&serde_json::to_string(&program).unwrap()).unwrap();
        for program in [program, restored] {
            let prepared = PreparedProgram::new(program.clone()).expect("admit");
            for run in [
                prepared.run_profiled(&data, &RunOptions::default(), None),
                run_program_profiled(&program, &data, &RunOptions::default(), None),
            ] {
                assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
                assert_eq!(run.plots[0].values, expected.map(Value::Float));
            }
        }
    }
}

#[test]
fn resident_program_retains_only_code_and_preserves_errors() {
    let compiled = compile("indicator(\"Resident\")\nx = input.int(2, \"Length\")\nvar float sum = 0.0\nsum += close\nplot(ta.sma(close, x))\nplot(sum)\n", CompileOptions::default());
    let program = compiled.program.expect("compile");
    let resident = PreparedProgram::new(program.clone()).expect("admit");
    let data: MarketData = serde_json::from_value(serde_json::json!({
        "open": [1,2,3,4], "high": [1,2,3,4], "low": [1,2,3,4],
        "close": [1,2,3,4], "volume": [1,1,1,1]
    }))
    .unwrap();
    let mut changed = RunOptions::default();
    changed
        .inputs
        .insert(program.inputs[0].id, pinewasm_compiler::InputValue::Int(3));
    let limited = RunOptions {
        max_instructions_per_bar: 2,
        ..RunOptions::default()
    };
    for options in [
        RunOptions::default(),
        changed,
        limited,
        RunOptions::default(),
    ] {
        let expected = run_program_profiled(&program, &data, &options, None);
        let actual = resident.run_profiled(&data, &options, None);
        assert_eq!(
            serde_json::to_value(actual).unwrap(),
            serde_json::to_value(expected).unwrap()
        );
    }
    let mut invalid = program;
    invalid.functions.clear();
    assert!(PreparedProgram::new(invalid).is_err());
}
