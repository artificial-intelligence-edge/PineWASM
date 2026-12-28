//! The order in which [`stackify_worklist`] takes the blocks.
//!
//! The constant pool and the lazy guards depend on it, so it is a rule of its own: the
//! ready block with the lowest id, and where none is ready, the first block without a
//! jump to it in what is left, or else the first one left.
use super::*;
use pinewasm_hir::SeriesSlot;
use pinewasm_mir::BlockId;

/// The order by that rule, with a look at all blocks for each.
fn order_by_search(successors: &[Vec<usize>]) -> Vec<usize> {
    let blocks = 0..successors.len();
    let mut ready = vec![false; successors.len()];
    let mut processed = vec![false; successors.len()];
    let mut order = Vec::new();
    ready[0] = true;
    while order.len() < successors.len() {
        let left: Vec<usize> = blocks.clone().filter(|&block| !processed[block]).collect();
        let no_jump_to =
            |block: &&usize| !left.iter().any(|&from| successors[from].contains(block));
        let next = left.iter().find(|&&block| ready[block]);
        let next = next.or_else(|| left.iter().find(no_jump_to));
        let next = *next.unwrap_or(&left[0]);
        processed[next] = true;
        order.push(next);
        for &target in &successors[next] {
            ready[target] = true;
        }
    }
    order
}

fn block(id: usize, successors: &[usize]) -> MirBlock {
    let span = Span::dummy();
    let target = |place: usize| BlockId(successors[place] as u32);
    let terminator = match successors.len() {
        0 => Terminator::Return { span },
        1 => Terminator::Jump {
            target: target(0),
            span,
        },
        _ => Terminator::BranchIfSlotWritten {
            slot: SeriesSlot(0),
            written_block: target(0),
            unwritten_block: target(1),
            span,
        },
    };
    MirBlock {
        id: BlockId(id as u32),
        instrs: Vec::new(),
        terminator,
    }
}

fn order(successors: &[Vec<usize>]) -> Vec<usize> {
    let blocks: Vec<MirBlock> = successors
        .iter()
        .enumerate()
        .map(|(id, successors)| block(id, successors))
        .collect();
    let positions = stackify_block_positions(&blocks).expect("dense ids");
    let (_, ranges) = stackify_worklist(&blocks, &positions).expect("empty stacks agree");
    let mut order: Vec<usize> = (0..blocks.len()).collect();
    order.sort_by_key(|&block| ranges[block]);
    order
}

#[test]
fn blocks_are_taken_in_the_order_of_a_full_search() {
    let mut state = 1u64;
    let mut random = |below: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % below as u64) as usize
    };
    for round in 0..4_000 {
        let count = 1 + random(24);
        // Some graphs have jumps to blocks nearby, as code has, and some to any block.
        let near = round % 2 == 0;
        let successors: Vec<Vec<usize>> = (0..count)
            .map(|id| {
                let jumps = random(3);
                let target = |random: &mut dyn FnMut(usize) -> usize| {
                    if near {
                        (id + random(6)).saturating_sub(2).min(count - 1)
                    } else {
                        random(count)
                    }
                };
                (0..jumps).map(|_| target(&mut random)).collect()
            })
            .collect();
        assert_eq!(
            order(&successors),
            order_by_search(&successors),
            "{successors:?}"
        );
    }
}

/// A program of 200,000 blocks, half of which nothing jumps to, as after a `break`. A
/// look at all blocks for each of them does not end in the time of a test.
#[test]
fn a_long_program_is_ordered_in_linear_time() {
    let count = 200_000;
    let successors: Vec<Vec<usize>> = (0..count)
        .map(|id| match id % 4 {
            _ if id + 4 >= count => Vec::new(),
            0 => vec![id + 2, id + 4],
            2 => vec![id],
            _ => vec![id + 1],
        })
        .collect();
    let order = order(&successors);
    assert_eq!(order.len(), count);
    assert_eq!(order[..4], [0, 2, 4, 6]);
}
