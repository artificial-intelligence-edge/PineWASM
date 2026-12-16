//! A block keeps the first terminator it is given: a later one (the
//! fall-through after a `return` or a loop jump) is dropped, and no other
//! block changes.

use crate::lower::{push_block, terminate_block, BlockBuilder};

#[test]
fn the_first_terminator_of_a_block_wins() {
    let mut blocks: Vec<BlockBuilder<u32, &str>> = Vec::new();
    let first = push_block(&mut blocks);
    let second = push_block(&mut blocks);
    terminate_block(&mut blocks, first, "return");
    terminate_block(&mut blocks, first, "jump");
    terminate_block(&mut blocks, first, "branch");
    assert_eq!(blocks[0].terminator, Some("return"));
    assert!(blocks[0].instrs.is_empty());
    assert_eq!(blocks[1].terminator, None);

    terminate_block(&mut blocks, second, "jump");
    terminate_block(&mut blocks, second, "return");
    assert_eq!(blocks[1].terminator, Some("jump"));
    assert_eq!(blocks[0].terminator, Some("return"));
}
