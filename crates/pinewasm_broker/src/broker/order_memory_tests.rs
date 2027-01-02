//! What [`Broker::order_memory_bytes`] counts, and that a caller which reserves
//! only in order calls has always reserved enough.
//!
//! Expected sizes are written out by hand: 2560 for an order, 2048 for a lot,
//! 256 for a filled entry, 96 for an exit that has filled for it, 1536 for an
//! exit recipe or a risk rule, 1536 for a kept row, 128 for a closed trade, 256
//! for an alert, plus texts. A waiting entry has its id twice, for its lot and
//! its filled entry. Each order and each lot also counts the longest text that a
//! row can copy, and each lot and waiting entry the longest risk message.
use super::{Broker, ExitMetadata, OcaType, OrderGrowth, OrderMetadata, RiskUnit};
use crate::BrokerConfig;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::Cell;

fn broker(config: &BrokerConfig) -> Broker {
    let mut broker = Broker::new(config, 0.01);
    broker.begin_script_execution();
    broker
}

fn default_broker() -> Broker {
    broker(&BrokerConfig {
        pyramiding: 100,
        ..BrokerConfig::default()
    })
}

fn now(broker: &Broker) -> usize {
    broker.order_memory_bytes(OrderGrowth::None, 0, 0)
}

/// A buy limit far below the market.
fn wait(broker: &mut Broker, id: &str) {
    broker.place_entry(
        id.into(),
        1.0,
        None,
        Some(1.0),
        None,
        OrderMetadata::default(),
    );
}

fn stop_exit(broker: &mut Broker, id: &str, from: Option<&str>, percent: Option<f64>) {
    broker.place_exit(
        id.into(),
        from.map(Into::into),
        None,
        percent,
        None,
        None,
        None,
        Some(0.5),
        None,
        None,
        None,
        ExitMetadata::default(),
    );
}

/// An exit whose trail is active at once and never stops here.
fn trail_exit(broker: &mut Broker, id: &str) {
    broker.place_exit(
        id.into(),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        Some(90.0),
        None,
        Some(5000.0),
        ExitMetadata::default(),
    );
}

/// Open one lot at 100 with a market order.
fn open_lot(broker: &mut Broker, bar: usize, id: &str) {
    broker.place_order(id.into(), 1.0, None, None, None, OrderMetadata::default());
    assert_eq!(
        broker.process_fills(bar, 100.0, 100.0, 100.0, 100.0, false),
        1
    );
}

fn exit_growth<'a>(id: &'a str, from_entry: Option<&'a str>) -> OrderGrowth<'a> {
    OrderGrowth::Exit { id, from_entry }
}

#[test]
fn a_waiting_order_counts_once_however_often_it_is_replaced() {
    let mut broker = default_broker();
    let place = |broker: &Broker| {
        broker.order_memory_bytes(
            OrderGrowth::Opening {
                id: "A",
                long: true,
            },
            1,
            1,
        )
    };
    let one = 2560 + 2 + 1;
    assert_eq!(now(&broker), 0);
    assert_eq!(place(&broker), one);
    wait(&mut broker, "A");
    assert_eq!(now(&broker), one);
    for _ in 0..5 {
        assert_eq!(place(&broker), 2 * one);
        wait(&mut broker, "A");
        assert_eq!(now(&broker), one);
    }
    wait(&mut broker, "B");
    assert_eq!(now(&broker), 2 * one);
    assert_eq!(
        broker.order_memory_bytes(OrderGrowth::Cancel("A"), 0, 0),
        one
    );
    broker.cancel("A");
    assert_eq!(now(&broker), one);
    broker.cancel_all();
    assert_eq!(now(&broker), 0);
}

#[test]
fn an_exit_counts_its_orders_and_a_stored_recipe_once() {
    let mut broker = default_broker();
    let call = |broker: &Broker, id, from| broker.order_memory_bytes(exit_growth(id, from), 1, 1);
    // Nothing to exit from: the call stores nothing.
    assert_eq!(call(&broker, "X", None), 0);
    assert_eq!(call(&broker, "X", Some("L")), 0);

    // A named exit on one trade: the lot, the filled entry, one order that also
    // names the entry, and the recipe for a later order of that entry.
    open_lot(&mut broker, 0, "L");
    let trade = (2048 + 1 + 1) + (256 + 1);
    let order = 2560 + 1 + 1 + 1;
    let steady = trade + order + (1536 + 1 + 1);
    for _ in 0..10 {
        assert_eq!(call(&broker, "X", Some("L")), steady);
        stop_exit(&mut broker, "X", Some("L"), None);
        assert_eq!(now(&broker), steady);
    }
    assert_eq!(call(&broker, "Y", Some("M")), steady, "no such entry");
    // Without `from_entry` the recipe also waits for later entries.
    broker.cancel("X");
    assert_eq!(now(&broker), trade);
    let every = trade + order + (1536 + 1);
    for _ in 0..10 {
        assert_eq!(call(&broker, "X", None), every);
        assert_eq!(call(&broker, "X", Some("")), every);
        stop_exit(&mut broker, "X", None, None);
        assert_eq!(now(&broker), every);
    }
    // A new entry can receive that exit: one order and one later exit order.
    assert_eq!(
        broker.order_memory_bytes(
            OrderGrowth::Opening {
                id: "M",
                long: true
            },
            1,
            1
        ),
        every + (2560 + 2 + 1) + order
    );
    // A close and a risk rule open nothing, so they add one part each.
    assert_eq!(
        broker.order_memory_bytes(OrderGrowth::Closing, 1, 1),
        every + 2560 + 1 + 1
    );
    assert_eq!(
        broker.order_memory_bytes(OrderGrowth::Risk, 5, 0),
        every + 1536 + 5 + 5
    );
}

#[test]
fn an_exit_that_takes_the_rest_of_an_entry_hides_later_exits() {
    // Three partial exits can each close a part of the waiting entry.
    let mut broker = default_broker();
    wait(&mut broker, "L");
    for id in ["X0", "X1", "X2"] {
        stop_exit(&mut broker, id, Some("L"), Some(30.0));
    }
    let entry = 2560 + 2 + 2;
    let recipe = 1536 + 2 + 1;
    let later = 2560 + 2 + 1 + 2;
    let partial = entry + 3 * recipe + 3 * later;
    assert_eq!(now(&broker), partial);
    assert_eq!(
        broker.order_memory_bytes(exit_growth("X2", Some("L")), 2, 2),
        partial
    );

    // Full exits: the first one takes the whole lot when it opens.
    let mut broker = default_broker();
    wait(&mut broker, "L");
    for n in 0..100 {
        stop_exit(&mut broker, &format!("{n:02}"), Some("L"), None);
        assert_eq!(now(&broker), entry + (n + 1) * recipe + later);
    }
    // Cancelling the first one leaves the next in its place.
    broker.cancel("00");
    assert_eq!(now(&broker), entry + 99 * recipe + later);
    // The fill creates the one exit order that was counted.
    broker.place_order("L".into(), 1.0, None, None, None, OrderMetadata::default());
    broker.process_fills(1, 100.0, 100.0, 100.0, 100.0, false);
    assert_eq!((broker.lots.len(), broker.pending.len()), (1, 1));

    // An exit without a price creates no order, so it hides nothing.
    let mut broker = default_broker();
    wait(&mut broker, "L");
    broker.place_exit(
        "NA".into(),
        Some("L".into()),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        ExitMetadata::default(),
    );
    assert_eq!(now(&broker), entry + recipe);
    stop_exit(&mut broker, "X1", Some("L"), Some(100.0));
    assert_eq!(now(&broker), entry + 2 * recipe + later);
}

/// One exit id for two entries is two exits: a call for one entry replaces and
/// counts only its own.
#[test]
fn one_exit_id_for_two_entries_counts_twice() {
    let recipe = 1536 + 1 + 1;
    let later = 2560 + 1 + 1 + 1;
    let mut broker = default_broker();
    wait(&mut broker, "L");
    wait(&mut broker, "S");
    let entries = 2 * (2560 + 2 + 1);
    for _ in 0..3 {
        for from in ["L", "S"] {
            let call = broker.order_memory_bytes(exit_growth("X", Some(from)), 1, 1);
            stop_exit(&mut broker, "X", Some(from), None);
            assert_eq!(now(&broker), call, "{from}");
        }
        assert_eq!(now(&broker), entries + 2 * (recipe + later));
    }
    let cancelled = broker.order_memory_bytes(OrderGrowth::Cancel("X"), 0, 0);
    assert_eq!(cancelled, entries);

    // The same with open trades. A call for one entry leaves the trail of the
    // other one in place.
    let mut broker = default_broker();
    open_lot(&mut broker, 0, "L");
    open_lot(&mut broker, 0, "S");
    trail_exit(&mut broker, "X");
    broker.process_fills(1, 100.0, 100.0, 100.0, 100.0, false);
    broker.begin_script_execution();
    let steady = 2 * (2048 + 1 + 1 + 256 + 1) + 2 * (2560 + 1 + 1 + 1) + 1536 + 1;
    assert_eq!(now(&broker), steady);
    let call = broker.order_memory_bytes(exit_growth("X", Some("L")), 1, 1);
    assert_eq!(call, steady + recipe + 96 + 1);
    stop_exit(&mut broker, "X", Some("L"), None);
    assert_eq!(now(&broker), call);
    let trails: Vec<_> = broker.pending.iter().map(|o| o.trail_best).collect();
    assert_eq!(trails, [None, Some(100.0)]);
}

/// A waiting entry takes the exits that name it first, and then the others, each
/// kind in the order of the first calls. Of two with one id, the later call
/// counts. The stored calls without a name can also end before the entry fills.
/// Each case lists the calls, then the exit orders of the fill and what the size
/// must cover.
#[test]
fn waiting_exits_count_in_the_order_of_their_first_calls() {
    type Calls<'a> = &'a [(&'a str, bool, Option<f64>)];
    let half = Some(50.0);
    let part = Some(30.0);
    let cases: [(Calls<'_>, usize, usize); 9] = [
        (&[("A", true, half), ("B", false, None)], 2, 2),
        (&[("A", false, None), ("B", true, None)], 1, 1),
        (&[("A", true, None), ("B", false, None)], 1, 1),
        // The named ones first, although the other call was earlier. They leave
        // nothing for it.
        (
            &[("A", false, None), ("B", true, half), ("C", true, half)],
            2,
            3,
        ),
        // A repeated call keeps the place of the first one, which now leaves a
        // part for the next.
        (
            &[("A", true, None), ("B", true, None), ("A", true, half)],
            2,
            2,
        ),
        // The later call with the id "A" is no exit for the whole trade.
        (
            &[
                ("A", false, None),
                ("B", false, part),
                ("C", false, part),
                ("A", true, part),
            ],
            3,
            3,
        ),
        (
            &[
                ("A", true, None),
                ("B", true, part),
                ("C", true, part),
                ("A", false, part),
            ],
            3,
            3,
        ),
        (
            &[("A", false, part), ("B", true, None), ("A", true, part)],
            1,
            1,
        ),
        (
            &[("A", true, part), ("B", true, part), ("A", false, None)],
            2,
            2,
        ),
    ];
    for (calls, created, counted) in cases {
        let mut broker = default_broker();
        let metadata = OrderMetadata::default();
        broker.place_entry("L".into(), 1.0, Some(10.0), Some(1.0), None, metadata);
        for &(id, named, percent) in calls {
            let from = named.then_some("L");
            let reserved = broker.order_memory_bytes(exit_growth(id, from), 1, 1);
            stop_exit(&mut broker, id, from, percent);
            assert!(now(&broker) <= reserved, "{calls:?}");
        }
        let stored: usize =
            broker.persistent_exits.len() * (1536 + 1) + broker.entry_exits.len() * (1536 + 1 + 1);
        assert_eq!(
            now(&broker),
            (2560 + 2 + 1) + stored + counted * (2560 + 1 + 1 + 1),
            "{calls:?}"
        );
        assert_eq!(broker.process_fills(0, 1.0, 1.0, 1.0, 1.0, false), 1);
        assert_eq!(broker.pending.len(), created, "{calls:?}");
    }
}

#[test]
fn a_closed_trade_counts_its_row_sample_texts_and_alert() {
    let mut broker = default_broker();
    open_lot(&mut broker, 0, "L");
    broker.place_exit(
        "X".into(),
        Some("L".into()),
        None,
        None,
        None,
        None,
        None,
        Some(90.0),
        None,
        None,
        None,
        ExitMetadata {
            alert_message: Some("hit".into()),
            ..ExitMetadata::default()
        },
    );
    assert_eq!(
        now(&broker),
        (2048 + 1 + 1)
            + (256 + 1)
            + (2560 + "X".len() + "hit".len() + "L".len() + 1)
            + (1536 + "X".len() + "hit".len() + "L".len())
    );
    assert_eq!(broker.process_fills(1, 100.0, 100.0, 80.0, 80.0, false), 1);
    assert_eq!((broker.trades.len(), broker.lots.len()), (1, 0));
    assert_eq!(now(&broker), 1536 + 128 + 256 + "LX".len() + "hit".len());
}

/// An active trail that a call changes leaves its best price behind until the
/// next script run, and it counts once, however often the call is repeated.
/// The same holds for the reached stop of a stop-limit order.
#[test]
fn a_changed_trail_and_a_reached_stop_count_until_the_next_script_run() {
    let mut broker = default_broker();
    open_lot(&mut broker, 0, "L");
    trail_exit(&mut broker, "XX");
    let steady = (2048 + 1 + 2) + (256 + 1) + (2560 + 2 + 1 + 2) + (1536 + 2);
    let call = |broker: &Broker| broker.order_memory_bytes(exit_growth("XX", None), 2, 2);
    assert_eq!((now(&broker), call(&broker)), (steady, steady));
    broker.process_fills(1, 100.0, 100.0, 100.0, 100.0, false);
    assert_eq!(broker.pending[0].trail_best, Some(100.0));
    for _ in 0..3 {
        broker.begin_script_execution();
        assert_eq!(now(&broker), steady);
        for _ in 0..3 {
            assert_eq!(call(&broker), steady + 96 + 2);
            trail_exit(&mut broker, "XX");
            assert_eq!(broker.pending[0].trail_best, Some(100.0));
            assert_eq!(now(&broker), steady + 96 + 2);
        }
    }
    broker.cancel("XX");
    assert_eq!(now(&broker), 2048 + 1 + 1 + 256 + 1);

    let mut broker = default_broker();
    let stop_limit = |broker: &mut Broker| {
        let metadata = OrderMetadata::default();
        broker.place_order("A".into(), 1.0, None, Some(1.0), Some(50.0), metadata);
    };
    stop_limit(&mut broker);
    broker.process_fills(0, 100.0, 100.0, 100.0, 100.0, false);
    assert!(broker.pending[0].stop_limit_activated);
    for _ in 0..3 {
        broker.begin_script_execution();
        for _ in 0..3 {
            stop_limit(&mut broker);
            assert!(broker.pending[0].stop_limit_activated);
            assert_eq!(now(&broker), 2560 + 2 + 1 + 32);
        }
    }
}

/// A rule that trips without a price keeps its message for the close that
/// waits. The open trade counted that message before, and still does when a
/// call then gives the rule a shorter one.
#[test]
fn a_waiting_risk_close_keeps_its_message_counted() {
    let mut broker = default_broker();
    let message = "m".repeat(1000);
    broker.begin_session(0, 0, 100.0);
    open_lot(&mut broker, 0, "L");
    broker.set_max_cons_loss_days_at_site(1, 1.0, Some(message.clone()));
    let held = (2048 + 1 + 1 + 1000) + (256 + 1) + (1536 + 1000);
    assert_eq!(now(&broker), held);
    broker.finish_bar(0, 90.0).unwrap();
    broker.begin_session(1, 1, f64::NAN);
    assert!(broker.unpriced_close.is_some());
    assert_eq!(now(&broker), held);
    broker.set_max_cons_loss_days_at_site(1, 1.0, Some("s".into()));
    assert_eq!(now(&broker), held - 999);
    broker.process_fills(1, 80.0, 80.0, 80.0, 80.0, false);
    assert_eq!(broker.order_fill_alerts[0].message, message);
    assert_eq!((broker.trades.len(), broker.lots.len()), (1, 0));
    assert!(now(&broker) <= held - 999);
}

/// A `strategy.exit` over many open trades, and a `strategy.cancel` while an
/// exit names many waiting entries, go through the order book a fixed number of
/// times, not once for each trade or entry. A book 16 times as large takes
/// about 16 times as long. It would take 256 times as long with one pass for
/// each part, so the bound leaves much room for a busy machine.
/// It needs a clock, so it runs only with the `std` feature.
#[test]
#[cfg(feature = "std")]
#[cfg_attr(miri, ignore = "measures time")]
fn an_order_call_goes_through_a_large_book_only_a_few_times() {
    let book = |parts: u64| {
        let mut broker = default_broker();
        open_lot(&mut broker, 0, "L");
        let (lot, filled) = (broker.lots[0].clone(), broker.filled_entries[0].clone());
        broker.lots = (0..parts)
            .map(|n| super::Lot {
                id: lot.id + n,
                ..lot.clone()
            })
            .collect();
        broker.filled_entries = (0..parts)
            .map(|n| super::FilledEntry {
                id: filled.id + n,
                ..filled.clone()
            })
            .collect();
        wait(&mut broker, "E");
        let entry = broker.pending[0].clone();
        broker.pending = (0..parts)
            .map(|n| super::PendingOrder {
                id: format!("E{n}"),
                ..entry.clone()
            })
            .collect();
        stop_exit(&mut broker, "N", Some("E7"), None);
        broker
    };
    let time = |parts: u64, call: &dyn Fn(&mut Broker)| {
        let mut broker = book(parts);
        (0..7)
            .map(|_| {
                let start = std::time::Instant::now();
                call(&mut broker);
                start.elapsed()
            })
            .min()
            .unwrap()
    };
    let every: &dyn Fn(&mut Broker) = &|broker| stop_exit(broker, "X", None, None);
    // The trails become active, and later calls continue them.
    let trail: &dyn Fn(&mut Broker) = &|broker| {
        trail_exit(broker, "T");
        for order in &mut broker.pending {
            order.trail_best = order.target_lot.map(|_| 100.0);
        }
    };
    let cancel: &dyn Fn(&mut Broker) = &|broker| broker.cancel("none");
    let size: &dyn Fn(&mut Broker) = &|broker| {
        core::hint::black_box(now(broker));
    };
    for (what, call) in [
        ("exit", every),
        ("trail", trail),
        ("cancel", cancel),
        ("size", size),
    ] {
        let (small, large) = (time(500, call), time(8_000, call));
        assert!(
            large < small * 80,
            "{what}: {small:?} for 500 parts, {large:?} for 8,000"
        );
    }
    // Every trade gets its exit order.
    let mut broker = book(500);
    stop_exit(&mut broker, "X", None, None);
    assert_eq!(broker.pending.len(), 1_000);
}

/// The fill of an entry, and the size of the state, go through the stored exits
/// a fixed number of times, not once for each exit or for each waiting entry.
#[test]
#[cfg(feature = "std")]
#[cfg_attr(miri, ignore = "measures time")]
fn many_waiting_exits_are_gone_through_only_a_few_times() {
    // Half of the exits are for every entry, and half name one entry each.
    let book = |parts: u64| {
        let mut broker = default_broker();
        open_lot(&mut broker, 0, "L");
        wait(&mut broker, "E");
        stop_exit(&mut broker, "X", None, Some(50.0));
        stop_exit(&mut broker, "N", Some("E"), Some(50.0));
        broker.pending.retain(|order| !order.reduce_only);
        let entry = broker.pending[0].clone();
        broker.pending = (0..parts)
            .map(|n| super::PendingOrder {
                id: format!("E{n}"),
                ..entry.clone()
            })
            .collect();
        let (every, named) = (
            broker.persistent_exits[0].clone(),
            broker.entry_exits[0].clone(),
        );
        let recipe =
            |from: &super::ExitRecipe, id: String| super::ExitRecipe { id, ..from.clone() };
        // One id is in both lists, so that the size depends on each entry.
        broker.persistent_exits = (0..parts)
            .map(|n| recipe(&every, format!("X{n}")))
            .collect();
        broker.entry_exits = (0..parts)
            .map(|n| super::ExitRecipe {
                from_entry: Some(format!("E{n}")),
                ..recipe(&named, format!("{}{n}", if n == 0 { "X" } else { "N" }))
            })
            .collect();
        broker
    };
    let time = |parts: u64, call: &dyn Fn(&mut Broker)| {
        (0..5)
            .map(|_| {
                let mut broker = book(parts);
                let start = std::time::Instant::now();
                call(&mut broker);
                start.elapsed()
            })
            .min()
            .unwrap()
    };
    let fill: &dyn Fn(&mut Broker) = &|broker| {
        let lot = broker.lots[0].id;
        // Each exit looks through the waiting orders, so leave only a few.
        while broker.pending.len() > 8 {
            broker.pending.remove(broker.pending.len() - 1);
        }
        broker.attach_waiting_exits(lot, "E7", 1.0);
    };
    let size: &dyn Fn(&mut Broker) = &|broker| {
        core::hint::black_box(now(broker));
    };
    for (what, call) in [("fill", fill), ("size", size)] {
        let (small, large) = (time(500, call), time(8_000, call));
        assert!(
            large < small * 80,
            "{what}: {small:?} for 500 exits, {large:?} for 8,000"
        );
    }
}

/// A closed trade keeps only its sample and texts once its row leaves the
/// window, and a bar that is run again starts from the size at its start.
#[test]
fn eviction_and_a_restored_bar_start_change_the_size_exactly() {
    let mut broker = default_broker();
    let round_trip = |broker: &mut Broker, bar: usize| {
        open_lot(broker, bar, "L");
        broker.place_close(
            None,
            None,
            None,
            OrderMetadata {
                comment: Some("c".into()),
                alert_message: Some("m".into()),
                ..OrderMetadata::default()
            },
            Some((bar, 100.0)),
        );
    };
    // Every trade uses two of the 9,000 kept fills.
    let size = |closed: usize| closed.min(4500) * 1536 + closed * (128 + 2 + 256 + 1);
    let bars = if cfg!(miri) { 3 } else { 4510 };
    for bar in 0..bars {
        round_trip(&mut broker, bar);
        assert_eq!(now(&broker), size(bar + 1), "bar {bar}");
    }
    let checkpoint = broker.bar_start_checkpoint(bars);
    round_trip(&mut broker, bars);
    assert_eq!(now(&broker), size(bars + 1));
    assert!(broker.restore_bar_start(&checkpoint));
    assert_eq!(now(&broker), size(bars));
}

/// The size comes from running totals. It is the one that a scan of every part
/// gives, whatever a call adds, replaces or cancels in a large book.
#[test]
fn the_running_totals_of_a_large_book_match_a_scan() {
    let check = |broker: &Broker| {
        for growth in [
            OrderGrowth::None,
            OrderGrowth::Opening {
                id: "new",
                long: true,
            },
            OrderGrowth::Opening {
                id: "E7",
                long: true,
            },
            OrderGrowth::Opening {
                id: "L",
                long: true,
            },
            OrderGrowth::Closing,
            OrderGrowth::Risk,
            exit_growth("new", None),
            exit_growth("new", Some("E7")),
            exit_growth("X7", Some("E7")),
            exit_growth("X7", Some("E8")),
            exit_growth("X7", None),
            exit_growth("Y", None),
            exit_growth("Z", Some("L")),
            OrderGrowth::Cancel("E7"),
            OrderGrowth::Cancel("X7"),
            OrderGrowth::Cancel("Y"),
        ] {
            assert_eq!(
                broker.order_memory_bytes(growth, 9, 4),
                broker.scan_order_memory(growth, 9, 4),
                "{growth:?}"
            );
        }
    };
    let entries = if cfg!(miri) { 10 } else { 100 };
    let mut broker = default_broker();
    open_lot(&mut broker, 0, "L");
    open_lot(&mut broker, 0, "a longer entry id");
    stop_exit(&mut broker, "Z", Some("L"), None);
    for n in 0..entries {
        wait(&mut broker, &format!("E{n}"));
        let percent = (n % 3 == 0).then_some(40.0);
        stop_exit(
            &mut broker,
            &format!("X{n}"),
            Some(&format!("E{n}")),
            percent,
        );
        stop_exit(&mut broker, &format!("W{n}"), Some(&format!("E{n}")), None);
    }
    check(&broker);
    // Replace an exit, name another entry, turn an entry around, and cancel.
    stop_exit(&mut broker, "X7", Some("E7"), Some(30.0));
    stop_exit(&mut broker, "X6", Some("E5"), Some(30.0));
    check(&broker);
    broker.place_entry(
        "E4".into(),
        -1.0,
        None,
        Some(900.0),
        None,
        OrderMetadata::default(),
    );
    broker.cancel("W3");
    broker.cancel("E2");
    check(&broker);
    // An exit for every entry too, and then without the named ones.
    stop_exit(&mut broker, "Y", None, Some(20.0));
    check(&broker);
    for n in 0..entries {
        broker.cancel(&format!("X{n}"));
        broker.cancel(&format!("W{n}"));
    }
    assert_eq!(broker.entry_exits.len(), 1, "the one of L");
    check(&broker);
    // The entries fill, and each trade gets the exit for every entry.
    broker.process_fills(1, 1.0, 1.0, 1.0, 1.0, false);
    check(&broker);
    broker.cancel_all();
    check(&broker);
}

struct Rng(Cell<u64>);

impl Rng {
    fn below(&self, n: u64) -> u64 {
        let mut state = self.0.get();
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        self.0.set(state);
        state.wrapping_mul(0x2545_f491_4f6c_dd1d) % n
    }

    fn one_in(&self, n: u64) -> bool {
        self.below(n) == 0
    }

    fn some<T>(&self, value: T) -> Option<T> {
        self.one_in(2).then_some(value)
    }

    /// Often nothing, sometimes a text longer than the slack of a unit.
    fn text(&self) -> Option<String> {
        match self.below(6) {
            0 => Some("t".repeat(self.below(40) as usize)),
            1 => Some("long ".repeat(self.below(400) as usize)),
            _ => None,
        }
    }
}

fn len(text: Option<&String>) -> usize {
    text.map_or(0, String::len)
}

/// How often each kind of event happened in the random runs.
#[derive(Debug, Default)]
struct Seen {
    exits_on_a_fill: usize,
    reversals: usize,
    several_lots_closed: usize,
    partial_closes: usize,
    halts_with_an_alert: usize,
    halts_after_an_immediate_close: usize,
    halts_without_a_price: usize,
    changed_trails: usize,
}

/// Place one random order, and check that its reservation covers the result.
fn random_call(broker: &mut Broker, rng: &Rng, price: f64, bar: usize, seen: &mut Seen) {
    const ENTRIES: [&str; 3] = ["L", "Long entry", "S"];
    let level = |rng: &Rng| price + rng.below(9) as f64 - 4.0;
    let blocked = broker.trading_blocked();
    let reserved;
    match rng.below(13) {
        0..=3 => {
            let id = ENTRIES[rng.below(3) as usize].to_string();
            let sign = if rng.one_in(3) { -1.0 } else { 1.0 };
            let qty = rng.some(1.0 + rng.below(5) as f64);
            let limit = rng.some(level(rng));
            let stop = rng.some(level(rng));
            let metadata = OrderMetadata {
                oca_name: rng.some("group".to_string()),
                oca_type: [OcaType::None, OcaType::Cancel, OcaType::Reduce][rng.below(3) as usize],
                comment: rng.text(),
                alert_message: rng.text(),
                disable_alert: rng.one_in(5),
            };
            let row = id.len() + len(metadata.comment.as_ref());
            let text = row + len(metadata.oca_name.as_ref()) + len(metadata.alert_message.as_ref());
            reserved = broker.order_memory_bytes(
                OrderGrowth::Opening {
                    id: &id,
                    long: sign > 0.0,
                },
                text,
                row,
            );
            if rng.one_in(2) {
                broker.place_entry(id, sign, qty, limit, stop, metadata);
            } else {
                broker.place_order(id, sign, qty, limit, stop, metadata);
            }
        }
        4..=7 => {
            let id = format!("X{}", rng.below(4));
            let from = rng.some(ENTRIES[rng.below(3) as usize].to_string());
            let metadata = ExitMetadata {
                oca_name: rng.some("group".to_string()),
                comment: rng.text(),
                comment_profit: rng.text(),
                comment_loss: rng.text(),
                comment_trailing: rng.text(),
                alert_message: rng.text(),
                alert_profit: rng.text(),
                alert_loss: rng.text(),
                alert_trailing: rng.text(),
                disable_alert: rng.one_in(5),
            };
            let row = id.len()
                + len(metadata.comment.as_ref())
                + len(metadata.comment_profit.as_ref())
                + len(metadata.comment_loss.as_ref())
                + len(metadata.comment_trailing.as_ref());
            let text = row
                + len(metadata.oca_name.as_ref())
                + len(metadata.alert_message.as_ref())
                + len(metadata.alert_profit.as_ref())
                + len(metadata.alert_loss.as_ref())
                + len(metadata.alert_trailing.as_ref());
            reserved = broker.order_memory_bytes(exit_growth(&id, from.as_deref()), text, row);
            broker.place_exit(
                id,
                from,
                rng.some(1.0 + rng.below(3) as f64).filter(|_| bar % 2 == 0),
                [None, Some(40.0), Some(100.0), Some(f64::NAN)][rng.below(4) as usize],
                rng.some(rng.below(300) as f64),
                rng.some(level(rng)),
                rng.some(rng.below(300) as f64 - 50.0),
                rng.some(level(rng)),
                rng.some(level(rng)),
                rng.some(rng.below(200) as f64),
                rng.some(rng.below(1000) as f64),
                metadata,
            );
        }
        8 | 9 => {
            let id = rng.some(ENTRIES[rng.below(3) as usize].to_string());
            let metadata = OrderMetadata {
                comment: rng.text(),
                alert_message: rng.text(),
                ..OrderMetadata::default()
            };
            let name = 21 + len(id.as_ref());
            let row = len(id.as_ref()) + len(metadata.comment.as_ref()) + name;
            let text = row + len(id.as_ref()) + len(metadata.alert_message.as_ref());
            reserved = broker.order_memory_bytes(OrderGrowth::Closing, text, row);
            broker.place_close(
                id,
                rng.some(1.0 + rng.below(3) as f64),
                None,
                metadata,
                rng.some((bar, price)),
            );
        }
        10 => {
            let id = format!("X{}", rng.below(4));
            reserved = broker.order_memory_bytes(OrderGrowth::Cancel(&id), 0, 0);
            broker.cancel(&id);
        }
        _ if rng.one_in(3) => {
            reserved = now(broker);
            broker.cancel_all();
        }
        _ => {
            let message = rng.text();
            reserved = broker.order_memory_bytes(OrderGrowth::Risk, len(message.as_ref()), 0);
            match rng.below(6) {
                0 => broker.set_max_position_size_at_site(rng.below(2) as usize, 12.0),
                1 => broker.set_allow_entry_in_at_site(3, [0, 0, 1][rng.below(3) as usize]),
                2 => broker.set_max_intraday_filled_orders_at_site(
                    rng.below(2) as usize,
                    2.0 + rng.below(8) as f64,
                    message,
                ),
                3 => broker.set_max_intraday_loss_at_site(6, 8.0, RiskUnit::Cash, message),
                4 => broker.set_max_drawdown_at_site(7, 200.0, RiskUnit::Cash, message),
                _ => broker.set_max_cons_loss_days_at_site(8, 1.0 + rng.below(3) as f64, message),
            }
        }
    }
    let after = now(broker);
    assert!(after <= reserved, "bar {bar}: {after} > {reserved}");
    seen.changed_trails += usize::from(!broker.replaced_trails.is_empty());
    seen.halts_after_an_immediate_close += usize::from(!blocked && broker.trading_blocked());
}

/// Every order call reserves enough for the state it leaves, and no fill,
/// session change or risk halt that follows needs more, also when prices are
/// missing. Margin calls are off: they place an order of their own.
#[test]
fn order_memory_never_grows_without_an_order_call() {
    let (runs, bars) = if cfg!(miri) { (4, 15) } else { (1000, 100) };
    let mut seen = Seen::default();
    for run in 0..runs {
        let rng = Rng(Cell::new(0x9e37_79b9_7f4a_7c15 ^ (run + 1)));
        let mut broker = broker(&BrokerConfig {
            pyramiding: 1 + rng.below(6) as u32,
            close_entries_rule: ["FIFO", "ANY"][rng.below(2) as usize].into(),
            process_orders_on_close: rng.one_in(2),
            margin_long: 0.0,
            margin_short: 0.0,
            default_qty_value: 4.0,
            ..BrokerConfig::default()
        });
        let mut close = 100.0;
        for bar in 0..bars {
            let mut size = now(&broker);
            let mut check = |broker: &Broker, what: &str| {
                let after = now(broker);
                assert!(
                    after <= size,
                    "run {run}, bar {bar}, {what}: {after} > {size}"
                );
                size = after;
            };
            // Some bars have no price, and some miss one of them.
            let gap = rng.one_in(4);
            let vertices = [0; 4].map(|_| {
                let price = close + rng.below(11) as f64 - 5.0;
                if gap || rng.one_in(10) {
                    f64::NAN
                } else {
                    price
                }
            });
            let waited = broker.unpriced_close.is_some();
            broker.begin_session(bar as i64 / 5, bar, vertices[0]);
            check(&broker, "session");
            seen.halts_without_a_price += usize::from(!waited && broker.unpriced_close.is_some());
            let mut previous = vertices[0];
            for price in vertices {
                let (lots, trades, orders, sign, alerts, blocked) = (
                    broker.lots.len(),
                    broker.trades.len(),
                    broker.pending.len(),
                    broker.position_sign(),
                    broker.order_fill_alerts.len(),
                    broker.trading_blocked(),
                );
                let fills = broker.process_fills(
                    bar,
                    previous,
                    previous.max(price),
                    previous.min(price),
                    price,
                    false,
                );
                check(&broker, "fills");
                let closed = broker.trades.len() - trades;
                seen.exits_on_a_fill += usize::from(broker.pending.len() + fills > orders);
                seen.reversals += usize::from(sign * broker.position_sign() < 0.0);
                seen.several_lots_closed += usize::from(fills == 1 && closed > 1);
                seen.partial_closes +=
                    usize::from(fills == 1 && closed == 1 && broker.lots.len() == lots);
                seen.halts_with_an_alert += usize::from(
                    !blocked
                        && broker.trading_blocked()
                        && broker.order_fill_alerts.len() > alerts + 1,
                );
                broker.observe_market(bar, price, price, price, price);
                check(&broker, "mark");
                if price.is_finite() {
                    previous = price;
                }
            }
            if previous.is_finite() {
                close = previous;
            }
            broker.capture_script_snapshot(bar);
            broker.begin_script_execution();
            for _ in 0..rng.below(5) {
                random_call(&mut broker, &rng, close, bar, &mut seen);
            }
            size = now(&broker);
            broker.finish_bar(bar, vertices[3]).expect("no caps");
            let after = now(&broker);
            assert!(after <= size, "run {run}, bar {bar}, close pass");
        }
    }
    if !cfg!(miri) {
        let counts: Vec<usize> = [
            seen.exits_on_a_fill,
            seen.reversals,
            seen.several_lots_closed,
            seen.partial_closes,
            seen.halts_with_an_alert,
            seen.halts_after_an_immediate_close,
            seen.halts_without_a_price,
            seen.changed_trails,
        ]
        .into();
        assert!(counts.iter().all(|count| *count >= 20), "{seen:?}");
    }
}
