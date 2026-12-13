//! [`super::heap_held_by_shapes`] on code the front end does not write: a
//! `Select` whose condition and arms come from different places, and an
//! object whose field gets a set-aside value at one site.
//!
//! The answer may be `true` only when every failure of the heap gate is
//! about a value that comes only from the collection calls with no native
//! form. A `Select` passes on one of its arms, never its condition. And the
//! plan made with those values set aside must also pass the native typing
//! that the build runs after a plan.

use super::{heap_held_by_shapes, StrategyBroker};
use pinewasm_compiler::{compile, CompileOptions};
use pinewasm_csil::{CollectionFunc, CsilInstr, CsilProgram, DrawKind};

/// A strategy whose slots and types cover the code below: a float array in
/// slot 0, a matrix in slot 1, a float in slot 2, labels, and a type `T`
/// with one float field.
fn base() -> CsilProgram {
    let source = concat!(
        "//@version=6\n",
        "strategy(\"S\")\n",
        "type T\n",
        "    float v = 0.0\n",
        "var float[] xs = array.new_float(0)\n",
        "var matrix<float> m = matrix.new<float>(1, 1, 1.0)\n",
        "x = label.get_x(array.get(label.all, 0))\n",
        "t = T.new(close)\n",
        "if x > t.v\n",
        "    strategy.entry(\"L\", strategy.long)\n",
    );
    let result = compile(source, CompileOptions::all());
    assert!(
        !result
            .diagnostics
            .iter()
            .any(pinewasm_span::Diagnostic::is_error),
        "{:?}",
        result.diagnostics
    );
    result.program.expect("program")
}

/// `base` with `arms` (two instructions, each pushing one array) chosen by a
/// condition that the matrix decides, and an `array.get` on the choice.
fn select_program(arms: [Vec<CsilInstr>; 2]) -> CsilProgram {
    use CsilInstr as I;
    let mut code = vec![
        I::JumpIfSlotWritten { slot: 0, target: 5 },
        I::PushI64(0),
        I::PushNa,
        I::CallCollection {
            func: CollectionFunc::ArrayNewFloat,
            argc: 2,
        },
        I::StoreUserSlotCurrent { slot: 0 },
        I::JumpIfSlotWritten {
            slot: 1,
            target: 12,
        },
        I::PushI64(1),
        I::PushI64(1),
        I::PushF64(1.0.into()),
        I::PushI64(0),
        I::CallCollection {
            func: CollectionFunc::MatrixNew,
            argc: 4,
        },
        I::StoreUserSlotCurrent { slot: 1 },
        // The condition: matrix.get(m, 0, 0), itself a call with no native
        // form, so a pass that followed the condition would set the choice
        // aside.
        I::ReadUserSlot { slot: 1, offset: 0 },
        I::PushI64(0),
        I::PushI64(0),
        I::CallCollection {
            func: CollectionFunc::MatrixGet,
            argc: 3,
        },
    ];
    let [lhs, rhs] = arms;
    code.extend(lhs);
    code.extend(rhs);
    code.extend([
        I::Select,
        I::PushI64(0),
        I::CallCollection {
            func: CollectionFunc::ArrayGet,
            argc: 2,
        },
        I::StoreUserSlotCurrent { slot: 2 },
        I::Return,
    ]);
    with_code(base(), code)
}

/// `program` with `code` as its main function.
fn with_code(mut program: CsilProgram, code: Vec<CsilInstr>) -> CsilProgram {
    let main = program.functions.first_mut().expect("main");
    let span = main.source_map[0];
    main.source_map = vec![span; code.len()];
    main.code = code;
    main.max_stack = 8;
    main.budget_reference = None;
    pinewasm_csil::validate(&program).expect("valid CSIL");
    program
}

/// `matrix.row(m, 0)`, an array that comes only from the matrix.
fn matrix_row() -> Vec<CsilInstr> {
    vec![
        CsilInstr::ReadUserSlot { slot: 1, offset: 0 },
        CsilInstr::PushI64(0),
        CsilInstr::CallCollection {
            func: CollectionFunc::MatrixRow,
            argc: 2,
        },
    ]
}

fn held(program: &CsilProgram) -> bool {
    heap_held_by_shapes(program, true, StrategyBroker::Linked)
}

#[test]
fn a_select_whose_condition_alone_comes_from_the_matrix_is_not_set_aside() {
    // The arms are an ordinary float array and `label.all`, which the
    // module never builds, so `array.get` on the choice fails the gate
    // whatever the matrix becomes. Only the condition comes from the matrix.
    let program = select_program([
        vec![CsilInstr::ReadUserSlot { slot: 0, offset: 0 }],
        vec![CsilInstr::ReadDrawingsAll {
            kind: DrawKind::Label,
        }],
    ]);
    assert!(!held(&program));
}

#[test]
fn a_select_whose_arms_both_come_from_the_matrix_is_set_aside() {
    // Both arms are matrix rows, so the choice and the `array.get` on it go
    // with the matrix, and the array the script builds itself would run in
    // the module.
    let program = select_program([matrix_row(), matrix_row()]);
    assert!(held(&program));
}

#[test]
fn a_plan_the_native_typing_refuses_is_not_enough() {
    // Two `T` objects: one built from a float, one from the matrix itself.
    // Setting the matrix aside skips the field type it would give, so the
    // plan types `T.v` as a float, but the native typing still sees the
    // matrix stored there and refuses the plan. The build would then keep
    // the heap on the host, so the answer is `false`.
    use CsilInstr as I;
    let base = base();
    let t = base
        .object_types
        .iter()
        .position(|decl| decl.name == "T")
        .expect("type T") as u32;
    let code = vec![
        I::JumpIfSlotWritten { slot: 0, target: 5 },
        I::PushI64(0),
        I::PushNa,
        I::CallCollection {
            func: CollectionFunc::ArrayNewFloat,
            argc: 2,
        },
        I::StoreUserSlotCurrent { slot: 0 },
        I::PushF64(2.0.into()),
        I::NewObject {
            type_id: t,
            field_count: 1,
        },
        I::Pop,
        I::PushI64(1),
        I::PushI64(1),
        I::PushF64(1.0.into()),
        I::PushI64(0),
        I::CallCollection {
            func: CollectionFunc::MatrixNew,
            argc: 4,
        },
        I::NewObject {
            type_id: t,
            field_count: 1,
        },
        I::Pop,
        I::Return,
    ];
    assert!(!held(&with_code(base, code)));
}
