//! The two relooper invariants [`plan_structure`] refuses to break: a block is
//! scheduled once, and a branch only targets an open label. The analysed CFG
//! of a valid program always satisfies both, so these CFGs are built by hand;
//! each test pins the steps planned before the error and the error itself,
//! which `BodyEmitter::emit` replays up to the failing step.

use super::{plan_structure, Cfg, Frame, PlanError, Step};
use crate::analysis::Term;

/// A two-way branch whose arms both reach a block that is not a merge node:
/// the walk schedules it from the `if` arm and again from the `else` arm.
#[test]
fn a_non_merge_block_reached_twice_is_scheduled_twice() {
    let term = [Term::Branch { taken: 1, fall: 1 }, Term::Return];
    let cfg = Cfg {
        term: &term,
        rpo: &[0, 1],
        loop_header: &[false, false],
        merge: &[false, false],
        dom_children: &[vec![1], vec![]],
    };
    let (steps, result) = plan_structure(&cfg, 2);
    assert_eq!(result, Err(PlanError::ScheduledTwice(1)));
    assert_eq!(
        steps,
        [
            Step::Code(0),
            Step::Term(0),
            Step::If,
            Step::Code(1),
            Step::Term(1),
            Step::Br(1, Frame::BarDone),
            Step::Else,
        ]
    );
}

/// A forward jump to a merge node that is not a dominator-tree child of the
/// jumping block: no `block` ending at it was opened.
#[test]
fn a_jump_to_an_unopened_merge_node_has_no_frame() {
    let term = [Term::Jump(1), Term::Return];
    let cfg = Cfg {
        term: &term,
        rpo: &[0, 1],
        loop_header: &[false, false],
        merge: &[false, true],
        dom_children: &[vec![], vec![]],
    };
    let (steps, result) = plan_structure(&cfg, 2);
    assert_eq!(result, Err(PlanError::NoFrame(Frame::BlockEnd(1))));
    assert_eq!(steps, [Step::Code(0), Step::Term(0)]);
}

/// A back edge to a block that is not marked a loop header: no `loop` label
/// headed at it is open.
#[test]
fn a_back_edge_to_a_non_loop_header_has_no_frame() {
    let term = [Term::Fall(0)];
    let cfg = Cfg {
        term: &term,
        rpo: &[0],
        loop_header: &[false],
        merge: &[false],
        dom_children: &[vec![]],
    };
    let (steps, result) = plan_structure(&cfg, 1);
    assert_eq!(result, Err(PlanError::NoFrame(Frame::LoopHeader(0))));
    assert_eq!(steps, [Step::Code(0), Step::Term(0)]);

    // Marked as a loop header, the same back edge branches to the loop.
    let cfg = Cfg {
        loop_header: &[true],
        ..cfg
    };
    let (steps, result) = plan_structure(&cfg, 1);
    assert_eq!(result, Ok(()));
    assert_eq!(
        steps,
        [
            Step::Loop(0),
            Step::Code(0),
            Step::Term(0),
            Step::Br(0, Frame::LoopHeader(0)),
            Step::End,
        ]
    );
}
