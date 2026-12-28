//! Exact-value tests for validator paths whose only assertions used to be
//! comparisons with removed copies of the validator: abstract-type tag
//! rules, the min/max result rule, the stack-height preflight payloads and
//! visit order, TA-binding and TA-formula rejections, ordered input
//! diagnostics, and the active-expression guards. Every expected value is
//! a literal: the base test's own literal, or the message text that the
//! base expected-result copies hard-coded.
use super::*;
use crate::ta_inputs::ta_param_rule_bounds;
use pinewasm_hir::{
    InputActiveBinaryOp, InputActiveDirect, InputActiveUnaryOp, TaFormulaOp, TaInputTarget,
};

fn compile(source: &str) -> CsilProgram {
    let parsed = pinewasm_parse::parse(source);
    assert!(!pinewasm_span::has_errors(&parsed.diagnostics));
    let analysis = pinewasm_semantics::analyze(&parsed.program);
    assert!(!pinewasm_span::has_errors(&analysis.diagnostics));
    crate::lower_mir(&pinewasm_mir::lower(&analysis.hir)).expect("lowers")
}

fn input_error(index: usize, message: &str) -> ValidationError {
    ValidationError::Input {
        index,
        message: message.to_string(),
    }
}

fn enum_value(name: &str, index: u32, member: &str) -> InputValue {
    InputValue::Enum {
        name: name.to_string(),
        index,
        member: member.to_string(),
        title: None,
    }
}

const TAGS: [AbstractTy; 7] = [
    AbstractTy::Int,
    AbstractTy::F64,
    AbstractTy::Bool,
    AbstractTy::Str,
    AbstractTy::Color,
    AbstractTy::Ref,
    AbstractTy::Any,
];

/// The min/max result rule written with iterator closures: all `Int` gives
/// `Int`, all `Int`/`F64` gives `F64`, anything else gives `Any`.
fn min_max_iterator_rule(popped: &[AbstractTy]) -> AbstractTy {
    if popped.iter().all(|t| *t == AbstractTy::Int) {
        AbstractTy::Int
    } else if popped
        .iter()
        .all(|t| matches!(t, AbstractTy::Int | AbstractTy::F64))
    {
        AbstractTy::F64
    } else {
        AbstractTy::Any
    }
}

fn all_stacks(max_len: usize) -> Vec<Vec<AbstractTy>> {
    let mut out = vec![Vec::new()];
    let mut layer = vec![Vec::new()];
    for _ in 0..max_len {
        let mut next = Vec::new();
        for stack in &layer {
            for tag in TAGS {
                let mut grown: Vec<AbstractTy> = stack.clone();
                grown.push(tag);
                next.push(grown);
            }
        }
        out.extend(next.iter().cloned());
        layer = next;
    }
    out
}

#[test]
fn tag_rules_match_the_derived_equality() {
    for a in TAGS {
        for b in TAGS {
            assert_eq!(same_abstract_ty(a, b), a == b);
            assert_eq!(abstract_ty_accepts(a, b), a == b || a == AbstractTy::Any);
            assert_eq!(
                abstract_ty_merge(a, b),
                if a == b { a } else { AbstractTy::Any }
            );
        }
    }
}

#[test]
fn min_max_kernel_matches_iterator_form() {
    let stacks = all_stacks(4);
    assert_eq!(stacks.len(), 1 + 7 + 49 + 343 + 2401);
    for popped in &stacks {
        assert_eq!(
            min_max_result_ty(popped),
            min_max_iterator_rule(popped),
            "{popped:?}"
        );
        for func in [PureFunc::MathMin, PureFunc::MathMax] {
            for argc in [0u8, 1, 2, 3, 4, 255] {
                assert_eq!(
                    pure_result_ty(func, argc, popped),
                    min_max_iterator_rule(popped)
                );
            }
        }
    }
}

/// One hand-built function per rejection kind, with the exact pc and
/// payload `stack_heights` reports, including the worklist visit order.
#[test]
fn preflight_reports_exact_payloads_and_visit_order() {
    let push = CsilInstr::PushI64(1);
    type Case = (Vec<CsilInstr>, Vec<(u32, u32)>, Option<HeightErr>);
    let cases: Vec<Case> = vec![
        (
            vec![push.clone(), CsilInstr::Pop, CsilInstr::Return],
            vec![],
            None,
        ),
        (
            vec![CsilInstr::Pop, CsilInstr::Return],
            vec![],
            Some(HeightErr {
                pc: 0,
                kind: HeightErrKind::Underflow { pops: 1, height: 0 },
            }),
        ),
        (
            vec![push.clone(), CsilInstr::CallTa { state: 0 }],
            vec![(0, u32::MAX)],
            Some(HeightErr {
                pc: 1,
                kind: HeightErrKind::Overflow,
            }),
        ),
        (
            vec![CsilInstr::CallTa { state: 0 }],
            vec![(0, MAX_DECLARED_STACK + 1)],
            Some(HeightErr {
                pc: 0,
                kind: HeightErrKind::ExceedsLimit,
            }),
        ),
        (
            vec![push.clone(), CsilInstr::Return],
            vec![],
            Some(HeightErr {
                pc: 1,
                kind: HeightErrKind::NonEmptyReturn { height: 1 },
            }),
        ),
        (
            vec![push.clone()],
            vec![],
            Some(HeightErr {
                pc: 0,
                kind: HeightErrKind::FallsOffEnd,
            }),
        ),
        (
            vec![
                CsilInstr::PushBool(true),
                CsilInstr::JumpIfFalse { target: 3 },
                push.clone(),
                CsilInstr::Return,
            ],
            vec![],
            // The fall-through is visited first (LIFO), so the merge at the
            // jump target is reported before its non-empty RETURN.
            Some(HeightErr {
                pc: 3,
                kind: HeightErrKind::MergeMismatch {
                    existing: 0,
                    incoming: 1,
                },
            }),
        ),
        (
            vec![
                CsilInstr::PushBool(true),
                CsilInstr::JumpIfFalse { target: 4 },
                push.clone(),
                CsilInstr::Jump { target: 4 },
                CsilInstr::Return,
            ],
            vec![],
            Some(HeightErr {
                pc: 4,
                kind: HeightErrKind::MergeMismatch {
                    existing: 0,
                    incoming: 1,
                },
            }),
        ),
    ];
    for (code, arity, expected) in cases {
        assert_eq!(stack_heights(&code, &arity).err(), expected, "{code:?}");
    }
    // Both arms of the branch underflow. A conditional jump queues its
    // target, then its fall-through, and the worklist is LIFO, so the
    // fall-through's error at pc 2 is the one reported, not the target's.
    let both_arms_underflow = [
        CsilInstr::PushBool(true),
        CsilInstr::JumpIfFalse { target: 4 },
        CsilInstr::Pop,
        CsilInstr::Return,
        CsilInstr::Pop,
        CsilInstr::Return,
    ];
    assert_eq!(
        stack_heights(&both_arms_underflow, &[]).err(),
        Some(HeightErr {
            pc: 2,
            kind: HeightErrKind::Underflow { pops: 1, height: 0 },
        })
    );
    // The cell budget is inclusive: 125 first visits at height 64000 sum to
    // exactly the limit and pass; one more visit rejects.
    let arity = [(0, 64_000), (64_000, 64_000), (64_000, 0)];
    for (repeats, expected) in [(124, None), (125, Some(HeightErrKind::ComplexityLimit))] {
        let mut code = vec![CsilInstr::CallTa { state: 0 }];
        code.extend(std::iter::repeat_n(CsilInstr::CallTa { state: 1 }, repeats));
        code.extend([CsilInstr::CallTa { state: 2 }, CsilInstr::Return]);
        assert_eq!(
            stack_heights(&code, &arity).err().map(|error| error.kind),
            expected,
            "{repeats} repeats"
        );
    }
    // A long push triangle trips the cell budget before any height limit.
    let triangle = vec![push; 5_000];
    let error = stack_heights(&triangle, &[]).unwrap_err();
    assert_eq!(error.kind, HeightErrKind::ComplexityLimit);
    assert_eq!(
        height_error("f", error, 0),
        ValidationError::TooLarge {
            function: "f".to_string(),
        }
    );
    assert_eq!(
        height_error(
            "g",
            HeightErr {
                pc: 7,
                kind: HeightErrKind::FallsOffEnd
            },
            0
        ),
        ValidationError::AtInstruction {
            function: "g".to_string(),
            offset: instruction_offset(7),
            message: "execution falls off the end of the function".to_string(),
        }
    );
}

#[test]
fn param_rule_bounds_cover_every_rule_shape() {
    assert_eq!(
        ta_param_rule_bounds(&TaParamRule::Length { min: 2 }),
        Some((2, i64::from(crate::MAX_WINDOW_LENGTH)))
    );
    assert_eq!(
        ta_param_rule_bounds(&TaParamRule::IntRange { min: -3, max: 9 }),
        Some((-3, 9))
    );
    assert_eq!(
        ta_param_rule_bounds(&TaParamRule::FloatBits { positive: true }),
        None
    );
    assert_eq!(
        ta_param_rule_bounds(&TaParamRule::FloatBits { positive: false }),
        None
    );
    assert_eq!(ta_param_rule_bounds(&TaParamRule::Percent), None);
    assert_eq!(ta_param_rule_bounds(&TaParamRule::Bool01), None);
}

fn is_ta_row(row: &CsilInstr) -> bool {
    matches!(
        row,
        CsilInstr::WindowMean { .. }
            | CsilInstr::ReadUserSlot { .. }
            | CsilInstr::ReadSecurityExpr { .. }
    )
}

/// Each corruption of the `ta.sma(close, n)` binding appends exactly one
/// TA-binding message after an existing prefix, in mode order 1-11 of the
/// removed differential test.
#[test]
fn sma_binding_corruptions_report_exact_messages() {
    let base =
        compile("//@version=6\nindicator(\"bindings\")\nn = input.int(3)\nplot(ta.sma(close, n))");
    assert_eq!(base.ta_input_bindings.len(), 1);
    let abi = "requires runtime ABI 1 or later";
    let duplicate = "duplicate target";
    let kind = "input kind does not match the TA parameter";
    let default = "invalid TA parameter or default";
    let once = "target must carry this input's default exactly once";
    let expected: [(u32, Option<&str>); 12] = [
        (0, None),
        (1, Some(abi)),
        (2, Some(duplicate)),
        (3, Some(kind)),
        (4, Some(kind)),
        (5, Some(once)),
        (6, None),
        (7, Some(default)),
        (8, Some(once)),
        (9, Some(once)),
        (10, Some(once)),
        (11, Some(default)),
    ];
    for (mode, message) in expected {
        let mut p = base.clone();
        match mode {
            1 => p.header.runtime_abi_version = 0,
            2 => p.ta_input_bindings.push(p.ta_input_bindings[0]),
            3 => p.ta_input_bindings[0].input = u32::MAX,
            4 => p.inputs.clear(),
            5 => p.series_slots.clear(),
            6 => p.ta_input_bindings.clear(),
            7 => p.ta_input_bindings[0].negated = true,
            8 => {
                for f in &mut p.functions {
                    f.code.retain(|row| !is_ta_row(row));
                }
            }
            9 => {
                for f in &mut p.functions {
                    if let Some(row) = f.code.iter().find(|row| is_ta_row(row)).cloned() {
                        f.code.push(CsilInstr::Return);
                        f.code.push(row);
                    }
                }
            }
            10 => {
                for f in &mut p.functions {
                    for row in &mut f.code {
                        match row {
                            CsilInstr::WindowMean { length, .. } => *length = 4,
                            CsilInstr::ReadUserSlot { offset, .. } => *offset = 4,
                            CsilInstr::ReadSecurityExpr { expr, .. } => {
                                if let pinewasm_hir::HtfExpr::TaInput { default_length, .. } =
                                    &mut **expr
                                {
                                    *default_length = 4;
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            11 => p.inputs[0].defval = InputValue::Bool(true),
            _ => {}
        }
        let mut errors = vec![ValidationError::Header("existing prefix".into())];
        validate_ta_input_bindings(&p, &mut errors);
        let mut want = vec![ValidationError::Header("existing prefix".into())];
        want.extend(
            message.map(|detail| {
                ValidationError::Header(format!("invalid TA input binding: {detail}"))
            }),
        );
        assert_eq!(errors, want, "mode {mode}");
    }
}

fn formula_program() -> CsilProgram {
    let p = compile(
        "//@version=6\nindicator(\"bindings\")\nn = input.int(3)\nplot(ta.rsi(close, n * 2))",
    );
    assert_eq!(
        p.ta_input_formulas.len(),
        1,
        "`n * 2` lowers to one formula row"
    );
    assert_eq!(
        p.ta_input_formulas[0].ops,
        [
            TaFormulaOp::Input(0),
            TaFormulaOp::Const(2),
            TaFormulaOp::Mul
        ]
    );
    p
}

/// A formula `Input` op is valid only for an int input whose default is an
/// int: each part of that conjunction, and a missing input, rejects.
#[test]
fn formula_input_ops_require_an_int_input_with_an_int_default() {
    let base = formula_program();
    let ops = [
        TaFormulaOp::Input(0),
        TaFormulaOp::Const(2),
        TaFormulaOp::Mul,
    ];
    let decl = |kind, defval| {
        let mut decl = base.inputs[0].clone();
        decl.kind = kind;
        decl.defval = defval;
        decl
    };
    let rejected = Some("reads input 0, which is not an int input".to_string());
    for (inputs, expected) in [
        (vec![decl(InputKind::Int, InputValue::Int(3))], None),
        (
            vec![decl(InputKind::Int, InputValue::Float(3.0))],
            rejected.clone(),
        ),
        (
            vec![decl(InputKind::Float, InputValue::Float(3.0))],
            rejected.clone(),
        ),
        (
            vec![decl(InputKind::Float, InputValue::Int(3))],
            rejected.clone(),
        ),
        (vec![], rejected),
    ] {
        assert_eq!(ta_formula_problem(&ops, &inputs), expected, "{inputs:?}");
    }

    assert_eq!(validate_program(&base), Ok(()));
    let binding =
        |detail: &str| ValidationError::Header(format!("invalid TA input binding: {detail}"));
    let formula =
        |detail: &str| ValidationError::Header(format!("invalid TA input formula: {detail}"));
    let mut p = base.clone();
    p.inputs[0].defval = InputValue::Float(3.0);
    assert_eq!(
        validate_program(&p),
        Err(vec![
            binding("invalid TA parameter or default"),
            formula("reads input 0, which is not an int input"),
        ])
    );
    let mut p = base.clone();
    p.inputs[0].kind = InputKind::Float;
    p.inputs[0].defval = InputValue::Float(3.0);
    assert_eq!(
        validate_program(&p),
        Err(vec![
            binding("input kind does not match the TA parameter"),
            formula("reads input 0, which is not an int input"),
        ])
    );
    let mut p = base.clone();
    p.ta_input_formulas[0].ops[0] = TaFormulaOp::Input(7);
    assert_eq!(
        validate_program(&p),
        Err(vec![
            binding("invalid TA parameter or default"),
            formula("reads input 7, which is not an int input"),
        ])
    );
    // `ta.rsi` declares one length parameter, so param 1 has no rule.
    let mut p = base.clone();
    let TaInputTarget::State { state, param: 0 } = p.ta_input_formulas[0].target else {
        panic!("the formula targets the rsi length parameter");
    };
    assert_eq!(
        p.ta_states[state as usize].func.engine_param_rules(),
        [TaParamRule::Length { min: 1 }]
    );
    let target = TaInputTarget::State { state, param: 1 };
    p.ta_input_formulas[0].target = target;
    p.ta_input_bindings[0].target = target;
    assert_eq!(
        validate_program(&p),
        Err(vec![
            binding("invalid TA parameter or default"),
            formula("target is not an integer TA parameter"),
        ])
    );
}

fn sink_program() -> CsilProgram {
    compile(
        "//@version=6\nindicator(\"sink\")\na = input.bool(true, \"a\")\nb = input.int(3, \"b\")\nplot(close)",
    )
}

fn sink_prefix() -> Vec<ValidationError> {
    vec![input_error(91, "prior χ\0diagnostic")]
}

fn input_diagnostics_after_prefix(program: &CsilProgram) -> Vec<ValidationError> {
    let mut errors = sink_prefix();
    validate_inputs(program, &mut errors);
    errors
}

/// A non-enum entry among valid enum options is a kind mismatch and is
/// skipped by the enum-member checks.
#[test]
fn enum_options_with_a_non_enum_entry_report_only_the_kind_mismatch() {
    let mut p = sink_program();
    p.inputs[1].kind = InputKind::Enum;
    p.inputs[1].defval = enum_value("Mode", 0, "fast");
    p.inputs[1].constraints.options = vec![
        enum_value("Mode", 0, "fast"),
        InputValue::Int(5),
        enum_value("Mode", 1, "slow"),
    ];
    assert_eq!(
        validate_program(&p),
        Err(vec![input_error(
            1,
            "an options entry does not match declared kind"
        )])
    );
    // The skip moves on to the next entry: a default listed after the
    // non-enum entry is still found, and a repeat after it is still caught.
    p.inputs[1].defval = enum_value("Mode", 1, "slow");
    assert_eq!(
        validate_program(&p),
        Err(vec![input_error(
            1,
            "an options entry does not match declared kind"
        )])
    );
    p.inputs[1].defval = enum_value("Mode", 0, "fast");
    p.inputs[1].constraints.options[2] = enum_value("Mode", 0, "fast");
    assert_eq!(
        validate_program(&p),
        Err(vec![
            input_error(1, "an options entry does not match declared kind"),
            input_error(1, "duplicate enum option index 0"),
            input_error(1, "duplicate enum option member `fast`"),
        ])
    );
}

/// One declaration with every fault at once keeps the ordered list across
/// fault classes, and later edits change exactly the affected messages.
#[test]
fn ordered_multifault_declaration_lists_every_message_in_order() {
    let mut p = sink_program();
    p.inputs[1].id = 99;
    p.inputs[1].kind = InputKind::Enum;
    p.inputs[1].defval = enum_value("Ω\0decl", 7, "default");
    p.inputs[1].constraints.min = Some(InputValue::Float(f64::INFINITY));
    p.inputs[1].constraints.max = Some(InputValue::Bool(false));
    p.inputs[1].constraints.step = Some(InputValue::Color {
        r: 1,
        g: 19,
        b: 241,
        t: 255.0,
    });
    p.inputs[1].constraints.options = vec![
        enum_value("other χ\0", 2, "member"),
        enum_value("other χ\0", 2, "member"),
        InputValue::Bool(true),
    ];
    p.inputs[1].active.dependencies = vec![2, 0, 0];
    p.inputs[1].active.direct = Some(InputActiveDirect {
        input: 1,
        inverted: true,
    });
    p.inputs[1].active.expression = Some(InputActiveExpr::Input { input: 3 });
    let constraints = [
        "id 99 does not match its index 1",
        "minval does not match declared kind",
        "minval float must be finite",
        "maxval does not match declared kind",
        "step does not match declared kind",
        "step color transparency is outside 0..=100",
    ];
    let options = [
        "an options entry does not match declared kind",
        "`input.enum` does not take numeric constraints",
        "numeric bounds/step and options are mutually exclusive",
        "options do not contain the declared default",
        "enum option `other χ\0` does not match declaring enum `Ω\0decl`",
        "enum option `other χ\0` does not match declaring enum `Ω\0decl`",
        "duplicate enum option index 2",
        "duplicate enum option member `member`",
        "enum options do not contain the declared default member",
    ];
    let dependencies = [
        "active dependency 2 must reference a prior input",
        "active dependencies must be sorted and unique",
        "active dependencies must be sorted and unique",
    ];
    let expression = [
        "active expression input 3 must reference a prior input",
        "active expression dependencies [3] do not match declared dependencies [2, 0, 0]",
    ];
    // `kind`: the input-0 message that precedes input 1's messages, if any.
    let list = |kind: Option<&str>, groups: &[&[&str]]| {
        let mut out = sink_prefix();
        out.extend(kind.map(|message| input_error(0, message)));
        for group in groups {
            out.extend(group.iter().map(|message| input_error(1, message)));
        }
        out
    };
    assert_eq!(
        input_diagnostics_after_prefix(&p),
        list(
            None,
            &[
                &constraints,
                &options,
                &dependencies,
                &[
                    "direct active dependency 1 must reference a prior input",
                    "direct active dependency 1 is missing from dependencies",
                ],
                &expression,
            ]
        )
    );

    p.inputs[1].active.direct = Some(InputActiveDirect {
        input: 0,
        inverted: false,
    });
    p.inputs[0].kind = InputKind::Int;
    let kind = Some("defval does not match declared kind `input.int`");
    let direct = ["direct active dependency 0 must reference a bool input"];
    assert_eq!(
        input_diagnostics_after_prefix(&p),
        list(
            kind,
            &[&constraints, &options, &dependencies, &direct, &expression]
        )
    );

    p.inputs[1].constraints.options.clear();
    assert_eq!(
        input_diagnostics_after_prefix(&p),
        list(
            kind,
            &[
                &constraints,
                &["`input.enum` does not take numeric constraints"],
                &dependencies,
                &direct,
                &expression,
            ]
        )
    );
}

fn ternary() -> InputActiveExpr {
    InputActiveExpr::Ternary {
        condition: Box::new(InputActiveExpr::Input { input: 9 }),
        when_true: Box::new(InputActiveExpr::Binary {
            op: InputActiveBinaryOp::Add,
            lhs: Box::new(InputActiveExpr::Input { input: 4 }),
            rhs: Box::new(InputActiveExpr::Value {
                value: InputValue::Color {
                    r: 1,
                    g: 19,
                    b: 241,
                    t: 101.0,
                },
            }),
        }),
        when_false: Box::new(InputActiveExpr::Unary {
            op: InputActiveUnaryOp::Not,
            operand: Box::new(InputActiveExpr::Input { input: 8 }),
        }),
    }
}

/// `(nodes after, dependencies after, errors after)` for one expression
/// checked as input 1 at `depth`, starting from `nodes` visited nodes, a
/// prior dependency 77 and the sink prefix.
fn check_expression(
    expression: &InputActiveExpr,
    depth: usize,
    nodes: usize,
) -> (usize, Vec<u32>, Vec<ValidationError>) {
    let mut nodes = nodes;
    let mut dependencies = vec![77];
    let mut errors = sink_prefix();
    validate_active_expression_with_errors(
        expression,
        1,
        depth,
        &mut nodes,
        &mut dependencies,
        &mut errors,
    );
    (nodes, dependencies, errors)
}

fn after_prefix(messages: &[&str]) -> Vec<ValidationError> {
    let mut out = sink_prefix();
    out.extend(messages.iter().map(|message| input_error(1, message)));
    out
}

/// A ternary is checked condition first, then the true and false arms, in
/// both its dependency pushes and its errors.
#[test]
fn ternary_traversal_order_for_dependencies_and_errors() {
    assert_eq!(
        check_expression(&ternary(), 1, 0),
        (
            7,
            vec![77, 9, 4, 8],
            after_prefix(&[
                "active expression input 9 must reference a prior input",
                "active expression input 4 must reference a prior input",
                "active expression color transparency 101 out of range (0..=100)",
                "active expression input 8 must reference a prior input",
            ])
        )
    );
    let mut p = sink_program();
    p.inputs[1].active.expression = Some(ternary());
    p.inputs[1].active.dependencies = vec![9, 4, 8];
    assert_eq!(
        input_diagnostics_after_prefix(&p),
        after_prefix(&[
            "active dependency 9 must reference a prior input",
            "active dependency 4 must reference a prior input",
            "active dependencies must be sorted and unique",
            "active dependency 8 must reference a prior input",
            "active expression input 9 must reference a prior input",
            "active expression input 4 must reference a prior input",
            "active expression color transparency 101 out of range (0..=100)",
            "active expression input 8 must reference a prior input",
            "active expression dependencies [4, 8, 9] do not match declared dependencies [9, 4, 8]",
        ])
    );
}

/// Depth 64 is accepted and 65 rejected; the node limit is reported once,
/// on the visit that crosses it, and a saturated counter stays saturated
/// without a second report; string limits count bytes, not characters.
#[test]
fn exact_depth_node_and_string_byte_thresholds() {
    let depth = MAX_INPUT_ACTIVE_EXPRESSION_DEPTH;
    let nodes = MAX_INPUT_ACTIVE_EXPRESSION_NODES;
    assert_eq!(depth, 64);
    assert_eq!(nodes, 256);
    let node_limit = "active expression exceeds the 256-node limit";
    let depth_limit = "active expression exceeds the 64-level nesting limit";
    let na = InputActiveExpr::Na;
    for (depth, start, end, messages) in [
        (depth, nodes - 1, nodes, &[][..]),
        (depth, nodes, nodes + 1, &[node_limit][..]),
        (depth, usize::MAX, usize::MAX, &[][..]),
        (depth + 1, nodes - 1, nodes, &[depth_limit][..]),
        (depth + 1, nodes, nodes + 1, &[node_limit][..]),
        (depth + 1, usize::MAX, usize::MAX, &[][..]),
    ] {
        assert_eq!(
            check_expression(&na, depth, start),
            (end, vec![77], after_prefix(messages)),
            "depth {depth}, nodes {start}"
        );
    }
    // At depth 64 the ternary root is checked and its three arms are visited
    // one level deeper: the condition crosses the node limit (reported once,
    // no dependency pushed) and the other two arm roots still count. At
    // depth 65 the root itself stops on the nesting limit.
    for (depth, start, end, messages) in [
        (depth, nodes - 1, nodes + 3, &[node_limit][..]),
        (depth + 1, nodes - 1, nodes, &[depth_limit][..]),
        (depth, nodes, nodes + 1, &[node_limit][..]),
        (depth + 1, nodes, nodes + 1, &[node_limit][..]),
        (depth, nodes + 1, nodes + 2, &[][..]),
        (depth + 1, nodes + 1, nodes + 2, &[][..]),
        (depth, usize::MAX, usize::MAX, &[][..]),
        (depth + 1, usize::MAX, usize::MAX, &[][..]),
    ] {
        assert_eq!(
            check_expression(&ternary(), depth, start),
            (end, vec![77], after_prefix(messages)),
            "depth {depth}, nodes {start}"
        );
    }
    let string_limit = ["active expression string exceeds the 65536-byte limit"];
    let half = MAX_INPUT_ACTIVE_STRING_BYTES / 2;
    for (value, messages) in [
        ("χ".repeat(half), &[][..]),
        ("χ".repeat(half + 1), &string_limit[..]),
        ("χ".repeat(MAX_INPUT_ACTIVE_STRING_BYTES), &string_limit[..]),
    ] {
        let expression = InputActiveExpr::Value {
            value: InputValue::String(value),
        };
        assert_eq!(
            check_expression(&expression, 1, 0),
            (1, vec![77], after_prefix(messages))
        );
    }
}

/// An input read twice in an expression is pushed twice while walking, and
/// the declared dependencies are compared with the sorted, deduplicated
/// list, so `[0]` matches and `[0, 0]` does not.
#[test]
fn repeated_expression_input_matches_one_declared_dependency() {
    let twice = InputActiveExpr::Binary {
        op: InputActiveBinaryOp::Add,
        lhs: Box::new(InputActiveExpr::Input { input: 0 }),
        rhs: Box::new(InputActiveExpr::Input { input: 0 }),
    };
    assert_eq!(
        check_expression(&twice, 1, 0),
        (3, vec![77, 0, 0], sink_prefix())
    );
    let mut p = sink_program();
    p.inputs[1].active.expression = Some(twice);
    p.inputs[1].active.dependencies = vec![0];
    assert_eq!(input_diagnostics_after_prefix(&p), sink_prefix());
    p.inputs[1].active.dependencies = vec![0, 0];
    assert_eq!(
        input_diagnostics_after_prefix(&p),
        after_prefix(&[
            "active dependencies must be sorted and unique",
            "active expression dependencies [0] do not match declared dependencies [0, 0]",
        ])
    );
}

/// A declaration may not depend on itself: index 1 reading input 1 is
/// rejected both as a declared dependency and as an expression input,
/// while input 0 is accepted.
#[test]
fn self_reference_is_not_a_prior_input() {
    let mut p = sink_program();
    p.inputs[1].active.expression = Some(InputActiveExpr::Input { input: 1 });
    p.inputs[1].active.dependencies = vec![1];
    assert_eq!(
        input_diagnostics_after_prefix(&p),
        after_prefix(&[
            "active dependency 1 must reference a prior input",
            "active expression input 1 must reference a prior input",
        ])
    );
    p.inputs[1].active.expression = Some(InputActiveExpr::Input { input: 0 });
    p.inputs[1].active.dependencies = vec![0];
    assert_eq!(input_diagnostics_after_prefix(&p), sink_prefix());
}

fn requested(program: u32, output: u32, fraction: bool) -> CsilInstr {
    CsilInstr::ReadRequestProgram {
        program,
        output,
        fraction,
        htf_seconds: 86_400,
        timeframe_expr: None,
        calendar_months: None,
        gaps_on: false,
        lookahead_on: false,
    }
}

/// A read has to say of each output whether it may hold a fraction. An output or a
/// program that is not there, and a program that was refused, is reported elsewhere.
#[test]
fn a_read_that_misreads_a_request_program_names_that_program() {
    let fractional = [
        Some(vec![true, false]),
        None,
        Some(vec![false]),
        Some(vec![true]),
    ];
    let misread = |code: &[CsilInstr]| -> Vec<usize> {
        misread_programs(code.iter(), &fractional)
            .into_iter()
            .collect()
    };
    let right = [
        requested(0, 0, true),
        requested(0, 1, false),
        requested(2, 0, false),
        requested(3, 0, true),
        CsilInstr::Return,
    ];
    assert!(misread(&right).is_empty());
    let elsewhere = [
        requested(1, 0, true),
        requested(0, 2, true),
        requested(4, 0, true),
    ];
    assert!(misread(&elsewhere).is_empty());
    let wrong = [
        requested(3, 0, false),
        requested(0, 1, true),
        requested(2, 0, false),
        requested(0, 0, false),
    ];
    assert_eq!(misread(&wrong), [0, 3]);
}

/// A look at all of the code for each request does not end in the time of a test.
#[test]
fn many_reads_of_many_request_programs_are_checked_in_one_pass() {
    let programs = 100_000;
    let fractional: Vec<_> = (0..programs).map(|n| Some(vec![n % 2 == 0])).collect();
    let read = |n: u32| requested(n, 0, n % 2 == 0);
    let mut code: Vec<CsilInstr> = (0..programs).cycle().take(400_000).map(read).collect();
    code.push(requested(99_999, 0, true));
    let misread = misread_programs(code.iter(), &fractional);
    assert_eq!(misread.into_iter().collect::<Vec<_>>(), [99_999]);
}
