//! Counter arithmetic for `for` loops unrolled into a requested-context
//! expression.
//!
//! These follow the chart's loop rule: an explicit `by` step is a positive
//! magnitude and the initial bounds choose the direction. An implicit step is
//! the constant 1, so one rule covers both forms.

/// The signed step of a loop from `start` to the initial end `first_end`
/// with step magnitude `raw`.
///
/// Returns `None` for a zero or negative magnitude. The chart compiles such a
/// loop and stops with a run-time error, which a requested context cannot
/// raise, so the request is refused instead.
pub(crate) fn signed_step(start: i64, first_end: i64, raw: i64) -> Option<i64> {
    if raw <= 0 {
        None
    } else if start <= first_end {
        Some(raw)
    } else {
        // `raw > 0`, so the negation cannot overflow.
        Some(-raw)
    }
}

/// Whether a loop moving by `step` has passed `bound` at counter `i`.
pub(crate) fn exits(step: i64, i: i64, bound: i64) -> bool {
    (step > 0 && i > bound) || (step < 0 && i < bound)
}

/// The next counter value, or `None` when it would leave the `i64` range.
pub(crate) fn advance(i: i64, step: i64) -> Option<i64> {
    if (step > 0 && i > i64::MAX - step) || (step < 0 && i < i64::MIN - step) {
        None
    } else {
        Some(i + step)
    }
}

#[cfg(test)]
mod tests {
    use super::{advance, exits, signed_step};

    #[test]
    fn signed_step_takes_its_direction_from_the_bounds() {
        assert_eq!(signed_step(0, 3, 1), Some(1));
        assert_eq!(signed_step(2, 2, 5), Some(5));
        assert_eq!(signed_step(4, 0, 2), Some(-2));
        assert_eq!(signed_step(1, 0, 1), Some(-1));
        assert_eq!(signed_step(i64::MAX, i64::MIN, i64::MAX), Some(-i64::MAX));
        assert_eq!(signed_step(i64::MIN, i64::MAX, i64::MAX), Some(i64::MAX));
    }

    #[test]
    fn signed_step_refuses_a_zero_or_negative_magnitude() {
        for (start, end) in [(0, 3), (3, 0), (1, 1)] {
            assert_eq!(signed_step(start, end, 0), None);
            assert_eq!(signed_step(start, end, -1), None);
            assert_eq!(signed_step(start, end, -2), None);
            assert_eq!(signed_step(start, end, i64::MIN), None);
        }
    }

    #[test]
    fn exits_once_the_counter_passes_the_bound() {
        assert!(!exits(1, 3, 3));
        assert!(exits(1, 4, 3));
        assert!(!exits(2, 0, 3));
        assert!(!exits(-2, 0, 0));
        assert!(exits(-2, -2, 0));
        assert!(!exits(-1, 5, 0));
        assert!(exits(3, i64::MAX, i64::MAX - 1));
        assert!(exits(-3, i64::MIN, i64::MIN + 1));
    }

    #[test]
    fn advance_refuses_to_leave_the_int_range() {
        assert_eq!(advance(4, -2), Some(2));
        assert_eq!(advance(0, 3), Some(3));
        assert_eq!(advance(i64::MAX - 2, 2), Some(i64::MAX));
        assert_eq!(advance(i64::MAX - 1, 2), None);
        assert_eq!(advance(i64::MAX, 1), None);
        assert_eq!(advance(i64::MIN + 2, -2), Some(i64::MIN));
        assert_eq!(advance(i64::MIN + 1, -2), None);
        assert_eq!(advance(i64::MIN, -1), None);
        assert_eq!(advance(i64::MIN, i64::MAX), Some(-1));
        assert_eq!(advance(i64::MAX, -i64::MAX), Some(0));
    }
}
