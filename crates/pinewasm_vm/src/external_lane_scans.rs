//! Test-only count of external-lane validations on this thread. Tests read it
//! to pin how often a run validates a lane.

use std::cell::Cell;

thread_local! {
    static SCANS: Cell<u64> = const { Cell::new(0) };
}

/// Return the number of external-lane validations on this thread since the
/// last call, and reset the count.
pub(crate) fn take() -> u64 {
    SCANS.with(|scans| scans.replace(0))
}

/// Count one external-lane validation.
pub(super) fn record() {
    SCANS.with(|scans| scans.set(scans.get() + 1));
}
