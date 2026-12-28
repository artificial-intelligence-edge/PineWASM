//! The program's rows for TA parameters that follow inputs, found by the call
//! that each belongs to.

use pinewasm_hir::{TaInputBinding, TaInputFormula, TaInputTarget};
use std::collections::HashMap;

/// A row that belongs to one TA parameter.
pub(crate) trait TaRow {
    fn target(&self) -> TaInputTarget;
}

impl TaRow for TaInputBinding {
    fn target(&self) -> TaInputTarget {
        self.target
    }
}

impl TaRow for TaInputFormula {
    fn target(&self) -> TaInputTarget {
        self.target
    }
}

/// Rows in the order of their calls.
///
/// A request looks for the row of a call each time it expands that call. That
/// is up to millions of times in a script, which can have thousands of rows, so
/// a row is found by its target and not by a search.
pub(crate) struct TaInputRows<T> {
    rows: Vec<T>,
    /// The place of the first row of each target.
    places: HashMap<TaInputTarget, usize>,
}

impl<T> Default for TaInputRows<T> {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            places: HashMap::new(),
        }
    }
}

impl<T> std::ops::Deref for TaInputRows<T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        &self.rows
    }
}

impl<T: TaRow> TaInputRows<T> {
    pub(crate) fn push(&mut self, row: T) {
        self.places.entry(row.target()).or_insert(self.rows.len());
        self.rows.push(row);
    }

    pub(crate) fn find(&self, target: TaInputTarget) -> Option<&T> {
        self.places.get(&target).map(|place| &self.rows[*place])
    }

    /// Take back all rows but the first `len`.
    pub(crate) fn truncate(&mut self, len: usize) {
        self.take_from(len);
    }

    /// Drop the rows from `start` on that `keep` does not accept.
    pub(crate) fn retain_from(&mut self, start: usize, keep: impl Fn(TaInputTarget) -> bool) {
        let first = self.rows[start..]
            .iter()
            .position(|row| !keep(row.target()));
        if let Some(first) = first {
            let later = self.take_from(start + first);
            for row in later.into_iter().filter(|row| keep(row.target())) {
                self.push(row);
            }
        }
    }

    fn take_from(&mut self, start: usize) -> Vec<T> {
        let taken = self.rows.split_off(start.min(self.rows.len()));
        for row in &taken {
            let place = self.places.get(&row.target());
            if place.is_some_and(|place| *place >= start) {
                self.places.remove(&row.target());
            }
        }
        taken
    }

    pub(crate) fn into_rows(self) -> Vec<T> {
        self.rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(state: u32, input: u32) -> TaInputBinding {
        TaInputBinding {
            input,
            negated: false,
            validate_on_call: false,
            target: TaInputTarget::State { state, param: 0 },
        }
    }

    /// Whatever is taken back or dropped, a row is found where a search from the
    /// front would find it.
    #[test]
    fn a_row_is_found_after_others_are_taken_back() {
        let check = |rows: &TaInputRows<TaInputBinding>, inputs: &[u32]| {
            let found: Vec<u32> = rows.iter().map(|row| row.input).collect();
            assert_eq!(found, inputs);
            for state in 0..10 {
                let target = TaInputTarget::State { state, param: 0 };
                let first = rows.iter().find(|row| row.target == target);
                assert_eq!(rows.find(target), first, "state {state}");
            }
        };
        let mut rows = TaInputRows::default();
        for state in 0..6 {
            rows.push(row(state, state));
        }
        // A second row of a target does not hide the first one.
        rows.push(row(2, 6));
        check(&rows, &[0, 1, 2, 3, 4, 5, 6]);
        rows.retain_from(3, |target| {
            target != TaInputTarget::State { state: 4, param: 0 }
        });
        check(&rows, &[0, 1, 2, 3, 5, 6]);
        // Rows before the start stay, whatever `keep` says about them.
        rows.retain_from(5, |_| false);
        check(&rows, &[0, 1, 2, 3, 5]);
        rows.truncate(2);
        check(&rows, &[0, 1]);
        rows.push(row(4, 7));
        rows.truncate(9);
        check(&rows, &[0, 1, 7]);
        rows.retain_from(0, |_| false);
        check(&rows, &[]);
    }
}
