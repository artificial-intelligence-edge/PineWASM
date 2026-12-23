//! Calculated TA parameters: the shared target classifier, the unused
//! formula drop at assembly, and the formula rules of the validator.

use crate::history_binding_walk::{ta_target_read, TaTargetRead};
use crate::ta_inputs::{drop_unused_formula_targets_with, ta_target_is_used};
use crate::{lower_mir, validate, CsilInstr, CsilProgram, InputValue, ValidationError};
use pinewasm_hir::{TaFormulaOp, TaInputTarget};
use std::collections::HashMap;

fn compile(body: &str) -> CsilProgram {
    let source = format!(
        "//@version=6\nindicator(\"formula\")\nn = input.int(10, minval=1)\nb = input.int(3)\nf = input.float(1.5)\n{body}\n"
    );
    let parsed = pinewasm_parse::parse(&source);
    assert!(!pinewasm_span::has_errors(&parsed.diagnostics));
    let analysis = pinewasm_semantics::analyze(&parsed.program);
    assert!(
        !pinewasm_span::has_errors(&analysis.diagnostics),
        "{:?}",
        analysis.diagnostics
    );
    let mir = pinewasm_mir::lower(&analysis.hir);
    lower_mir(&mir).expect("lowers")
}

fn rejected(program: &CsilProgram) -> String {
    let errors = validate(program).expect_err("program must be rejected");
    format!("{errors:?}")
}

/// The selected values of every binding with input 0 set to `n`.
fn selected(program: &CsilProgram, n: i64) -> HashMap<TaInputTarget, i64> {
    program
        .ta_input_bindings
        .iter()
        .map(|binding| {
            let value = program
                .resolve_ta_binding(binding, |input| (input == 0).then_some(InputValue::Int(n)))
                .expect("in range");
            (binding.target, value)
        })
        .collect()
}

#[test]
fn ta_target_read_classifies_every_target_read() {
    assert_eq!(
        ta_target_read(&CsilInstr::WindowMean { slot: 3, length: 5 }),
        Some(TaTargetRead::Sma { slot: 3 })
    );
    assert_eq!(
        ta_target_read(&CsilInstr::ReadUserSlot { slot: 2, offset: 0 }),
        None
    );
    assert_eq!(
        ta_target_read(&CsilInstr::ReadUserSlot { slot: 2, offset: 1 }),
        Some(TaTargetRead::Change { slot: 2 })
    );
    assert_eq!(
        ta_target_read(&CsilInstr::CallTa { state: 4 }),
        Some(TaTargetRead::StateUser { state: 4 })
    );
    assert_eq!(
        ta_target_read(&CsilInstr::WindowMeanDynamic { slot: 3 }),
        None
    );
    assert_eq!(ta_target_read(&CsilInstr::Return), None);
    let state = TaTargetRead::StateUser { state: 4 };
    assert!(state.reads(TaInputTarget::State { state: 4, param: 0 }));
    assert!(state.reads(TaInputTarget::State { state: 4, param: 2 }));
    assert!(!state.reads(TaInputTarget::State { state: 5, param: 0 }));
    assert!(!TaTargetRead::Sma { slot: 3 }.reads(TaInputTarget::Change { slot: 3 }));
    assert!(TaTargetRead::Change { slot: 3 }.reads(TaInputTarget::Change { slot: 3 }));

    // Every binding row of a compiled program has a reader, and the
    // run-start specializer rewrites exactly the slot targets the classifier
    // reports.
    for body in [
        "plot(ta.sma(close, n + 1))",
        "plot(ta.change(close, n * 2))",
        "plot(ta.rsi(close, n + 1))",
        "plot(ta.sma(close, n))\nplot(ta.change(close, n % 7 + 1))",
    ] {
        let program = compile(body);
        let mut rewritten = std::collections::BTreeSet::new();
        for binding in &program.ta_input_bindings {
            assert!(ta_target_is_used(&program, binding.target), "{body}");
        }
        let mut specialized = program.clone();
        let values: HashMap<_, _> = program
            .ta_input_bindings
            .iter()
            .map(|binding| (binding.target, 77))
            .collect();
        specialized.set_ta_inputs(&values);
        for (before, after) in program.main().code.iter().zip(&specialized.main().code) {
            if before != after {
                rewritten.insert(format!("{:?}", ta_target_read(before)));
            }
        }
        let classified: std::collections::BTreeSet<_> = program
            .main()
            .code
            .iter()
            .filter_map(ta_target_read)
            .filter(|read| !matches!(read, TaTargetRead::StateUser { .. }))
            .map(|read| format!("{:?}", Some(read)))
            .collect();
        assert_eq!(rewritten, classified, "{body}");
    }
}

#[test]
fn a_formula_target_used_by_chart_or_same_feed_code_survives_the_drop() {
    for body in [
        "plot(ta.sma(close, n + 1))",
        "plot(request.security(syminfo.tickerid, \"1D\", ta.sma(close, n * 2)))",
        "x = ta.sma(close, n + 1)\nplot(x)\nplot(request.security(syminfo.tickerid, \"1D\", x))",
        "x = ta.sma(close, n + 1)\nplot(x)\nplot(request.security(\"MARKET:ACME\", \"1D\", x))",
    ] {
        let program = compile(body);
        assert_eq!(program.ta_input_formulas.len(), 1, "{body}");
        assert_eq!(program.ta_input_bindings.len(), 1, "{body}");
        assert_eq!(
            program.header.runtime_abi_version,
            crate::TA_INPUT_FORMULA_ABI_VERSION,
            "{body}"
        );
        validate(&program).unwrap_or_else(|errors| panic!("{body}: {errors:?}"));
    }
}

#[test]
fn a_formula_target_used_only_by_another_symbol_is_dropped() {
    let program = compile("plot(request.security(\"MARKET:ACME\", \"1D\", ta.sma(close, n + 1)))");
    assert!(program.ta_input_formulas.is_empty());
    assert!(program.ta_input_bindings.is_empty());
    assert_eq!(program.header.runtime_abi_version, 0);
    validate(&program).expect("valid");
    // A direct binding with no reader stays, as it did before.
    let program = compile("plot(request.security(\"MARKET:ACME\", \"1D\", ta.atr(n)))");
    assert_eq!(program.ta_input_bindings.len(), 1);
    assert!(program.ta_input_formulas.is_empty());
    assert_eq!(
        program.header.runtime_abi_version,
        crate::TA_INPUT_ABI_VERSION
    );
    validate(&program).expect("valid");
}

#[test]
fn a_chart_used_formula_target_survives_optimize_and_the_drop() {
    let program = compile(
        "x = ta.sma(close, n + 1)\nplot(x)\nplot(request.security(\"MARKET:ACME\", \"1D\", x))",
    );
    let mut specialized = program.clone();
    specialized.set_ta_inputs(&selected(&program, 20));
    let lengths: Vec<u32> = specialized
        .main()
        .code
        .iter()
        .filter_map(|instr| match instr {
            CsilInstr::WindowMean { length, .. } => Some(*length),
            _ => None,
        })
        .collect();
    assert_eq!(lengths, vec![21]);

    let program = compile(
        "x = ta.rsi(close, n + 1)\nplot(x)\nplot(request.security(\"MARKET:ACME\", \"1D\", x))",
    );
    assert_eq!(program.ta_input_formulas.len(), 1);
    validate(&program).expect("valid");
    let TaInputTarget::State { state, param } = program.ta_input_formulas[0].target else {
        panic!("a state target");
    };
    let mut specialized = program.clone();
    specialized.set_ta_inputs(&selected(&program, 20));
    assert_eq!(
        specialized.ta_states[state as usize].params[param as usize],
        21
    );
}

#[test]
fn the_drop_keeps_every_row_with_a_correct_scan() {
    let mut program = compile("plot(ta.sma(close, n + 1))");
    let before = program.clone();
    drop_unused_formula_targets_with(&mut program, ta_target_is_used);
    assert_eq!(program, before);
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "removed a row whose target is still read")]
fn formula_drop_debug_assertion_fires_on_a_missed_use() {
    let mut program = compile("plot(ta.sma(close, n + 1))");
    drop_unused_formula_targets_with(&mut program, |_, _| false);
}

#[test]
fn a_state_formula_target_without_a_user_is_rejected() {
    let mut program = compile("plot(ta.rsi(close, n + 1))\nplot(ta.rsi(close, 5))");
    let TaInputTarget::State { state, .. } = program.ta_input_formulas[0].target else {
        panic!("a state target");
    };
    let other = (0..program.ta_states.len() as u32)
        .find(|candidate| *candidate != state)
        .expect("a second state");
    for function in &mut program.functions {
        for instr in &mut function.code {
            if *instr == (CsilInstr::CallTa { state }) {
                *instr = CsilInstr::CallTa { state: other };
            }
        }
    }
    assert!(rejected(&program).contains("formula target has no user"));
    // A request-only formula and a request-only direct input both validate.
    validate(&compile(
        "plot(request.security(syminfo.tickerid, \"1D\", ta.atr(n + 1)))",
    ))
    .expect("valid");
    validate(&compile(
        "plot(request.security(syminfo.tickerid, \"1D\", ta.atr(n)))",
    ))
    .expect("valid");
}

#[test]
fn runtime_abi_admission() {
    let formula = compile("plot(ta.sma(close, n + 1))");
    for abi in [0, 1, 2, 4, 99] {
        let mut program = formula.clone();
        program.header.runtime_abi_version = abi;
        let errors = validate(&program).expect_err("rejected");
        assert!(
            errors
                .iter()
                .any(|error| matches!(error, ValidationError::Header(_))),
            "ABI {abi}: {errors:?}"
        );
    }
    // ABI 3 names the lowest level a program needs: without a formula it is
    // rejected.
    let mut plain = compile("plot(ta.sma(close, n))");
    plain.header.runtime_abi_version = crate::TA_INPUT_FORMULA_ABI_VERSION;
    assert!(rejected(&plain).contains("requires a TA input formula"));
    // A distance scan and a formula together declare ABI 3.
    let both = compile(
        "a = array.from(1.0, 2.0, 3.0)\nplot(ta.sma(close, n + 1))\nplot(a.indexof(close))",
    );
    assert_eq!(
        both.header.runtime_abi_version,
        crate::TA_INPUT_FORMULA_ABI_VERSION
    );
    validate(&both).expect("valid");
}

#[test]
fn call_validated_lengths_reject_invalid_serialized_bindings() {
    let base = compile("plot(ta.wma(close, b))");
    assert!(base.ta_input_bindings[0].validate_on_call);
    for abi in 0..crate::TA_LENGTH_CALL_ABI_VERSION {
        let mut p = base.clone();
        p.header.runtime_abi_version = abi;
        assert!(rejected(&p).contains("requires runtime ABI 4"));
    }
    let mut absent = base.clone();
    absent.ta_input_bindings[0].input = u32::MAX;
    assert!(rejected(&absent).contains("input kind"));

    let flagged = |body: &str| {
        let mut p = compile(body);
        for binding in &mut p.ta_input_bindings {
            binding.validate_on_call = true;
        }
        p.header.runtime_abi_version = crate::TA_LENGTH_CALL_ABI_VERSION;
        p
    };
    // Every int parameter may carry the flag, direct or calculated.
    for body in [
        "plot(ta.sma(close, n))",
        "plot(ta.change(close, n))",
        "plot(ta.rsi(close, n))",
        "plot(ta.linreg(close, 5, n))",
        "[a, c, d] = ta.macd(close, 3, n, 4)\nplot(a)",
        "plot(ta.wma(close, n + 1))",
        "plot(ta.sma(close, n + 1))",
        "plot(ta.linreg(close, 5, n + 1))",
    ] {
        let p = flagged(body);
        validate(&p).unwrap_or_else(|errors| panic!("{body}: {errors:?}"));
        // The stored value is still the default, not the initialization value.
        let mut q = p.clone();
        q.inputs[0].defval = InputValue::Int(7);
        assert!(rejected(&q).contains("default"), "{body}");
        // An illegal default needs the smallest legal value.
        q.inputs[0].constraints.min = None;
        q.inputs[0].defval = InputValue::Int(-5);
        assert!(rejected(&q).contains("default"), "{body}");
        let binding = q.ta_input_bindings[0];
        let min = q.ta_call_input_placeholder(&binding).expect("an int rule");
        q.set_ta_inputs(&HashMap::from([(binding.target, min)]));
        validate(&q).unwrap_or_else(|errors| panic!("{body}: {errors:?}"));
        // Without the flag that value has no meaning.
        q.ta_input_bindings[0].validate_on_call = false;
        q.header.runtime_abi_version = crate::TA_INPUT_FORMULA_ABI_VERSION;
        validate(&q).expect_err(body);
    }
    // Decimal and percent parameters have no such value.
    for body in [
        "plot(ta.alma(close, 9, f, 6))",
        "plot(ta.percentile_nearest_rank(close, 9, f))",
    ] {
        assert!(rejected(&flagged(body)).contains("requires an eligible chart length"));
    }
    // A formula's binding keeps its other rules.
    let mut negated = flagged("plot(ta.wma(close, n + 1))");
    negated.ta_input_bindings[0].negated = true;
    assert!(rejected(&negated).contains("target needs exactly one binding"));
    let mut other = flagged("plot(ta.wma(close, n + 1))");
    other.ta_input_bindings[0].input = 1;
    assert!(rejected(&other).contains("target needs exactly one binding"));
}

#[test]
fn request_lengths_cannot_inherit_a_chart_initialization_placeholder() {
    let mut p =
        compile("x = ta.wma(close, b)\nplot(x)\nplot(request.security(syminfo.tickerid, '1D', x))");
    assert_eq!(p.ta_input_bindings.len(), 1);
    let binding = p.ta_input_bindings[0];
    validate(&p).unwrap();
    p.inputs[binding.input as usize].defval = InputValue::Int(0);
    p.ta_input_bindings[0].validate_on_call = true;
    p.header.runtime_abi_version = crate::TA_LENGTH_CALL_ABI_VERSION;
    let TaInputTarget::State { state, param } = binding.target else {
        panic!("WMA state target");
    };
    p.ta_states[state as usize].params[param as usize] = 1;
    assert!(rejected(&p).contains("requires an eligible chart length"));
}

#[test]
fn request_formulas_cannot_inherit_a_chart_initialization_placeholder() {
    let mut p = compile(
        "x = ta.wma(close, b * 2)\nplot(x)\nplot(request.security(syminfo.tickerid, '1D', x))",
    );
    assert_eq!(p.ta_input_formulas.len(), 1);
    let binding = p.ta_input_bindings[0];
    p.ta_input_bindings[0].validate_on_call = true;
    p.header.runtime_abi_version = crate::TA_LENGTH_CALL_ABI_VERSION;
    validate(&p).unwrap();
    p.inputs[binding.input as usize].defval = InputValue::Int(0);
    p.set_ta_inputs(&HashMap::from([(binding.target, 1)]));
    assert!(rejected(&p).contains("requires an eligible chart length"));
}

#[test]
fn validator_rejects_malformed_formulas() {
    let base = compile("plot(ta.sma(close, n + b))");
    assert_eq!(
        base.ta_input_formulas[0].ops,
        vec![
            TaFormulaOp::Input(0),
            TaFormulaOp::Input(1),
            TaFormulaOp::Add
        ]
    );
    validate(&base).expect("valid");
    type Mutation = fn(&mut CsilProgram);
    let mutations: &[(&str, Mutation)] = &[
        ("stack", |p| {
            p.ta_input_formulas[0].ops.push(TaFormulaOp::Add);
        }),
        ("ops", |p| {
            let ops = &mut p.ta_input_formulas[0].ops;
            for _ in 0..15 {
                ops.push(TaFormulaOp::Const(0));
                ops.push(TaFormulaOp::Add);
            }
        }),
        ("const", |p| {
            p.ta_input_formulas[0].ops[1] = TaFormulaOp::Const(1 << 53);
        }),
        ("no input", |p| {
            p.ta_input_formulas[0].ops = vec![TaFormulaOp::Const(13)];
        }),
        ("missing input", |p| {
            p.ta_input_formulas[0].ops[1] = TaFormulaOp::Input(9);
        }),
        ("float input", |p| {
            p.ta_input_formulas[0].ops[1] = TaFormulaOp::Input(2);
        }),
        ("no binding", |p| p.ta_input_bindings.clear()),
        ("binding input", |p| p.ta_input_bindings[0].input = 1),
        ("negated", |p| p.ta_input_bindings[0].negated = true),
        ("duplicate", |p| {
            let row = p.ta_input_formulas[0].clone();
            p.ta_input_formulas.push(row);
        }),
        ("baked value", |p| {
            p.ta_input_formulas[0].ops = vec![
                TaFormulaOp::Input(0),
                TaFormulaOp::Input(1),
                TaFormulaOp::Mul,
            ];
        }),
        ("out of bounds", |p| {
            p.ta_input_formulas[0].ops = vec![
                TaFormulaOp::Input(0),
                TaFormulaOp::Input(1),
                TaFormulaOp::Neg,
                TaFormulaOp::Const(20),
                TaFormulaOp::Sub,
                TaFormulaOp::Add,
            ];
        }),
        ("orphan", |p| {
            let mut row = p.ta_input_formulas[0].clone();
            row.target = TaInputTarget::Sma { slot: 999 };
            p.ta_input_formulas.push(row);
        }),
    ];
    for (name, mutate) in mutations {
        let mut program = base.clone();
        mutate(&mut program);
        assert!(validate(&program).is_err(), "{name} must be rejected");
    }
}

#[test]
fn formula_programs_round_trip_through_json_and_dump_as_text() {
    let program = compile(
        "plot(ta.sma(close, n * 2 - b))\nplot(request.security(syminfo.tickerid, \"1D\", ta.ema(close, n + 1)))",
    );
    let json = serde_json::to_string(&program).unwrap();
    assert!(json.contains("\"ta_input_formulas\""));
    let back: CsilProgram = serde_json::from_str(&json).unwrap();
    assert_eq!(back, program);
    let text = crate::dump_csil(&program);
    assert!(text.contains("(ta.ema [input0 1 +] "), "{text}");
    // A program without formulas serializes no formula table.
    let plain = compile("plot(ta.sma(close, n))");
    assert!(!serde_json::to_string(&plain)
        .unwrap()
        .contains("ta_input_formulas"));
}
