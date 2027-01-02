//! A request for a whole trade closes exactly the open quantity, whatever
//! binary rounding its sizing went through, and a request for less than that
//! still rounds down to the quantity step.
//!
//! Quantities are written as counts of the step (`units`), so every expected
//! value here is integer arithmetic.

use pinewasm_broker::{Broker, BrokerConfig, ExitMetadata, OcaType, OrderMetadata};

const STEPS: [f64; 5] = [1.0, 0.01, 0.0001, 0.00001, 0.00000001];

/// 82.13812111 at a step of 0.00000001: `units * step * 100 / 100` is one
/// representable value below the lot.
const SHORT_UNITS: u64 = 8_213_812_111;

#[derive(Clone, Copy, Debug)]
enum Leg {
    Stop,
    Limit,
    Trail,
}

const LEGS: [Leg; 3] = [Leg::Stop, Leg::Limit, Leg::Trail];

/// `strategy.exit`'s size arguments.
#[derive(Clone, Copy, Debug)]
enum Size {
    /// What the compiler lowers an omitted size to.
    Percent(f64),
    Qty(f64),
    Omitted,
}

struct Run {
    broker: Broker,
    bar: usize,
    step: f64,
    sign: f64,
}

impl Run {
    fn new(step: f64, sign: f64, rule: &str) -> Self {
        let config = BrokerConfig {
            initial_capital: 1e15,
            pyramiding: 20,
            margin_long: 0.0,
            margin_short: 0.0,
            close_entries_rule: rule.into(),
            ..BrokerConfig::default()
        };
        Run {
            broker: Broker::new_with_symbol(&config, 0.01, 1.0, step, "USD"),
            bar: 0,
            step,
            sign,
        }
    }

    /// Run one bar's fills, then `script`, whose orders fill from the next bar.
    fn bar(&mut self, low: f64, high: f64, script: impl FnOnce(&mut Broker)) {
        self.broker.begin_session(self.bar as i64, self.bar, 100.0);
        self.broker.begin_script_execution();
        self.broker
            .process_bar_ticks(self.bar, 100.0, high, low, 100.0)
            .expect("no caps set");
        script(&mut self.broker);
        self.broker
            .finish_bar(self.bar, 100.0)
            .expect("no caps set");
        self.bar += 1;
    }

    fn quiet(&mut self) {
        self.bar(100.0, 100.0, |_| {});
    }

    /// Open one lot per entry at 100. Each has its own bar: a second entry
    /// with the same id on one bar would replace the first.
    fn open(&mut self, lots: &[(&str, u64)]) {
        let (step, sign) = (self.step, self.sign);
        for &(id, units) in lots {
            let qty = Some(units as f64 * step);
            self.bar(100.0, 100.0, |broker| {
                broker.place_entry(id.into(), sign, qty, None, None, OrderMetadata::default());
            });
        }
        self.quiet();
        assert_eq!(self.lots(), lots.len());
    }

    fn exit(&mut self, id: &str, from: Option<&str>, size: Size, leg: Leg) {
        let sign = self.sign;
        self.bar(100.0, 100.0, |broker| {
            place_exit(broker, id, from, size, leg, sign);
        });
    }

    /// A bar that reaches every leg's price, in the leg's own direction only.
    fn trigger(&mut self, leg: Leg) {
        let adverse = matches!(leg, Leg::Stop) == (self.sign > 0.0);
        match leg {
            Leg::Trail => self.bar(80.0, 120.0, |_| {}),
            _ if adverse => self.bar(80.0, 100.0, |_| {}),
            _ => self.bar(100.0, 120.0, |_| {}),
        }
    }

    fn close(&mut self, id: Option<&str>, qty: Option<f64>, percent: Option<f64>) {
        self.bar(100.0, 100.0, |broker| {
            broker.place_close(
                id.map(String::from),
                qty,
                percent,
                OrderMetadata::default(),
                None,
            );
        });
        self.quiet();
    }

    /// `strategy.order` against the position.
    fn order(&mut self, qty: f64) {
        let sign = -self.sign;
        self.bar(100.0, 100.0, |broker| {
            broker.place_order(
                "O".into(),
                sign,
                Some(qty),
                None,
                None,
                OrderMetadata::default(),
            );
        });
        self.quiet();
    }

    /// A `strategy.order` target and stop in one OCA-reduce group.
    fn oca_bracket(&mut self, target: f64, stop: f64) {
        let sign = self.sign;
        self.bar(100.0, 100.0, |broker| {
            for (id, qty, limit, stop) in [
                ("T", target, Some(100.0 + 5.0 * sign), None),
                ("S", stop, None, Some(100.0 - 5.0 * sign)),
            ] {
                let group = OrderMetadata {
                    oca_name: Some("g".into()),
                    oca_type: OcaType::Reduce,
                    ..OrderMetadata::default()
                };
                broker.place_order(id.into(), -sign, Some(qty), limit, stop, group);
            }
        });
    }

    fn lots(&self) -> usize {
        let mut lots = 0;
        while self.broker.trade_view(lots, true).is_some() {
            lots += 1;
        }
        lots
    }

    /// Closed quantities, in fill order.
    fn closed(&self) -> Vec<f64> {
        (0..)
            .map_while(|i| self.broker.trade_view(i, false))
            .map(|trade| trade.size.abs())
            .collect()
    }

    fn closed_units(&self) -> Vec<u64> {
        self.closed().iter().map(|&qty| self.units(qty)).collect()
    }

    fn open_units(&self) -> u64 {
        self.units(self.broker.position_size().abs())
    }

    /// `qty` as a count of steps. Every filled quantity is one, up to the
    /// binary rounding of sums and differences.
    fn units(&self, qty: f64) -> u64 {
        let units = (qty / self.step).round();
        assert!(
            (qty / self.step - units).abs() < 0.01,
            "{qty} is not a whole number of steps of {}",
            self.step
        );
        assert!(units > 0.0 || qty == 0.0, "{qty} is only binary rounding");
        units as u64
    }

    #[track_caller]
    fn assert_flat(&self, context: &str) {
        assert_eq!(self.broker.position_size(), 0.0, "{context}");
        assert_eq!(self.lots(), 0, "{context}");
        // No remainder was closed as a trade of its own.
        self.closed_units();
    }
}

fn place_exit(broker: &mut Broker, id: &str, from: Option<&str>, size: Size, leg: Leg, sign: f64) {
    let (qty, percent) = match size {
        Size::Percent(percent) => (None, Some(percent)),
        Size::Qty(qty) => (Some(qty), None),
        Size::Omitted => (None, None),
    };
    let (limit, stop, trail) = match leg {
        Leg::Stop => (None, Some(100.0 - 5.0 * sign), None),
        Leg::Limit => (Some(100.0 + 5.0 * sign), None, None),
        Leg::Trail => (None, None, Some(100.0 + 5.0 * sign)),
    };
    broker.place_exit(
        id.into(),
        from.map(String::from),
        qty,
        percent,
        None,
        limit,
        None,
        stop,
        trail,
        None,
        trail.map(|_| 100.0),
        ExitMetadata::default(),
    );
}

/// xorshift64*.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) % n
    }

    /// A lot of 1 to 10^11 steps, spread over the magnitudes.
    fn lot(&mut self) -> u64 {
        let digits = self.below(11) as u32 + 1;
        1 + self.below(10u64.pow(digits))
    }
}

fn cases(native: usize) -> usize {
    if cfg!(miri) {
        native.min(8)
    } else {
        native
    }
}

#[test]
fn a_full_exit_closes_the_whole_lot() {
    let step = 0.00000001;
    let qty = SHORT_UNITS as f64 * step;
    assert_eq!(qty, 82.13812111);
    // The request the broker used to take for a partial exit.
    assert!(qty * 100.0 / 100.0 < qty);
    for sign in [1.0, -1.0] {
        for leg in LEGS {
            for size in [Size::Percent(100.0), Size::Qty(qty), Size::Omitted] {
                for from in [Some("E"), None] {
                    let mut run = Run::new(step, sign, "FIFO");
                    run.open(&[("E", SHORT_UNITS)]);
                    run.exit("X", from, size, leg);
                    run.trigger(leg);
                    run.assert_flat(&format!("{sign} {leg:?} {size:?} {from:?}"));
                    assert_eq!(run.closed(), [qty]);
                }
            }
        }
    }
}

#[test]
fn an_exit_placed_with_its_entry_closes_the_whole_lot() {
    // The exit's recipe waits for the entry and is sized when the lot opens.
    let step = 0.00000001;
    for from in [Some("E"), None] {
        let mut run = Run::new(step, 1.0, "FIFO");
        run.bar(100.0, 100.0, |broker| {
            let qty = Some(SHORT_UNITS as f64 * step);
            broker.place_entry("E".into(), 1.0, qty, None, None, OrderMetadata::default());
            place_exit(broker, "X", from, Size::Percent(100.0), Leg::Stop, 1.0);
        });
        run.quiet();
        assert_eq!(run.open_units(), SHORT_UNITS);
        run.trigger(Leg::Stop);
        run.assert_flat(&format!("{from:?}"));
        assert_eq!(run.closed_units(), [SHORT_UNITS]);
    }
}

#[test]
fn a_full_exit_over_several_lots_closes_every_lot() {
    let step = 0.00000001;
    let lots = [
        ("A", SHORT_UNITS),
        ("B", 1_061_006_675),
        ("A", 535_350_711),
        ("C", 7),
    ];
    for rule in ["FIFO", "ANY"] {
        for sign in [1.0, -1.0] {
            for leg in LEGS {
                let mut run = Run::new(step, sign, rule);
                run.open(&lots);
                run.exit("X", None, Size::Percent(100.0), leg);
                run.trigger(leg);
                run.assert_flat(&format!("{rule} {sign} {leg:?}"));
                assert_eq!(run.closed_units(), lots.map(|(_, units)| units));
            }
        }
    }
    // A named exit closes its own trades and leaves the others alone.
    let mut run = Run::new(step, 1.0, "ANY");
    run.open(&lots);
    run.exit("X", Some("A"), Size::Percent(100.0), Leg::Stop);
    run.trigger(Leg::Stop);
    assert_eq!(run.closed_units(), [SHORT_UNITS, 535_350_711]);
    assert_eq!(run.open_units(), 1_061_006_675 + 7);
    assert_eq!(run.lots(), 2);
}

/// A percentage of up to three decimals as an integer ratio, and as the `f64`
/// a script's literal holds.
#[derive(Clone, Copy, Debug)]
struct Percent {
    digits: u64,
    scale: u64,
}

impl Percent {
    fn value(self) -> f64 {
        self.digits as f64 / self.scale as f64
    }

    /// The whole steps in this percentage of `units`, rounded down.
    fn of(self, units: u64) -> u64 {
        let whole = 100 * u128::from(self.scale);
        (u128::from(units) * u128::from(self.digits) / whole) as u64
    }
}

#[test]
fn a_partial_exit_rounds_down_to_the_step() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    for step in STEPS {
        for case in 0..cases(3_000) {
            let scale = 10u64.pow(rng.below(4) as u32);
            let percent = Percent {
                digits: 1 + rng.below(100 * scale - 1),
                scale,
            };
            // Half of the lots divide evenly, so that nothing is rounded away.
            let units = if case % 2 == 0 {
                100 * scale * (1 + rng.below(10_000_000))
            } else {
                2 + rng.below(1_000_000_000_000)
            };
            let want = percent.of(units);
            let leg = LEGS[case % 3];
            let sign = if case % 4 < 2 { 1.0 } else { -1.0 };
            for close in [false, true] {
                let mut run = Run::new(step, sign, "FIFO");
                run.open(&[("E", units)]);
                if close {
                    run.close(Some("E"), None, Some(percent.value()));
                } else {
                    run.exit("X", Some("E"), Size::Percent(percent.value()), leg);
                    run.trigger(leg);
                }
                let context = format!("{percent:?} of {units} at {step}, close: {close}");
                assert_eq!(run.closed_units().iter().sum::<u64>(), want, "{context}");
                assert_eq!(run.open_units(), units - want, "{context}");
            }
        }
    }
    // One step short of the lot is a partial exit, however large the lot.
    for (units, step) in [(SHORT_UNITS, 0.00000001), (1_000_000_000_000_000, 1.0)] {
        let mut run = Run::new(step, 1.0, "FIFO");
        run.open(&[("E", units)]);
        run.exit(
            "X",
            Some("E"),
            Size::Qty((units - 1) as f64 * step),
            Leg::Stop,
        );
        run.trigger(Leg::Stop);
        assert_eq!(run.open_units(), 1);
    }
    // A fraction of a step is not rounded up, even close to the next one.
    for (asked, want) in [(6.999_999, 6), (6.5, 6), (0.999_999, 0)] {
        let mut run = Run::new(1.0, 1.0, "FIFO");
        run.open(&[("E", 7)]);
        run.exit("X", Some("E"), Size::Qty(asked), Leg::Stop);
        run.trigger(Leg::Stop);
        assert_eq!(run.open_units(), 7 - want, "{asked}");
    }
}

/// A script often holds a fraction and passes `100 * fraction`, or what a
/// fraction leaves. The product misses the intended percentage by a few units
/// in the last place, and a percentage such as `100 / 3` is no short decimal.
#[test]
fn a_computed_percentage_closes_the_steps_it_stands_for() {
    let mut rng = Rng(0x3c3c_4d4d_5e5e_6f6f);
    for step in STEPS {
        for case in 0..cases(1_500) {
            let part = 1 + rng.below(99);
            let fraction = part as f64 / 100.0;
            let parts = [3, 6, 7, 9][case % 4];
            let units = 900_900 * parts * (1 + rng.below(100_000));
            for (percent, want) in [
                (fraction * 100.0, units / 100 * part),
                ((1.0 - fraction) * 100.0, units / 100 * (100 - part)),
                (100.0 / parts as f64, units / parts),
            ] {
                let mut run = Run::new(step, 1.0, "FIFO");
                run.open(&[("E", units)]);
                run.exit("X", Some("E"), Size::Percent(percent), Leg::Limit);
                run.trigger(Leg::Limit);
                assert_eq!(run.closed_units(), [want], "{percent} of {units} at {step}");
            }
        }
    }
}

#[test]
fn partial_exits_that_add_up_to_the_lot_leave_nothing() {
    let mut rng = Rng(0x0123_4567_89ab_cdef);
    let splits: [&[u64]; 11] = [
        &[50, 50],
        &[70, 30],
        &[60, 40],
        &[57, 43],
        &[29, 71],
        &[33, 33, 34],
        &[25, 25, 50],
        &[75, 25],
        &[80, 20],
        &[10, 40, 50],
        &[20, 20, 20, 20, 20],
    ];
    for step in STEPS {
        for case in 0..cases(2_200) {
            let split = splits[case % splits.len()];
            // A multiple of 100 steps: every percentage is a whole number of
            // steps, so nothing may be rounded away.
            let units = 100 * (1 + rng.below(100_000_000));
            let sign = if case % 2 == 0 { 1.0 } else { -1.0 };
            for leg in [Leg::Stop, Leg::Limit] {
                let mut run = Run::new(step, sign, "FIFO");
                run.open(&[("E", units)]);
                run.bar(100.0, 100.0, |broker| {
                    for (i, &percent) in split.iter().enumerate() {
                        let size = Size::Percent(percent as f64);
                        place_exit(broker, &format!("X{i}"), Some("E"), size, leg, sign);
                    }
                });
                run.trigger(leg);
                let context = format!("{split:?} of {units} at {step}");
                run.assert_flat(&context);
                let want: Vec<u64> = split.iter().map(|p| units / 100 * p).collect();
                assert_eq!(run.closed_units(), want, "{context}");
            }
        }
    }
    // 3.01419100 at 70 and 30 percent.
    let mut run = Run::new(0.00000001, 1.0, "FIFO");
    run.open(&[("E", 301_419_100)]);
    for (id, percent) in [("X", 70.0), ("Y", 30.0)] {
        run.exit(id, Some("E"), Size::Percent(percent), Leg::Limit);
    }
    run.trigger(Leg::Limit);
    run.assert_flat("70 and 30 percent");
    assert_eq!(run.closed_units(), [210_993_370, 90_425_730]);
    // Percentages that do not divide the lot round down, each on its own.
    let mut run = Run::new(0.00000001, 1.0, "FIFO");
    run.open(&[("E", SHORT_UNITS)]);
    for id in ["X", "Y"] {
        run.exit(id, Some("E"), Size::Percent(50.0), Leg::Stop);
    }
    run.trigger(Leg::Stop);
    assert_eq!(run.closed_units(), [SHORT_UNITS / 2; 2]);
    assert_eq!(run.open_units(), 1);
    // A last exit without a size takes whatever the others left.
    let mut run = Run::new(0.00000001, 1.0, "FIFO");
    run.open(&[("E", SHORT_UNITS)]);
    for (id, percent) in [("X", 50.0), ("Y", 25.0), ("Z", 100.0)] {
        run.exit(id, Some("E"), Size::Percent(percent), Leg::Stop);
    }
    run.trigger(Leg::Stop);
    run.assert_flat("50, 25 and the rest");
}

#[test]
fn a_full_exit_closes_what_a_partial_close_left() {
    let mut rng = Rng(0xdead_beef_cafe_f00d);
    for step in STEPS {
        for case in 0..cases(1_500) {
            let units = 100 * (1 + rng.below(100_000_000));
            let percent = 1 + rng.below(99);
            let first = units / 100 * percent;
            let sign = if case % 2 == 0 { 1.0 } else { -1.0 };
            let left = (units - first) as f64 * step;
            for size in [
                Size::Percent(100.0),
                // Exactly what is left, as a percentage of the initial
                // quantity and as a quantity.
                Size::Percent((100 - percent) as f64),
                Size::Qty(left),
            ] {
                let mut run = Run::new(step, sign, "FIFO");
                run.open(&[("E", units)]);
                run.close(Some("E"), Some(first as f64 * step), None);
                assert_eq!(run.open_units(), units - first);
                run.exit("X", Some("E"), size, Leg::Limit);
                run.trigger(Leg::Limit);
                let context = format!("{percent}% of {units} at {step}, then {size:?}");
                run.assert_flat(&context);
                assert_eq!(run.closed_units(), [first, units - first], "{context}");
            }
        }
    }
}

/// Exits that rest while others fill keep their whole reserved quantity: the
/// lot shrinks by subtraction, which is not exact in binary.
#[test]
fn resting_exits_keep_their_share_while_others_fill() {
    let mut rng = Rng(0x5151_5151_5151_5151);
    for step in STEPS {
        for case in 0..cases(3_000) {
            let parts = [rng.lot(), rng.lot(), rng.lot(), rng.lot()];
            let units = parts.iter().sum();
            // The order in which the market reaches the four targets.
            let mut order = [0, 1, 2, 3];
            for i in (1..4).rev() {
                order.swap(i, rng.below(i as u64 + 1) as usize);
            }
            let place = |broker: &mut Broker, i: usize| {
                // The last one takes the rest.
                let qty = (i < 3).then_some(parts[i] as f64 * step);
                let rank = order.iter().position(|&o| o == i).unwrap();
                broker.place_exit(
                    format!("X{i}"),
                    Some("E".into()),
                    qty,
                    qty.is_none().then_some(100.0),
                    None,
                    Some(101.0 + rank as f64),
                    None,
                    None,
                    None,
                    None,
                    None,
                    ExitMetadata::default(),
                );
            };
            let mut run = Run::new(step, 1.0, "FIFO");
            run.open(&[("E", units)]);
            run.bar(100.0, 100.0, |broker| {
                (0..4).for_each(|i| place(broker, i));
            });
            // A repeated call leaves the others as they are.
            if case % 2 == 0 {
                let again = rng.below(4) as usize;
                run.bar(100.0, 100.0, |broker| place(broker, again));
            }
            if case % 4 == 0 {
                // All on one bar, as the price reaches them.
                run.bar(100.0, 104.0, |_| {});
            } else {
                for rank in 0..4 {
                    run.bar(100.0, 101.0 + rank as f64, |_| {});
                }
            }
            let context = format!("{parts:?} at {step}, reached as {order:?}");
            run.assert_flat(&context);
            let closed = run.closed_units();
            assert_eq!(closed, order.map(|i| parts[i]), "{context}");
        }
    }
}

#[test]
fn close_and_close_all_close_everything_they_name() {
    let mut rng = Rng(0x7777_1234_5678_9abc);
    for step in STEPS {
        for case in 0..cases(1_500) {
            // Lots of very different sizes: a small lot ends with the
            // rounding of the whole sum, not of its own size.
            let lots: Vec<(&str, u64)> = (0..=rng.below(4))
                .map(|i| (["A", "B"][i as usize % 2], rng.lot()))
                .collect();
            let rule = ["FIFO", "ANY"][case % 2];
            let sign = if case % 4 < 2 { 1.0 } else { -1.0 };
            for percent in [None, Some(100.0)] {
                let context = format!("{lots:?} at {step}, {rule}, {percent:?}");
                // With "ANY" the trades of one entry id are listed together.
                let mut listed = lots.clone();
                if rule == "ANY" {
                    listed.sort_by_key(|lot| lot.0);
                }
                let units: Vec<u64> = listed.iter().map(|lot| lot.1).collect();
                let mut run = Run::new(step, sign, rule);
                run.open(&lots);
                run.close(None, None, percent);
                run.assert_flat(&context);
                assert_eq!(run.closed_units(), units, "{context}");

                // By name, one id after the other.
                let mut run = Run::new(step, sign, "ANY");
                run.open(&lots);
                run.close(Some("A"), None, percent);
                let named: Vec<u64> = lots.iter().filter(|l| l.0 == "A").map(|l| l.1).collect();
                assert_eq!(run.closed_units(), named, "{context}");
                run.close(Some("B"), None, percent);
                run.assert_flat(&context);
                assert_eq!(run.closed().len(), lots.len(), "{context}");
            }
        }
    }
}

/// Closing the first lots of a FIFO position exactly must not nibble at the
/// next one.
#[test]
fn closing_whole_lots_leaves_the_next_lot_untouched() {
    let mut rng = Rng(0x2468_ace0_1357_9bdf);
    for step in STEPS {
        for _ in 0..cases(3_000) {
            let lots = [("A", rng.lot()), ("A", rng.lot()), ("B", rng.lot())];
            let mut run = Run::new(step, 1.0, "FIFO");
            run.open(&lots);
            run.close(Some("A"), None, None);
            let context = format!("{lots:?} at {step}");
            assert_eq!(run.closed_units(), [lots[0].1, lots[1].1], "{context}");
            assert_eq!(run.open_units(), lots[2].1, "{context}");
            assert_eq!(run.lots(), 1, "{context}");
        }
    }
}

/// `strategy.order(qty = math.abs(strategy.position_size))` flattens.
#[test]
fn an_order_for_the_position_size_flattens_it() {
    let mut rng = Rng(0x1357_9bdf_0246_8ace);
    for step in STEPS {
        for case in 0..cases(1_500) {
            let units = 100 * (1 + rng.below(100_000_000));
            let percent = 1 + rng.below(99);
            let sign = if case % 2 == 0 { 1.0 } else { -1.0 };
            let mut run = Run::new(step, sign, "FIFO");
            run.open(&[("E", units)]);
            run.close(Some("E"), None, Some(percent as f64));
            run.order(run.broker.position_size().abs());
            run.assert_flat(&format!("{units} at {step} after {percent}%"));
        }
    }
    // One step more reverses by one step; one step less stays open by one.
    for (extra, want) in [(1.0, -1.0), (-1.0, 1.0)] {
        let mut run = Run::new(1.0, 1.0, "FIFO");
        run.open(&[("E", 7)]);
        run.order(7.0 + extra);
        assert_eq!(run.broker.position_size(), want);
    }
}

/// An OCA-reduce group's protective order keeps the exact remainder after a
/// target takes part of the position.
#[test]
fn an_oca_reduced_order_closes_what_the_target_left() {
    let mut rng = Rng(0x0f0f_1e1e_2d2d_3c3c);
    for step in STEPS {
        for _ in 0..cases(3_000) {
            let units = 2 + rng.below(10_000_000_000);
            let target = 1 + rng.below(units - 1);
            let mut run = Run::new(step, 1.0, "FIFO");
            run.open(&[("E", units)]);
            run.oca_bracket(target as f64 * step, units as f64 * step);
            run.bar(100.0, 106.0, |_| {});
            let context = format!("{target} of {units} at {step}");
            assert_eq!(run.open_units(), units - target, "{context}");
            run.bar(94.0, 100.0, |_| {});
            run.assert_flat(&context);
            assert_eq!(run.closed_units(), [target, units - target], "{context}");
        }
    }
}

/// The same bracket when the position is what an earlier partial close left:
/// a target for half of it and a stop for all of it.
#[test]
fn an_oca_bracket_on_a_partly_closed_position_leaves_nothing() {
    let mut rng = Rng(0x1d1d_2e2e_3f3f_4a4a);
    // 0.28587122 at a step of 0.00000001, after 75 percent.
    let fixed = (0.00000001, 28_587_122, 75);
    let random = STEPS
        .into_iter()
        .flat_map(|step| (0..cases(3_000)).map(move |_| step).collect::<Vec<f64>>());
    let random: Vec<(f64, u64, u64)> = random
        .map(|step| (step, 100 + rng.below(10_000_000_000), 1 + rng.below(99)))
        .collect();
    for (case, (step, units, percent)) in [fixed].into_iter().chain(random).enumerate() {
        let sign = if case % 2 == 0 { 1.0 } else { -1.0 };
        let mut run = Run::new(step, sign, "FIFO");
        run.open(&[("E", units)]);
        run.close(Some("E"), None, Some(percent as f64));
        let left = units - units * percent / 100;
        // The size as the broker reports it, or worked out by the script.
        let size = run.broker.position_size().abs();
        let all = if case % 4 < 2 {
            size
        } else {
            units as f64 * step - run.closed()[0]
        };
        run.oca_bracket(size / 2.0, all);
        run.trigger(Leg::Limit);
        run.trigger(Leg::Stop);
        let context = format!("{units} at {step} after {percent}%");
        run.assert_flat(&context);
        let want = [units - left, left / 2, left - left / 2];
        let want: Vec<u64> = want.into_iter().filter(|&units| units > 0).collect();
        assert_eq!(run.closed_units(), want, "{context}");
    }
}

/// The same reduction between two exits: the second one held the rest of the
/// lot, a difference, and loses exactly what the first one filled.
#[test]
fn an_oca_reduced_exit_loses_exactly_what_the_other_filled() {
    let mut rng = Rng(0x4b4b_5a5a_6969_7878);
    for step in STEPS {
        for _ in 0..cases(3_000) {
            let first = rng.lot();
            let rest = first + rng.lot();
            let mut run = Run::new(step, 1.0, "FIFO");
            run.open(&[("E", first + rest)]);
            run.bar(100.0, 100.0, |broker| {
                for (id, qty, limit) in [("X", Some(first), 105.0), ("Y", None, 110.0)] {
                    broker.place_exit(
                        id.into(),
                        Some("E".into()),
                        qty.map(|units| units as f64 * step),
                        None,
                        None,
                        Some(limit),
                        None,
                        None,
                        None,
                        None,
                        None,
                        ExitMetadata {
                            oca_name: Some("g".into()),
                            ..ExitMetadata::default()
                        },
                    );
                }
            });
            run.bar(100.0, 106.0, |_| {});
            run.bar(100.0, 111.0, |_| {});
            let context = format!("{first} then {rest} at {step}");
            assert_eq!(run.closed_units(), [first, rest - first], "{context}");
            assert_eq!(run.open_units(), first, "{context}");
        }
    }
}

#[test]
fn a_full_exit_always_leaves_exactly_zero() {
    let mut rng = Rng(0xfeed_face_0bad_f00d);
    for step in STEPS {
        for case in 0..cases(4_000) {
            let lots: Vec<(&str, u64)> = (0..=rng.below(4))
                .map(|i| (["A", "B", "C", "D"][i as usize], rng.lot()))
                .collect();
            let rule = ["FIFO", "ANY"][case % 2];
            let sign = if case % 4 < 2 { 1.0 } else { -1.0 };
            let leg = LEGS[case % 3];
            let mut run = Run::new(step, sign, rule);
            run.open(&lots);
            // Sometimes after a partial close of the position.
            let partial = rng.below(100);
            if case % 5 == 0 && partial > 0 {
                run.close(None, None, Some(partial as f64));
            }
            run.exit("X", None, Size::Percent(100.0), leg);
            run.trigger(leg);
            run.assert_flat(&format!(
                "{lots:?} at {step}, {rule}, {sign}, {leg:?}, {partial}%"
            ));
        }
    }
}

/// A partial exit over several lots and an exit for the rest that fill on one
/// bar. The last lot can be a single step, which a request that lost a step to
/// rounding leaves open.
#[test]
fn a_partial_and_a_full_exit_on_one_bar_leave_nothing() {
    let mut rng = Rng(0x6d6d_7e7e_1f1f_2a2a);
    let fixed: [(f64, &[u64], f64); 4] = [
        (0.001, &[75_975, 3_165, 1], 98.0),
        (0.00001, &[405_913, 972_552, 1], 65.0),
        (0.1, &[52_826_328, 5_684_472, 1], 98.01),
        (0.00001, &[42, 928, 1], 5.25),
    ];
    let check = |step: f64, lots: &[u64], percent: f64| {
        for sign in [1.0, -1.0] {
            for rule in ["FIFO", "ANY"] {
                for leg in LEGS {
                    let mut run = Run::new(step, sign, rule);
                    let ids = ["A", "B", "C", "D"];
                    let named: Vec<(&str, u64)> =
                        ids.into_iter().zip(lots.iter().copied()).collect();
                    run.open(&named);
                    run.bar(100.0, 100.0, |broker| {
                        for (id, percent) in [("P", percent), ("X", 100.0)] {
                            place_exit(broker, id, None, Size::Percent(percent), leg, sign);
                        }
                    });
                    run.trigger(leg);
                    let context = format!("{percent}% of {lots:?} at {step}, {rule} {leg:?}");
                    run.assert_flat(&context);
                    let closed: u64 = run.closed_units().iter().sum();
                    assert_eq!(closed, lots.iter().sum::<u64>(), "{context}");
                }
            }
        }
    };
    for (step, lots, percent) in fixed {
        check(step, lots, percent);
    }
    for step in STEPS {
        for _ in 0..cases(500) {
            let mut lots: Vec<u64> = (0..=rng.below(3)).map(|_| rng.lot()).collect();
            lots.push(1);
            check(step, &lots, (1 + rng.below(9_999)) as f64 / 100.0);
        }
    }
}

/// An exit or close by quantity takes that many steps, whichever lots it is
/// spread over.
#[test]
fn a_quantity_spread_over_several_lots_closes_exactly_that_many_steps() {
    let mut rng = Rng(0x8a8a_9b9b_0c0c_1d1d);
    let fixed = (0.00000001, named_lots(&[6_290_884, 2_345_637]), 6_441_465);
    let random: Vec<(f64, Lots, u64)> = STEPS
        .into_iter()
        .flat_map(|step| (0..cases(1_500)).map(move |_| step).collect::<Vec<f64>>())
        .map(|step| {
            let lots: Vec<u64> = (0..2 + rng.below(3)).map(|_| rng.lot()).collect();
            let part = 1 + rng.below(lots.iter().sum());
            (step, named_lots(&lots), part)
        })
        .collect();
    for (case, (step, lots, part)) in [fixed].into_iter().chain(random).enumerate() {
        // Oldest first.
        let mut left = part;
        let want: Vec<u64> = lots
            .iter()
            .map(|&(_, units)| {
                let closed = left.min(units);
                left -= closed;
                closed
            })
            .filter(|&closed| closed > 0)
            .collect();
        let total: u64 = lots.iter().map(|lot| lot.1).sum();
        let sign = if case % 2 == 0 { 1.0 } else { -1.0 };
        for close in [false, true] {
            let mut run = Run::new(step, sign, ["FIFO", "ANY"][case / 2 % 2]);
            run.open(&lots);
            let qty = part as f64 * step;
            if close {
                run.close(None, Some(qty), None);
            } else {
                run.exit("X", None, Size::Qty(qty), Leg::Limit);
                run.trigger(Leg::Limit);
            }
            let context = format!("{part} of {lots:?} at {step}, close: {close}");
            assert_eq!(run.closed_units(), want, "{context}");
            assert_eq!(run.open_units(), total - part, "{context}");
        }
    }
}

type Lots = Vec<(&'static str, u64)>;

fn named_lots(units: &[u64]) -> Lots {
    ["A", "B", "C", "D"]
        .into_iter()
        .zip(units.iter().copied())
        .collect()
}

/// Most of a large lot is closed, a small lot is added, and the old rest is
/// closed by quantity: no piece below a step stays behind, whatever the size
/// the lot started with.
#[test]
fn closing_the_rest_of_an_old_lot_leaves_no_piece_below_a_step() {
    let mut rng = Rng(0x7c7c_8d8d_9e9e_afaf);
    for step in STEPS {
        for case in 0..cases(2_000) {
            let old = 100 * (1 + rng.below(1_000_000_000));
            let percent = 90 + rng.below(10);
            let rest = old - old / 100 * percent;
            let new = rng.lot();
            let sign = if case % 2 == 0 { 1.0 } else { -1.0 };
            let mut run = Run::new(step, sign, ["FIFO", "ANY"][case / 2 % 2]);
            run.open(&[("E", old)]);
            run.close(Some("E"), None, Some(percent as f64));
            run.bar(100.0, 100.0, |broker| {
                let qty = Some(new as f64 * step);
                broker.place_entry("N".into(), sign, qty, None, None, OrderMetadata::default());
            });
            run.quiet();
            run.close(None, Some(rest as f64 * step), None);
            let context = format!("{percent}% of {old}, then {new}, at {step}");
            assert_eq!(run.lots(), 1, "{context}");
            assert_eq!(run.open_units(), new, "{context}");
            assert_eq!(run.closed_units(), [old - rest, rest], "{context}");
            run.exit("X", None, Size::Percent(100.0), Leg::Limit);
            run.trigger(Leg::Limit);
            run.assert_flat(&context);
        }
    }
}

/// `strategy.order` for more than the position: the excess opens the other
/// way, in whole steps.
#[test]
fn a_reversing_order_opens_exactly_the_excess() {
    let mut rng = Rng(0x2b2b_3c3c_4d4d_5e5e);
    for step in STEPS {
        for case in 0..cases(3_000) {
            let (position, excess) = (rng.lot(), rng.lot());
            let sign = if case % 2 == 0 { 1.0 } else { -1.0 };
            let mut run = Run::new(step, sign, "FIFO");
            run.open(&[("E", position)]);
            run.order((position + excess) as f64 * step);
            let context = format!("{excess} more than {position} at {step}");
            assert_eq!(run.closed_units(), [position], "{context}");
            assert_eq!(run.open_units(), excess, "{context}");
            assert_eq!(run.broker.position_size().signum(), -sign, "{context}");
        }
    }
}

/// Rounding does not build up with the number of lots or partial fills.
#[test]
fn many_lots_and_many_partial_closes_still_end_at_zero() {
    let mut rng = Rng(0x4e4e_5f5f_6a6a_7b7b);
    for step in STEPS {
        for case in 0..cases(12) {
            let parts: Vec<u64> = (0..if cfg!(miri) { 8 } else { 500 })
                .map(|_| 1 + rng.below(10_000_000_000))
                .collect();
            let total: u64 = parts.iter().sum();
            let config = BrokerConfig {
                pyramiding: 1_000,
                margin_long: 0.0,
                ..BrokerConfig::default()
            };
            let mut run = Run::new(step, 1.0, "FIFO");
            run.broker = Broker::new_with_symbol(&config, 0.01, 1.0, step, "USD");
            if case % 3 == 0 {
                // One lot, closed in 500 parts.
                run.open(&[("E", total)]);
                for (i, &part) in parts.iter().enumerate() {
                    let qty = part as f64 * step;
                    run.exit(&format!("X{i}"), Some("E"), Size::Qty(qty), Leg::Limit);
                    run.trigger(Leg::Limit);
                }
            } else {
                run.open(&parts.iter().map(|&part| ("E", part)).collect::<Vec<_>>());
                assert_eq!(run.open_units(), total);
                if case % 3 == 1 {
                    run.exit("X", None, Size::Percent(100.0), Leg::Limit);
                    run.trigger(Leg::Limit);
                } else {
                    run.order(total as f64 * step);
                }
            }
            run.assert_flat(&format!("500 parts of {total} at {step}"));
            assert_eq!(run.closed_units(), parts);
        }
    }
}

/// Adding equal small lots to a large one rounds the same way every time, so
/// the sum is off by far more than one addition's rounding.
#[test]
fn a_full_exit_of_many_equal_lots_after_a_large_one_leaves_nothing() {
    let step = 0.00000001;
    for small in 1..if cfg!(miri) { 2 } else { 12 } {
        let mut parts = vec![small; if cfg!(miri) { 8 } else { 300 }];
        parts[0] = 10_000_000_000_000;
        let lots: Lots = parts.iter().map(|&units| ("E", units)).collect();
        for full in 0..4 {
            let mut run = Run::new(step, 1.0, "FIFO");
            run.broker = Broker::new_with_symbol(
                &BrokerConfig {
                    initial_capital: 1e15,
                    pyramiding: 1_000,
                    margin_long: 0.0,
                    ..BrokerConfig::default()
                },
                0.01,
                1.0,
                step,
                "USD",
            );
            run.open(&lots);
            match full {
                0 => run.exit("X", None, Size::Percent(100.0), Leg::Limit),
                1 => run.exit("X", Some("E"), Size::Omitted, Leg::Limit),
                2 => run.close(Some("E"), None, Some(100.0)),
                _ => run.order(run.broker.position_size()),
            }
            run.trigger(Leg::Limit);
            run.assert_flat(&format!("{small} steps each, {full}"));
            assert_eq!(run.closed_units(), parts);
        }
    }
}

/// At this scale, adding one small lot in binary repeatedly loses more
/// than a full step in aggregate, even though the count still fits.
#[test]
fn a_large_lot_does_not_hide_smaller_lots_from_a_market_close() {
    let mut parts = [1; 20];
    parts[0] = 1_000_000_000_000_000;
    let total: u64 = parts.iter().sum();
    for sign in [1.0, -1.0] {
        for id in [None, Some("E")] {
            let mut run = Run::new(0.00000001, sign, "ANY");
            let lots: Lots = parts.iter().map(|&units| ("E", units)).collect();
            run.open(&lots);
            assert_eq!(run.broker.position_size(), sign * (total as f64 * run.step));
            run.close(id, None, Some(100.0));
            run.assert_flat("all steps closed");
            assert_eq!(run.closed_units(), parts);
        }
    }
}

/// Rounding in the original position must not turn a genuinely partial
/// request into a full close after most of that position is gone.
#[test]
fn a_fraction_of_the_last_step_stays_open_after_a_large_close() {
    let initial = 1_000_000_000_000_000;
    for step in [1.0, 0.00000001] {
        let mut run = Run::new(step, 1.0, "FIFO");
        run.open(&[("E", initial)]);
        run.close(None, Some((initial - 1) as f64 * step), None);
        assert_eq!(run.open_units(), 1);
        run.close(None, Some(0.75 * step), None);
        assert_eq!(run.open_units(), 1);
        run.exit("X", None, Size::Percent(100.0), Leg::Limit);
        run.trigger(Leg::Limit);
        run.assert_flat("the final full exit closes the remaining step");
    }
}

/// Above 2^51 steps a step count cannot be recovered from its binary value,
/// but a full exit still closes each lot as it is.
#[test]
fn a_full_exit_of_more_steps_than_binary64_separates_closes_every_lot() {
    let mut rng = Rng(0x9a9a_abab_bcbc_cdcd);
    for step in [0.01, 0.00001, 0.00000001] {
        for case in 0..cases(3_000) {
            let lots: Vec<u64> = (0..=rng.below(3))
                .map(|_| (1 << 51) + rng.below(1 << 60))
                .collect();
            let size = [Size::Percent(100.0), Size::Omitted][case % 2];
            let mut run = Run::new(step, 1.0, "FIFO");
            run.open(&named_lots(&lots));
            run.exit("X", None, size, Leg::Limit);
            run.trigger(Leg::Limit);
            let context = format!("{size:?} of {lots:?} at {step}");
            assert_eq!(run.broker.position_size(), 0.0, "{context}");
            assert_eq!(run.closed().len(), lots.len(), "{context}");
            // One lot closed at market.
            let mut run = Run::new(step, 1.0, "FIFO");
            run.open(&[("E", lots[0])]);
            run.close(Some("E"), None, (case % 2 == 0).then_some(100.0));
            assert_eq!(run.broker.position_size(), 0.0, "{context}");
        }
    }
}
