//! Cell kernels behind realtime snapshot/restore (tick rollback).
//!
//! `Vm::snapshot` captures, at a realtime bar's start, the current cell of
//! every non-`varip` user slot, every slot's written flag, and the bar's
//! plot, plot-color, visual-color and fill-color cells; `Vm::restore` writes
//! them back before the next tick on that bar, leaving `varip` cells and their
//! written flags untouched. These free functions are that per-cell logic,
//! generic over the cell type so Charon/Aeneas can extract them without the
//! VM's `Value` (which carries `f64` and `String`). They use index loops only
//! and keep one loop per function, the subset Aeneas translates.
//!
//! The `Vm` methods delegate here and keep the heap, drawing-registry,
//! TA-engine and event-log handling, so the observable behavior is unchanged.
//! The program-wide ring index (`bar & slot_mask`) and the `varip` mask (read
//! from the program's `SlotDef`s) are computed by the caller. Each slot ring
//! may be smaller than the program ring, so the slot kernels reduce that
//! cell by the slot's own mask (`vm_layout::ring_cell`); every slot ring is a
//! power of two no larger than the program ring, so this names the same bar.

/// The captured non-`varip` user-slot cells and written flags of one
/// snapshot.
#[derive(Clone)]
pub struct SlotCells<T> {
    /// One entry per slot: the slot's cell at the snapshot ring index, or
    /// the placeholder for a `varip` slot (restore never reads it).
    pub cells: Vec<T>,
    /// A copy of every slot's written flag, `varip` slots included.
    pub written: Vec<bool>,
}

/// Capture one cell per slot: `slots[i][cell]` for a non-`varip` slot and a
/// clone of `placeholder` for a `varip` one, so indices line up. The result
/// has `varip.len()` entries (the program's slot count). Panics if a
/// non-`varip` slot has no `cell` entry.
pub(crate) fn snapshot_slot_cells<T: Clone>(
    slots: &[Vec<T>],
    varip: &[bool],
    cell: usize,
    placeholder: &T,
) -> Vec<T> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < varip.len() {
        if varip[i] {
            out.push(placeholder.clone());
        } else {
            let ring = &slots[i];
            out.push(ring[crate::vm_layout::ring_cell(cell, ring.len())].clone());
        }
        i += 1;
    }
    out
}

/// Copy a written-flag vector.
pub(crate) fn copy_flags(flags: &[bool]) -> Vec<bool> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < flags.len() {
        out.push(flags[i]);
        i += 1;
    }
    out
}

/// Snapshot the user slots: the non-`varip` cells at ring index `cell` and
/// all written flags.
pub(crate) fn snapshot_slots<T: Clone>(
    slots: &[Vec<T>],
    written: &[bool],
    varip: &[bool],
    cell: usize,
    placeholder: &T,
) -> SlotCells<T> {
    SlotCells {
        cells: snapshot_slot_cells(slots, varip, cell, placeholder),
        written: copy_flags(written),
    }
}

/// Restore the user slots: for every non-`varip` slot `i < varip.len()`,
/// `slots[i][cell] := snap.cells[i]` and `written[i] := snap.written[i]`.
/// `varip` cells and flags are left as they are.
pub(crate) fn restore_slots<T: Clone>(
    slots: &mut [Vec<T>],
    written: &mut [bool],
    varip: &[bool],
    cell: usize,
    snap: &SlotCells<T>,
) {
    let mut i = 0;
    while i < varip.len() {
        if !varip[i] {
            let at = crate::vm_layout::ring_cell(cell, slots[i].len());
            slots[i][at] = snap.cells[i].clone();
            written[i] = snap.written[i];
        }
        i += 1;
    }
}

/// The bar-`bar` cell of every series: `[s[bar] | s <- series]`.
pub(crate) fn snapshot_bar_cells<T: Clone>(series: &[Vec<T>], bar: usize) -> Vec<T> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < series.len() {
        out.push(series[i][bar].clone());
        i += 1;
    }
    out
}

/// [`snapshot_bar_cells`] for each group of series (plot/visual/fill colors,
/// grouped by owner then declared role).
pub(crate) fn snapshot_group_cells<T: Clone>(groups: &[Vec<Vec<T>>], bar: usize) -> Vec<Vec<T>> {
    let mut out = Vec::new();
    let mut g = 0;
    while g < groups.len() {
        out.push(snapshot_bar_cells(&groups[g], bar));
        g += 1;
    }
    out
}

/// Write back `series[i][bar] := cells[i]` for every captured `i`.
pub(crate) fn restore_bar_cells<T: Clone>(series: &mut [Vec<T>], bar: usize, cells: &[T]) {
    let mut i = 0;
    while i < cells.len() {
        series[i][bar] = cells[i].clone();
        i += 1;
    }
}

/// [`restore_bar_cells`] for each captured group.
pub(crate) fn restore_group_cells<T: Clone>(
    groups: &mut [Vec<Vec<T>>],
    bar: usize,
    cells: &[Vec<T>],
) {
    let mut g = 0;
    while g < cells.len() {
        restore_bar_cells(&mut groups[g], bar, &cells[g]);
        g += 1;
    }
}

/// Every per-cell part of a realtime snapshot.
#[derive(Clone)]
pub struct CellSnapshot<T> {
    /// Non-`varip` user-slot cells and all written flags.
    pub slots: SlotCells<T>,
    /// Plot current-bar cell values, one per plot slot.
    pub plot_cells: Vec<T>,
    /// Current-bar plot colors, grouped by plot then declared role.
    pub plot_color_cells: Vec<Vec<T>>,
    /// Current-bar color-only visual values, grouped by visual then role.
    pub visual_color_cells: Vec<Vec<T>>,
    /// Current-bar fill colors, grouped by fill then declared role.
    pub fill_color_cells: Vec<Vec<T>>,
}

/// Capture every per-cell part of a realtime snapshot: user slots at ring
/// index `cell` (non-`varip` only), written flags, and the plot/color cells
/// of bar `bar`. (Plain slice arguments rather than a borrowing struct: Aeneas
/// does not translate type definitions that contain borrows.)
#[allow(clippy::too_many_arguments)]
pub(crate) fn snapshot_cells<T: Clone>(
    user_slots: &[Vec<T>],
    written: &[bool],
    plots: &[Vec<T>],
    plot_colors: &[Vec<Vec<T>>],
    visual_colors: &[Vec<Vec<T>>],
    fill_colors: &[Vec<Vec<T>>],
    varip: &[bool],
    cell: usize,
    bar: usize,
    placeholder: &T,
) -> CellSnapshot<T> {
    CellSnapshot {
        slots: snapshot_slots(user_slots, written, varip, cell, placeholder),
        plot_cells: snapshot_bar_cells(plots, bar),
        plot_color_cells: snapshot_group_cells(plot_colors, bar),
        visual_color_cells: snapshot_group_cells(visual_colors, bar),
        fill_color_cells: snapshot_group_cells(fill_colors, bar),
    }
}

/// Write back every per-cell part of a realtime snapshot, in this
/// order: user slots (skipping `varip`), plots, plot colors, visual colors,
/// fill colors.
#[allow(clippy::too_many_arguments)]
pub(crate) fn restore_cells<T: Clone>(
    user_slots: &mut [Vec<T>],
    written: &mut [bool],
    plots: &mut [Vec<T>],
    plot_colors: &mut [Vec<Vec<T>>],
    visual_colors: &mut [Vec<Vec<T>>],
    fill_colors: &mut [Vec<Vec<T>>],
    varip: &[bool],
    cell: usize,
    bar: usize,
    snap: &CellSnapshot<T>,
) {
    restore_slots(user_slots, written, varip, cell, &snap.slots);
    restore_bar_cells(plots, bar, &snap.plot_cells);
    restore_group_cells(plot_colors, bar, &snap.plot_color_cells);
    restore_group_cells(visual_colors, bar, &snap.visual_color_cells);
    restore_group_cells(fill_colors, bar, &snap.fill_color_cells);
}

#[cfg(test)]
mod tests {
    use super::*;
    use pinewasm_mir::Value;

    #[test]
    fn restore_leaves_varip_cells_and_flags() {
        let mut user_slots = vec![vec![Value::Int(1)], vec![Value::Int(2)]];
        let mut written = vec![false, false];
        let mut plots: Vec<Vec<Value>> = Vec::new();
        let mut plot_colors: Vec<Vec<Vec<Value>>> = Vec::new();
        let mut visual_colors: Vec<Vec<Vec<Value>>> = Vec::new();
        let mut fill_colors: Vec<Vec<Vec<Value>>> = Vec::new();
        let varip = [false, true];
        let snap = snapshot_cells(
            &user_slots,
            &written,
            &plots,
            &plot_colors,
            &visual_colors,
            &fill_colors,
            &varip,
            0,
            0,
            &Value::Na,
        );
        assert_eq!(snap.slots.cells, vec![Value::Int(1), Value::Na]);
        user_slots[0][0] = Value::Int(10);
        user_slots[1][0] = Value::Int(20);
        written = vec![true, true];
        restore_cells(
            &mut user_slots,
            &mut written,
            &mut plots,
            &mut plot_colors,
            &mut visual_colors,
            &mut fill_colors,
            &varip,
            0,
            0,
            &snap,
        );
        assert_eq!(user_slots, vec![vec![Value::Int(1)], vec![Value::Int(20)]]);
        assert_eq!(written, vec![false, true]);
    }
}
