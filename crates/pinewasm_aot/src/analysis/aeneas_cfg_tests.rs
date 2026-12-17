//! Unit tests for the generic fixpoint driver and collection-element round
//! state transitions.

use super::{recover_cfg, Elem};
use pinewasm_csil::{CsilInstr, CsilProgram};
use std::collections::{BTreeMap, BTreeSet};

/// The generic driver on a scripted body: stops after exactly one checking
/// round, counts ordinary rounds, and reports non-convergence at the cap.
#[test]
fn run_fixpoint_protocol() {
    use super::fixpoint::{run_fixpoint, FixpointRound, RoundEnd};
    struct Script {
        ends: Vec<RoundEnd>,
        calls: Vec<bool>,
    }
    impl FixpointRound for Script {
        fn round(&mut self, checking: bool) -> RoundEnd {
            self.calls.push(checking);
            if self.ends.is_empty() {
                RoundEnd::Stable
            } else {
                self.ends.remove(0)
            }
        }
    }
    let mut s = Script {
        ends: vec![RoundEnd::Changed, RoundEnd::Changed, RoundEnd::Stable],
        calls: vec![],
    };
    let o = run_fixpoint(&mut s, 10);
    assert!(o.converged && !o.malformed && o.rounds == 3);
    assert_eq!(s.calls, vec![false, false, false, true]);
    let mut s = Script {
        ends: vec![RoundEnd::Changed; 20],
        calls: vec![],
    };
    let o = run_fixpoint(&mut s, 4);
    assert!(!o.converged && !o.malformed && o.rounds == 4);
    assert_eq!(s.calls, vec![false, false, false, false, true]);
    let mut s = Script {
        ends: vec![RoundEnd::Changed, RoundEnd::Malformed],
        calls: vec![],
    };
    let o = run_fixpoint(&mut s, 4);
    assert!(o.malformed && o.rounds == 1);
}

/// The production round body does not guarantee that a `Stable` round leaves
/// the state unchanged. An ordinary round can report `Stable` and still change
/// the state: `NewObject`/`SetField` create a `field_elems` key with
/// `or_insert(Unset)` and do not set `changed` when the joined value stays
/// `Unset` (while `GetField` reads a missing key as `Mixed`). This test pins
/// that behavior so it cannot silently drift.
#[test]
fn elem_round_stable_round_can_change_state() {
    use super::fixpoint::{FixpointRound, RoundEnd};
    use super::ElemRound;
    let mut program = base_fixture();
    program.functions[0].code = vec![
        CsilInstr::PushNa,
        CsilInstr::NewObject {
            type_id: 0,
            field_count: 1,
        },
        CsilInstr::Pop,
        CsilInstr::Return,
    ];
    let code = program.main().code.clone();
    let parts = recover_cfg(&code).expect("single block");
    let n = parts.blocks.len();
    let mut entry: Vec<Option<Vec<Elem>>> = vec![None; n];
    entry[0] = Some(Vec::new());
    let mut state = ElemRound {
        program: &program,
        blocks: &parts.blocks,
        term: &parts.term,
        rpo_order: &parts.rpo_order,
        entry,
        slot_elems: vec![Elem::Unset; program.series_slots.len()],
        field_elems: BTreeMap::new(),
        site_elem: BTreeMap::new(),
        ref_getfields: BTreeSet::new(),
        site_obj: BTreeMap::new(),
        site_any: BTreeSet::new(),
        host_types: BTreeSet::new(),
        from_lanes: &BTreeMap::new(),
        flow_ok: true,
        violations: Some(BTreeSet::new()),
        native_into_host: false,
    };
    assert!(state.field_elems.is_empty());
    assert_eq!(state.round(false), RoundEnd::Stable);
    // The Stable round added the key (0, 0) bound to Unset.
    assert_eq!(state.field_elems.get(&(0, 0)).copied(), Some(Elem::Unset));
}

fn base_fixture() -> CsilProgram {
    pinewasm_compiler::compile(
        "indicator('review')\nplot(close)\n",
        pinewasm_compiler::CompileOptions::default(),
    )
    .program
    .expect("fixture compiles")
}
