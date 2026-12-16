//! Exact messages of the validator's input-declaration requests, the
//! stack-effect error of an unresolvable TA state, and the
//! whole-part rule for collection operands, reached through the public
//! entry points with programs a deserializer could hand to them.

use pinewasm_csil::{
    fraction, validate, CollectionFunc, CsilInstr, CsilProgram, InputActiveDirect, InputActiveExpr,
    InputKind, InputValue, StackEffectError, ValidationError,
};
use pinewasm_hir::{
    BuiltinSeries, MAX_INPUT_ACTIVE_CALL_ARGUMENTS, MAX_INPUT_ACTIVE_EXPRESSION_NODES,
    MAX_INPUT_ACTIVE_STRING_BYTES,
};

/// Index of each declaration in [`program`].
const BOOL: usize = 0;
const INT: usize = 1;
const STRING: usize = 2;
const ENUM: usize = 3;

fn program() -> CsilProgram {
    let parsed = pinewasm_parse::parse(
        "//@version=6\nindicator(\"requests\")\nenum Side\n    up\n    down\na = input.bool(true, \"a\")\nb = input.int(3, \"b\")\nc = input.string(\"x\", \"c\")\nd = input.enum(Side.up, \"d\")\nplot(close)\n",
    );
    assert!(!pinewasm_span::has_errors(&parsed.diagnostics));
    let analyzed = pinewasm_semantics::analyze(&parsed.program);
    assert!(!pinewasm_span::has_errors(&analyzed.diagnostics));
    let program = pinewasm_csil::lower_mir(&pinewasm_mir::lower(&analyzed.hir)).expect("lowers");
    let kinds: Vec<_> = program.inputs.iter().map(|decl| decl.kind).collect();
    assert_eq!(
        kinds,
        [
            InputKind::Bool,
            InputKind::Int,
            InputKind::String,
            InputKind::Enum
        ]
    );
    assert_eq!(validate(&program), Ok(()));
    program
}

/// Every message the validator reports for declaration `index`, in order.
fn input_messages(program: &CsilProgram, index: usize) -> Vec<String> {
    let errors = validate(program).expect_err("the declaration is rejected");
    errors
        .into_iter()
        .filter_map(|error| match error {
            ValidationError::Input { index: at, message } if at == index => Some(message),
            _ => None,
        })
        .collect()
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
fn constraint_and_option_kind_mismatches_name_their_location() {
    let mut p = program();
    p.inputs[INT].constraints.max = Some(InputValue::Bool(true));
    assert_eq!(
        input_messages(&p, INT),
        ["maxval does not match declared kind"]
    );
    assert_eq!(
        validate(&p).unwrap_err()[0].to_string(),
        "inputs[1]: maxval does not match declared kind"
    );

    let mut p = program();
    p.inputs[INT].constraints.max = Some(InputValue::Float(f64::INFINITY));
    assert_eq!(
        input_messages(&p, INT),
        [
            "maxval does not match declared kind",
            "maxval float must be finite"
        ]
    );

    let mut p = program();
    p.inputs[INT].constraints.options = vec![InputValue::Int(3), InputValue::String("3".into())];
    assert_eq!(
        input_messages(&p, INT),
        ["an options entry does not match declared kind"]
    );
}

#[test]
fn constraints_a_kind_does_not_take_are_rejected_by_kind_name() {
    let mut p = program();
    p.inputs[BOOL].constraints.min = Some(InputValue::Bool(false));
    assert_eq!(
        input_messages(&p, BOOL),
        ["`input.bool` does not take numeric constraints"]
    );

    let mut p = program();
    p.inputs[BOOL].constraints.options = vec![InputValue::Bool(true)];
    assert_eq!(
        input_messages(&p, BOOL),
        ["`input.bool` does not take an options list"]
    );
}

#[test]
fn enum_option_lists_report_foreign_duplicate_and_missing_members() {
    let mut p = program();
    let InputValue::Enum { name, .. } = p.inputs[ENUM].defval.clone() else {
        panic!("enum default");
    };
    p.inputs[ENUM].constraints.options = vec![
        enum_value("Other", 1, "down"),
        enum_value(&name, 1, "down"),
        enum_value(&name, 2, "down"),
    ];
    assert_eq!(
        input_messages(&p, ENUM),
        [
            "options do not contain the declared default".to_string(),
            format!("enum option `Other` does not match declaring enum `{name}`"),
            "duplicate enum option index 1".to_string(),
            "duplicate enum option member `down`".to_string(),
            "duplicate enum option member `down`".to_string(),
            "enum options do not contain the declared default member".to_string(),
        ]
    );
}

#[test]
fn direct_active_dependency_must_be_a_bool_input() {
    let mut p = program();
    p.inputs[STRING].active.dependencies = vec![INT as u32];
    p.inputs[STRING].active.direct = Some(InputActiveDirect {
        input: INT as u32,
        inverted: false,
    });
    assert_eq!(
        input_messages(&p, STRING),
        ["direct active dependency 1 must reference a bool input"]
    );
}

fn value(value: InputValue) -> InputActiveExpr {
    InputActiveExpr::Value { value }
}

fn call(function: &str, args: Vec<InputActiveExpr>) -> InputActiveExpr {
    InputActiveExpr::Call {
        function: function.to_string(),
        args,
    }
}

/// `math.max` of ten `math.max` calls of ten `math.max` calls of ten literals:
/// 1111 nodes, four levels deep, every call within its arity.
fn wide_expression() -> InputActiveExpr {
    let leaf = || value(InputValue::Int(1));
    let level =
        |child: &dyn Fn() -> InputActiveExpr| call("math.max", (0..10).map(|_| child()).collect());
    let middle = || level(&leaf);
    let upper = || level(&middle);
    level(&upper)
}

#[test]
fn active_expression_requests_render_their_limits_and_call_names() {
    let too_long = "x".repeat(MAX_INPUT_ACTIVE_STRING_BYTES + 1);
    let too_many: Vec<_> = (0..=MAX_INPUT_ACTIVE_CALL_ARGUMENTS)
        .map(|_| value(InputValue::Int(0)))
        .collect();
    let cases: Vec<(InputActiveExpr, Vec<String>)> = vec![
        (
            wide_expression(),
            vec![format!(
                "active expression exceeds the {MAX_INPUT_ACTIVE_EXPRESSION_NODES}-node limit"
            )],
        ),
        (
            value(InputValue::Source(BuiltinSeries::Close)),
            vec!["active expression cannot contain a series source value".to_string()],
        ),
        (
            value(InputValue::Float(f64::NAN)),
            vec!["active expression float value must be finite".to_string()],
        ),
        (
            value(InputValue::String(too_long)),
            vec![format!(
                "active expression string exceeds the {MAX_INPUT_ACTIVE_STRING_BYTES}-byte limit"
            )],
        ),
        (
            call("", vec![]),
            vec!["active expression call has an invalid function name".to_string()],
        ),
        (
            call("nz", vec![]),
            vec!["active expression call `nz` expects 1..=2 arguments, got 0".to_string()],
        ),
        (
            call("math.min", too_many),
            vec![
                format!(
                    "active expression call `math.min` expects 2..=10 arguments, got {}",
                    MAX_INPUT_ACTIVE_CALL_ARGUMENTS + 1
                ),
                "active expression call `math.min` has too many arguments".to_string(),
            ],
        ),
    ];
    for (expression, expected) in cases {
        let mut p = program();
        p.inputs[STRING].active.dependencies = vec![];
        p.inputs[STRING].active.expression = Some(expression);
        assert_eq!(input_messages(&p, STRING), expected);
    }
}

/// A `CALL_TA` naming a state past the table has no stack effect; the error
/// names the state and the table size.
#[test]
fn unresolvable_ta_state_reports_the_table_size() {
    let p = program();
    let state_count = p.ta_states.len();
    let state = state_count as u32 + 7;
    let error = CsilInstr::CallTa { state }
        .resolve_stack_effect(&p.ta_states)
        .unwrap_err();
    assert_eq!(
        error,
        StackEffectError::InvalidTaState { state, state_count }
    );
    assert_eq!(
        error.to_string(),
        format!("ta state {state} is out of range (table has {state_count} entries)")
    );
}

/// An operand the call does not declare (past its arity, or past the
/// declared operand list) is never a whole-part consumer.
#[test]
fn collection_operands_outside_the_declared_list_do_not_read_the_whole_part() {
    let get = CsilInstr::CallCollection {
        func: CollectionFunc::ArrayGet,
        argc: 2,
    };
    // `array.get(id, index)`: the index is an int, the handle is not.
    assert!(fraction::reads_whole_part(&get, 1, 2));
    assert!(!fraction::reads_whole_part(&get, 0, 2));
    // Three operands: the first is beyond the two declared ones.
    assert!(!fraction::reads_whole_part(&get, 0, 3));
    assert!(fraction::reads_whole_part(&get, 2, 3));
    // Operands at or past the arity.
    assert!(!fraction::reads_whole_part(&get, 2, 2));
    assert!(!fraction::reads_whole_part(&get, 5, 2));
}
