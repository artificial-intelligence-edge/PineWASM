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
    // exit order names its entry, an entry has its id twice, and each order
    // counts the longest id again.
    let entry = 2560 + 2 + 1;
    let exits = 2 * (1536 + 1 + 1);
    let later = 2560 + 1 + 1 + 1;
    let call = later + (1536 + 1 + 1);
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
    // An order with a three-byte id, which it has twice and a trade row can copy.
    let order = 2560 + 2 * 3 + 3;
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
    // A four-byte id, which an order has twice and a trade row can copy.
    let bytes = |orders: usize| orders * (2560 + 2 * 4 + 4);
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
/// costs instructions: one unit for every four of them.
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
        assert_eq!(1_000 - budget, orders / 4, "{orders} waiting orders");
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

/// Order calls that change nothing reserve no memory, so the instruction limit
/// has to stop a loop of them. Each of the 20,000 calls goes through 400 orders.
#[test]
fn a_loop_of_order_calls_that_change_nothing_reaches_the_instruction_limit() {
    let source = source(
        ", pyramiding = 100000",
        "if barstate.isfirst\n    for i = 0 to 399\n        strategy.order(\"O\" + str.tostring(i), strategy.long, 1, limit = 0.01)\n\
         if bar_index == 1\n    for i = 0 to 19999\n        strategy.cancel(\"none\")\n",
    );
    let options = RunOptions {
        max_instructions_per_bar: 1_000_000,
        ..RunOptions::default()
    };
    let outcome = run(&compile(&source), &rising(3), &options);
    // Placing the orders on bar 0 stays under the limit.
    assert_eq!(outcome.bars_executed, 1, "{:?}", outcome.errors);
    assert_eq!(
        outcome.errors[0].kind,
        RuntimeErrorKind::InstructionLimitExceeded
    );
}

/// 1,000 entries with an exit each fit into a part of the instruction limit that
/// leaves room for 5,000 under the default limit: the work of a grid grows with
/// the square of its size.
#[test]
fn a_grid_of_entries_with_exits_stays_under_the_instruction_limit() {
    let options = RunOptions {
        max_instructions_per_bar: RunOptions::default().max_instructions_per_bar / 25,
        ..RunOptions::default()
    };
    // The exits of all entries can also share one id.
    for id in ["\"X\" + n", "\"X\""] {
        let source = source(
            ", pyramiding = 5000, margin_long = 0",
            &format!(
                "if barstate.isfirst\n    for i = 1 to 1000\n        n = str.tostring(i)\n\
                \x20       strategy.entry(\"E\" + n, strategy.long, 1, limit = close * (1 - i * 0.00001))\n\
                \x20       strategy.exit({id}, \"E\" + n, profit = 100 + i)\n"
            ),
        );
        let outcome = run(&compile(&source), &rising(2), &options);
        assert!(outcome.errors.is_empty(), "{id}: {:?}", outcome.errors);
    }
}

/// Each stored exit, open trade and filled entry counts once, and an exit costs
/// four more units for each entry after the first that it can close.
#[test]
fn an_exit_charges_the_trades_it_can_close() {
    let source = source(
        ", pyramiding = 1000, initial_capital = 100000000",
        "if bar_index == 0\n    for n = 0 to 40\n        strategy.order(n < 40 ? \"A\" + str.tostring(n) : \"B\", strategy.long)\n\
         if bar_index < 20\n    strategy.entry(\"B\", strategy.long)\n",
    );
    let session =
        IncrementalSession::new(&compile(&source), &rising(21), &RunOptions::default()).unwrap();
    assert!(session.result().errors.is_empty());
    let mut vm = session.vm;
    // Bar 0 places 41 orders: 40 `A` ids and one `B`. Bars 1 to 19 add a `B`.
    let trades = 40 + 20;
    let charge = |vm: &mut Vm, kind: OrderKind, operands: Vec<Value>| {
        let mut budget = 1_000;
        vm.stack.extend(operands);
        vm.exec_order_operands(kind, 0, &mut budget).unwrap();
        1_000 - budget
    };
    let exit = |id: &str, from: Value| {
        let mut operands = vec![Value::Na; OrderKind::Exit.operand_count() as usize];
        operands[0] = Value::String(id.into());
        operands[1] = from;
        // The stop.
        operands[7] = Value::Float(1.0);
        operands
    };
    let name = |entry: &str| Value::String(entry.into());
    let scan = |vm: &Vm| vm.broker.as_ref().unwrap().order_scan_len();
    assert_eq!(scan(&vm), 2 * trades);
    assert_eq!(
        charge(&mut vm, OrderKind::Exit, exit("X", name("none"))),
        120 / 4
    );
    assert_eq!(
        charge(&mut vm, OrderKind::Exit, exit("X", name("A1"))),
        120 / 4
    );
    // One exit order for `A1`, and the stored exit.
    assert_eq!(
        charge(&mut vm, OrderKind::Exit, exit("X", name("B"))),
        122 / 4 + 19 * 4
    );
    // Twenty exit orders for `B` and the stored exit. That call kept the order
    // for `A1`.
    assert_eq!(
        charge(&mut vm, OrderKind::Exit, exit("X", Value::Na)),
        143 / 4 + 59 * 4
    );
    // An exit order for each entry, and three stored exits. An entry can have an
    // exit with and one without `from_entry`, so each part costs one unit.
    assert_eq!(scan(&vm), 3 * trades + 3);
    assert_eq!(
        charge(&mut vm, OrderKind::Exit, exit("X", name(""))),
        183 + 59 * 4
    );
    // Two orders with new ids wait, and a stored exit names one of them.
    vm.place_order(OrderKind::Order, &entry("C"), 0).unwrap();
    vm.place_order(OrderKind::Order, &entry("D"), 0).unwrap();
    assert_eq!(scan(&vm), 185);
    vm.place_order(OrderKind::Exit, &exit("Y", name("C")), 0)
        .unwrap();
    assert_eq!(scan(&vm), 186);
    assert_eq!(charge(&mut vm, OrderKind::Cancel, vec![name("none")]), 186);
    // The charge comes before the effects.
    vm.stack.extend(exit("Z", Value::Na));
    let error = vm
        .exec_order_operands(OrderKind::Exit, 0, &mut 185)
        .unwrap_err();
    assert_eq!(error.kind, RuntimeErrorKind::InstructionLimitExceeded);
    assert_eq!(scan(&vm), 186);
}

/// A margin call places an order of its own without a reservation. The next
/// order call counts what it left, also when that call is `cancel_all`.
#[test]
fn a_cancel_all_counts_the_order_state_it_finds() {
    let program = compile("strategy(\"B\")\nplot(close)\n");
    let data = data_from_close(&[100.0]);
    for (kind, operands) in [
        (OrderKind::CancelAll, vec![]),
        (OrderKind::Cancel, vec![Value::Na]),
        (OrderKind::Cancel, vec![Value::String("none".into())]),
    ] {
        let mut vm = Vm::new(&program, &data, &RunOptions::default()).unwrap();
        // An order that no call reserved.
        vm.broker.as_mut().unwrap().place_order(
            "L".into(),
            1.0,
            Some(1.0),
            None,
            None,
            crate::broker::OrderMetadata::default(),
        );
        vm.place_order(kind, &operands, 0).unwrap();
        assert_eq!(vm.order_memory_reserved, 2560 + 2 + 1, "{kind:?}");
    }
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
        time_now: None,
        is_bar_close,
        standard_ohlc: None,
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

/// A trailing exit on every bar, over bars with and without prices and along
/// lower bars. After each bar the reservation covers what the broker holds, and
/// a longer run without new trades reserves nothing more.
#[test]
fn a_repeated_trail_reserves_once_over_gaps_and_lower_bars() {
    let body = "if bar_index == 0\n    strategy.entry(\"L\", strategy.long)\n\
                strategy.exit(\"X\", \"L\", trail_points = 1, trail_offset = 1000000)\n";
    for properties in [
        ", use_bar_magnifier = true",
        ", use_bar_magnifier = true, calc_on_every_history_tick = true",
        ", calc_on_order_fills = true",
    ] {
        let program = compile(&source(properties, body));
        let run_over = |bars: usize| {
            let mut data = rising(bars);
            data.timeframe = "1D".into();
            data.time = (0..bars as i64).map(|bar| bar * 86_400_000).collect();
            let mut lower = crate::RequestTimeframeBars::default();
            for bar in 0..bars {
                let hour = |n: i64| data.time[bar] + n * 3_600_000;
                // Down to the low, then up to the high and back.
                let (open, high) = (data.open[bar], data.high[bar]);
                let (low, close) = (data.low[bar], data.close[bar]);
                for (n, prices) in [(0, [open, open, low, low]), (1, [low, high, low, close])] {
                    lower.time.push(hour(n));
                    lower.time_close.push(hour(n + 1));
                    lower.open.push(prices[0]);
                    lower.high.push(prices[1]);
                    lower.low.push(prices[2]);
                    lower.close.push(prices[3]);
                    lower.volume.push(1.0);
                }
                if bar % 5 == 3 {
                    for lane in [
                        &mut data.open,
                        &mut data.high,
                        &mut data.low,
                        &mut data.close,
                    ] {
                        lane[bar] = f64::NAN;
                    }
                }
            }
            data.request_bars.insert("60".into(), lower);
            IncrementalSession::new(&program, &data, &RunOptions::default()).unwrap()
        };
        let mut steady = 0;
        for bars in 1..=40 {
            let session = run_over(bars);
            let result = session.result();
            assert!(result.errors.is_empty(), "{:?}", result.errors);
            let strategy = result.strategy.unwrap();
            if let Some(report) = strategy.bar_magnifier {
                let gaps = (bars as u32 + 1) / 5;
                assert_eq!(
                    (report.bars_magnified, report.bars_not_matching),
                    (bars as u32 - gaps, gaps)
                );
            }
            let broker = session.vm.broker.as_ref().unwrap();
            let held = broker.order_memory_bytes(crate::broker::OrderGrowth::None, 0, 0);
            assert!(
                held <= session.vm.order_memory_reserved,
                "{properties}, {bars}"
            );
            if bars == 10 {
                assert!(broker.position_size() != 0.0);
                steady = session.vm.order_memory_reserved;
            } else if bars > 10 {
                assert_eq!(
                    session.vm.order_memory_reserved, steady,
                    "{properties}, {bars}"
                );
            }
        }
    }
}
