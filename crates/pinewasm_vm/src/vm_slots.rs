//! User-slot cell kernels behind the CSIL slot opcodes.
//!
//! `ReadUserSlot`, `ReadUserSlotDynamic`, `StoreUserSlotCurrent` and
//! `JumpIfSlotWritten` touch the VM's per-slot history rings and written
//! flags only through these. Callers pass the program-wide mask; each kernel
//! reduces the program-wide cell by the slot's own ring
//! ([`vm_layout::ring_cell`]), which names the same bar because every slot
//! ring is a power of two no larger than the program ring. The kernels are
//! free functions, generic over the cell type so Charon/Aeneas can
//! extract them without the VM's `Value` (which carries `f64` and `String`),
//! and they use explicit bounds checks instead of `Option` combinators, the
//! subset Aeneas translates. The `Vm` dispatch loop keeps the error
//! construction and the `na` default, so observable behavior is unchanged.

use crate::{vm_charge, vm_layout};

/// The ring cell holding slot `slot`'s value `offset` bars before `bar`, or
/// `None` when that bar precedes the series start or the slot/cell does not
/// exist (the VM then pushes `na`).
// `?` on `Option` would need `Try`/`FromResidual` support in the
// extraction (Aeneas has none), so the early return stays explicit.
#[allow(clippy::question_mark)]
pub(crate) fn slot_read<T: Clone>(
    slots: &[Vec<T>],
    bar: usize,
    offset: usize,
    mask: usize,
    slot: usize,
) -> Option<T> {
    let cell = match vm_charge::ring_read(bar, offset, mask) {
        Some(cell) => cell,
        None => return None,
    };
    if slot < slots.len() {
        let cell = vm_layout::ring_cell(cell, slots[slot].len());
        if cell < slots[slot].len() {
            Some(slots[slot][cell].clone())
        } else {
            None
        }
    } else {
        None
    }
}

/// Store `value` into slot `slot`'s current cell (`bar & mask`) and set the
/// slot's written flag. Returns `false`, changing nothing, when the slot or
/// cell does not exist (the VM reports `InvalidProgram`). Panics, like the
/// original indexing, if `written` is shorter than `slots`.
pub(crate) fn slot_store<T>(
    slots: &mut [Vec<T>],
    written: &mut [bool],
    bar: usize,
    mask: usize,
    slot: usize,
    value: T,
) -> bool {
    if slot >= slots.len() {
        return false;
    }
    let cell = vm_layout::ring_cell(bar & mask, slots[slot].len());
    if cell < slots[slot].len() {
        slots[slot][cell] = value;
        written[slot] = true;
        true
    } else {
        false
    }
}

/// Slot `slot`'s written flag, or `None` when the slot does not exist (the VM
/// reports `InvalidProgram`).
pub(crate) fn slot_written(written: &[bool], slot: usize) -> Option<bool> {
    if slot < written.len() {
        Some(written[slot])
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{slot_read, slot_store, slot_written};

    /// Test model of the `ReadUserSlot` cell read (without the `na` default):
    /// the bar `offset` back, at that bar's cell of the slot's own ring.
    fn read_reference(
        slots: &[Vec<i64>],
        bar: usize,
        offset: usize,
        mask: usize,
        slot: usize,
    ) -> Option<i64> {
        let target = bar.checked_sub(offset)?;
        let history = slots.get(slot)?;
        let cell = if history.len().is_power_of_two() {
            target & (history.len() - 1)
        } else {
            target & mask
        };
        history.get(cell).copied()
    }

    /// Test model of the `StoreUserSlotCurrent` body (success flag only).
    fn store_reference(
        slots: &mut [Vec<i64>],
        written: &mut [bool],
        bar: usize,
        mask: usize,
        slot: usize,
        value: i64,
    ) -> bool {
        let cell = slots.get_mut(slot).and_then(|history| {
            let cell = if history.len().is_power_of_two() {
                bar & (history.len() - 1)
            } else {
                bar & mask
            };
            history.get_mut(cell)
        });
        match cell {
            Some(cell) => {
                *cell = value;
                written[slot] = true;
                true
            }
            None => false,
        }
    }

    fn rings(n: usize, ring: usize) -> Vec<Vec<i64>> {
        (0..n)
            .map(|s| (0..ring).map(|c| (s * 100 + c) as i64).collect())
            .collect()
    }

    #[test]
    fn slot_kernels_match_reference() {
        for ring in [1usize, 2, 4, 8] {
            let mask = ring - 1;
            for n in 0..4usize {
                for bar in [0usize, 1, 2, 3, 7, 8, 9, 100, usize::MAX] {
                    for slot in 0..6usize {
                        for offset in [0usize, 1, 2, 3, 7, 8, 101, usize::MAX] {
                            let s = rings(n, ring);
                            // Every ring of `s` is the program ring here, so
                            // the read is the old shared-ring read.
                            assert_eq!(
                                slot_read(&s, bar, offset, mask, slot),
                                crate::vm_charge::ring_read(bar, offset, mask).and_then(|cell| s
                                    .get(slot)
                                    .and_then(|h| h.get(cell))
                                    .copied())
                            );
                            assert_eq!(
                                slot_read(&s, bar, offset, mask, slot),
                                read_reference(&s, bar, offset, mask, slot)
                            );
                        }
                        let (mut a, mut b) = (rings(n, ring), rings(n, ring));
                        let (mut wa, mut wb) = (vec![false; n], vec![false; n]);
                        let ra = slot_store(&mut a, &mut wa, bar, mask, slot, -7);
                        let rb = store_reference(&mut b, &mut wb, bar, mask, slot, -7);
                        assert_eq!((ra, a, wa.clone()), (rb, b, wb));
                        assert_eq!(slot_written(&wa, slot), wa.get(slot).copied());
                    }
                }
            }
        }
        // A power-of-two ring shorter than `mask + 1` (a slot whose own reads
        // are shallower than the program's) holds the bar at its own cell.
        let mut s = vec![vec![1i64, 2]];
        let mut w = vec![false];
        assert_eq!(slot_read(&s, 3, 0, 3, 0), Some(2));
        assert_eq!(slot_read(&s, 3, 1, 3, 0), Some(1));
        assert!(slot_store(&mut s, &mut w, 3, 3, 0, 9));
        assert_eq!((s, w), (vec![vec![1, 9]], vec![true]));
        // Any other length (never built by the VM) keeps the program-wide
        // cell, so an out-of-ring cell still reads nothing and refuses a store.
        let mut s = vec![vec![1i64, 2, 3]];
        let mut w = vec![false];
        assert_eq!(slot_read(&s, 3, 0, 3, 0), None);
        assert!(!slot_store(&mut s, &mut w, 3, 3, 0, 9));
        assert_eq!((s, w), (vec![vec![1, 2, 3]], vec![false]));
    }

    /// Mixed ring sizes, as `Vm::new_owned` now plans them: every power-of-two
    /// ring no larger than the program ring reads and stores the same bar as
    /// a full program ring would, for every offset its own ring covers.
    #[test]
    fn mixed_slot_rings_name_the_same_bar_as_the_program_ring() {
        let program_ring = 16usize;
        let mask = program_ring - 1;
        for bar in 0..64usize {
            for ring in [1usize, 2, 4, 8, 16] {
                // Slot 0 has `ring` cells, slot 1 the program ring; both hold
                // the bar number of the bar written at each cell.
                let mut small = vec![0i64; ring];
                let mut full = vec![0i64; program_ring];
                for b in bar.saturating_sub(program_ring - 1)..=bar {
                    small[b & (ring - 1)] = b as i64;
                    full[b & mask] = b as i64;
                }
                let s = vec![small, full];
                for offset in 0..ring.min(bar + 1) {
                    assert_eq!(
                        slot_read(&s, bar, offset, mask, 0),
                        slot_read(&s, bar, offset, mask, 1),
                        "bar={bar} ring={ring} offset={offset}"
                    );
                    assert_eq!(
                        slot_read(&s, bar, offset, mask, 0),
                        read_reference(&s, bar, offset, mask, 0)
                    );
                }
            }
        }
    }
}
