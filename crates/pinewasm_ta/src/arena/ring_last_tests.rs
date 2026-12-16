//! [`Ring::last`]: the newest cell, or na before the first push.

extern crate std;

use super::Ring;
use std::vec;

/// An empty ring's newest cell is na; afterwards it is the value just
/// pushed (na included), also once the ring has wrapped, and a ring whose
/// cells lie outside the region reads na rather than panicking.
#[test]
fn ring_last_is_na_when_empty_and_the_newest_push_after() {
    let mut cells = vec![-7.0; 6];
    let mut ring = Ring::new(2, 3);
    assert!(ring.last(&cells).is_nan());
    for (i, x) in [1.5, -0.0, f64::NAN, 4.0, f64::INFINITY, 6.0]
        .into_iter()
        .enumerate()
    {
        ring.push(&mut cells, x);
        assert_eq!(ring.last(&cells).to_bits(), x.to_bits(), "push {i}");
    }
    // The cells outside `2 .. 5` were never written.
    assert_eq!(cells[..2], [-7.0, -7.0]);
    assert_eq!(cells[5], -7.0);
    let mut outside = Ring::new(10, 2);
    assert!(outside.last(&cells).is_nan());
    outside.push(&mut cells, 1.0);
    assert!(outside.last(&cells).is_nan());
}
