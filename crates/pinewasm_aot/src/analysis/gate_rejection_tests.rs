//! The rejections and fallbacks of block recovery, the collection-element
//! pass and the integer-minimum range pass, on small hand-written bodies.
//!
//! Compiled programs are well formed, so they never reach these paths: each
//! case here replaces a compiled fixture's code with the smallest body that
//! takes one, and pins the exact answer (the error, the gate violation, or
//! the cell a slot ends up holding).
//! Block recovery runs before anything else in [`analyze`], so its errors
//! are pinned through it; the passes after it degrade instead of failing, so
//! their answers are pinned on the pass itself.

use super::{
    analyze, infer_collection_elems, integer_min_ambiguity_with_fields, recover_cfg, Elem,
    ElemFacts, GateViolation, HeapGate, IntInputBoundary, MapValue, VTy,
};
use crate::AotError;
use pinewasm_csil::{CsilInstr as I, CsilProgram};
use pinewasm_hir::{CollectionFunc as F, PureFunc};
use std::collections::{BTreeMap, BTreeSet};

/// A compiled program with two user slots and one object type, whose code
/// each case replaces.
fn fixture() -> CsilProgram {
    let program = pinewasm_compiler::compile(
        "indicator('gate')\ntype Pair\n    float left\nvar float a = 0.0\nvar float b = 0.0\n\
         a := close\nb := open\np = Pair.new(close)\nplot(a + b + p.left)\n",
        pinewasm_compiler::CompileOptions::default(),
    )
    .program
    .expect("fixture compiles");
    assert!(program.series_slots.len() >= 2, "fixture needs two slots");
    assert!(!program.object_types.is_empty(), "fixture needs a type");
    program
}

fn with_code(code: Vec<I>) -> CsilProgram {
    let mut program = fixture();
    program.functions[0].code = code;
    program
}

/// The collection-element facts of `program`'s main body.
fn elem_facts(program: &CsilProgram) -> ElemFacts {
    let parts = recover_cfg(&program.main().code).expect("the body has a reducible CFG");
    infer_collection_elems(
        program,
        &parts.blocks,
        &parts.term,
        &parts.rpo_order,
        &BTreeMap::new(),
    )
}

/// What user slot `slot` can hold once the element pass converged.
fn slot_elem(program: &CsilProgram, slot: usize) -> Elem {
    elem_facts(program).gc_cells.slot_elems[slot]
}

fn invalid_program(code: Vec<I>) -> String {
    match analyze(&with_code(code)) {
        Err(AotError::InvalidProgram(message)) => message,
        other => panic!("expected InvalidProgram, got {:?}", other.map(|_| ())),
    }
}

/// An unconditional jump past the end names its target.
#[test]
fn a_jump_past_the_end_is_an_invalid_program() {
    assert_eq!(
        invalid_program(vec![I::Jump { target: 5 }, I::Return]),
        "jump target 5 out of range"
    );
}

/// A conditional branch past the end names its target.
#[test]
fn a_branch_past_the_end_is_an_invalid_program() {
    assert_eq!(
        invalid_program(vec![
            I::PushBool(true),
            I::JumpIfFalse { target: 9 },
            I::Return,
        ]),
        "jump target 9 out of range"
    );
}

/// A branch that is the last instruction has no fall-through: the missing
/// pc after it is the out-of-range target, even when the taken target is in
/// range.
#[test]
fn a_branch_in_last_position_has_an_out_of_range_fall_through() {
    assert_eq!(
        invalid_program(vec![I::PushBool(true), I::JumpIfFalse { target: 0 }]),
        "jump target 2 out of range"
    );
}

/// The first bad target stops the scan: a later, larger one is not reported.
#[test]
fn the_first_out_of_range_target_is_the_one_reported() {
    assert_eq!(
        invalid_program(vec![
            I::Jump { target: 7 },
            I::Jump { target: 8 },
            I::Return,
        ]),
        "jump target 7 out of range"
    );
}

/// A body whose last block neither jumps nor returns runs off the end.
#[test]
fn a_body_without_a_final_return_runs_past_the_end() {
    assert_eq!(
        invalid_program(vec![I::PushNa, I::Pop]),
        "control flow runs past the end of the function"
    );
}

/// Two entries into one cycle: block 0 branches to both blocks of a
/// two-block loop, so neither loop block dominates the other and the
/// retreating edge is not a natural-loop back edge.
#[test]
fn a_cycle_with_two_entries_is_irreducible() {
    let code = vec![
        I::PushBool(true),
        I::JumpIfFalse { target: 3 },
        I::Jump { target: 3 },
        I::Jump { target: 2 },
    ];
    assert!(matches!(
        recover_cfg(&code),
        Err(AotError::IrreducibleControlFlow)
    ));
    assert!(matches!(
        analyze(&with_code(code)),
        Err(AotError::IrreducibleControlFlow)
    ));
    // The same loop entered only through its header is reducible.
    let natural = vec![
        I::PushBool(true),
        I::JumpIfFalse { target: 4 },
        I::Jump { target: 3 },
        I::Jump { target: 2 },
        I::Return,
    ];
    let parts = recover_cfg(&natural).expect("one entry is reducible");
    assert!(parts.loop_header.iter().any(|&header| header));
    assert!(parts.in_loop.iter().any(|&member| member));
}

/// `CopyObject` of something not proven to be an object of the copied type
/// fails the gate on its one operand; a freshly built object passes.
#[test]
fn copy_object_of_an_unproven_receiver_fails_the_gate() {
    let unproven = elem_facts(&with_code(vec![
        I::PushNa,
        I::CopyObject { type_id: 0 },
        I::Pop,
        I::Return,
    ]));
    assert_eq!(
        unproven.gate,
        HeapGate {
            any_heap: true,
            flow_ok: false
        }
    );
    assert_eq!(
        unproven.gate_violations,
        Some(BTreeSet::from([GateViolation {
            pc: 1,
            operand: Some(0),
            pops: 1,
        }]))
    );
    assert!(unproven.site_obj.is_empty());

    let proven = elem_facts(&with_code(vec![
        I::PushNa,
        I::NewObject {
            type_id: 0,
            field_count: 1,
        },
        I::CopyObject { type_id: 0 },
        I::Pop,
        I::Return,
    ]));
    assert_eq!(proven.gate_violations, Some(BTreeSet::new()));
    assert_eq!(proven.site_obj, BTreeMap::from([(2, 0)]));
}

/// `SetField` on something that is neither a native object nor a host
/// object fails the gate on its receiver, the deeper of its two operands.
#[test]
fn set_field_on_an_unproven_receiver_fails_the_gate() {
    let unproven = elem_facts(&with_code(vec![
        I::PushNa,
        I::PushNa,
        I::SetField { field_idx: 0 },
        I::Return,
    ]));
    assert!(!unproven.gate.flow_ok);
    assert_eq!(
        unproven.gate_violations,
        Some(BTreeSet::from([GateViolation {
            pc: 2,
            operand: Some(0),
            pops: 2,
        }]))
    );

    let proven = elem_facts(&with_code(vec![
        I::PushNa,
        I::NewObject {
            type_id: 0,
            field_count: 1,
        },
        I::PushNa,
        I::SetField { field_idx: 0 },
        I::Return,
    ]));
    assert_eq!(proven.gate_violations, Some(BTreeSet::new()));
    assert_eq!(proven.site_obj, BTreeMap::from([(3, 0)]));
}

/// Entry stacks of different heights at a merge are malformed: the pass
/// gives up with a closed gate and no per-site facts, and pins no failure on
/// one site.
#[test]
fn a_merge_of_different_stack_heights_closes_the_gate() {
    let facts = elem_facts(&with_code(vec![
        I::PushNa,
        I::NewObject {
            type_id: 0,
            field_count: 1,
        },
        I::CopyObject { type_id: 0 },
        I::Pop,
        I::PushBool(true),
        I::JumpIfFalse { target: 7 },
        I::PushNa,
        I::Return,
    ]));
    assert_eq!(
        facts.gate,
        HeapGate {
            any_heap: true,
            flow_ok: false
        }
    );
    assert_eq!(facts.gate_violations, None);
    // The well-formed prefix would have proven the copy's receiver.
    assert!(facts.site_obj.is_empty());
    assert!(facts.gc_cells.slot_elems.is_empty());
}

/// A merge joins the cells of every incoming stack: `na` on one arm and a
/// scalar on the other reach the store as the scalar.
#[test]
fn a_merge_joins_the_incoming_stack_cells() {
    let program = with_code(vec![
        I::PushBool(true),
        I::JumpIfFalse { target: 4 },
        I::PushNa,
        I::Jump { target: 5 },
        I::PushI64(0),
        I::StoreUserSlotCurrent { slot: 0 },
        I::Return,
    ]);
    // Reverse postorder visits the `na` arm first, so the scalar arm is the
    // one that changes the merge block's entry.
    assert_eq!(slot_elem(&program, 0), Elem::Opaque);
}

/// `map.new` types its map from the two literal type tags before it; a tag
/// that is not a literal leaves the handle untracked.
#[test]
fn map_new_without_literal_tags_is_untracked() {
    let map_new = I::CallCollection {
        func: F::MapNew,
        argc: 2,
    };
    let literal = with_code(vec![
        I::PushI64(0),
        I::PushI64(1),
        map_new.clone(),
        I::StoreUserSlotCurrent { slot: 0 },
        I::Return,
    ]);
    assert_eq!(
        slot_elem(&literal, 0),
        Elem::Map(VTy::F64, MapValue::Lane(VTy::I64))
    );
    let computed_key = with_code(vec![
        I::PushNa,
        I::PushI64(1),
        map_new.clone(),
        I::StoreUserSlotCurrent { slot: 0 },
        I::Return,
    ]);
    assert_eq!(slot_elem(&computed_key, 0), Elem::Mixed);
    let computed_value = with_code(vec![
        I::PushI64(0),
        I::PushNa,
        map_new,
        I::StoreUserSlotCurrent { slot: 0 },
        I::Return,
    ]);
    assert_eq!(slot_elem(&computed_value, 0), Elem::Mixed);
}

/// A map projection or element read on an `na` receiver produces `na` (the
/// polymorphic bottom), where an untracked receiver's projection is
/// untracked.
#[test]
fn map_calls_on_an_na_receiver_produce_na() {
    for (func, argc) in [
        (F::MapKeys, 1),
        (F::MapValues, 1),
        (F::MapCopy, 1),
        (F::MapGet, 2),
        (F::MapRemove, 2),
    ] {
        let mut code = vec![I::PushNa];
        code.extend((1..argc).map(|_| I::PushI64(0)));
        code.extend([
            I::CallCollection { func, argc },
            I::StoreUserSlotCurrent { slot: 0 },
            I::Return,
        ]);
        assert_eq!(slot_elem(&with_code(code), 0), Elem::Unset, "{func:?}");
    }
    // An untracked (`Mixed`) receiver: `map.keys` stays untracked.
    let untracked = with_code(vec![
        I::PushNa,
        I::PushNa,
        I::CallCollection {
            func: F::MapNew,
            argc: 2,
        },
        I::CallCollection {
            func: F::MapKeys,
            argc: 1,
        },
        I::StoreUserSlotCurrent { slot: 0 },
        I::Return,
    ]);
    assert_eq!(slot_elem(&untracked, 0), Elem::Mixed);
}

/// `array.new_object` types its array from the object tag operand; without
/// a literal tag it is an array of untracked references, whose elements are
/// untracked handles.
#[test]
fn array_new_object_without_a_literal_tag_holds_untracked_references() {
    let new_object_array = I::CallCollection {
        func: F::ArrayNewObject,
        argc: 3,
    };
    let get = I::CallCollection {
        func: F::ArrayGet,
        argc: 2,
    };
    let tagged = with_code(vec![
        I::PushI64(0),
        I::PushNa,
        I::PushI64(1000),
        new_object_array.clone(),
        I::StoreUserSlotCurrent { slot: 0 },
        I::Return,
    ]);
    assert_eq!(slot_elem(&tagged, 0), Elem::ObjectArray(0));

    let untagged = with_code(vec![
        I::PushI64(0),
        I::PushNa,
        I::PushNa,
        new_object_array,
        I::Dup,
        I::StoreUserSlotCurrent { slot: 0 },
        I::PushI64(0),
        get.clone(),
        I::StoreUserSlotCurrent { slot: 1 },
        I::Return,
    ]);
    assert_eq!(slot_elem(&untagged, 0), Elem::Known(VTy::Ref));
    assert_eq!(slot_elem(&untagged, 1), Elem::Mixed);

    // An element read on an `na` receiver is `na`; on a scalar array it is
    // a plain value.
    let na_receiver = with_code(vec![
        I::PushNa,
        I::PushI64(0),
        get.clone(),
        I::StoreUserSlotCurrent { slot: 0 },
        I::Return,
    ]);
    assert_eq!(slot_elem(&na_receiver, 0), Elem::Unset);
    let scalar_receiver = with_code(vec![
        I::PushI64(0),
        I::PushNa,
        I::CallCollection {
            func: F::ArrayNewFloat,
            argc: 2,
        },
        I::PushI64(0),
        get,
        I::StoreUserSlotCurrent { slot: 0 },
        I::Return,
    ]);
    assert_eq!(slot_elem(&scalar_receiver, 0), Elem::Opaque);
}

/// An inferred integer identity (`math.round` on a native integer) keeps its
/// operand's range through the call; with no operand in its block to keep,
/// the range pass fails closed at the call.
#[test]
fn an_integer_identity_without_an_operand_fails_the_range_pass_closed() {
    let round = I::CallPure {
        func: PureFunc::MathRound,
        argc: 1,
    };
    let identities = BTreeSet::from([0]);
    let mut program = fixture();
    program.functions[0].code = vec![round.clone(), I::Pop, I::Return];
    let results = vec![vec![VTy::I64], Vec::new(), Vec::new()];
    assert_eq!(
        integer_min_ambiguity_with_fields(
            &program,
            &results,
            IntInputBoundary::HostConstraints,
            None,
            &BTreeMap::new(),
            &identities,
        ),
        Some(0)
    );
    // The same call over an in-block literal keeps the literal's range.
    program.functions[0].code = vec![I::PushI64(7), round, I::Pop, I::Return];
    let results = vec![vec![VTy::I64], vec![VTy::I64], Vec::new(), Vec::new()];
    assert_eq!(
        integer_min_ambiguity_with_fields(
            &program,
            &results,
            IntInputBoundary::HostConstraints,
            None,
            &BTreeMap::new(),
            &BTreeSet::from([1]),
        ),
        None
    );
}
