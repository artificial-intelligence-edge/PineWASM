//! Test-only count of request timeframes and host selectors resolved on this
//! thread. Tests read it to pin how often a run resolves a request.

use std::cell::Cell;

thread_local! {
    static RESOLUTIONS: Cell<u64> = const { Cell::new(0) };
}

/// Return the number of resolutions on this thread since the last call, and
/// reset the count.
pub(crate) fn take() -> u64 {
    RESOLUTIONS.with(|count| count.replace(0))
}

/// Count one resolution.
pub(super) fn record() {
    RESOLUTIONS.with(|count| count.set(count.get() + 1));
}
