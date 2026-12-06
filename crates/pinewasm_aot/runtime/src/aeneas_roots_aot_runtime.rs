//! Charon/Aeneas extraction roots for the `AotRuntime` extraction.
//!
//! Compiled only with the `aeneas` feature, which no checked-in blob enables.
//! The wrappers keep `crate::arena_bounds` and `crate::security_lanes`
//! reachable (and warning-free) in an `aeneas`-only build; the helpers
//! themselves are the extraction targets.
//! Wrapper names differ from their callees to avoid Aeneas name capture.

/// Root for `crate::arena_bounds::allocation_bounds`.
pub fn root_allocation_bounds(cursor: u32, size: usize, align: usize) -> Option<(u32, u32)> {
    crate::arena_bounds::allocation_bounds(cursor, size, align)
}

/// Root for `crate::arena_bounds::relocation_delta`.
pub fn root_relocation_delta(arena_lo: u32, target: u32) -> Option<i32> {
    crate::arena_bounds::relocation_delta(arena_lo, target)
}

/// Root for `crate::security_lanes::security_lane_plan`, as a tuple of
/// `(out, ta, history, engine)`.
#[allow(clippy::type_complexity)]
pub fn root_security_lane_plan(
    out: u32,
    ta_slots: u32,
    history_slots: u32,
    engine_lanes: u32,
) -> Option<(u32, (u32, u32), (u32, u32), (u32, u32))> {
    let plan =
        crate::security_lanes::security_lane_plan(out, ta_slots, history_slots, engine_lanes)?;
    Some((plan.out, plan.ta, plan.history, plan.engine))
}

/// Root for `crate::security_lanes::lane_in`.
pub fn root_lane_in(range: (u32, u32), b: u32) -> Option<u32> {
    crate::security_lanes::lane_in(range, b)
}

/// Root for `crate::security_lanes::engine_cells`.
pub fn root_engine_cells(fill: u32, capacity: u32, engine_lanes: u32) -> Option<u32> {
    crate::security_lanes::engine_cells(fill, capacity, engine_lanes)
}

/// Root for `crate::ta_offsets::region_addresses` (needs the `ta` feature).
#[cfg(feature = "ta")]
pub fn root_region_addresses(base: u32, layout: pinewasm_ta::Layout) -> (u32, u32, u32) {
    crate::ta_offsets::region_addresses(base, layout)
}
