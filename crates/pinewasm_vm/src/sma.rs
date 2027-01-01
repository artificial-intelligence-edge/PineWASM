//! Bounded observation history for slot-based SMA instructions and the
//! run-time-length weighted means, order statistics, ranges, extrema and pivots.
//!
//! Bar history and SMA history have different clocks: an `na` source consumes
//! a bar but no SMA observation. Keep the latter separately so a long gap
//! cannot evict a valid value from the ordinary user-slot ring.
//!
//! Extrema and pivots retain present observations too. A pivot also keeps
//! the bar of each one, since its confirmation distance counts bars.

use crate::vm_window::{self, MeanCell, MeanOut, MeanView};
use pinewasm_csil::{reads_bar_history, CsilInstr, CsilProgram, MAX_WINDOW_LENGTH};
use pinewasm_hir::{TaFunc, TaInputTarget};
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct States(Vec<Option<State>>);

impl Clone for States {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }

    fn clone_from(&mut self, source: &Self) {
        self.0.clone_from(&source.0);
    }
}

struct State {
    cells: Vec<f64>,
    /// Parallel to `cells` for pivots only. Other sites need values alone.
    bars: Vec<usize>,
    overwritten_bar: usize,
    observations: usize,
    bar_start_observations: usize,
    bar: Option<usize>,
    overwritten: f64,
}

impl Clone for State {
    fn clone(&self) -> Self {
        Self {
            cells: self.cells.clone(),
            bars: self.bars.clone(),
            overwritten_bar: self.overwritten_bar,
            observations: self.observations,
            bar_start_observations: self.bar_start_observations,
            bar: self.bar,
            overwritten: self.overwritten,
        }
    }

    fn clone_from(&mut self, source: &Self) {
        // A realtime restore reuses the admitted ring rather than briefly
        // allocating a third full-capacity copy beside the snapshot.
        self.cells.clone_from(&source.cells);
        self.bars.clone_from(&source.bars);
        self.overwritten_bar = source.overwritten_bar;
        self.observations = source.observations;
        self.bar_start_observations = source.bar_start_observations;
        self.bar = source.bar;
        self.overwritten = source.overwritten;
    }
}

impl MeanView<f64> for f64 {
    fn view(&self) -> MeanCell<f64> {
        MeanCell::Num(*self)
    }
}

#[derive(Clone, Copy, Default)]
struct Capacity {
    cells: usize,
    indexed: bool,
}

impl Capacity {
    fn bars(self) -> usize {
        if self.indexed {
            self.cells
        } else {
            0
        }
    }
}

/// The observation ring of every slot, with no cells for a slot without one,
/// and whether it also keeps the bar of each observation. A bar adds
/// at most one observation, so no ring needs more than `run_cells`, the power
/// of two that has a cell for every bar of the run.
fn capacities(
    program: &CsilProgram,
    values: &HashMap<TaInputTarget, i64>,
    run_cells: usize,
) -> Vec<Capacity> {
    let mut capacities = vec![Capacity::default(); program.series_slots.len()];
    for instruction in program.functions.iter().flat_map(|function| &function.code) {
        let (slot, length) = match instruction {
            CsilInstr::WindowMean { slot, length } => (
                *slot,
                values
                    .get(&TaInputTarget::Sma { slot: *slot })
                    .map_or(*length, |value| *value as u32),
            ),
            CsilInstr::WindowMeanDynamic { slot }
            | CsilInstr::WindowExtremumDynamic { slot, .. } => (*slot, MAX_WINDOW_LENGTH),
            // An offset of N reaches one cell past a window of N.
            CsilInstr::WindowStatisticDynamic {
                slot,
                func: TaFunc::Mom | TaFunc::Roc,
            } => (*slot, MAX_WINDOW_LENGTH + 1),
            // `ta.change` reads the bar history of its slot.
            CsilInstr::WindowStatisticDynamic { func, .. } if reads_bar_history(*func) => continue,
            CsilInstr::WindowStatisticDynamic { slot, .. } => (*slot, MAX_WINDOW_LENGTH),
            // `leftbars + rightbars + 1` cells at most.
            CsilInstr::WindowPivotDynamic { slot, .. } => (*slot, 2 * MAX_WINDOW_LENGTH + 1),
            _ => continue,
        };
        let capacity = (length as usize).next_power_of_two().min(run_cells);
        let plan = &mut capacities[slot as usize];
        plan.cells = plan.cells.max(capacity);
        plan.indexed |= matches!(instruction, CsilInstr::WindowPivotDynamic { .. });
    }
    if capacities.iter().all(|capacity| capacity.cells == 0) {
        capacities.clear();
    }
    capacities
}

impl States {
    pub(crate) fn new(program: &CsilProgram, run_cells: usize) -> Self {
        Self(
            capacities(program, &HashMap::new(), run_cells)
                .into_iter()
                .map(|capacity| (capacity.cells != 0).then(|| State::new(capacity)))
                .collect(),
        )
    }

    /// Make room for a run that outgrew its rings. A ring this lengthens has a
    /// cell for every bar so far and has not wrapped, so each observation
    /// keeps its cell.
    pub(crate) fn grow(&mut self, program: &CsilProgram, run_cells: usize) {
        let capacities = capacities(program, &HashMap::new(), run_cells);
        for (state, capacity) in self.0.iter_mut().zip(capacities) {
            if let Some(state) = state {
                let () = debug_assert!(
                    capacity.cells >= state.cells.len(),
                    "an observation ring never shrinks"
                );
                state.cells.resize(capacity.cells, 0.0);
                state.bars.resize(capacity.bars(), 0);
            }
        }
    }

    /// The length of every observation ring, 0 for a slot without one.
    #[cfg(test)]
    pub(crate) fn ring_cells(&self) -> Vec<usize> {
        let cells = |state: &Option<State>| state.as_ref().map_or(0, |state| state.cells.len());
        self.0.iter().map(cells).collect()
    }

    /// Includes the active state and its realtime rollback copy. All cell
    /// storage is admitted before executing any source instruction.
    pub(crate) fn allocation_bytes(
        program: &CsilProgram,
        values: &HashMap<TaInputTarget, i64>,
        run_cells: usize,
    ) -> Option<usize> {
        let capacities = capacities(program, values, run_cells);
        let bytes = capacities
            .len()
            .checked_mul(std::mem::size_of::<Option<State>>())?;
        capacities
            .into_iter()
            .try_fold(bytes, |sum, capacity| {
                sum.checked_add(capacity.cells.checked_mul(std::mem::size_of::<f64>())?)?
                    .checked_add(capacity.bars().checked_mul(std::mem::size_of::<usize>())?)
            })?
            .checked_mul(2)
    }

    /// One bar contributes at most one observation. Re-evaluating a call
    /// site on that bar replaces its current observation; it does not turn
    /// a loop or a realtime recalculation into extra historical bars.
    pub(crate) fn mean(
        &mut self,
        slot: u32,
        bar: usize,
        source: Option<f64>,
        length: u32,
    ) -> Option<f64> {
        let state = self.0.get_mut(slot as usize)?.as_mut()?;
        let mask = state.observe(bar, source);
        let observation = state.observations.checked_sub(1)?;
        // The existing chronological arithmetic kernel now sees a dense
        // observation ring. Its implementation and extracted model remain
        // unchanged; only the clock and the storage supplied to it differ.
        match vm_window::window_mean(&state.cells, observation, length, mask) {
            MeanOut::Mean(mean) => Some(mean),
            MeanOut::Na => None,
            MeanOut::Mismatch(index) => {
                unreachable!("numeric SMA observation ring has a non-numeric cell at {index}")
            }
        }
    }

    /// Record the source of a bar on which the call has no length. A missing
    /// one takes a place only where the site `counts_missing` observations.
    pub(crate) fn record(
        &mut self,
        slot: u32,
        bar: usize,
        source: Option<f64>,
        counts_missing: bool,
    ) {
        if let Some(state) = self.0.get_mut(slot as usize).and_then(Option::as_mut) {
            let missing = counts_missing.then_some(f64::NAN);
            state.observe(bar, source.filter(|x| !x.is_nan()).or(missing));
        }
    }

    /// Record the current source even during warm-up. Supply the newest
    /// present observations in chronological order to the VM's shared
    /// scratch buffer, leaving the ring intact while the caller sorts.
    pub(crate) fn statistic(
        &mut self,
        slot: u32,
        bar: usize,
        source: Option<f64>,
        length: usize,
        scratch: &mut Vec<f64>,
    ) -> bool {
        scratch.clear();
        let Some(state) = self.0.get_mut(slot as usize).and_then(Option::as_mut) else {
            return false;
        };
        let mask = state.observe(bar, source.filter(|x| !x.is_nan()));
        if length == 0 || length > state.cells.len() || state.observations < length {
            return false;
        }
        let start = state.observations - length;
        scratch.extend((start..state.observations).map(|i| state.cells[i & mask]));
        true
    }

    /// Record the current observation, even when missing. The lag counts
    /// executions, including missing ones, and a second execution on the
    /// same bar replaces the first. Only the endpoints affect the result.
    pub(crate) fn lagged(
        &mut self,
        slot: u32,
        bar: usize,
        source: Option<f64>,
        length: usize,
    ) -> Option<f64> {
        let state = self.0.get_mut(slot as usize)?.as_mut()?;
        let mask = state.observe(bar, Some(source.unwrap_or(f64::NAN)));
        let past = state.observations.checked_sub(length + 1)?;
        let cell = state.cells[past & mask];
        cell.is_finite().then_some(cell)
    }

    /// The run-time-length `ta.wma`: the linearly weighted mean of the newest
    /// `length` present observations (oldest weight 1, newest weight `length`).
    /// Missing sources leave the window intact. The same-bar rule of
    /// [`States::mean`] applies.
    ///
    /// The arithmetic repeats `pinewasm_ta`'s `weighted_mean_last` in the
    /// same operation order, then its `norm` (non-finite is `na`), so a
    /// constant run-time length gives the fixed form's bits. A differential
    /// test against the public engine guards the copy.
    pub(crate) fn weighted_mean(
        &mut self,
        slot: u32,
        bar: usize,
        source: Option<f64>,
        length: u32,
    ) -> Option<f64> {
        let state = self.0.get_mut(slot as usize)?.as_mut()?;
        let mask = state.observe(bar, source.filter(|x| !x.is_nan()));
        let k = length as usize;
        if k == 0 || k > state.cells.len() || state.observations < k {
            return None;
        }
        let start = state.observations - k;
        let n = f64::from(length);
        let mut sum = 0.0;
        let mut i = 0u32;
        while i < length {
            sum += (f64::from(i) + 1.0) * state.cells[(start + i as usize) & mask];
            i += 1;
        }
        let mean = sum / ((n * (n + 1.0)) / 2.0);
        mean.is_finite().then_some(mean)
    }

    /// As for a fixed length, the current bar counts towards warm-up even
    /// when its source is missing. The window counts only present values.
    pub(crate) fn extremum(
        &mut self,
        slot: u32,
        bar: usize,
        source: Option<f64>,
        length: u32,
        high: bool,
    ) -> Option<f64> {
        let state = self.0.get_mut(slot as usize)?.as_mut()?;
        let best = state.extremum_index(bar, source, length as usize, high)?;
        Some(state.cells[best])
    }

    /// Confirm the newest extreme of a present-value window if it occurred
    /// exactly `right` bars ago. A skipped call or an `na` source can put
    /// observations farther apart than one bar.
    pub(crate) fn pivot(
        &mut self,
        slot: u32,
        bar: usize,
        source: Option<f64>,
        (left, right): (u32, u32),
        high: bool,
    ) -> Option<f64> {
        let state = self.0.get_mut(slot as usize)?.as_mut()?;
        let mask = state.observe(bar, source.filter(|x| !x.is_nan()));
        let width = left as usize + right as usize + 1;
        if width > state.cells.len() || bar < width - 1 {
            return None;
        }
        // Observed bars ascend, so bisection finds the one of the candidate.
        // Most bars then stop at its first better neighbour.
        let target = bar - right as usize;
        let oldest = state.observations.saturating_sub(width);
        let (mut at, mut end) = (oldest, state.observations);
        while at < end {
            let middle = usize::midpoint(at, end);
            if state.bars[middle & mask] < target {
                at = middle + 1;
            } else {
                end = middle;
            }
        }
        if at == state.observations || state.bars[at & mask] != target {
            return None;
        }
        let value = state.cells[at & mask];
        let beats = |other: f64| if high { other > value } else { other < value };
        // A newer observation wins a tie, an older one does not.
        let mut newer = (at + 1..state.observations).map(|i| state.cells[i & mask]);
        let mut older = (oldest..at).rev().map(|i| state.cells[i & mask]);
        (newer.all(|other| !beats(other) && other != value)
            && older.all(|other| !beats(other))
            && value.is_finite())
        .then_some(value)
    }
}

impl State {
    fn new(capacity: Capacity) -> Self {
        Self {
            cells: vec![0.0; capacity.cells],
            bars: vec![0; capacity.bars()],
            observations: 0,
            bar_start_observations: 0,
            bar: None,
            overwritten: 0.0,
            overwritten_bar: 0,
        }
    }

    /// Return the ring index of the newest maximum or minimum. At warm-up
    /// there can be fewer than `width` present observations. A later change
    /// in width still sees every value retained by the site.
    fn extremum_index(
        &mut self,
        bar: usize,
        source: Option<f64>,
        width: usize,
        high: bool,
    ) -> Option<usize> {
        let mask = self.observe(bar, source.filter(|x| !x.is_nan()));
        if width > self.cells.len() || bar < width.checked_sub(1)? {
            return None;
        }
        let mut window = (self.observations.saturating_sub(width)..self.observations).rev();
        let mut best = window.next()? & mask;
        for observation in window {
            let i = observation & mask;
            let better = if high {
                self.cells[i] > self.cells[best]
            } else {
                self.cells[i] < self.cells[best]
            };
            if better {
                best = i;
            }
        }
        Some(best)
    }

    /// Record the optional observation of `bar`. Re-evaluating a call site
    /// on the bar it last observed first undoes that bar's observation,
    /// restoring the cell it overwrote. Returns the ring mask.
    fn observe(&mut self, bar: usize, source: Option<f64>) -> usize {
        let mask = self.cells.len() - 1;
        if self.bar == Some(bar) {
            if self.observations != self.bar_start_observations {
                let i = self.bar_start_observations & mask;
                self.cells[i] = self.overwritten;
                if let Some(position) = self.bars.get_mut(i) {
                    *position = self.overwritten_bar;
                }
            }
            self.observations = self.bar_start_observations;
        } else {
            self.bar = Some(bar);
            self.bar_start_observations = self.observations;
        }
        if let Some(value) = source {
            let index = self.observations & mask;
            self.overwritten = self.cells[index];
            self.cells[index] = value;
            if let Some(position) = self.bars.get_mut(index) {
                self.overwritten_bar = *position;
                *position = bar;
            }
            self.observations += 1;
        }
        mask
    }
}

#[cfg(test)]
mod tests {
    use super::{Capacity, State, States};

    fn states_with_bars(capacity: usize, indexed: bool) -> States {
        States(vec![Some(State::new(Capacity {
            cells: capacity,
            indexed,
        }))])
    }

    fn states(capacity: usize) -> States {
        states_with_bars(capacity, false)
    }

    #[test]
    fn replacing_a_full_ring_observation_with_na_restores_its_oldest_cell() {
        let mut states = states(2);
        assert_eq!(states.mean(0, 0, Some(10.0), 2), None);
        assert_eq!(states.mean(0, 1, Some(20.0), 2), Some(15.0));
        assert_eq!(states.mean(0, 2, Some(30.0), 2), Some(25.0));
        assert_eq!(states.mean(0, 2, None, 2), Some(15.0));
        assert_eq!(states.mean(0, 2, Some(40.0), 2), Some(30.0));
        assert_eq!(states.mean(0, 3, Some(50.0), 2), Some(45.0));
    }

    #[test]
    fn rollback_restores_observations_after_a_long_missing_run() {
        let mut states = states(2);
        assert_eq!(states.mean(0, 0, Some(10.0), 2), None);
        for bar in 1..10 {
            assert_eq!(states.mean(0, bar, None, 2), None);
        }
        assert_eq!(states.mean(0, 10, Some(20.0), 2), Some(15.0));
        let snapshot = states.clone();
        let cells = states.0[0].as_ref().unwrap().cells.as_ptr();
        assert_eq!(states.mean(0, 11, Some(100.0), 2), Some(60.0));
        states.clone_from(&snapshot);
        assert_eq!(states.0[0].as_ref().unwrap().cells.as_ptr(), cells);
        assert_eq!(states.mean(0, 11, None, 2), Some(15.0));
        states.clone_from(&snapshot);
        assert_eq!(states.mean(0, 11, Some(40.0), 2), Some(30.0));
    }

    #[test]
    fn weighted_mean_replaces_a_same_bar_observation() {
        let mut states = states(4);
        assert_eq!(states.weighted_mean(0, 0, Some(1.0), 2), None);
        assert_eq!(states.weighted_mean(0, 1, Some(4.0), 2), Some(3.0));
        // A re-evaluation of bar 1 replaces its observation, not adds one.
        assert_eq!(states.weighted_mean(0, 1, Some(7.0), 2), Some(5.0));
        assert_eq!(states.weighted_mean(0, 1, None, 2), None);
        assert_eq!(states.weighted_mean(0, 1, Some(10.0), 2), Some(7.0));
        assert_eq!(states.weighted_mean(0, 2, Some(1.0), 3), Some(4.0));
    }

    #[test]
    fn pivot_replaces_a_same_bar_observation() {
        let mut states = states_with_bars(4, true);
        assert_eq!(states.pivot(0, 0, Some(1.0), (1, 1), true), None);
        assert_eq!(states.pivot(0, 1, Some(5.0), (1, 1), true), None);
        assert_eq!(states.pivot(0, 2, Some(2.0), (1, 1), true), Some(5.0));
        // A re-evaluation of bar 2 replaces its observation, not adds one.
        assert_eq!(states.pivot(0, 2, Some(6.0), (1, 1), true), None);
        assert_eq!(states.pivot(0, 2, None, (1, 1), true), Some(5.0));
        assert_eq!(states.pivot(0, 2, Some(4.0), (1, 1), true), Some(5.0));
        // The next bar reads bar 2's last value.
        assert_eq!(states.pivot(0, 3, Some(3.0), (1, 1), false), None);
        assert_eq!(states.pivot(0, 3, Some(3.0), (0, 0), true), Some(3.0));
        // A window wider than the ring has no value.
        assert_eq!(states.pivot(0, 4, Some(3.0), (2, 2), true), None);
    }

    #[test]
    fn extrema_restore_a_full_ring_before_replacing_a_bar() {
        let mut states = states(2);
        assert_eq!(states.extremum(0, 0, Some(9.0), 2, true), None);
        assert_eq!(states.extremum(0, 1, Some(5.0), 1, true), Some(5.0));
        let saved = states.clone();
        assert_eq!(states.extremum(0, 17, Some(1.0), 2, true), Some(5.0));
        assert_eq!(states.extremum(0, 17, None, 2, true), Some(9.0));
        assert_eq!(states.extremum(0, 17, Some(2.0), 2, false), Some(2.0));
        states.clone_from(&saved);
        assert_eq!(states.extremum(0, 17, None, 2, false), Some(5.0));
        assert_eq!(states.extremum(0, 18, None, 2, true), Some(9.0));
    }

    #[test]
    fn statistic_recovers_a_full_window_after_a_long_gap_and_a_replaced_bar() {
        let mut rings = states(4);
        let mut scratch = Vec::with_capacity(4);
        for (bar, value) in [3., 2., 1., 4.].into_iter().enumerate() {
            let ready = rings.statistic(0, bar, Some(value), 4, &mut scratch);
            assert_eq!(ready, bar == 3);
        }
        for bar in 4..24 {
            scratch.sort_by(f64::total_cmp);
            assert!(rings.statistic(0, bar, None, 3, &mut scratch));
            assert_eq!(scratch, [2., 1., 4.]);
        }
        assert!(rings.statistic(0, 24, Some(9.), 4, &mut scratch));
        assert_eq!(scratch, [2., 1., 4., 9.]);
        assert!(rings.statistic(0, 24, None, 4, &mut scratch));
        assert_eq!(scratch, [3., 2., 1., 4.]);
        assert!(rings.statistic(0, 24, Some(8.), 2, &mut scratch));
        assert_eq!(scratch, [4., 8.]);
    }

    #[test]
    fn weighted_mean_skips_missing_sources_at_every_length() {
        let mut states = states(4);
        assert_eq!(states.weighted_mean(0, 0, Some(3.0), 2), None);
        assert_eq!(states.weighted_mean(0, 1, None, 2), None);
        assert_eq!(states.weighted_mean(0, 2, Some(6.0), 2), Some(5.0));
        assert_eq!(states.weighted_mean(0, 3, Some(9.0), 2), Some(8.0));
        // A longer window reaches past the missing source to bar zero.
        assert_eq!(states.weighted_mean(0, 4, Some(3.0), 4), Some(5.4));
        assert_eq!(states.weighted_mean(0, 5, Some(3.0), 4), Some(4.5));
    }

    #[test]
    fn weighted_mean_restores_a_full_ring_on_same_bar_replacement() {
        let mut states = states(2);
        assert_eq!(states.weighted_mean(0, 0, Some(10.0), 2), None);
        assert_eq!(states.weighted_mean(0, 1, Some(13.0), 2), Some(12.0));
        assert_eq!(states.weighted_mean(0, 2, Some(31.0), 2), Some(25.0));
        // Bar 2 overwrote bar 0's cell. Replacing it with a missing source
        // must recover the full earlier window before appending again.
        assert_eq!(states.weighted_mean(0, 2, None, 2), Some(12.0));
        assert_eq!(states.weighted_mean(0, 2, Some(40.0), 1), Some(40.0));
        assert_eq!(states.weighted_mean(0, 2, Some(20.0), 2), Some(53.0 / 3.0));
        assert_eq!(states.weighted_mean(0, 3, Some(50.0), 2), Some(40.0));
    }

    /// A small deterministic generator (no extra dependency).
    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            self.0 >> 33
        }

        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    /// The naive model: one logical observation per distinct executed bar,
    /// the last write of a bar winning.
    #[derive(Clone, Default)]
    struct Model {
        mean: Vec<f64>,
        weighted: Vec<f64>,
        pivot: Vec<f64>,
        pivot_bars: Vec<usize>,
        bar: Option<usize>,
        mean_bar_len: usize,
        weighted_bar_len: usize,
        pivot_bar_len: usize,
    }

    impl Model {
        fn begin(&mut self, bar: usize) {
            if self.bar == Some(bar) {
                self.mean.truncate(self.mean_bar_len);
                self.weighted.truncate(self.weighted_bar_len);
                self.pivot.truncate(self.pivot_bar_len);
                self.pivot_bars.truncate(self.pivot_bar_len);
            } else {
                self.bar = Some(bar);
                self.mean_bar_len = self.mean.len();
                self.weighted_bar_len = self.weighted.len();
                self.pivot_bar_len = self.pivot.len();
            }
        }
    }

    /// Find the candidate by its original bar. Test it against the distinct
    /// sets of older and newer values, with ties allowed only on the left.
    fn model_pivot(
        model: &Model,
        bar: usize,
        left: usize,
        right: usize,
        high: bool,
    ) -> Option<f64> {
        if bar < left + right {
            return None;
        }
        let start = model.pivot.len().saturating_sub(left + right + 1);
        let window = &model.pivot[start..];
        let at = model.pivot_bars[start..]
            .iter()
            .position(|&b| b == bar - right)?;
        let center = window[at];
        let older = &window[..at];
        let newer = &window[at + 1..];
        let fits = if high {
            older.iter().all(|x| center >= *x) && newer.iter().all(|x| center > *x)
        } else {
            older.iter().all(|x| center <= *x) && newer.iter().all(|x| center < *x)
        };
        (fits && center.is_finite()).then_some(center)
    }

    fn model_mean(values: &[f64], length: usize) -> Option<f64> {
        let window = values.get(values.len().checked_sub(length)?..)?;
        let mean = window.iter().sum::<f64>() / length as f64;
        Some(mean)
    }

    fn model_weighted(values: &[f64], length: usize) -> Option<f64> {
        let window = values.get(values.len().checked_sub(length)?..)?;
        let n = length as f64;
        let mut sum = 0.0;
        for (i, value) in window.iter().enumerate() {
            sum += (i as f64 + 1.0) * value;
        }
        let mean = sum / ((n * (n + 1.0)) / 2.0);
        mean.is_finite().then_some(mean)
    }

    fn ring_tail(state: &State, k: usize) -> Vec<u64> {
        let mask = state.cells.len() - 1;
        (state.observations - k..state.observations)
            .map(|i| state.cells[i & mask].to_bits())
            .collect()
    }

    /// Same-bar repeats, missing values and realtime-style snapshot restores
    /// keep the mean and pivot rings equal to the newest logical observations,
    /// including the bar of every retained pivot value.
    #[test]
    fn observation_rings_match_a_naive_model() {
        for capacity in [1usize, 2, 4, 8] {
            for seed in 0..40u64 {
                let mut rng = Lcg(seed * 7919 + capacity as u64);
                let mut mean = states(capacity);
                let mut weighted = states(capacity);
                let mut pivots = states_with_bars(capacity, true);
                let mut model = Model::default();
                let mut snapshot: Option<(States, States, States, Model)> = None;
                let mut bar = 0usize;
                for _ in 0..60 {
                    match rng.below(10) {
                        0 => {
                            snapshot = Some((
                                mean.clone(),
                                weighted.clone(),
                                pivots.clone(),
                                model.clone(),
                            ));
                        }
                        1 => {
                            if let Some((m, w, p, saved)) = &snapshot {
                                mean.clone_from(m);
                                weighted.clone_from(w);
                                pivots.clone_from(p);
                                model = saved.clone();
                            }
                        }
                        _ => {}
                    }
                    if rng.below(3) != 0 {
                        bar += 1;
                    }
                    let source = match rng.below(6) {
                        0 => None,
                        1 => Some(f64::NAN),
                        _ => Some(rng.below(1000) as f64 / 8.0 - 50.0),
                    };
                    // The pivot ring also takes infinities, which the VM
                    // never produces: a pivot at one is `na`.
                    let pivot_source = match rng.below(40) {
                        0 => Some(f64::INFINITY),
                        1 => Some(f64::NEG_INFINITY),
                        _ => source,
                    };
                    let length = 1 + rng.below(capacity as u64) as u32;
                    // The VM never hands the SMA ring a NaN: an `na` cell
                    // is `None` there.
                    let mean_source = source.filter(|value| !value.is_nan());
                    model.begin(bar);
                    if let Some(value) = mean_source {
                        model.mean.push(value);
                        model.weighted.push(value);
                    }
                    if let Some(value) = pivot_source.filter(|x| !x.is_nan()) {
                        model.pivot.push(value);
                        model.pivot_bars.push(bar);
                    }
                    let got_mean = mean.mean(0, bar, mean_source, length);
                    let got_weighted = weighted.weighted_mean(0, bar, source, length);
                    // Any widths whose window fits the ring.
                    let left = rng.below(capacity as u64) as usize;
                    let right = rng.below((capacity - left) as u64) as usize;
                    let high = rng.below(2) == 0;
                    assert_eq!(
                        pivots
                            .pivot(0, bar, pivot_source, (left as u32, right as u32), high)
                            .map(f64::to_bits),
                        model_pivot(&model, bar, left, right, high).map(f64::to_bits),
                        "pivot cap {capacity} seed {seed}"
                    );
                    let k = length as usize;
                    match (got_mean, model_mean(&model.mean, k)) {
                        (Some(got), Some(expected)) => {
                            assert!(
                                (got - expected).abs() <= 1e-9 * expected.abs().max(1.0),
                                "mean cap {capacity} seed {seed}: {got} vs {expected}"
                            );
                        }
                        (got, expected) => {
                            assert_eq!(got, expected, "mean cap {capacity} seed {seed}");
                        }
                    }
                    assert_eq!(
                        got_weighted.map(f64::to_bits),
                        model_weighted(&model.weighted, k).map(f64::to_bits),
                        "weighted cap {capacity} seed {seed}"
                    );
                    let pivot = pivots.0[0].as_ref().unwrap();
                    for i in model.pivot.len().saturating_sub(capacity)..model.pivot.len() {
                        assert_eq!(pivot.bars[i % capacity], model.pivot_bars[i]);
                    }
                    for (ring, logical) in [
                        (mean.0[0].as_ref().unwrap(), &model.mean),
                        (weighted.0[0].as_ref().unwrap(), &model.weighted),
                        (pivots.0[0].as_ref().unwrap(), &model.pivot),
                    ] {
                        assert_eq!(ring.observations, logical.len());
                        for k in 0..=capacity.min(logical.len()) {
                            let expected: Vec<u64> = logical[logical.len() - k..]
                                .iter()
                                .map(|v| v.to_bits())
                                .collect();
                            assert_eq!(ring_tail(ring, k), expected, "cap {capacity} seed {seed}");
                        }
                    }
                }
            }
        }
    }

    /// The VM's weighted mean repeats the fixed `ta.wma` kernel; compare it
    /// bit for bit with the public engine, including `na` cells and sums
    /// that overflow to infinity.
    #[test]
    fn weighted_mean_matches_the_engine_wma_bit_for_bit() {
        use pinewasm_ta::{Decl, Engine, Lanes, Layout, State as EngineState, TaFunc};

        struct Flat;
        impl Lanes for Flat {
            fn open(&self, _bar: u32) -> f64 {
                1.0
            }
            fn high(&self, _bar: u32) -> f64 {
                2.0
            }
            fn low(&self, _bar: u32) -> f64 {
                0.5
            }
            fn close(&self, _bar: u32) -> f64 {
                1.5
            }
            fn volume(&self, _bar: u32) -> f64 {
                100.0
            }
            fn time_ms(&self, bar: u32) -> i64 {
                1_577_836_800_000 + i64::from(bar) * 86_400_000
            }
        }

        for length in [1u32, 2, 3, 7, 64] {
            for seed in 0..8u64 {
                let mut rng = Lcg(seed * 104_729 + u64::from(length));
                let decls = [Decl::new(TaFunc::Wma, &[i64::from(length)]).expect("fits")];
                let layout = Layout::plan(&decls);
                let mut engine_states = vec![EngineState::Invalid; 1];
                let mut cells = vec![f64::NAN; layout.cells as usize];
                let mut scratch = vec![f64::NAN; layout.scratch as usize];
                let mut engine = Engine::init(&decls, &mut engine_states, &mut cells, &mut scratch);
                let mut ours = states(128);
                for bar in 0..300u32 {
                    let x = match rng.below(20) {
                        0 => f64::NAN,
                        1 | 2 => 1e308,
                        3 => -1e308,
                        _ => (rng.below(20_000) as f64 - 10_000.0) / 7.0,
                    };
                    let expected = engine
                        .advance(0, [x, f64::NAN, f64::NAN], &Flat, bar)
                        .expect("advanceable")
                        .value;
                    let got = ours.weighted_mean(0, bar as usize, Some(x), length);
                    let expected = (!expected.is_nan()).then_some(expected.to_bits());
                    assert_eq!(
                        got.map(f64::to_bits),
                        expected,
                        "length {length} seed {seed} bar {bar}"
                    );
                }
            }
        }
    }
}
