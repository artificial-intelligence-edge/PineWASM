//! Per-seed positions in the deterministic random sequence. The interpreter
//! can rerun the current bar, so record just the keys it touches. Copying the
//! entire map at every bar would be quadratic for a changing series seed.

use crate::{vm_tick, RuntimeError, Vm, DEFAULT_RANDOM_SEED};
use std::collections::HashMap;

#[derive(Clone, Debug, Default)]
struct Counter {
    draws: u64,
    last_bar: Option<usize>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct SeededDraws {
    counters: HashMap<u64, Counter>,
    bar: usize,
    undo: Vec<(u64, u64)>,
}

impl SeededDraws {
    // Logical charge for the key, counter and at most one undo entry. Use
    // the same charge on native and 32-bit WebAssembly targets.
    pub(super) const ENTRY_BYTES: usize = 48;

    pub(super) fn rewind(&mut self, bar: usize) {
        if self.bar != bar {
            return;
        }
        for (key, draws) in self.undo.drain(..) {
            if let Some(counter) = self.counters.get_mut(&key) {
                counter.draws = draws;
                counter.last_bar = None;
            }
        }
    }

    fn next(&mut self, key: u64, bar: usize) -> u64 {
        if self.bar != bar {
            self.bar = bar;
            self.undo.clear();
        }
        let counter = self.counters.entry(key).or_default();
        if counter.last_bar != Some(bar) {
            self.undo.push((key, counter.draws));
            counter.last_bar = Some(bar);
        }
        let (draw, draws) = vm_tick::random_draw(key, counter.draws);
        counter.draws = draws;
        draw
    }
}

impl Vm {
    /// The next draw of a call. `seed` is the call's own argument, `None` when
    /// the call leaves it out. The run seed replaces only the key of an
    /// omitted seed. A call that passes the built-in seed keeps that key and
    /// shares the scalar position with the unseeded calls, with and without a
    /// run seed, so the option moves no position.
    pub(super) fn random_draw(
        &mut self,
        seed: Option<u64>,
        pc: usize,
    ) -> Result<u64, RuntimeError> {
        let key = match seed {
            Some(DEFAULT_RANDOM_SEED) => DEFAULT_RANDOM_SEED,
            Some(key) => {
                if !self.seeded_draws.counters.contains_key(&key) {
                    self.reserve_vm_bytes(SeededDraws::ENTRY_BYTES, pc)?;
                }
                return Ok(self.seeded_draws.next(key, self.bar));
            }
            None => self
                .options
                .random_seed
                .map_or(DEFAULT_RANDOM_SEED, |seed| {
                    u64::from_ne_bytes(seed.to_ne_bytes())
                }),
        };
        let (draw, draws) = vm_tick::random_draw(key, self.random_draws);
        self.random_draws = draws;
        Ok(draw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeded_undo_matches_a_snapshot_of_all_positions() {
        let mut streams = SeededDraws::default();
        let mut expected = HashMap::<u64, u64>::new();
        for bar in 0..500 {
            let before = expected.clone();
            for tick in 0..4 {
                if tick != 0 {
                    streams.rewind(bar);
                    expected.clone_from(&before);
                }
                for i in 0..30 {
                    let key = (vm_tick::splitmix64_at((bar * 4 + tick) as u64, i) % 23).pow(2);
                    let pos = expected.entry(key).or_default();
                    assert_eq!(streams.next(key, bar), vm_tick::splitmix64_at(key, *pos));
                    *pos += 1;
                }
                assert!(streams.undo.len() <= 23);
            }
        }
    }
}
