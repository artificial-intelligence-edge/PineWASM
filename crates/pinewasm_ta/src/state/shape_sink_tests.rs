//! The state region as a [`ShapeSink`]: `put` writes the materialized
//! [`State`] of an in-range site and skips a site past the end of the
//! region, leaving every cell as it was (the documented contract of
//! `impl ShapeSink for [State]`).

use super::{Shape, ShapeSink, State};
use crate::TaFunc;

fn region() -> [State; 2] {
    [State::Fixnan { last: 1.5 }, State::Fixnan { last: 2.5 }]
}

#[test]
fn put_past_the_end_leaves_the_region_unchanged() {
    for index in [2, 3, usize::MAX] {
        let mut states = region();
        states.put(index, Shape::Invalid);
        assert_eq!(states, region(), "index {index}");
        states.put(
            index,
            Shape::Scalar {
                ta_func: TaFunc::Cum,
            },
        );
        assert_eq!(states, region(), "index {index}");
    }
    let mut empty: [State; 0] = [];
    empty.put(0, Shape::Invalid);
}

#[test]
fn put_in_range_replaces_only_that_site() {
    let mut states = region();
    states.put(1, Shape::Invalid);
    assert_eq!(states, [State::Fixnan { last: 1.5 }, State::Invalid]);
    states.put(0, Shape::Invalid);
    assert_eq!(states, [State::Invalid, State::Invalid]);
}
