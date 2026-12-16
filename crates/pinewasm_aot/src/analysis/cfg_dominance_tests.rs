//! The control-flow facts [`super::recover_cfg`] derives, against brute-force
//! definitions on random code.
//!
//! The oracles work on the instruction graph, not on the kernel's blocks:
//! block `a` dominates block `b` when every path from pc 0 to `b`'s first
//! pc passes `a`'s first pc, found by deleting that pc and searching. From
//! there the immediate dominator, the loop headers (targets of an edge from
//! a block they dominate), the merges (at least two other in-edges), the
//! natural loops and the reverse postorder are checked against their
//! definitions, and reducibility against T1/T2 interval reduction.

use super::{cfg::NONE, recover_cfg, Block, Term};
use crate::AotError;
use pinewasm_csil::CsilInstr;
use std::collections::BTreeSet;

/// SplitMix64: a fixed stream per seed.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// Random jump-heavy code ending in a return, so every target is in range
/// and no block runs past the end.
fn random_code(rng: &mut Rng) -> Vec<CsilInstr> {
    let len = 2 + rng.below(16);
    let mut code: Vec<CsilInstr> = (0..len - 1)
        .map(|_| match rng.below(20) {
            0..=7 => CsilInstr::Pop,
            8..=11 => CsilInstr::Jump {
                target: rng.below(len) as u32,
            },
            12..=17 => CsilInstr::JumpIfFalse {
                target: rng.below(len) as u32,
            },
            _ => CsilInstr::Return,
        })
        .collect();
    code.push(CsilInstr::Return);
    code
}

/// Successor pcs of each pc.
fn pc_succ(code: &[CsilInstr]) -> Vec<Vec<usize>> {
    code.iter()
        .enumerate()
        .map(|(pc, instr)| match instr {
            CsilInstr::Jump { target } => vec![*target as usize],
            CsilInstr::JumpIfFalse { target } => vec![*target as usize, pc + 1],
            CsilInstr::Return => vec![],
            _ => vec![pc + 1],
        })
        .collect()
}

/// Nodes reachable from `from` in `succ`, never entering `avoid`.
fn reach(succ: &[Vec<usize>], from: usize, avoid: Option<usize>) -> Vec<bool> {
    let mut seen = vec![false; succ.len()];
    if Some(from) == avoid {
        return seen;
    }
    let mut work = vec![from];
    seen[from] = true;
    while let Some(x) = work.pop() {
        for &s in &succ[x] {
            if !seen[s] && Some(s) != avoid {
                seen[s] = true;
                work.push(s);
            }
        }
    }
    seen
}

/// Whether the multigraph `succ` (nodes reachable from 0) reduces to one
/// node under T1 (drop a self-loop) and T2 (fold a node with one
/// predecessor into it).
fn t1_t2_reducible(succ: &[Vec<usize>]) -> bool {
    let live = reach(succ, 0, None);
    let mut nodes: BTreeSet<usize> = (0..succ.len()).filter(|&b| live[b]).collect();
    let mut out: Vec<BTreeSet<usize>> = succ.iter().map(|s| s.iter().copied().collect()).collect();
    loop {
        for &n in &nodes {
            out[n].remove(&n);
        }
        let fold = nodes.iter().copied().find_map(|n| {
            if n == 0 {
                return None;
            }
            let preds: Vec<usize> = nodes
                .iter()
                .copied()
                .filter(|&p| out[p].contains(&n))
                .collect();
            (preds.len() == 1).then(|| (n, preds[0]))
        });
        let Some((n, p)) = fold else {
            break;
        };
        nodes.remove(&n);
        let moved = std::mem::take(&mut out[n]);
        out[p].remove(&n);
        out[p].extend(moved);
    }
    nodes.len() == 1
}

/// `(start, end)` of each block.
fn spans(blocks: &[Block]) -> Vec<(usize, usize)> {
    blocks.iter().map(|b| (b.start, b.end)).collect()
}

/// How recovery classified one random body.
#[derive(Default)]
struct Outcomes {
    irreducible: usize,
    with_loops: usize,
    nested_loops: usize,
    acyclic: usize,
    merges: usize,
    unreachable: usize,
}

/// Checks every fact `recover_cfg` gives `code` against the brute-force
/// definitions.
fn check(code: &[CsilInstr], outcomes: &mut Outcomes) {
    let len = code.len();
    let succ = pc_succ(code);
    let label = format!("{code:?}");

    // Leaders: pc 0, every jump target, every pc after a terminator.
    let mut leader = vec![false; len];
    leader[0] = true;
    for (pc, instr) in code.iter().enumerate() {
        match instr {
            CsilInstr::Jump { target } | CsilInstr::JumpIfFalse { target } => {
                leader[*target as usize] = true;
                if pc + 1 < len {
                    leader[pc + 1] = true;
                }
            }
            CsilInstr::Return if pc + 1 < len => leader[pc + 1] = true,
            _ => {}
        }
    }
    let starts: Vec<usize> = (0..len).filter(|&pc| leader[pc]).collect();
    let blocks: Vec<Block> = starts
        .iter()
        .enumerate()
        .map(|(b, &start)| Block {
            start,
            end: starts.get(b + 1).copied().unwrap_or(len),
        })
        .collect();
    let n = blocks.len();
    let block_of = |pc: usize| starts.iter().rposition(|&s| s <= pc).expect("pc 0 leads");
    let term: Vec<Term> = blocks
        .iter()
        .map(|block| match &code[block.end - 1] {
            CsilInstr::Jump { target } => Term::Jump(block_of(*target as usize)),
            CsilInstr::JumpIfFalse { target } => Term::Branch {
                taken: block_of(*target as usize),
                fall: block_of(block.end),
            },
            CsilInstr::Return => Term::Return,
            _ => Term::Fall(block_of(block.end)),
        })
        .collect();
    // Block edges with multiplicity, `taken` before `fall`.
    let bsucc: Vec<Vec<usize>> = term
        .iter()
        .map(|t| match *t {
            Term::Jump(s) | Term::Fall(s) => vec![s],
            Term::Branch { taken, fall } => vec![taken, fall],
            Term::Return => vec![],
        })
        .collect();

    let reducible = t1_t2_reducible(&bsucc);
    let parts = match recover_cfg(code) {
        Ok(parts) => {
            assert!(reducible, "accepted an irreducible body: {label}");
            parts
        }
        Err(error) => {
            assert_eq!(error, AotError::IrreducibleControlFlow, "{label}");
            assert!(!reducible, "refused a reducible body: {label}");
            outcomes.irreducible += 1;
            return;
        }
    };
    assert_eq!(spans(&parts.blocks), spans(&blocks), "{label}");
    assert_eq!(parts.term, term, "{label}");
    let block_of_pc: Vec<usize> = (0..len).map(block_of).collect();
    assert_eq!(parts.block_of_pc, block_of_pc, "{label}");

    // Dominance on the instruction graph.
    let live = reach(&succ, 0, None);
    let reachable: Vec<bool> = blocks.iter().map(|b| live[b.start]).collect();
    let dominates =
        |a: usize, b: usize| a == b || !reach(&succ, 0, Some(blocks[a].start))[blocks[b].start];
    let dom: Vec<Vec<bool>> = (0..n)
        .map(|a| (0..n).map(|b| reachable[b] && dominates(a, b)).collect())
        .collect();
    for b in 0..n {
        let expected = if !reachable[b] {
            NONE
        } else if b == 0 {
            0
        } else {
            // The strict dominator every other strict dominator dominates.
            let strict: Vec<usize> = (0..n).filter(|&a| a != b && dom[a][b]).collect();
            let idom: Vec<usize> = strict
                .iter()
                .copied()
                .filter(|&d| strict.iter().all(|&a| dom[a][d]))
                .collect();
            assert_eq!(idom.len(), 1, "{label}: block {b}");
            idom[0]
        };
        assert_eq!(parts.idom[b], expected, "{label}: idom of block {b}");
    }

    // Reverse postorder: the reachable blocks, entry first, and every edge
    // that is not a back edge goes forward.
    let live_count = reachable.iter().filter(|&&r| r).count();
    assert_eq!(parts.rpo_order.len(), live_count, "{label}");
    assert_eq!(parts.rpo_order[0], 0, "{label}");
    for (b, &live) in reachable.iter().enumerate() {
        if live {
            assert_eq!(parts.rpo_order[parts.rpo[b]], b, "{label}");
        } else {
            assert_eq!(parts.rpo[b], NONE, "{label}");
        }
    }
    let mut forward_in = vec![0usize; n];
    let mut loop_header = vec![false; n];
    let mut back_edges = Vec::new();
    for u in (0..n).filter(|&u| reachable[u]) {
        for &s in &bsucc[u] {
            if dom[s][u] {
                loop_header[s] = true;
                back_edges.push((u, s));
            } else {
                forward_in[s] += 1;
                assert!(parts.rpo[u] < parts.rpo[s], "{label}: edge {u}->{s}");
            }
        }
    }
    assert_eq!(parts.loop_header, loop_header, "{label}");
    let merge: Vec<bool> = forward_in.iter().map(|&c| c >= 2).collect();
    assert_eq!(parts.merge, merge, "{label}");

    // A block is in a loop when it heads one, or the header dominates it
    // and it reaches the latch without passing the header.
    let in_loop: Vec<bool> = (0..n)
        .map(|x| {
            reachable[x]
                && back_edges
                    .iter()
                    .any(|&(latch, h)| x == h || (dom[h][x] && reach(&bsucc, x, Some(h))[latch]))
        })
        .collect();
    assert_eq!(parts.in_loop, in_loop, "{label}");

    outcomes.merges += merge.iter().filter(|&&m| m).count();
    outcomes.unreachable += n - live_count;
    let headers = loop_header.iter().filter(|&&h| h).count();
    if headers == 0 {
        outcomes.acyclic += 1;
    } else {
        outcomes.with_loops += 1;
        // A header inside another header's loop.
        let nested = (0..n).any(|h| {
            loop_header[h]
                && back_edges.iter().any(|&(latch, outer)| {
                    outer != h && dom[outer][h] && reach(&bsucc, h, Some(outer))[latch]
                })
        });
        outcomes.nested_loops += usize::from(nested);
    }
}

#[test]
fn recovered_cfg_facts_match_brute_force_dominance() {
    let mut rng = Rng(0x5eed_cf9d_0000_0001);
    let mut outcomes = Outcomes::default();
    for _ in 0..30_000 {
        check(&random_code(&mut rng), &mut outcomes);
    }
    let Outcomes {
        irreducible,
        with_loops,
        nested_loops,
        acyclic,
        merges,
        unreachable,
    } = outcomes;
    assert!(
        irreducible > 1_000
            && with_loops > 1_000
            && nested_loops > 200
            && acyclic > 1_000
            && merges > 1_000
            && unreachable > 1_000,
        "irreducible {irreducible}, loops {with_loops}, nested {nested_loops}, \
         acyclic {acyclic}, merges {merges}, unreachable {unreachable}"
    );
}

/// Absolute facts of three small shapes: a diamond, a loop whose body
/// branches, and the classic two-entry cycle.
#[test]
fn small_shapes_have_their_textbook_facts() {
    use CsilInstr::{Jump, JumpIfFalse, Pop, Return};
    // 0: br 3 | 1: pop, jump 4 | 3: pop | 4: return
    let diamond = [
        JumpIfFalse { target: 3 },
        Pop,
        Jump { target: 4 },
        Pop,
        Return,
    ];
    let parts = recover_cfg(&diamond).expect("reducible");
    assert_eq!(
        parts.term,
        [
            Term::Branch { taken: 2, fall: 1 },
            Term::Jump(3),
            Term::Fall(3),
            Term::Return,
        ]
    );
    assert_eq!(parts.idom, [0, 0, 0, 0]);
    assert_eq!(parts.merge, [false, false, false, true]);
    assert_eq!(parts.loop_header, [false; 4]);
    assert_eq!(parts.in_loop, [false; 4]);

    // 0: pop | 1: br 4 | 2: br 1 | 3: jump 1 | 4: return
    let looped = [
        Pop,
        JumpIfFalse { target: 4 },
        JumpIfFalse { target: 1 },
        Jump { target: 1 },
        Return,
    ];
    let parts = recover_cfg(&looped).expect("reducible");
    assert_eq!(
        spans(&parts.blocks),
        [(0, 1), (1, 2), (2, 3), (3, 4), (4, 5)]
    );
    assert_eq!(parts.idom, [0, 0, 1, 2, 1]);
    assert_eq!(parts.loop_header, [false, true, false, false, false]);
    assert_eq!(parts.merge, [false; 5]);
    assert_eq!(parts.in_loop, [false, true, true, true, false]);

    // 0: br 2 | 1: pop, jump 2 | 2: br 1 | 3: return. The cycle between
    // blocks 1 and 2 is entered at both of them from block 0.
    let two_entries = [
        JumpIfFalse { target: 3 },
        Pop,
        Jump { target: 3 },
        JumpIfFalse { target: 1 },
        Return,
    ];
    assert!(matches!(
        recover_cfg(&two_entries),
        Err(AotError::IrreducibleControlFlow)
    ));
}
