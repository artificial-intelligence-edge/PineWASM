//! Exact diagnostics for malformed serialized CSIL: TA const-parameter
//! ranges, input-declaration constraints, enum options, active
//! dependencies and expressions, TA formula ABI rules, and the
//! stack-height preflight. Each case edits a compiled program the way an
//! untrusted artifact could and asserts the full error list
//! [`crate::validate`] (`validate_program`) returns.
use super::*;
use pinewasm_hir::{InputActiveBinaryOp, InputActiveDirect, TaInputTarget};

fn compile(body: &str) -> CsilProgram {
    let source = format!(
        "//@version=6\nindicator(\"rejections\")\na = input.bool(true, \"a\")\nb = input.int(3, \"b\")\nf = input.float(1.5, \"f\")\nn = input.int(10, \"n\", minval=1)\n{body}\n"
    );
    let parsed = pinewasm_parse::parse(&source);
    assert!(!pinewasm_span::has_errors(&parsed.diagnostics));
    let analyzed = pinewasm_semantics::analyze(&parsed.program);
    assert!(
        !pinewasm_span::has_errors(&analyzed.diagnostics),
        "{:?}",
        analyzed.diagnostics
    );
    let program = crate::lower_mir(&pinewasm_mir::lower(&analyzed.hir)).expect("lowers");
    validate_program(&program).expect("the unedited program is valid");
    program
}

fn program() -> CsilProgram {
    compile("plot(close)")
}

fn rejections(program: &CsilProgram) -> Vec<ValidationError> {
    validate_program(program).expect_err("the edited program must be rejected")
}

fn input_errors(index: usize, messages: &[&str]) -> Vec<ValidationError> {
    messages
        .iter()
        .map(|message| ValidationError::Input {
            index,
            message: (*message).to_string(),
        })
        .collect()
}

fn mode(index: u32, member: &str) -> InputValue {
    enum_value("Mode", index, member)
}

fn enum_value(name: &str, index: u32, member: &str) -> InputValue {
    InputValue::Enum {
        name: name.to_string(),
        index,
        member: member.to_string(),
        title: None,
    }
}

#[test]
fn ta_state_integer_parameter_outside_its_range_is_rejected() {
    let base = compile("plot(ta.valuewhen(close > open, close, 1))");
    let index = base
        .ta_states
        .iter()
        .position(|state| {
            matches!(
                state.func.engine_param_rules(),
                [TaParamRule::IntRange { .. }]
            )
        })
        .expect("ta.valuewhen declares an occurrence parameter");
    let name = base.ta_states[index].func.name();
    for value in [-1, 100_001] {
        let mut p = base.clone();
        p.ta_states[index].params[0] = value;
        assert_eq!(
            rejections(&p),
            vec![ValidationError::TaState {
                index,
                message: format!("`{name}` param 0: {value} out of range (0..=100000)"),
            }]
        );
    }
    // Both ends of the range are accepted.
    for value in [0, 100_000] {
        let mut p = base.clone();
        p.ta_states[index].params[0] = value;
        validate_program(&p).expect("in range");
    }
}

/// A TA state's window length is accepted up to and including
/// `MAX_WINDOW_LENGTH`, and rejected one past it.
#[test]
fn ta_state_window_length_is_accepted_up_to_the_cap() {
    let base = compile("plot(ta.rsi(close, 14))");
    let (index, min) = base
        .ta_states
        .iter()
        .enumerate()
        .find_map(|(index, state)| match state.func.engine_param_rules() {
            [TaParamRule::Length { min }, ..] => Some((index, *min)),
            _ => None,
        })
        .expect("ta.rsi declares a window length");
    let name = base.ta_states[index].func.name();
    let cap = i64::from(crate::MAX_WINDOW_LENGTH);
    for value in [min, cap] {
        let mut p = base.clone();
        p.ta_states[index].params[0] = value;
        validate_program(&p).expect("in range");
    }
    for value in [min - 1, cap + 1] {
        let mut p = base.clone();
        p.ta_states[index].params[0] = value;
        assert_eq!(
            rejections(&p),
            vec![ValidationError::TaState {
                index,
                message: format!(
                    "`{name}` param 0: window length {value} out of range ({min}..={cap})"
                ),
            }]
        );
    }
}

#[test]
fn nonfinite_and_transparent_options_report_their_domain() {
    let mut p = program();
    p.inputs[2].constraints.options = vec![
        InputValue::Float(1.5),
        InputValue::Float(f64::INFINITY),
        InputValue::Float(f64::NAN),
    ];
    assert_eq!(
        rejections(&p),
        input_errors(
            2,
            &[
                "an options entry float must be finite",
                "an options entry float must be finite",
            ]
        )
    );

    // A color option outside 0..=100 transparency on a color input reports
    // both its domain and that colors take no options list.
    let mut p = program();
    p.inputs[0].kind = InputKind::Color;
    p.inputs[0].defval = InputValue::Color {
        r: 1,
        g: 2,
        b: 3,
        t: 0.0,
    };
    p.inputs[0].constraints.options = vec![
        p.inputs[0].defval.clone(),
        InputValue::Color {
            r: 1,
            g: 2,
            b: 3,
            t: 100.5,
        },
    ];
    assert_eq!(
        rejections(&p),
        input_errors(
            0,
            &[
                "an options entry color transparency is outside 0..=100",
                "`input.color` does not take an options list",
            ]
        )
    );
}

#[test]
fn numeric_constraints_on_non_numeric_inputs_are_rejected() {
    let mut p = program();
    p.inputs[0].constraints.min = Some(InputValue::Bool(false));
    assert_eq!(
        rejections(&p),
        input_errors(0, &["`input.bool` does not take numeric constraints"])
    );

    // Each bound reports its own kind mismatch before the shape rule.
    let mut p = program();
    p.inputs[0].constraints.max = Some(InputValue::Int(1));
    p.inputs[0].constraints.step = Some(InputValue::Int(1));
    assert_eq!(
        rejections(&p),
        input_errors(
            0,
            &[
                "maxval does not match declared kind",
                "step does not match declared kind",
                "`input.bool` does not take numeric constraints",
            ]
        )
    );
}

#[test]
fn options_on_inputs_without_a_dropdown_form_are_rejected() {
    let mut p = program();
    p.inputs[0].constraints.options = vec![InputValue::Bool(true), InputValue::Bool(false)];
    assert_eq!(
        rejections(&p),
        input_errors(0, &["`input.bool` does not take an options list"])
    );
}

#[test]
fn enum_options_reject_foreign_enums_and_duplicate_indexes_and_members() {
    let mut p = program();
    p.inputs[1].kind = InputKind::Enum;
    p.inputs[1].defval = mode(0, "fast");
    p.inputs[1].constraints.options = vec![
        mode(0, "fast"),
        enum_value("Other", 1, "slow"),
        mode(0, "again"),
        mode(2, "fast"),
        // An empty member is not tracked for duplicates.
        mode(3, ""),
        mode(4, ""),
    ];
    assert_eq!(
        rejections(&p),
        input_errors(
            1,
            &[
                "enum option `Other` does not match declaring enum `Mode`",
                "duplicate enum option index 0",
                "duplicate enum option member `fast`",
            ]
        )
    );
}

#[test]
fn direct_active_dependency_on_a_non_bool_input_is_rejected() {
    let mut p = program();
    p.inputs[2].active.dependencies = vec![1];
    p.inputs[2].active.direct = Some(InputActiveDirect {
        input: 1,
        inverted: false,
    });
    assert_eq!(
        rejections(&p),
        input_errors(
            2,
            &["direct active dependency 1 must reference a bool input"]
        )
    );
}

#[test]
fn active_expression_node_limit_is_reported_once() {
    // `tree(9)` is a full binary tree of 1023 nodes, well past the 256-node
    // limit, and stays inside the nesting limit. The walk passes the limit
    // inside the left subtree, so several more nodes are still visited after
    // the 257th; only the first of them reports.
    fn tree(depth: usize) -> InputActiveExpr {
        if depth == 0 {
            InputActiveExpr::Input { input: 0 }
        } else {
            InputActiveExpr::Binary {
                op: InputActiveBinaryOp::Add,
                lhs: Box::new(tree(depth - 1)),
                rhs: Box::new(tree(depth - 1)),
            }
        }
    }
    let mut p = program();
    p.inputs[1].active.expression = Some(tree(9));
    p.inputs[1].active.dependencies = vec![0];
    assert_eq!(
        rejections(&p),
        input_errors(1, &["active expression exceeds the 256-node limit"])
    );

    // Exactly 256 nodes (255 in the tree plus one unary node) is accepted.
    let mut p = program();
    p.inputs[1].active.expression = Some(InputActiveExpr::Unary {
        op: pinewasm_hir::InputActiveUnaryOp::Not,
        operand: Box::new(tree(7)),
    });
    p.inputs[1].active.dependencies = vec![0];
    validate_program(&p).expect("256 nodes is inside the limit");
}

#[test]
fn active_expression_values_outside_the_host_domain_are_rejected() {
    let cases = [
        (
            InputValue::Source(pinewasm_hir::BuiltinSeries::Close),
            "active expression cannot contain a series source value".to_string(),
        ),
        (
            InputValue::ExternalSource(pinewasm_hir::ExternalSourceRef {
                script_id: "other".to_string(),
                plot_slot: 0,
                plot_label: "plot".to_string(),
            }),
            "active expression cannot contain a series source value".to_string(),
        ),
        (
            InputValue::Float(f64::NEG_INFINITY),
            "active expression float value must be finite".to_string(),
        ),
        (
            InputValue::Color {
                r: 0,
                g: 0,
                b: 0,
                t: 101.0,
            },
            "active expression color transparency 101 out of range (0..=100)".to_string(),
        ),
        (
            InputValue::String("a".repeat(MAX_INPUT_ACTIVE_STRING_BYTES + 1)),
            format!(
                "active expression string exceeds the {MAX_INPUT_ACTIVE_STRING_BYTES}-byte limit"
            ),
        ),
    ];
    for (value, message) in cases {
        let mut p = program();
        p.inputs[1].active.expression = Some(InputActiveExpr::Value { value });
        assert_eq!(rejections(&p), input_errors(1, &[message.as_str()]));
    }

    // `na`, and a string exactly at the byte limit, are accepted.
    for expression in [
        InputActiveExpr::Na,
        InputActiveExpr::Value {
            value: InputValue::String("a".repeat(MAX_INPUT_ACTIVE_STRING_BYTES)),
        },
    ] {
        let mut p = program();
        p.inputs[1].active.expression = Some(expression);
        validate_program(&p).expect("accepted");
    }
}

#[test]
fn active_expression_calls_check_name_arity_and_argument_count() {
    let call = |function: &str, argc: usize| InputActiveExpr::Call {
        function: function.to_string(),
        args: (0..argc)
            .map(|i| InputActiveExpr::Value {
                value: InputValue::Int(i64::try_from(i).unwrap()),
            })
            .collect(),
    };
    let too_many = MAX_INPUT_ACTIVE_CALL_ARGUMENTS + 1;
    let cases = [
        (
            call("", 1),
            vec!["active expression call has an invalid function name".to_string()],
        ),
        (
            call(&"a".repeat(65), 1),
            vec!["active expression call has an invalid function name".to_string()],
        ),
        (
            call("math.max", 1),
            vec!["active expression call `math.max` expects 2..=10 arguments, got 1".to_string()],
        ),
        (
            call("nz", 3),
            vec!["active expression call `nz` expects 1..=2 arguments, got 3".to_string()],
        ),
        (
            call("math.min", too_many),
            vec![
                format!(
                    "active expression call `math.min` expects 2..=10 arguments, got {too_many}"
                ),
                "active expression call `math.min` has too many arguments".to_string(),
            ],
        ),
        // At the argument limit only the arity is wrong.
        (
            call("math.min", MAX_INPUT_ACTIVE_CALL_ARGUMENTS),
            vec![format!(
                "active expression call `math.min` expects 2..=10 arguments, got \
                 {MAX_INPUT_ACTIVE_CALL_ARGUMENTS}"
            )],
        ),
        (
            call("", too_many),
            vec![
                "active expression call has an invalid function name".to_string(),
                "active expression call `` has too many arguments".to_string(),
            ],
        ),
    ];
    for (expression, messages) in cases {
        let mut p = program();
        p.inputs[1].active.expression = Some(expression);
        let messages: Vec<&str> = messages.iter().map(String::as_str).collect();
        assert_eq!(rejections(&p), input_errors(1, &messages));
    }
    // Both ends of each arity range are accepted.
    for (function, argc) in [("math.max", 2), ("math.max", 10), ("nz", 1), ("nz", 2)] {
        let mut p = program();
        p.inputs[1].active.expression = Some(call(function, argc));
        validate_program(&p).expect("arity in range");
    }
    // A 64-byte name is still a name; it is reported as unsupported.
    let mut p = program();
    let name = "a".repeat(64);
    p.inputs[1].active.expression = Some(call(&name, 1));
    assert_eq!(
        rejections(&p),
        input_errors(
            1,
            &[
                format!("active expression call `{name}` is not supported by bounded hosts")
                    .as_str()
            ]
        )
    );
}

#[test]
fn runtime_abi_4_without_a_call_validated_length_is_rejected() {
    let mut p = compile("plot(ta.sma(close, n))");
    p.header.runtime_abi_version = crate::TA_LENGTH_CALL_ABI_VERSION;
    assert_eq!(
        rejections(&p),
        vec![ValidationError::Header(
            "invalid TA input formula: runtime ABI 4 requires a call-validated length".to_string()
        )]
    );
}

#[test]
fn secondary_input_length_reading_one_input_of_a_calculated_length_is_rejected() {
    let mut p =
        compile("x = ta.atr(n + b)\nplot(x)\nplot(request.security(syminfo.tickerid, \"1D\", x))");
    let target = p.ta_input_formulas[0].target;
    let mut replaced = 0;
    for function in &mut p.functions {
        for instr in &mut function.code {
            if let CsilInstr::ReadSecurityExpr { expr, .. } = instr {
                replaced += replace_formula(expr, target);
            }
        }
    }
    assert_eq!(replaced, 1, "the request reads the calculated length once");
    assert_eq!(
        rejections(&p),
        vec![ValidationError::Header(
            "invalid TA input formula: secondary-context input length reads only one input \
             of a calculated length"
                .to_string()
        )]
    );
}

/// Rewrites every `TaFormula` read of `target` into a `TaInput` that reads
/// only the formula's first input.
fn replace_formula(expr: &mut pinewasm_hir::HtfExpr, target: TaInputTarget) -> usize {
    use pinewasm_hir::HtfExpr;
    match expr {
        HtfExpr::TaFormula {
            func,
            ta_slot,
            binding_target: Some(binding_target),
            ops,
            default_length,
            source,
        } if *binding_target == target => {
            let input = pinewasm_hir::ta_formula_first_input(ops).expect("a formula input");
            let source = std::mem::replace(source, Box::new(HtfExpr::BarstateIslast));
            *expr = HtfExpr::TaInput {
                func: *func,
                ta_slot: *ta_slot,
                input,
                binding_target: target,
                default_length: *default_length,
                source,
            };
            1
        }
        HtfExpr::TaInput { source, .. }
        | HtfExpr::TaFormula { source, .. }
        | HtfExpr::Ta { source, .. }
        | HtfExpr::History { source, .. }
        | HtfExpr::HistoryInput { source, .. }
        | HtfExpr::HistoryRealtime { source, .. }
        | HtfExpr::Neg(source)
        | HtfExpr::BoolResult(source) => replace_formula(source, target),
        HtfExpr::Binary { lhs, rhs, .. } => {
            replace_formula(lhs, target) + replace_formula(rhs, target)
        }
        HtfExpr::EnumSelect {
            when_equal,
            otherwise,
            ..
        } => {
            replace_formula(when_equal, target)
                + otherwise
                    .as_mut()
                    .map_or(0, |otherwise| replace_formula(otherwise, target))
        }
        _ => 0,
    }
}

#[test]
fn preflight_reports_overflow_and_the_actual_stack_limit() {
    let push = CsilInstr::CallTa { state: 0 };
    let huge = CsilInstr::CallTa { state: 1 };

    // CALL_TA arities come from the static engine tables, so these heights are
    // only reachable through the kernel with a synthetic arity table.
    let error = stack_heights(&[push.clone(), huge.clone()], &[(0, 1), (0, u32::MAX)])
        .expect_err("1 + u32::MAX overflows");
    assert_eq!(
        error,
        HeightErr {
            pc: 1,
            kind: HeightErrKind::Overflow,
        }
    );
    assert_eq!(
        height_error("main", error, 2),
        ValidationError::AtInstruction {
            function: "main".to_string(),
            offset: 1,
            message: "operand stack height overflows u32".to_string(),
        }
    );

    let error = stack_heights(
        std::slice::from_ref(&huge),
        &[(0, 0), (0, MAX_DECLARED_STACK + 1)],
    )
    .expect_err("one past the stack limit");
    assert_eq!(
        error,
        HeightErr {
            pc: 0,
            kind: HeightErrKind::ExceedsLimit,
        }
    );
    assert_eq!(
        height_error("main", error, 2),
        ValidationError::AtInstruction {
            function: "main".to_string(),
            offset: 0,
            message: "actual operand stack exceeds the limit of 65536".to_string(),
        }
    );
    // Exactly at the limit, the next check (falling off the end) decides.
    assert_eq!(
        stack_heights(&[huge], &[(0, 0), (0, MAX_DECLARED_STACK)]),
        Err(HeightErr {
            pc: 0,
            kind: HeightErrKind::FallsOffEnd,
        })
    );
}

#[test]
fn preflight_renders_an_unresolved_ta_state() {
    // Structural validation rejects an out-of-range `CALL_TA` state before the
    // preflight runs, so the kernel is the only way to reach this message.
    let error = stack_heights(&[CsilInstr::CallTa { state: 7 }], &[(0, 1)])
        .expect_err("state 7 is outside the table");
    assert_eq!(
        error,
        HeightErr {
            pc: 0,
            kind: HeightErrKind::InvalidTaState { state: 7 },
        }
    );
    assert_eq!(
        height_error("helper", error, 1),
        ValidationError::AtInstruction {
            function: "helper".to_string(),
            offset: 0,
            message:
                "cannot resolve stack effect: ta state 7 is out of range (table has 1 entries)"
                    .to_string(),
        }
    );
}
