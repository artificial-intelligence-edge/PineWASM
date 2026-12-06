//! Checked lane arithmetic for one `request.security` expression lane.
//!
//! A request's lanes are its output lane, then one lane per ta slot, one per
//! history slot, then the TA engine's cells. These helpers compute every
//! lane index the evaluator writes, so the ranges cannot wrap or overlap.
//! They are pure, safe and target-independent, so they live apart from the
//! raw linear-memory access in `standalone_wasm`. The `aeneas` feature
//! compiles them without the rest of the standalone WebAssembly family so
//! they can be extracted for verification.
//!
//! The bodies use only checked arithmetic, comparisons and `?` on `Option`.

/// The lanes of one request: its output lane and three consecutive
/// half-open `(start, end)` ranges after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SecurityLanes {
    pub out: u32,
    pub ta: (u32, u32),
    pub history: (u32, u32),
    pub engine: (u32, u32),
}

/// The lane plan of a request whose output lane is `out`, or `None` when
/// any range end would not fit in a `u32`.
pub(crate) fn security_lane_plan(
    out: u32,
    ta_slots: u32,
    history_slots: u32,
    engine_lanes: u32,
) -> Option<SecurityLanes> {
    let ta_start = out.checked_add(1)?;
    let ta_end = ta_start.checked_add(ta_slots)?;
    let history_end = ta_end.checked_add(history_slots)?;
    let engine_end = history_end.checked_add(engine_lanes)?;
    Some(SecurityLanes {
        out,
        ta: (ta_start, ta_end),
        history: (ta_end, history_end),
        engine: (history_end, engine_end),
    })
}

/// Lane `b` of `range`, or `None` when `b` is outside it.
pub(crate) fn lane_in(range: (u32, u32), b: u32) -> Option<u32> {
    let lane = range.0.checked_add(b)?;
    if lane < range.1 {
        Some(lane)
    } else {
        None
    }
}

/// The engine cells available to an evaluation over `fill` bars: one per
/// bar of each engine lane. `None` when there are no engine lanes, when
/// `fill` exceeds the lane `capacity`, or on overflow.
pub(crate) fn engine_cells(fill: u32, capacity: u32, engine_lanes: u32) -> Option<u32> {
    if engine_lanes == 0 || fill > capacity {
        return None;
    }
    engine_lanes.checked_mul(fill)
}

#[cfg(test)]
mod tests {
    use super::*;

    const EDGES: [u32; 5] = [0, 1, u32::MAX - 2, u32::MAX - 1, u32::MAX];

    /// Checks one plan against its arguments: the partition, the
    /// overflow condition, and containment of every accepted index.
    fn check(out: u32, ta: u32, hist: u32, eng: u32, check_every_index: bool) {
        let total = u64::from(out) + 1 + u64::from(ta) + u64::from(hist) + u64::from(eng);
        let plan = security_lane_plan(out, ta, hist, eng);
        let Some(plan) = plan else {
            assert!(total > u64::from(u32::MAX), "{out} {ta} {hist} {eng}");
            return;
        };
        assert!(total <= u64::from(u32::MAX), "{out} {ta} {hist} {eng}");
        assert_eq!(plan.out, out);
        assert_eq!(u64::from(plan.ta.0), u64::from(out) + 1);
        assert_eq!(plan.ta.1, plan.history.0);
        assert_eq!(plan.history.1, plan.engine.0);
        assert_eq!(u64::from(plan.engine.1), total);
        assert_eq!(plan.ta.1 - plan.ta.0, ta);
        assert_eq!(plan.history.1 - plan.history.0, hist);
        assert_eq!(plan.engine.1 - plan.engine.0, eng);
        // Consecutive with non-negative lengths, so pairwise disjoint and
        // none contains `out`.
        assert!(plan.out < plan.ta.0);
        for range in [plan.ta, plan.history, plan.engine] {
            let len = range.1 - range.0;
            let indices: &mut dyn Iterator<Item = u32> = if check_every_index {
                &mut (0..=len.saturating_add(1))
            } else {
                &mut [
                    0,
                    1,
                    len.saturating_sub(1),
                    len,
                    len.saturating_add(1),
                    u32::MAX,
                ]
                .into_iter()
            };
            for b in indices {
                let got = lane_in(range, b);
                if b < len {
                    assert_eq!(got, Some(range.0 + b));
                } else {
                    assert_eq!(got, None, "{range:?} {b}");
                }
            }
        }
    }

    #[test]
    fn plans_partition_the_request_lanes_over_small_counts() {
        let (slots, engines): (&[u32], &[u32]) = if cfg!(miri) {
            (&[0, 1, 2, 16], &[0, 1, 2, 32])
        } else {
            (&[], &[])
        };
        for out in [0u32, 1, 6, 37] {
            if cfg!(miri) {
                for &ta in slots {
                    for &hist in slots {
                        for &eng in engines {
                            check(out, ta, hist, eng, true);
                        }
                    }
                }
            } else {
                for ta in 0..=16 {
                    for hist in 0..=16 {
                        for eng in 0..=32 {
                            check(out, ta, hist, eng, true);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn plans_refuse_exactly_the_counts_that_wrap() {
        for out in EDGES {
            for ta in EDGES {
                for hist in EDGES {
                    for eng in EDGES {
                        check(out, ta, hist, eng, false);
                    }
                }
            }
        }
        assert_eq!(security_lane_plan(u32::MAX, 0, 0, 0), None);
        assert!(security_lane_plan(u32::MAX - 1, 0, 0, 0).is_some());
        assert_eq!(security_lane_plan(u32::MAX - 2, 0, 0, 2), None);
    }

    fn check_cells(fill: u32, capacity: u32, eng: u32) {
        let got = engine_cells(fill, capacity, eng);
        if eng == 0 || fill > capacity {
            assert_eq!(got, None, "{fill} {capacity} {eng}");
            return;
        }
        let wide = u64::from(eng) * u64::from(fill);
        if wide > u64::from(u32::MAX) {
            assert_eq!(got, None, "{fill} {capacity} {eng}");
        } else {
            assert_eq!(got.map(u64::from), Some(wide));
            assert!(wide <= u64::from(eng) * u64::from(capacity));
        }
    }

    #[test]
    fn engine_cells_cover_only_the_filled_bars_of_each_engine_lane() {
        for capacity in 0..=8u32 {
            for fill in 0..=capacity + 1 {
                for eng in 0..=33u32 {
                    check_cells(fill, capacity, eng);
                }
            }
        }
        let edges = [
            0,
            1,
            2,
            u32::MAX / 2 - 1,
            u32::MAX / 2,
            u32::MAX / 2 + 1,
            u32::MAX - 1,
            u32::MAX,
        ];
        for fill in edges {
            for capacity in edges {
                for eng in edges {
                    check_cells(fill, capacity, eng);
                }
            }
        }
    }
}
