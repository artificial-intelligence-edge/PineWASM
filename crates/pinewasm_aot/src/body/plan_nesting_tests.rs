//! Well-nestedness of the structure plan, and the call sites through which
//! a planning error leaves an open label.
//!
//! [`check_well_nested`] replays the label effect of a plan's steps: every
//! `Br` must name the frame at its depth, `Else` must sit directly in an
//! `if`, `End` must never close `BarDone`, and the walk must end back at
//! `[BarDone]`. Every successful plan must pass it: on arbitrary (often
//! inconsistent) CFG facts, on the facts the CFG kernel recovers from
//! random reducible code, which has loops the fixture corpus lacks, and on
//! every analysed corpus program under default and all compile options.

use super::dom_children;
use super::plan::{self, Frame, PlanError, Step};
use crate::analysis::cfg::{cfg_blocks, cfg_shape, Ctrl, NONE};
use crate::analysis::{analyze, Term};
use pinewasm_compiler::{compile, CompileOptions};

/// Replay the label effect of `steps` from `[BarDone]`, checking that every
/// `Br` names the frame at its depth, `Else` sits directly in an `if`, `End`
/// never closes `BarDone`, and the walk ends back at `[BarDone]`.
fn check_well_nested(steps: &[Step]) -> Result<(), String> {
    let mut frames = vec![Frame::BarDone];
    for (i, step) in steps.iter().enumerate() {
        match *step {
            Step::Loop(x) => frames.push(Frame::LoopHeader(x)),
            Step::Block(y) => frames.push(Frame::BlockEnd(y)),
            Step::If => frames.push(Frame::Opaque),
            Step::Else => {
                if frames.last() != Some(&Frame::Opaque) {
                    return Err(format!("step {i}: else outside an if"));
                }
            }
            Step::End => {
                if frames.len() <= 1 {
                    return Err(format!("step {i}: end closes the bar block"));
                }
                frames.pop();
            }
            Step::Br(d, target) => {
                let at = frames.len().checked_sub(d + 1).map(|k| frames[k]);
                if at != Some(target) {
                    return Err(format!("step {i}: br {d} reaches {at:?}, not {target:?}"));
                }
            }
            Step::Code(_) | Step::Term(_) => {}
        }
    }
    if frames == [Frame::BarDone] {
        Ok(())
    } else {
        Err(format!("unclosed frames {frames:?}"))
    }
}

/// The checker itself refuses each malformed shape it exists to catch.
#[test]
fn the_nesting_check_refuses_each_malformed_plan() {
    assert_eq!(check_well_nested(&[Step::Code(0)]), Ok(()));
    assert_eq!(
        check_well_nested(&[Step::Else]),
        Err("step 0: else outside an if".to_string())
    );
    assert_eq!(
        check_well_nested(&[Step::End]),
        Err("step 0: end closes the bar block".to_string())
    );
    assert_eq!(
        check_well_nested(&[Step::Block(1), Step::Br(0, Frame::BarDone), Step::End]),
        Err("step 1: br 0 reaches Some(BlockEnd(1)), not BarDone".to_string())
    );
    assert_eq!(
        check_well_nested(&[Step::Br(1, Frame::BarDone)]),
        Err("step 0: br 1 reaches None, not BarDone".to_string())
    );
    assert_eq!(
        check_well_nested(&[Step::Loop(0)]),
        Err("unclosed frames [BarDone, LoopHeader(0)]".to_string())
    );
}

/// Deterministic xorshift, so failures reproduce without a seed file.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

struct RandomCfg {
    term: Vec<Term>,
    rpo: Vec<usize>,
    loop_header: Vec<bool>,
    merge: Vec<bool>,
    dom_children: Vec<Vec<usize>>,
}

impl RandomCfg {
    fn cfg(&self) -> plan::Cfg<'_> {
        plan::Cfg {
            term: &self.term,
            rpo: &self.rpo,
            loop_header: &self.loop_header,
            merge: &self.merge,
            dom_children: &self.dom_children,
        }
    }
}

/// Arbitrary CFG facts: the planner must either refuse them or plan them
/// well nested.
fn random_cfg(rng: &mut Rng) -> RandomCfg {
    let n = 1 + rng.below(12);
    let term = (0..n)
        .map(|_| match rng.below(4) {
            0 => Term::Return,
            1 => Term::Jump(rng.below(n)),
            2 => Term::Fall(rng.below(n)),
            _ => Term::Branch {
                taken: rng.below(n),
                fall: rng.below(n),
            },
        })
        .collect();
    let rpo: Vec<usize> = (0..n)
        .map(|b| if rng.chance(80) { b } else { rng.below(n) })
        .collect();
    let loop_header = (0..n).map(|_| rng.chance(25)).collect();
    let merge = (0..n).map(|_| rng.chance(35)).collect();
    let mut dom_children = vec![Vec::new(); n];
    for b in 1..n {
        if rng.chance(85) {
            let parent = rng.below(b);
            dom_children[parent].push(b);
        }
    }
    for children in &mut dom_children {
        children.sort_by_key(|&c| rpo[c]);
    }
    RandomCfg {
        term,
        rpo,
        loop_header,
        merge,
        dom_children,
    }
}

#[test]
fn every_plan_of_random_cfg_facts_is_well_nested() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut ok = 0usize;
    let mut errors = 0usize;
    for case in 0..20_000 {
        let g = random_cfg(&mut rng);
        let (steps, result) = plan::plan_structure(&g.cfg(), g.term.len());
        if result.is_ok() {
            check_well_nested(&steps).unwrap_or_else(|e| panic!("case {case}: {e}"));
            ok += 1;
        } else {
            errors += 1;
        }
    }
    // Both outcomes must be exercised, so the property covers plans the
    // planner accepts as well as the ones it refuses.
    assert!(ok > 1_000 && errors > 1_000, "ok {ok}, errors {errors}");
}

/// Random straight-line, jump and branch code ending in a return, so block
/// recovery always succeeds.
fn random_ctrl(rng: &mut Rng) -> Vec<Ctrl> {
    let len = 2 + rng.below(14);
    let mut ctrl: Vec<Ctrl> = (0..len - 1)
        .map(|_| match rng.below(20) {
            0..=7 => Ctrl::Fall,
            8..=11 => Ctrl::Jump(rng.below(len)),
            12..=17 => Ctrl::Branch(rng.below(len)),
            _ => Ctrl::Return,
        })
        .collect();
    ctrl.push(Ctrl::Return);
    ctrl
}

/// The CFG facts the analysis gives the planner, from the CFG kernel's
/// output: a merge has at least two forward in-edges, and the dominator-tree
/// children of each reachable block are sorted by `rpo`.
fn recovered(ctrl: &[Ctrl]) -> Option<RandomCfg> {
    let graph = cfg_blocks(ctrl).expect("generated code has valid targets");
    let shape = cfg_shape(&graph.succ);
    if shape.irreducible {
        return None;
    }
    let n = graph.term.len();
    let mut dom_children = vec![Vec::new(); n];
    for b in 1..n {
        if shape.rpo[b] != NONE {
            dom_children[shape.idom[b]].push(b);
        }
    }
    for children in &mut dom_children {
        children.sort_by_key(|&c| shape.rpo[c]);
    }
    Some(RandomCfg {
        term: graph.term,
        rpo: shape.rpo,
        loop_header: shape.loop_header,
        merge: shape.forward_in.iter().map(|&c| c >= 2).collect(),
        dom_children,
    })
}

/// Every reducible CFG plans, and its plan is well nested. Unlike the
/// fixture corpus, these CFGs have loops, nested loops and back edges out
/// of `if` arms.
#[test]
fn every_reducible_cfg_plans_well_nested() {
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    let mut planned = 0usize;
    let mut loops = 0usize;
    let mut nested_loops = 0usize;
    let mut loop_branches = 0usize;
    for case in 0..20_000 {
        let ctrl = random_ctrl(&mut rng);
        let Some(g) = recovered(&ctrl) else {
            continue;
        };
        let (steps, result) = plan::plan_structure(&g.cfg(), g.term.len());
        assert_eq!(result, Ok(()), "case {case}: {ctrl:?}");
        check_well_nested(&steps).unwrap_or_else(|e| panic!("case {case}: {ctrl:?}: {e}"));
        planned += 1;
        let mut open_loops = 0usize;
        let mut nested = false;
        for step in &steps {
            match step {
                Step::Loop(_) => {
                    open_loops += 1;
                    nested |= open_loops > 1;
                    loops += 1;
                }
                Step::Br(_, Frame::LoopHeader(_)) => loop_branches += 1,
                _ => {}
            }
        }
        nested_loops += usize::from(nested);
    }
    assert!(
        planned > 5_000 && loops > 2_000 && nested_loops > 100 && loop_branches > 2_000,
        "planned {planned}, loops {loops}, nested {nested_loops}, back branches {loop_branches}"
    );
}

fn corpus() -> Vec<(String, String)> {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let mut out = Vec::new();
    for dir in [
        "tests/compile-pass",
        "tests/regression",
        "benchmarks/workloads",
        "tests/compile-fail",
    ] {
        let mut files: Vec<_> = std::fs::read_dir(format!("{root}/{dir}"))
            .expect("fixture directory")
            .map(|entry| entry.expect("directory entry").path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "pine"))
            .collect();
        files.sort();
        for path in files {
            let source = std::fs::read_to_string(&path).expect("readable fixture");
            out.push((path.display().to_string(), source));
        }
    }
    out
}

/// Every analysed corpus program plans without error, under the default
/// compile options and under all of them, and its plan is well nested.
#[test]
fn every_analysed_corpus_program_plans_well_nested() {
    let mut planned = 0usize;
    let mut branches = 0usize;
    let mut all_options = 0usize;
    for (name, source) in corpus() {
        for (all, options) in [
            (false, CompileOptions::default()),
            (true, CompileOptions::all()),
        ] {
            let Some(program) = compile(&source, options).program else {
                continue;
            };
            let Ok(analysis) = analyze(&program) else {
                continue;
            };
            let dom = dom_children(&analysis);
            let cfg = plan::Cfg {
                term: &analysis.term,
                rpo: &analysis.rpo,
                loop_header: &analysis.loop_header,
                merge: &analysis.merge,
                dom_children: &dom,
            };
            let (steps, result) = plan::plan_structure(&cfg, analysis.blocks.len());
            assert_eq!(result, Ok(()), "{name}: analysed program fails to plan");
            check_well_nested(&steps).unwrap_or_else(|e| panic!("{name}: {e}"));
            branches += steps.iter().filter(|s| matches!(s, Step::If)).count();
            planned += 1;
            all_options += usize::from(all);
        }
    }
    // Coverage floor, so a fixture set or pipeline change cannot hollow this
    // out.
    assert!(
        planned >= 70 && all_options >= 35 && branches > 50,
        "planned {planned}, under all options {all_options}, branches {branches}"
    );
}

/// An error in a loop header's body propagates out of the loop: the `loop`
/// label stays open and no `End` follows. Here the body jumps forward to a
/// merge node that is not its dominator-tree child.
#[test]
fn an_error_inside_a_loop_body_leaves_the_loop_open() {
    let term = [Term::Jump(1), Term::Return];
    let cfg = plan::Cfg {
        term: &term,
        rpo: &[0, 1],
        loop_header: &[true, false],
        merge: &[false, true],
        dom_children: &[vec![], vec![]],
    };
    let (steps, result) = plan::plan_structure(&cfg, 2);
    assert_eq!(result, Err(PlanError::NoFrame(Frame::BlockEnd(1))));
    assert_eq!(steps, [Step::Loop(0), Step::Code(0), Step::Term(0)]);
}

/// An error inside the `block` opened for a merge child propagates before
/// that block's `End` and before the merge child is scheduled.
#[test]
fn an_error_inside_a_merge_block_leaves_the_block_open() {
    let term = [Term::Jump(2), Term::Return, Term::Return];
    let cfg = plan::Cfg {
        term: &term,
        rpo: &[0, 1, 2],
        loop_header: &[false, false, false],
        merge: &[false, true, true],
        dom_children: &[vec![1], vec![], vec![]],
    };
    let (steps, result) = plan::plan_structure(&cfg, 3);
    assert_eq!(result, Err(PlanError::NoFrame(Frame::BlockEnd(2))));
    assert_eq!(steps, [Step::Block(1), Step::Code(0), Step::Term(0)]);
}

/// An error on the taken arm of a two-way branch propagates before `Else`.
#[test]
fn an_error_on_the_taken_arm_stops_before_the_else() {
    let term = [
        Term::Branch { taken: 1, fall: 2 },
        Term::Return,
        Term::Return,
    ];
    let cfg = plan::Cfg {
        term: &term,
        rpo: &[0, 1, 2],
        loop_header: &[false, false, false],
        merge: &[false, true, false],
        dom_children: &[vec![2], vec![], vec![]],
    };
    let (steps, result) = plan::plan_structure(&cfg, 3);
    assert_eq!(result, Err(PlanError::NoFrame(Frame::BlockEnd(1))));
    assert_eq!(steps, [Step::Code(0), Step::Term(0), Step::If]);
}

/// A loop header with a merge child: the merge's `block` opens inside the
/// `loop`, the header's forward jump leaves that block, and the merge
/// block's back edge branches to the still-open `loop`.
#[test]
fn a_merge_child_of_a_loop_header_is_planned_inside_the_loop() {
    let term = [Term::Jump(1), Term::Fall(0)];
    let cfg = plan::Cfg {
        term: &term,
        rpo: &[0, 1],
        loop_header: &[true, false],
        merge: &[false, false],
        dom_children: &[vec![1], vec![]],
    };
    let (steps, result) = plan::plan_structure(&cfg, 2);
    assert_eq!(result, Ok(()));
    assert_eq!(
        steps,
        [
            Step::Loop(0),
            Step::Code(0),
            Step::Term(0),
            Step::Code(1),
            Step::Term(1),
            Step::Br(0, Frame::LoopHeader(0)),
            Step::End,
        ]
    );
    let cfg = plan::Cfg {
        merge: &[false, true],
        ..cfg
    };
    let (steps, result) = plan::plan_structure(&cfg, 2);
    assert_eq!(result, Ok(()));
    assert_eq!(
        steps,
        [
            Step::Loop(0),
            Step::Block(1),
            Step::Code(0),
            Step::Term(0),
            Step::Br(0, Frame::BlockEnd(1)),
            Step::End,
            Step::Code(1),
            Step::Term(1),
            Step::Br(0, Frame::LoopHeader(0)),
            Step::End,
        ]
    );
    check_well_nested(&steps).expect("well nested");
}
