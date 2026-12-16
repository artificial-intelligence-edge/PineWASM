//! Absolute pins of the chart-only projection kernel: the sorted-set
//! helpers against `std`'s `BTreeSet`, the instruction classes the proof
//! distinguishes, and each call site through which the data flow refuses a
//! malformed table.
//!
//! `sorted_insert` and `sorted_union` are hand-rolled around the pinned
//! Aeneas revision's `Vec::insert` model, so `BTreeSet` is their oracle. The
//! refusal tests build kernel tables by hand: a compiled program never
//! underflows a slot read or store and never reaches a block with two stack
//! depths, so only such tables reach those call sites.

use super::instr_class;
use super::kernel::{self, FlowError, FlowInput, FlowOp, InstrClass, ResultCanon, ValueFact};
use crate::analysis::{Block, Term};
use pinewasm_csil::CsilInstr;
use pinewasm_hir::{DrawKind, PureFunc};
use std::collections::BTreeSet;

/// Deterministic xorshift, so failures reproduce without a seed file.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

#[test]
fn sorted_set_helpers_match_btreeset() {
    let mut rng = Rng(0xdead_beef_cafe_f00d);
    for _ in 0..5_000 {
        let a: BTreeSet<usize> = (0..rng.below(8)).map(|_| rng.below(12)).collect();
        let b: BTreeSet<usize> = (0..rng.below(8)).map(|_| rng.below(12)).collect();
        let av: Vec<usize> = a.iter().copied().collect();
        let bv: Vec<usize> = b.iter().copied().collect();
        let union: Vec<usize> = a.union(&b).copied().collect();
        assert_eq!(kernel::sorted_union(&av, &bv), union);
        let mut inserted = av.clone();
        let x = rng.below(12);
        kernel::sorted_insert(&mut inserted, x);
        let mut expected = a.clone();
        expected.insert(x);
        assert_eq!(inserted, expected.into_iter().collect::<Vec<_>>());
    }
}

/// Every class the chart-only proof distinguishes, with the instructions
/// that have it, and instructions that have none of them.
#[test]
fn instr_class_table() {
    let cases = [
        (CsilInstr::Pop, InstrClass::Pop),
        (
            CsilInstr::SetCell { attrs: Vec::new() },
            InstrClass::ChartSink,
        ),
        (CsilInstr::ClearCells, InstrClass::ChartSink),
        (CsilInstr::MergeCells, InstrClass::ChartSink),
        (
            CsilInstr::DeleteDrawing {
                kind: DrawKind::Table,
            },
            InstrClass::ChartSink,
        ),
        (
            CsilInstr::CallPure {
                func: PureFunc::StrTostring,
                argc: 2,
            },
            InstrClass::ChartProducer,
        ),
        (CsilInstr::StrConcat, InstrClass::ChartProducer),
        (
            CsilInstr::NewObject {
                type_id: 3,
                field_count: 0,
            },
            InstrClass::ChartProducer,
        ),
        (
            CsilInstr::RegisterDrawing {
                kind: DrawKind::Box,
            },
            InstrClass::RegisterDrawing,
        ),
        (
            CsilInstr::CallPure {
                func: PureFunc::StrLength,
                argc: 1,
            },
            InstrClass::Other,
        ),
        (CsilInstr::CmpGt, InstrClass::Other),
    ];
    for (instr, class) in cases {
        assert_eq!(instr_class(&instr), class, "{instr:?}");
    }
}

/// Kernel tables: one entry per pc of `ops`, with `pops` operands and
/// `results` non-canonical results each.
fn tables(
    ops: Vec<FlowOp>,
    pops: Vec<usize>,
    results: Vec<usize>,
    blocks: Vec<Block>,
    terms: Vec<Term>,
) -> FlowInput {
    let rpo_order = (0..blocks.len()).collect();
    FlowInput {
        ops,
        pops,
        results: results
            .into_iter()
            .map(|n| vec![ResultCanon::No; n])
            .collect(),
        blocks,
        terms,
        rpo_order,
    }
}

fn fact(producers: &[usize]) -> ValueFact {
    ValueFact {
        producers: producers.to_vec(),
        canonical_string: false,
    }
}

/// A dynamic slot read pops its offset first: with nothing on the stack it
/// underflows at its own pc, and records no use and pushes nothing.
#[test]
fn a_dynamic_slot_read_of_an_empty_stack_underflows() {
    let input = tables(
        vec![FlowOp::Generic, FlowOp::ReadSlotDynamic(0)],
        vec![0, 1],
        vec![0, 1],
        vec![Block { start: 0, end: 2 }],
        vec![Term::Return],
    );
    let mut state = kernel::flow_init(1, 2, &[true], &[false, false]);
    assert_eq!(
        kernel::flow_fixpoint(&input, &mut state, 8),
        Err(FlowError::StackUnderflow(1))
    );
    assert_eq!(state.uses, [Vec::<usize>::new(), Vec::new()]);
    assert_eq!(
        state.slots,
        [ValueFact {
            producers: Vec::new(),
            canonical_string: true,
        }]
    );
}

/// A slot store pops the value it stores: with nothing on the stack it
/// underflows at its own pc, and the slot keeps its initial fact.
#[test]
fn a_slot_store_of_an_empty_stack_underflows() {
    let input = tables(
        vec![FlowOp::Generic, FlowOp::StoreSlot(0)],
        vec![0, 1],
        vec![0, 0],
        vec![Block { start: 0, end: 2 }],
        vec![Term::Return],
    );
    let mut state = kernel::flow_init(1, 2, &[true], &[false, false]);
    assert_eq!(
        kernel::flow_fixpoint(&input, &mut state, 8),
        Err(FlowError::StackUnderflow(1))
    );
    assert_eq!(
        state.slots,
        [ValueFact {
            producers: Vec::new(),
            canonical_string: true,
        }]
    );
}

/// The same tables with a working store: the value pushed at pc 0 reaches
/// the slot, so the refusals above are about the empty stack alone.
#[test]
fn a_slot_store_of_a_pushed_value_merges_its_producer() {
    let input = tables(
        vec![FlowOp::Generic, FlowOp::StoreSlot(0)],
        vec![0, 1],
        vec![1, 0],
        vec![Block { start: 0, end: 2 }],
        vec![Term::Return],
    );
    let mut state = kernel::flow_init(1, 2, &[true], &[false, false]);
    assert_eq!(kernel::flow_fixpoint(&input, &mut state, 8), Ok(()));
    assert_eq!(state.slots, [fact(&[0])]);
}

/// Block 0 enters blocks 1 and 2 with an empty stack. Block 1 pushes one
/// value and leaves through `term`, whose edge into block 2 (already entered
/// at depth 0) has the wrong depth. Block 3 is a fresh target.
fn depth_conflict(term: Term) -> FlowInput {
    tables(
        vec![FlowOp::Generic, FlowOp::Generic],
        vec![0, 0],
        vec![0, 1],
        vec![
            Block { start: 0, end: 1 },
            Block { start: 1, end: 2 },
            Block { start: 2, end: 2 },
            Block { start: 2, end: 2 },
        ],
        vec![
            Term::Branch { taken: 2, fall: 1 },
            term,
            Term::Return,
            Term::Return,
        ],
    )
}

/// The taken edge of a two-way branch is joined first: its conflict is
/// reported before the fall edge is looked at, so block 3 stays unentered.
#[test]
fn a_taken_edge_of_the_wrong_depth_is_inconsistent() {
    let input = depth_conflict(Term::Branch { taken: 2, fall: 3 });
    let mut state = kernel::flow_init(4, 2, &[], &[false, false]);
    assert_eq!(
        kernel::flow_fixpoint(&input, &mut state, 8),
        Err(FlowError::InconsistentDepth)
    );
    assert_eq!(state.entry_set, [true, true, true, false]);
    assert_eq!(state.entry[2], Vec::<ValueFact>::new());
}

/// The fall edge of a two-way branch: the taken edge has entered block 3
/// with the value of pc 1 before the fall edge into block 2 conflicts.
#[test]
fn a_fall_edge_of_the_wrong_depth_is_inconsistent() {
    let input = depth_conflict(Term::Branch { taken: 3, fall: 2 });
    let mut state = kernel::flow_init(4, 2, &[], &[false, false]);
    assert_eq!(
        kernel::flow_fixpoint(&input, &mut state, 8),
        Err(FlowError::InconsistentDepth)
    );
    assert_eq!(state.entry_set, [true, true, true, true]);
    assert_eq!(state.entry[3], [fact(&[1])]);
    assert_eq!(state.entry[2], Vec::<ValueFact>::new());
}

/// A fall-through into a block already entered at another depth.
#[test]
fn a_fall_through_of_the_wrong_depth_is_inconsistent() {
    let input = depth_conflict(Term::Fall(2));
    let mut state = kernel::flow_init(4, 2, &[], &[false, false]);
    assert_eq!(
        kernel::flow_fixpoint(&input, &mut state, 8),
        Err(FlowError::InconsistentDepth)
    );
    assert_eq!(state.entry_set, [true, true, true, false]);
}

/// A two-way branch whose edges both reach block 2 at the same depth
/// converges, with block 2's entry the values of pcs 0 and 1.
#[test]
fn edges_of_one_depth_are_consistent() {
    let input = tables(
        vec![FlowOp::Generic, FlowOp::Generic],
        vec![0, 0],
        vec![1, 1],
        vec![
            Block { start: 0, end: 1 },
            Block { start: 1, end: 2 },
            Block { start: 2, end: 2 },
        ],
        vec![
            Term::Fall(1),
            Term::Branch { taken: 2, fall: 2 },
            Term::Return,
        ],
    );
    let mut state = kernel::flow_init(3, 2, &[], &[false, false]);
    assert_eq!(kernel::flow_fixpoint(&input, &mut state, 8), Ok(()));
    assert_eq!(state.entry[2], [fact(&[0]), fact(&[1])]);
}
