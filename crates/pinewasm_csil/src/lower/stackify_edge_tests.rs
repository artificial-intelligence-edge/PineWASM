//! Direct tests of stackifier paths that real MIR rarely takes: guards left
//! open on a path that never returns, duplicate block ids, unreachable cycles,
//! operand underflow, guards closed out of order, unguarded lazy operators,
//! the compatibility pivot-level and baked-timeframe reads, and the flow-alias
//! analysis declining code with an out-of-range jump.

use super::flow_alias::flow_alias_plan;
use super::*;
use pinewasm_hir::{PivotSystem, SeriesSlot};
use pinewasm_mir::{BlockId, ValueId};
use pinewasm_span::SourceId;

fn span(index: u32) -> Span {
    Span::new(SourceId(1), index, index + 1)
}

fn body(blocks: Vec<MirBlock>) -> MirBody {
    let parsed = pinewasm_parse::parse("//@version=6\nindicator(\"t\")\nplot(close)\n");
    let analysis = pinewasm_semantics::analyze(&parsed.program);
    let mut mir = pinewasm_mir::lower(&analysis.hir);
    mir.metadata.series_slots.push(crate::SlotDef {
        name: "stackifier-edge-test".to_string(),
        persistent: false,
        varip: false,
        user_objects: false,
        lane: None,
    });
    mir.blocks = blocks;
    mir
}

fn block(id: u32, instrs: Vec<MirInstr>, terminator: Terminator) -> MirBlock {
    MirBlock {
        id: BlockId(id),
        instrs,
        terminator,
    }
}

fn konst(dst: u32, value: Value) -> MirInstr {
    MirInstr::Const {
        dst: ValueId(dst),
        value,
        span: span(dst),
    }
}

fn guard(op: BinOp, lhs: u32) -> MirInstr {
    MirInstr::LazyBoolGuard {
        op,
        lhs: ValueId(lhs),
        span: span(lhs),
    }
}

fn combine(op: BinOp, dst: u32, lhs: u32, rhs: u32) -> MirInstr {
    MirInstr::Binary {
        dst: ValueId(dst),
        op,
        lhs: ValueId(lhs),
        rhs: ValueId(rhs),
        is_int: false,
        is_string: false,
        span: span(dst),
    }
}

fn discard(value: u32) -> MirInstr {
    MirInstr::Discard {
        value: ValueId(value),
        span: span(50 + value),
    }
}

fn jump(target: u32) -> Terminator {
    Terminator::Jump {
        target: BlockId(target),
        span: span(90 + target),
    }
}

fn ret() -> Terminator {
    Terminator::Return { span: span(99) }
}

/// The unreachable three-block cycle `b1 -> {b2, b3}`, `b2 -> {b3, b1}`,
/// `b3 -> b1` after a returning entry block. Every block of the cycle has a
/// predecessor inside it, so the worklist roots it at its lowest id. `b1`
/// leaves `left_on_stack` below its branch condition.
fn unreachable_cycle(left_on_stack: bool) -> MirBody {
    let mut head = Vec::new();
    if left_on_stack {
        head.push(konst(0, Value::Int(7)));
    }
    head.push(konst(1, Value::Bool(true)));
    body(vec![
        block(0, vec![], ret()),
        block(
            1,
            head,
            Terminator::Branch {
                cond: ValueId(1),
                then_block: BlockId(2),
                else_block: BlockId(3),
                span: span(21),
            },
        ),
        block(
            2,
            vec![],
            Terminator::BranchIfSlotWritten {
                slot: SeriesSlot(0),
                written_block: BlockId(3),
                unwritten_block: BlockId(1),
                span: span(22),
            },
        ),
        block(3, vec![], jump(1)),
    ])
}

/// A guard opened in the entry block and carried into a block that only
/// loops on itself never meets a `return`, so the return-time check never
/// sees it; the final scan of the stackified code still reports it.
#[test]
fn guard_left_open_on_a_path_that_never_returns_is_reported() {
    let mir = body(vec![
        block(
            0,
            vec![konst(0, Value::Bool(true)), guard(BinOp::Or, 0)],
            jump(1),
        ),
        block(1, vec![], jump(1)),
    ]);
    let error = lower_mir(&mir).unwrap_err();
    assert_eq!(error, LowerError::UnclosedLazyGuard(1));
    assert_eq!(
        error.to_string(),
        "1 lazy boolean guard(s) still open at a block boundary"
    );
}

#[test]
fn duplicate_block_ids_are_errors() {
    let error = lower_mir(&body(vec![
        block(0, vec![], ret()),
        block(0, vec![], ret()),
    ]))
    .unwrap_err();
    assert_eq!(error, LowerError::DuplicateBlockId(0));
    assert_eq!(error.to_string(), "block id b0 occurs more than once");
}

/// A dead cycle with no source block is still lowered, rooted at its lowest
/// block id with an empty stack, and laid out in MIR block order.
#[test]
fn unreachable_cycle_without_a_source_is_lowered_from_its_lowest_block() {
    let (code, spans) = stackified_for_tests(&unreachable_cycle(false));
    assert_eq!(
        code,
        vec![
            CsilInstr::Return,
            CsilInstr::PushBool(true),
            CsilInstr::JumpIfFalse { target: 6 },
            CsilInstr::Jump { target: 4 },
            CsilInstr::JumpIfSlotWritten { slot: 0, target: 6 },
            CsilInstr::Jump { target: 1 },
            CsilInstr::Jump { target: 1 },
        ]
    );
    assert_eq!(
        spans,
        vec![
            span(99),
            span(1),
            span(21),
            span(21),
            span(22),
            span(22),
            span(91),
        ]
    );
}

/// The root of a dead cycle decides which incoming edge is compared against
/// which: rooted at `b1` with an empty stack, the `b2 -> b1` edge carrying
/// `b1`'s leftover value is the one that disagrees. A root at `b2` or `b3`
/// would report that block instead.
#[test]
fn unreachable_cycle_root_decides_which_join_disagrees() {
    let error = lower_mir(&unreachable_cycle(true)).unwrap_err();
    assert_eq!(error, LowerError::StackMergeMismatch(1));
    assert_eq!(
        error.to_string(),
        "predecessors disagree about the operand stack at block b1"
    );
}

/// An instruction consuming more operands than the stack holds passes the
/// redefinition check and fails when it pops.
#[test]
fn operand_underflow_is_a_stack_mismatch_on_the_empty_stack() {
    let error = lower_mir(&body(vec![block(
        0,
        vec![combine(BinOp::Add, 2, 0, 1), discard(2)],
        ret(),
    )]))
    .unwrap_err();
    assert_eq!(error, LowerError::StackMismatch(span(2), 1, None));
    assert_eq!(
        error.to_string(),
        format!(
            "stack/register mismatch at {:?}: expected v1, found empty stack",
            span(2)
        )
    );
}

/// A combine closes the most recent guard over its own lhs register, not
/// the most recently opened guard: here an `and` closes the `and` guard
/// below an open `or` guard over another register (so no operator mismatch
/// is reported), and the `or` guard alone is left open at the return.
#[test]
fn combine_closes_the_guard_over_its_own_lhs_below_another_open_guard() {
    let error = lower_mir(&body(vec![block(
        0,
        vec![
            konst(0, Value::Bool(true)),
            guard(BinOp::And, 0),
            konst(1, Value::Bool(false)),
            guard(BinOp::Or, 1),
            discard(1),
            konst(2, Value::Bool(true)),
            combine(BinOp::And, 3, 0, 2),
            discard(3),
        ],
        ret(),
    )]))
    .unwrap_err();
    assert_eq!(error, LowerError::UnclosedLazyGuard(1));
}

/// An `and`/`or` with no guard over its lhs (a serialized program without
/// short-circuit guards) lowers to the eager combine with no jump.
#[test]
fn unguarded_lazy_operators_stay_eager() {
    for (op, csil) in [
        (BinOp::Or, CsilInstr::BoolOr),
        (BinOp::And, CsilInstr::BoolAnd),
    ] {
        let mir = body(vec![block(
            0,
            vec![
                konst(0, Value::Bool(true)),
                konst(1, Value::Bool(false)),
                combine(op, 2, 0, 1),
                discard(2),
            ],
            ret(),
        )]);
        let (code, spans) = stackified_for_tests(&mir);
        assert_eq!(
            code,
            vec![
                CsilInstr::PushBool(true),
                CsilInstr::PushBool(false),
                csil,
                CsilInstr::Pop,
                CsilInstr::Return,
            ]
        );
        assert_eq!(spans, vec![span(0), span(1), span(2), span(52), span(99)]);
    }
}

/// The compatibility `ReadPivotLevels` and `ReadTimeTf` MIR reads lower 1:1
/// to their CSIL instructions, carrying their payloads.
#[test]
fn pivot_level_and_baked_timeframe_reads_lower_one_to_one() {
    let mir = body(vec![block(
        0,
        vec![
            MirInstr::ReadPivotLevels {
                dst: ValueId(0),
                system: PivotSystem::Camarilla,
                anchor_seconds: 86_400,
                span: span(0),
            },
            discard(0),
            MirInstr::ReadTimeTf {
                dst: ValueId(1),
                close: true,
                tf_seconds: 3_600,
                span: span(1),
            },
            discard(1),
            MirInstr::ReadTimeTf {
                dst: ValueId(2),
                close: false,
                tf_seconds: 60,
                span: span(2),
            },
            discard(2),
        ],
        ret(),
    )]);
    let program = lower_mir(&mir).expect("compatibility reads lower");
    assert_eq!(
        program.main().code,
        vec![
            CsilInstr::ReadPivotLevels {
                system: PivotSystem::Camarilla,
                anchor_seconds: 86_400,
            },
            CsilInstr::Pop,
            CsilInstr::ReadTimeTf {
                close: true,
                tf_seconds: 3_600,
            },
            CsilInstr::Pop,
            CsilInstr::ReadTimeTf {
                close: false,
                tf_seconds: 60,
            },
            CsilInstr::Pop,
            CsilInstr::Return,
        ]
    );
    assert_eq!(
        program.main().source_map,
        vec![
            span(0),
            span(50),
            span(1),
            span(51),
            span(2),
            span(52),
            span(99)
        ]
    );
}

/// Both compatibility reads define a register, so redefining a live one is
/// rejected before lowering.
#[test]
fn pivot_level_and_baked_timeframe_reads_reject_a_live_destination() {
    let reads = [
        MirInstr::ReadPivotLevels {
            dst: ValueId(0),
            system: PivotSystem::Traditional,
            anchor_seconds: 604_800,
            span: span(5),
        },
        MirInstr::ReadTimeTf {
            dst: ValueId(0),
            close: false,
            tf_seconds: 900,
            span: span(5),
        },
    ];
    for read in reads {
        let mir = body(vec![block(
            0,
            vec![konst(0, Value::Int(1)), read, discard(0), discard(0)],
            ret(),
        )]);
        assert_eq!(
            lower_mir(&mir),
            Err(LowerError::RedefinedRegister(span(5), 0))
        );
    }
}

/// `p = i` inside `for i = 0 to 2`, as in the flow-pass fixtures, with the
/// loop exit jumping to `exit`.
fn loop_copy(exit: u32) -> Vec<CsilInstr> {
    let read = |slot| CsilInstr::ReadUserSlot { slot, offset: 0 };
    let store = |slot| CsilInstr::StoreUserSlotCurrent { slot };
    vec![
        CsilInstr::PushI64(0),
        store(0),
        read(0),
        CsilInstr::PushI64(3),
        CsilInstr::CmpLt,
        CsilInstr::JumpIfFalse { target: exit },
        read(0),
        store(1),
        read(1),
        CsilInstr::Pop,
        read(0),
        CsilInstr::PushI64(1),
        CsilInstr::IntAdd,
        store(0),
        CsilInstr::Jump { target: 2 },
        CsilInstr::Return,
    ]
}

fn two_slots() -> Vec<crate::SlotDef> {
    (0..2)
        .map(|index| crate::SlotDef {
            name: format!("s{index}"),
            persistent: false,
            varip: false,
            user_objects: false,
            lane: None,
        })
        .collect()
}

/// With every jump in range the copy at 6..=7 is removed and `p` reads `i`;
/// a jump past the last instruction makes the analysis decline the whole
/// round: everything kept, every slot its own alias.
#[test]
fn flow_alias_plan_declines_code_with_an_out_of_range_jump() {
    let (keep, aliases) = flow_alias_plan(&loop_copy(15), &two_slots());
    let mut expected = vec![true; 16];
    expected[6] = false;
    expected[7] = false;
    assert_eq!(keep, expected);
    assert_eq!(aliases, vec![0, 0]);

    for exit in [16, 99, u32::MAX] {
        let (keep, aliases) = flow_alias_plan(&loop_copy(exit), &two_slots());
        assert_eq!(keep, vec![true; 16], "exit {exit}");
        assert_eq!(aliases, vec![0, 1], "exit {exit}");
    }
}

/// The unreachable region after a returning entry block in which `b2`
/// reaches `b1` over the `to_b1` edge of its terminator (and `b3` over the
/// other edge, if any). `b2` leaves `v0` on the stack and each successor
/// discards it.
fn dead_source_above_its_successor(to_b1: &str) -> MirBody {
    let cond = ValueId(1);
    let (terminator, branches) = match to_b1 {
        "jump" => (jump(1), false),
        "then" | "else" => {
            let (then_block, else_block) = if to_b1 == "then" { (1, 3) } else { (3, 1) };
            let branch = Terminator::Branch {
                cond,
                then_block: BlockId(then_block),
                else_block: BlockId(else_block),
                span: span(22),
            };
            (branch, true)
        }
        "written" | "unwritten" => {
            let (written, unwritten) = if to_b1 == "written" { (1, 3) } else { (3, 1) };
            let branch = Terminator::BranchIfSlotWritten {
                slot: SeriesSlot(0),
                written_block: BlockId(written),
                unwritten_block: BlockId(unwritten),
                span: span(22),
            };
            (branch, true)
        }
        other => panic!("unknown edge {other}"),
    };
    let mut head = vec![konst(0, Value::Int(7))];
    if matches!(terminator, Terminator::Branch { .. }) {
        head.push(konst(1, Value::Bool(true)));
    }
    let mut blocks = vec![
        block(0, vec![], ret()),
        block(1, vec![discard(0)], ret()),
        block(2, head, terminator),
    ];
    if branches {
        blocks.push(block(3, vec![discard(0)], ret()));
    }
    body(blocks)
}

/// A dead block whose only predecessor is a later dead block is not a
/// root, whichever terminator edge reaches it: the source `b2` is rooted
/// first, so `b1` is entered with the `v0` that `b2` left and pops it.
/// Rooting `b1` with an empty stack would underflow at its discard.
#[test]
fn dead_region_is_rooted_at_its_source_over_every_edge_kind() {
    use CsilInstr::{Jump, JumpIfFalse, JumpIfSlotWritten, Pop, PushBool, PushI64, Return};
    let prefix = [Return, Pop, Return, PushI64(7)];
    let cases = [
        ("jump", vec![Jump { target: 1 }]),
        (
            "then",
            vec![
                PushBool(true),
                JumpIfFalse { target: 7 },
                Jump { target: 1 },
                Pop,
                Return,
            ],
        ),
        (
            "else",
            vec![PushBool(true), JumpIfFalse { target: 1 }, Pop, Return],
        ),
        (
            "written",
            vec![JumpIfSlotWritten { slot: 0, target: 1 }, Pop, Return],
        ),
        (
            "unwritten",
            vec![
                JumpIfSlotWritten { slot: 0, target: 6 },
                Jump { target: 1 },
                Pop,
                Return,
            ],
        ),
    ];
    for (edge, tail) in cases {
        let program = lower_mir(&dead_source_above_its_successor(edge))
            .unwrap_or_else(|error| panic!("{edge}: {error}"));
        let mut expected = prefix.to_vec();
        expected.extend(tail);
        assert_eq!(program.main().code, expected, "{edge}");
    }
}
