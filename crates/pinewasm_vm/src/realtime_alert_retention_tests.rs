//! Script alerts are observations once fired on a realtime update.
use super::{compile, data_from_close, tick};
use crate::{run, IncrementalSession, RealtimeSim, RunOptions, RunOutcome, RuntimeErrorKind};
use pinewasm_mir::Value;
use pretty_assertions::assert_eq;

const ALL: &str = "alert.freq_all";
const ONCE: &str = "alert.freq_once_per_bar";
const CLOSE: &str = "alert.freq_once_per_bar_close";

fn options() -> RunOptions {
    RunOptions {
        ..RunOptions::default()
    }
}

fn events(out: &RunOutcome) -> Vec<(u32, &str, &str)> {
    out.alerts
        .iter()
        .map(|a| (a.bar, a.message.as_str(), a.freq.as_str()))
        .collect()
}

const INDICATOR: &str = r#"//@version=6
indicator("Fired alerts")
if barstate.isrealtime
    s = str.tostring(close)
    log.info(s)
    alert(s, alert.freq_all)
    alert("first " + s)
    alert("second " + s, alert.freq_once_per_bar)
    alert("closing " + s, alert.freq_once_per_bar_close)
alertcondition(barstate.isrealtime and close > 12, "Above", "condition")
plot(close)
"#;

#[test]
fn fired_alerts_keep_execution_order_and_once_per_site_on_open_ticks() {
    let program = compile(INDICATOR);
    let data = data_from_close(&[10., 11.]);
    let updates = [
        tick(2, 12.5, false),
        tick(2, 13.75, false),
        tick(2, 14., true),
        tick(3, 14., false),
        tick(3, 11., true),
    ];
    let expected = [
        (2, "12.5", ALL),
        (2, "first 12.5", ONCE),
        (2, "second 12.5", ONCE),
        (2, "13.75", ALL),
        (2, "14", ALL),
        (2, "closing 14", CLOSE),
        (2, "condition", CLOSE),
        (3, "14", ALL),
        (3, "first 14", ONCE),
        (3, "second 14", ONCE),
        (3, "11", ALL),
        (3, "closing 11", CLOSE),
    ];
    let mut session = IncrementalSession::new(&program, &data, &options()).unwrap();
    for (update, end) in updates.iter().zip([3, 4, 7, 10, 12]) {
        let out = session.advance(std::slice::from_ref(update));
        assert!(out.errors.is_empty(), "{:?}", out.errors);
        assert_eq!(events(&out), expected[..end]);
        assert_eq!(out.alerts, session.result().alerts);
    }
    let batch = run(
        &program,
        &data,
        &RunOptions {
            realtime: Some(RealtimeSim {
                ticks: updates.to_vec(),
            }),
            ..options()
        },
    );
    assert_eq!(events(&batch), expected);
    assert_eq!(
        batch
            .logs
            .iter()
            .map(|log| log.message.as_str())
            .collect::<Vec<_>>(),
        ["12.5", "13.75", "14", "14", "11"]
    );
    assert_eq!(batch, session.result());
    let mut samples = IncrementalSession::new(&program, &data, &options()).unwrap();
    samples.advance_samples(&updates[..2]).unwrap();
    samples.advance_samples(&updates[2..]).unwrap();
    assert_eq!(samples.result(), batch);
}

#[test]
fn replacing_a_committed_bar_restarts_its_alert_stream_only_once() {
    let program = compile(
        r#"//@version=6
indicator("Replace")
alert(str.tostring(close),alert.freq_all)
alert("once "+str.tostring(close))
plot(close)
"#,
    );
    let data = data_from_close(&[10., 11.]);
    let mut session = IncrementalSession::new(&program, &data, &options()).unwrap();
    let opening = session.advance(&[tick(1, 12., false)]);
    assert_eq!(
        events(&opening),
        [
            (0, "10", ALL),
            (0, "once 10", ONCE),
            (1, "12", ALL),
            (1, "once 12", ONCE)
        ]
    );
    let first = session.advance(&[tick(1, 12., true)]);
    assert_eq!(
        events(&first),
        [
            (0, "10", ALL),
            (0, "once 10", ONCE),
            (1, "12", ALL),
            (1, "once 12", ONCE),
            (1, "12", ALL)
        ]
    );
    let replacement = session.advance(&[tick(1, 13., false), tick(1, 14., true)]);
    assert!(replacement.errors.is_empty(), "{:?}", replacement.errors);
    assert_eq!(
        events(&replacement),
        [
            (0, "10", ALL),
            (0, "once 10", ONCE),
            (1, "13", ALL),
            (1, "once 13", ONCE),
            (1, "14", ALL)
        ]
    );
}

#[test]
fn strategy_fill_recalculations_preserve_alerts_and_do_not_repeat_once_sites() {
    let program = compile(
        r#"//@version=6
strategy("Recalculate",calc_on_order_fills=true,process_orders_on_close=true)
if bar_index == 1
    strategy.entry("L",strategy.long,alert_message="entry")
if barstate.isrealtime
    alert("update",alert.freq_all)
    alert("once")
    alert("close",alert.freq_once_per_bar_close)
alertcondition(barstate.isrealtime, "C", "condition")
plot(strategy.position_size)
"#,
    );
    let data = data_from_close(&[10.]);
    let mut session = IncrementalSession::new(&program, &data, &options()).unwrap();
    let result = session.advance(&[tick(1, 11., true)]);
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert_eq!(
        events(&result),
        [
            (1, "update", ALL),
            (1, "once", ONCE),
            (1, "update", ALL),
            (1, "close", CLOSE),
            (1, "condition", CLOSE),
            (1, "entry", "strategy.order_fill")
        ]
    );
    assert_eq!(result.alerts, session.result().alerts);
}

#[test]
fn a_later_runtime_error_keeps_previously_fired_alerts() {
    let program = compile(
        r#"//@version=6
indicator("Stop")
if barstate.isrealtime
    alert(str.tostring(close),alert.freq_all)
    if close > 12
        runtime.error("stop")
plot(close)
"#,
    );
    let data = data_from_close(&[10.]);
    let mut session = IncrementalSession::new(&program, &data, &options()).unwrap();
    let stopped = session.advance(&[tick(1, 12., false), tick(1, 13., false)]);
    assert_eq!(stopped.errors.len(), 1);
    assert_eq!(stopped.errors[0].message, "stop");
    assert_eq!(events(&stopped), [(1, "12", ALL), (1, "13", ALL)]);
    assert_eq!(
        stopped.alerts,
        session.advance(&[tick(1, 14., true)]).alerts
    );
}

#[test]
fn failed_event_reservations_keep_prior_alerts_and_leave_the_site_unmarked() {
    let program = compile("indicator('Limit')\nplot(close)\n");
    let data = data_from_close(&[1.]);
    let text_bytes = 1 + ONCE.len();
    let event_bytes = std::mem::size_of::<crate::AlertEvent>() + text_bytes;
    for string_limit in [true, false] {
        let mut opts = options();
        if string_limit {
            opts.max_string_bytes_per_run = text_bytes;
        }
        let mut vm = crate::Vm::new(&program, &data, &opts).unwrap();
        vm.realtime_active = true;
        if !string_limit {
            vm.bytes_reserved = opts.max_vm_bytes_per_run - event_bytes;
        }
        let snapshot = vm.snapshot(0);
        let emit = |vm: &mut crate::Vm, pc| {
            vm.stack.push(Value::String("x".into()));
            vm.stack.push(Value::String(ONCE.into()));
            vm.exec_alert(pc)
        };
        emit(&mut vm, 0).unwrap();
        vm.restore(0, &snapshot).unwrap();
        let before = vm.alerts.clone();
        assert_eq!(before.len(), 1);
        emit(&mut vm, 0).unwrap();
        assert_eq!(vm.string_bytes_allocated, text_bytes);
        let error = emit(&mut vm, 1).unwrap_err();
        assert_eq!(
            error.kind,
            if string_limit {
                RuntimeErrorKind::StringLimitExceeded
            } else {
                RuntimeErrorKind::VmMemoryLimitExceeded
            }
        );
        assert_eq!(vm.alerts, before);
        assert!(vm.alert_fired_sites.contains(&0));
        assert!(!vm.alert_fired_sites.contains(&1));
    }
}

/// The close-only script alerts of `out`, with their bars.
fn close_alerts(out: &RunOutcome) -> Vec<(u32, &str)> {
    out.alerts
        .iter()
        .filter(|alert| alert.freq == CLOSE)
        .map(|alert| (alert.bar, alert.message.as_str()))
        .collect()
}

/// Run `source` on bars that close at 10, 11, 12, ... Bars 0 and 1 are
/// history. Each later bar is one closing live tick. The close-only alerts of
/// the live run, of a session and of the same bars as history must be
/// `expected`. Returns the live outcome.
fn check_close_alerts(source: &str, bars: usize, expected: &[(u32, &str)]) -> RunOutcome {
    let program = compile(source);
    let closes: Vec<f64> = (0..bars).map(|bar| 10.0 + bar as f64).collect();
    let ticks: Vec<_> = (2..bars).map(|bar| tick(bar, closes[bar], true)).collect();
    let history = run(&program, &data_from_close(&closes), &options());
    assert!(history.errors.is_empty(), "{:?}", history.errors);
    assert_eq!(close_alerts(&history), expected, "history");

    let data = data_from_close(&closes[..2]);
    let live = run(
        &program,
        &data,
        &RunOptions {
            realtime: Some(RealtimeSim {
                ticks: ticks.clone(),
            }),
            ..options()
        },
    );
    assert!(live.errors.is_empty(), "{:?}", live.errors);
    assert_eq!(close_alerts(&live), expected, "live");

    let mut session = IncrementalSession::new(&program, &data, &options()).unwrap();
    for update in &ticks {
        session.advance(std::slice::from_ref(update));
    }
    assert_eq!(session.result(), live);
    live
}

#[test]
fn a_close_only_alert_has_the_message_of_the_last_calculation() {
    check_close_alerts(
        r#"//@version=6
strategy("s", calc_on_order_fills=true, process_orders_on_close=true)
if bar_index == 2
    strategy.entry("L", strategy.long)
alert("pos " + str.tostring(strategy.position_size), alert.freq_once_per_bar_close)
"#,
        4,
        &[(0, "pos 0"), (1, "pos 0"), (2, "pos 1"), (3, "pos 1")],
    );
}

#[test]
fn a_close_only_alert_that_the_last_calculation_skips_is_not_reported() {
    check_close_alerts(
        r#"//@version=6
strategy("s", calc_on_order_fills=true)
if bar_index == 1
    strategy.entry("L", strategy.long)
if bar_index == 3
    strategy.close_all(immediately=true)
if strategy.position_size > 0
    alert("still long", alert.freq_once_per_bar_close)
"#,
        4,
        &[(2, "still long")],
    );
}

#[test]
fn alertcondition_follows_the_last_calculation_of_the_closing_tick() {
    check_close_alerts(
        r#"//@version=6
strategy("s", calc_on_order_fills=true, process_orders_on_close=true)
if bar_index == 2
    strategy.entry("L", strategy.long)
alertcondition(bar_index > 1 and strategy.position_size == 0, "F", "flat")
alertcondition(strategy.position_size > 0, "L", "long")
"#,
        4,
        &[(2, "long"), (3, "long")],
    );
}

/// The entry of bar 1 fills when bar 2 opens, and an immediate close fills in
/// the calculation at that price. Bar 2 has two fills, and the second one adds
/// a calculation.
#[test]
fn two_fills_on_the_closing_tick_leave_only_the_last_close_alerts() {
    let live = check_close_alerts(
        r#"//@version=6
strategy("s", calc_on_order_fills=true)
if bar_index == 1
    strategy.entry("L", strategy.long)
if bar_index == 2 and strategy.position_size > 0
    strategy.close_all(immediately=true)
closed = strategy.closedtrades
state = str.tostring(strategy.position_size) + "/" + str.tostring(closed)
if bar_index > 1
    alert("all " + state, alert.freq_all)
    alert("close " + state, alert.freq_once_per_bar_close)
    alert("once " + state, alert.freq_once_per_bar)
    if strategy.position_size > 0
        alert("in branch", alert.freq_once_per_bar_close)
alertcondition(bar_index > 1, "C", "condition")
"#,
        4,
        &[
            (2, "close 0/1"),
            (2, "condition"),
            (3, "close 0/1"),
            (3, "condition"),
        ],
    );
    // The alerts of the other frequencies stay, in execution order.
    assert_eq!(
        events(&live),
        [
            (2, "all 1/0", ALL),
            (2, "once 1/0", ONCE),
            (2, "all 0/1", ALL),
            (2, "close 0/1", CLOSE),
            (2, "condition", CLOSE),
            (3, "all 0/1", ALL),
            (3, "close 0/1", CLOSE),
            (3, "once 0/1", ONCE),
            (3, "condition", CLOSE),
        ]
    );
}

#[test]
fn a_close_only_alert_that_only_the_last_calculation_calls_is_reported() {
    check_close_alerts(
        r#"//@version=6
strategy("s", calc_on_order_fills=true, process_orders_on_close=true)
if bar_index == 2
    strategy.entry("L", strategy.long)
if bar_index == 3
    strategy.close("L")
if strategy.position_size > 0
    alert("long", alert.freq_once_per_bar_close)
else if bar_index > 1
    for i = 1 to 3
        alert("flat " + str.tostring(i), alert.freq_once_per_bar_close)
"#,
        5,
        &[(2, "long"), (3, "flat 1"), (4, "flat 1")],
    );
}

const UPDATED: &str = r#"//@version=6
strategy("s", calc_on_order_fills=true, process_orders_on_close=true, calc_on_every_tick=true)
if bar_index == 2
    strategy.entry("L", strategy.long)
state = str.tostring(close) + "/" + str.tostring(strategy.position_size)
if bar_index > 1
    alert("once " + state)
    alert("all " + state, alert.freq_all)
    alert("close " + state, alert.freq_once_per_bar_close)
alertcondition(bar_index > 1 and strategy.position_size == 0, "F", "flat")
alertcondition(bar_index > 1 and strategy.position_size > 0, "L", "long")
"#;

/// Earlier ticks keep their alerts when the closing tick fills an order. Sending
/// the closing tick again fills the order in the close pass, so that tick
/// calculates twice, and gives the alerts of that tick alone.
#[test]
fn an_updated_last_bar_reports_the_close_alerts_of_its_last_calculation() {
    let program = compile(UPDATED);
    let data = data_from_close(&[10., 11.]);
    let mut session = IncrementalSession::new(&program, &data, &options()).unwrap();
    let closed = session.advance(&[tick(2, 12., false), tick(2, 13., true)]);
    assert!(closed.errors.is_empty(), "{:?}", closed.errors);
    assert_eq!(
        events(&closed),
        [
            (2, "once 12/0", ONCE),
            (2, "all 12/0", ALL),
            (2, "all 13/1", ALL),
            (2, "close 13/1", CLOSE),
            (2, "long", CLOSE),
        ]
    );
    let again = [
        (2, "once 13/0", ONCE),
        (2, "all 13/0", ALL),
        (2, "all 13/1", ALL),
        (2, "close 13/1", CLOSE),
        (2, "long", CLOSE),
    ];
    for _ in 0..2 {
        let updated = session.advance(&[tick(2, 13., true)]);
        assert!(updated.errors.is_empty(), "{:?}", updated.errors);
        assert_eq!(events(&updated), again);
    }
    let next = session.advance(&[tick(3, 14., true)]);
    assert_eq!(close_alerts(&next)[2..], [(3, "close 14/1"), (3, "long")]);
}

/// The first calculation of the closing tick reports a close-only alert. The
/// second one stops with an error before that call.
#[test]
fn an_error_in_the_last_calculation_drops_only_the_earlier_close_alert() {
    let source = r#"//@version=6
strategy("s", calc_on_order_fills=true, process_orders_on_close=true)
if bar_index == 2
    strategy.entry("L", strategy.long)
    alert("all", alert.freq_all)
    alert("once")
    if strategy.position_size > 0
        runtime.error("stop")
    alert("close", alert.freq_once_per_bar_close)
"#;
    let program = compile(source);
    let mut session =
        IncrementalSession::new(&program, &data_from_close(&[10., 11.]), &options()).unwrap();
    let live = session.advance(&[tick(2, 12., true)]);
    assert_eq!(live.errors.len(), 1);
    assert_eq!(live.errors[0].message, "stop");
    assert_eq!(
        events(&live),
        [(2, "all", ALL), (2, "once", ONCE), (2, "all", ALL)]
    );
    let history = run(&program, &data_from_close(&[10., 11., 12.]), &options());
    assert_eq!(history.errors.len(), 1);
    assert_eq!(close_alerts(&history), []);
}

/// A removed close-only alert stays charged. Its replacement is charged again,
/// and the other events and sites do not change.
#[test]
fn a_replaced_close_alert_is_charged_again_and_leaves_the_other_alerts() {
    let program = compile("indicator('Charge')\nplot(close)\n");
    let data = data_from_close(&[1.]);
    let mut vm = crate::Vm::new(&program, &data, &options()).unwrap();
    vm.realtime_active = true;
    vm.bar_is_confirmed = true;
    let snapshot = vm.snapshot(0);
    let emit = |vm: &mut crate::Vm, pc, freq: &str| {
        vm.stack.push(Value::String("x".into()));
        vm.stack.push(Value::String(freq.into()));
        vm.exec_alert(pc).unwrap();
    };
    let charge = |freq: &str| {
        let text = 1 + freq.len();
        (text, std::mem::size_of::<crate::AlertEvent>() + text)
    };
    let (once, close) = (charge(ONCE), charge(CLOSE));
    let start = vm.bytes_reserved;
    for calculation in 1..=3 {
        emit(&mut vm, 0, CLOSE);
        emit(&mut vm, 1, ONCE);
        emit(&mut vm, 2, CLOSE);
        emit(&mut vm, 2, CLOSE);
        assert_eq!(vm.alerts.len(), 3);
        assert_eq!(
            vm.string_bytes_allocated,
            once.0 + 2 * calculation * close.0
        );
        assert_eq!(
            vm.bytes_reserved - start,
            once.1 + 2 * calculation * close.1
        );
        vm.restore(0, &snapshot).unwrap();
        assert_eq!(vm.alerts.len(), 1);
        assert_eq!(vm.alerts[0].freq, ONCE);
        assert_eq!(vm.alert_fired_sites, [1].into_iter().collect());
        assert!(vm.closing_alerts.is_empty());
    }
}
