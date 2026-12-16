//! Snapshot, scramble, restore. After `restore_cells` every captured cell is
//! back at its snapshot value and every other cell keeps what the scramble
//! wrote: `varip` slots (cells and written flags), other ring cells, and
//! other bars of the plot and color series.
use crate::vm_snapshot::{restore_cells, snapshot_cells};

/// Deterministic 64-bit LCG (MMIX multiplier and increment).
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 16
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

type Groups = Vec<Vec<Vec<i64>>>;

#[derive(Clone, Debug, PartialEq)]
struct State {
    slots: Vec<Vec<i64>>,
    written: Vec<bool>,
    plots: Vec<Vec<i64>>,
    plot_colors: Groups,
    visual_colors: Groups,
    fill_colors: Groups,
}

/// A fresh value for every cell, numbered from `start`, and every written
/// flag flipped.
fn scrambled(state: &State, start: i64) -> State {
    let mut next = start;
    let mut fresh = |cells: &[i64]| -> Vec<i64> {
        cells
            .iter()
            .map(|_| {
                next += 1;
                next
            })
            .collect()
    };
    let slots = state.slots.iter().map(|ring| fresh(ring)).collect();
    let plots = state.plots.iter().map(|series| fresh(series)).collect();
    let mut groups = |groups: &Groups| -> Groups {
        groups
            .iter()
            .map(|group| group.iter().map(|series| fresh(series)).collect())
            .collect()
    };
    let plot_colors = groups(&state.plot_colors);
    let visual_colors = groups(&state.visual_colors);
    let fill_colors = groups(&state.fill_colors);
    State {
        slots,
        written: state.written.iter().map(|flag| !flag).collect(),
        plots,
        plot_colors,
        visual_colors,
        fill_colors,
    }
}

fn random_groups(rng: &mut Lcg, bars: usize, counter: &mut i64) -> Groups {
    (0..rng.below(4))
        .map(|_| {
            (0..rng.below(4))
                .map(|_| {
                    (0..bars)
                        .map(|_| {
                            *counter += 1;
                            *counter
                        })
                        .collect()
                })
                .collect()
        })
        .collect()
}

/// `series[bar]` from `before`, every other bar from `after`.
fn expect_bar(before: &[Vec<i64>], after: &[Vec<i64>], bar: usize) -> Vec<Vec<i64>> {
    before
        .iter()
        .zip(after)
        .map(|(b, a)| {
            let mut series = a.clone();
            series[bar] = b[bar];
            series
        })
        .collect()
}

fn expect_groups(before: &Groups, after: &Groups, bar: usize) -> Groups {
    before
        .iter()
        .zip(after)
        .map(|(b, a)| expect_bar(b, a, bar))
        .collect()
}

#[test]
fn restore_puts_back_every_captured_cell_and_only_those() {
    let mut rng = Lcg(0x5A9_0001);
    let mut varip_slots = 0usize;
    let mut colored = 0usize;
    for _ in 0..2_000 {
        let ring = 1usize << rng.below(4);
        let bars = 1 + rng.below(8);
        let mut counter = 0i64;
        let slot_count = rng.below(6);
        let varip: Vec<bool> = (0..slot_count).map(|_| rng.below(3) == 0).collect();
        let slots: Vec<Vec<i64>> = (0..slot_count)
            .map(|_| {
                let len = 1usize << rng.below(ring.trailing_zeros() as usize + 1);
                (0..len)
                    .map(|_| {
                        counter += 1;
                        counter
                    })
                    .collect()
            })
            .collect();
        let written = (0..slot_count).map(|_| rng.below(2) == 0).collect();
        let plots = (0..rng.below(4))
            .map(|_| {
                (0..bars)
                    .map(|_| {
                        counter += 1;
                        counter
                    })
                    .collect()
            })
            .collect();
        let plot_colors = random_groups(&mut rng, bars, &mut counter);
        let visual_colors = random_groups(&mut rng, bars, &mut counter);
        let fill_colors = random_groups(&mut rng, bars, &mut counter);
        let before = State {
            slots,
            written,
            plots,
            plot_colors,
            visual_colors,
            fill_colors,
        };
        let cell = rng.below(ring);
        let bar = rng.below(bars);
        varip_slots += varip.iter().filter(|&&v| v).count();
        colored += usize::from(
            !before.plot_colors.is_empty()
                && !before.visual_colors.is_empty()
                && !before.fill_colors.is_empty(),
        );

        let snap = snapshot_cells(
            &before.slots,
            &before.written,
            &before.plots,
            &before.plot_colors,
            &before.visual_colors,
            &before.fill_colors,
            &varip,
            cell,
            bar,
            &-1,
        );
        let after = scrambled(&before, 1_000_000);
        let mut state = after.clone();
        restore_cells(
            &mut state.slots,
            &mut state.written,
            &mut state.plots,
            &mut state.plot_colors,
            &mut state.visual_colors,
            &mut state.fill_colors,
            &varip,
            cell,
            bar,
            &snap,
        );

        let mut expected = after.clone();
        for (i, &is_varip) in varip.iter().enumerate() {
            if !is_varip {
                // Each slot ring is a power of two no larger than the program
                // ring, so the program cell reduces modulo the slot's length.
                let at = cell % before.slots[i].len();
                expected.slots[i][at] = before.slots[i][at];
                expected.written[i] = before.written[i];
            }
        }
        expected.plots = expect_bar(&before.plots, &after.plots, bar);
        expected.plot_colors = expect_groups(&before.plot_colors, &after.plot_colors, bar);
        expected.visual_colors = expect_groups(&before.visual_colors, &after.visual_colors, bar);
        expected.fill_colors = expect_groups(&before.fill_colors, &after.fill_colors, bar);
        assert_eq!(
            state, expected,
            "ring {ring} cell {cell} bar {bar} varip {varip:?}"
        );
    }
    assert!(varip_slots > 500, "{varip_slots}");
    assert!(colored > 100, "{colored}");
}

/// One fixed case written out cell by cell.
#[test]
fn restore_of_a_two_bar_state_with_every_color_group() {
    let varip = [false, true, false];
    // Program ring of 4; the third slot's ring has 2 cells.
    let mut slots = vec![vec![1, 2, 3, 4], vec![5, 6, 7, 8], vec![9, 10]];
    let mut written = vec![true, false, false];
    let mut plots = vec![vec![11, 12], vec![13, 14]];
    let mut plot_colors = vec![vec![vec![21, 22]], vec![vec![23, 24], vec![25, 26]]];
    let mut visual_colors = vec![vec![vec![31, 32], vec![33, 34]]];
    let mut fill_colors = vec![vec![vec![41, 42]]];
    // Ring cell 3 (slot 2 reads its cell 1), chart bar 1.
    let snap = snapshot_cells(
        &slots,
        &written,
        &plots,
        &plot_colors,
        &visual_colors,
        &fill_colors,
        &varip,
        3,
        1,
        &0,
    );
    assert_eq!(snap.slots.cells, vec![4, 0, 10]);
    assert_eq!(snap.slots.written, vec![true, false, false]);
    assert_eq!(snap.plot_cells, vec![12, 14]);
    assert_eq!(snap.plot_color_cells, vec![vec![22], vec![24, 26]]);
    assert_eq!(snap.visual_color_cells, vec![vec![32, 34]]);
    assert_eq!(snap.fill_color_cells, vec![vec![42]]);

    let negate = |series: &mut Vec<i64>| series.iter_mut().for_each(|v| *v = -*v);
    slots.iter_mut().for_each(negate);
    plots.iter_mut().for_each(negate);
    for groups in [&mut plot_colors, &mut visual_colors, &mut fill_colors] {
        groups.iter_mut().flatten().for_each(negate);
    }
    written = vec![false, true, true];
    restore_cells(
        &mut slots,
        &mut written,
        &mut plots,
        &mut plot_colors,
        &mut visual_colors,
        &mut fill_colors,
        &varip,
        3,
        1,
        &snap,
    );
    assert_eq!(
        slots,
        vec![vec![-1, -2, -3, 4], vec![-5, -6, -7, -8], vec![-9, 10]]
    );
    assert_eq!(written, vec![true, true, false]);
    assert_eq!(plots, vec![vec![-11, 12], vec![-13, 14]]);
    assert_eq!(
        plot_colors,
        vec![vec![vec![-21, 22]], vec![vec![-23, 24], vec![-25, 26]]]
    );
    assert_eq!(visual_colors, vec![vec![vec![-31, 32], vec![-33, 34]]]);
    assert_eq!(fill_colors, vec![vec![vec![-41, 42]]]);
}
