//! Order calls reserve VM memory for the largest state the broker has reached,
//! not once for each call. The sizes of the parts are held in
//! `pinewasm_broker`; the values here are written out by hand from them.
use super::{compile, data_from_close};
use crate::{
    run, IncrementalSession, MarketData, OrderKind, RunOptions, RuntimeErrorKind, Tick, Value, Vm,
};

/// What every order call reserved before, whether it added an order or not.
const OLD_CHARGE_PER_CALL: usize = 4096;

fn source(properties: &str, body: &str) -> String {
    format!("//@version=6\nstrategy(\"S\"{properties})\n{body}plot(close)\n")
}

fn rising(bars: usize) -> MarketData {
    data_from_close(
        &(0..bars)
            .map(|bar| 100.0 + (bar % 50) as f64)
            .collect::<Vec<_>>(),
    )
}

/// The order memory that a run of `source` over `bars` bars reserves.
fn reserved(source: &str, bars: usize) -> usize {
    let session =
        IncrementalSession::new(&compile(source), &rising(bars), &RunOptions::default()).unwrap();
    let result = session.result();
    assert!(result.errors.is_empty(), "{source}: {:?}", result.errors);
    assert_eq!(result.bars_executed as usize, bars, "{source}");
    session.vm.order_memory_reserved
}

const THREE_EXITS: &str = "if bar_index == 0\n    strategy.entry(\"L\", strategy.long)\n\
    strategy.exit(\"A\", \"L\", stop = close * 0.1)\n\
    strategy.exit(\"B\", \"L\", stop = close * 0.2)\n\
    strategy.exit(\"C\", \"L\", stop = close * 0.3)\n";

/// Calls that replace, cancel or repeat reserve the same bytes on a short and
/// on a long run.
#[test]
fn order_calls_that_replace_or_cancel_do_not_add_up() {
    for (properties, body) in [
        ("", THREE_EXITS),
        (
            "",
            "strategy.entry(\"L\", strategy.long, limit = close * 0.5)\nstrategy.exit(\"X\", \"L\", stop = close * 0.4)\n",
        ),
        (
            ", calc_on_every_history_tick = true",
            "strategy.entry(\"L\", strategy.long, limit = close * 0.5)\nstrategy.exit(\"X\", \"L\", stop = close * 0.4)\n",
        ),
        (
            "",
            "strategy.order(\"N\" + str.tostring(bar_index % 90 + 10), strategy.long, limit = close * 0.5)\nstrategy.cancel_all()\n",
        ),
        (
            "",
            "id = \"N\" + str.tostring(bar_index % 90 + 10)\nstrategy.order(id, strategy.long, limit = close * 0.5)\nstrategy.cancel(id)\n",
        ),
        (
            "",
            "strategy.risk.max_position_size(5)\nstrategy.risk.allow_entry_in(strategy.direction.all)\nstrategy.risk.max_drawdown(90, strategy.percent_of_equity, \"stop\")\nstrategy.risk.max_intraday_filled_orders(100)\n",
        ),
        (
            "",
            "strategy.order(\"L\", strategy.long, qty = 0)\nstrategy.exit(\"X\", stop = na(close) ? close : na)\nstrategy.close(\"L\")\nstrategy.close_all()\n",
        ),
    ] {
        let source = source(properties, body);
        let short = reserved(&source, 100);
        assert!((1..32 * 1024).contains(&short), "{source}: {short}");
        assert_eq!(reserved(&source, 2_000), short, "{source}");
    }
    // On bar 0 the third call finds the waiting entry, two stored exits and
    // the one order they can create, and adds an order and a stored exit. Each
    // exit order names its entry, and each order counts the longest id again.
    let entry = 2560 + 1 + 1;
    let exits = 2 * (1536 + 1 + 16);
    let later = 2560 + 1 + 1 + 1;
    let call = later + (1536 + 1 + 16);
    assert_eq!(
        reserved(&source("", THREE_EXITS), 100),
        entry + exits + later + call
    );
}

/// With default limits these runs stopped with `VmMemoryLimitExceeded` before
/// their last bar, although their order book stays small.
#[test]
fn a_long_run_that_only_replaces_orders_finishes_with_default_limits() {
    for (properties, body, bars) in [
        ("", THREE_EXITS, 20_000),
        (
            ", calc_on_every_history_tick = true",
            "strategy.entry(\"L\", strategy.long, limit = close * 0.5)\nstrategy.exit(\"X\", \"L\", stop = close * 0.4)\n",
            8_000,
        ),
    ] {
        let outcome = run(
            &compile(&source(properties, body)),
            &rising(bars),
            &RunOptions::default(),
        );
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        assert_eq!(outcome.bars_executed as usize, bars);
    }
}

/// Orders that really add up reserve no more than the old charge for each
/// call did, so a script that finished before still does.
#[test]
fn growing_order_books_reserve_no_more_than_the_old_charge_per_call() {
    let long_text = "x".repeat(500);
    for (properties, body, calls, bars) in [
        // New exits for one waiting entry.
        (
            "",
            "if bar_index == 0\n    strategy.entry(\"L\", strategy.long, limit = close * 0.001)\nstrategy.exit(\"X\" + str.tostring(bar_index), \"L\", stop = close * 0.0005)\n".to_string(),
            1,
            600,
        ),
        // New exits for every entry, while two orders wait.
        (
            "",
            "if bar_index == 0\n    strategy.entry(\"L\", strategy.long)\nstrategy.order(\"A\", strategy.long, limit = close * 0.001)\nstrategy.order(\"B\", strategy.long, limit = close * 0.001)\nstrategy.exit(\"X\" + str.tostring(bar_index), stop = close * 0.0005)\n".to_string(),
            3,
            600,
        ),
        // New pairs of an order and its exit, all waiting.
        (
            "",
            "n = str.tostring(bar_index)\nstrategy.order(\"L\" + n, strategy.long, limit = close * 0.001)\nstrategy.exit(\"X\" + n, \"L\" + n, stop = close * 0.0005)\n".to_string(),
            2,
            600,
        ),
        // The same with three partial exits for each order.
        (
            "",
            "n = str.tostring(bar_index)\nstrategy.order(\"L\" + n, strategy.long, limit = close * 0.001)\nfor part = 0 to 2\n    strategy.exit(\"X\" + str.tostring(part) + n, \"L\" + n, qty_percent = 30, stop = close * 0.0005)\n".to_string(),
            4,
            300,
        ),
        // New orders with a long alert message.
        (
            "",
            format!("strategy.order(\"L\" + str.tostring(bar_index), strategy.long, limit = close * 0.001, alert_message = \"{long_text}\")\n"),
            1,
            600,
        ),
        // One long message on a late bar.
        (
            "",
            format!("strategy.order(\"L\" + str.tostring(bar_index), strategy.long, limit = close * 0.001, alert_message = bar_index == 590 ? \"{long_text}{long_text}\" : \"m\")\n"),
            1,
            600,
        ),
        // Lots that pile up, each with its own exit.
        (
            ", pyramiding = 1000, initial_capital = 100000000",
            "n = str.tostring(bar_index)\nstrategy.entry(\"L\" + n, strategy.long)\nstrategy.exit(\"X\" + n, \"L\" + n, stop = close * 0.001)\n".to_string(),
            2,
            300,
        ),
        // Lots that pile up under one exit for all of them.
        (
            ", pyramiding = 1000, initial_capital = 100000000",
            "strategy.entry(\"L\", strategy.long)\nstrategy.exit(\"X\", stop = close * 0.001)\n".to_string(),
            2,
            300,
        ),
        // Trades that open and close with comments and messages.
        (
            "",
            "if bar_index % 2 == 0\n    strategy.entry(\"L\", strategy.long, comment = \"in at the open\", alert_message = \"in\")\nelse\n    strategy.close(\"L\", comment = \"out\", alert_message = \"out at the open\")\n".to_string(),
            1,
            1_000,
        ),
        // One reversal per bar.
        (
            "",
            "strategy.entry(\"E\", bar_index % 2 == 0 ? strategy.long : strategy.short)\n".to_string(),
            1,
            1_000,
        ),
    ] {
        let source = source(properties, &body);
        let new = reserved(&source, bars);
        let old = OLD_CHARGE_PER_CALL * calls * bars;
        assert!(new <= old, "{source}: {new} > {old}");
        assert!(new > bars * 1024, "{source}: {new} is too little for {bars} bars");
    }
}

fn entry(id: &str) -> Vec<Value> {
    let mut operands = vec![Value::Na; 10];
    operands[0] = Value::String(id.into());
    operands[1] = Value::String("strategy.long".into());
    operands[3] = Value::Float(1.0);
    operands
}

/// Cancelled orders leave their room for later ones, and do not hand it back:
/// a second book as large as the first adds nothing, and one order more adds
/// one order.
#[test]
fn a_cancelled_book_leaves_its_room_and_no_more() {
    let program = compile("strategy(\"B\")\nplot(close)\n");
    let data = data_from_close(&[100.0]);
    let mut vm = Vm::new(&program, &data, &RunOptions::default()).unwrap();
    let base = vm.bytes_reserved;
    // An order with a three-byte id, which a trade row can copy.
    let order = 2560 + 3 + 3;
    for round in 0..3 {
        for n in 100..200 {
            vm.place_order(OrderKind::Order, &entry(&n.to_string()), 0)
                .unwrap();
        }
        assert_eq!(vm.bytes_reserved - base, 100 * order, "round {round}");
        vm.place_order(OrderKind::CancelAll, &[], 0).unwrap();
    }
    for n in 100..201 {
        vm.place_order(OrderKind::Order, &entry(&n.to_string()), 0)
            .unwrap();
    }
    assert_eq!(vm.bytes_reserved - base, 101 * order);
}

/// A run stops at the order that would pass the limit, before its effects.
#[test]
fn a_book_that_grows_past_the_limit_stops_the_run() {
    let source = source(
        "",
        "strategy.order(\"N\" + str.tostring(bar_index + 100), strategy.long, limit = close * 0.001)\n",
    );
    let program = compile(&source);
    let data = rising(200);
    let base = crate::vm_preallocation_bytes(
        &program,
        &data,
        &RunOptions::default(),
        data.bars(),
        program.history_ring() as usize,
    )
    .unwrap();
    // A four-byte id, which a trade row can copy.
    let bytes = |orders: usize| orders * (2560 + 4 + 4);
    for orders in [1, 10, 100] {
        for (limit, bars) in [
            (base + bytes(orders), orders),
            (base + bytes(orders) - 1, orders - 1),
        ] {
            let outcome = run(
                &program,
                &data,
                &RunOptions {
                    max_vm_bytes_per_run: limit,
                    ..RunOptions::default()
                },
            );
            assert_eq!(
                outcome.bars_executed as usize, bars,
                "{:?}, base {base}",
                outcome.errors
            );
            let error = &outcome.errors[0];
            assert_eq!(error.kind, RuntimeErrorKind::VmMemoryLimitExceeded);
            assert_eq!(error.bar_index, Some(bars as u32));
        }
    }
}

/// An order call goes through the whole book, so with many waiting orders it
/// costs instructions: one unit for every 16 of them.
#[test]
fn an_order_call_charges_the_book_it_goes_through() {
    let program = compile("strategy(\"B\")\nplot(close)\n");
    let data = data_from_close(&[100.0]);
    let mut vm = Vm::new(&program, &data, &RunOptions::default()).unwrap();
    for orders in 0..100u64 {
        let mut budget = 1_000;
        vm.stack.extend(entry(&orders.to_string()));
        vm.exec_order_operands(OrderKind::Order, 0, &mut budget)
            .unwrap();
        assert_eq!(1_000 - budget, orders / 16, "{orders} waiting orders");
    }
    // The charge comes before the effects.
    vm.stack.extend(entry("last"));
    let held = vm.bytes_reserved;
    let error = vm
        .exec_order_operands(OrderKind::Order, 0, &mut 5)
        .unwrap_err();
    assert_eq!(error.kind, RuntimeErrorKind::InstructionLimitExceeded);
    assert_eq!(vm.bytes_reserved, held);
    assert_eq!(vm.broker.as_ref().unwrap().order_scan_len(), 100);
}

/// Live ticks that place the same order again reserve nothing more, and a
/// session reserves what one run over the same bars does.
#[test]
fn live_ticks_that_replace_an_order_reserve_nothing_more() {
    let source = source(
        ", calc_on_every_tick = true",
        "strategy.entry(\"L\", strategy.long, limit = close * 0.5)\nstrategy.exit(\"X\", \"L\", stop = close * 0.4)\n",
    );
    let program = compile(&source);
    let data = rising(10);
    let mut session = IncrementalSession::new(&program, &data, &RunOptions::default()).unwrap();
    let tick = |bar_index: usize, is_bar_close: bool| Tick {
        bar_index,
        open: 100.0,
        high: 100.0,
        low: 100.0,
        close: 100.0,
        volume: 1.0,
        time: data.time_at(bar_index),
        trading_day: None,
        is_bar_close,
    };
    let held = session.vm.order_memory_reserved;
    assert_eq!(held, reserved(&source, 500));
    let first = session.advance(&[tick(10, false)]);
    assert!(first.errors.is_empty(), "{:?}", first.errors);
    let after_first = session.vm.bytes_reserved;
    for _ in 0..100 {
        assert!(session.advance(&[tick(10, false)]).errors.is_empty());
    }
    assert!(session.advance(&[tick(10, true)]).errors.is_empty());
    assert_eq!(session.vm.bytes_reserved, after_first);
    assert_eq!(session.vm.order_memory_reserved, held);
}
