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
strategy("Recalculate",calc_on_order_fills=true,calc_on_every_tick=true)
if bar_index == 0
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
            (1, "close", CLOSE),
            (1, "condition", CLOSE),
            (1, "update", ALL),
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
