use super::{compile, data_from_close, floats, run};
use crate::{IncrementalSession, MarketData, RunOptions, RunOutcome, Tick};

const HOUR: i64 = 3_600_000;
const MONDAY: i64 = 19_723 * 24 * HOUR; // 2024-01-01 00:00 UTC
fn hourly(hours: &[i64], schedule: &str) -> MarketData {
    let mut feed = data_from_close(&vec![10.; hours.len()]);
    feed.timeframe = "60".into();
    feed.time = hours.iter().map(|hour| MONDAY + hour * HOUR).collect();
    feed.syminfo.session_hours = schedule.into();
    feed
}

const EXTENDED: &str = r#"//@version=6
indicator("Trading periods")
plot(session.ismarket ? 1 : 0)
plot(session.ispremarket ? 1 : 0)
plot(session.ispostmarket ? 1 : 0)
plot(session.isfirstbar ? 1 : 0)
plot(session.islastbar ? 1 : 0)
plot(session.isfirstbar_regular ? 1 : 0)
plot(session.islastbar_regular ? 1 : 0)
plot(session.ismarket[1] ? 1 : 0)
plot(session.islastbar_regular[1] ? 1 : 0)
"#;

fn extended_hours(hours: &[i64]) -> MarketData {
    let mut data = hourly(hours, "");
    data.syminfo = serde_json::from_value(serde_json::json!({
        "session": "extended",
        "session_hours": "0400-2000:23456",
        "regular_session_hours": "0930-1600:23456"
    }))
    .unwrap();
    data
}

fn check_sessions(out: &RunOutcome, rows: [&str; 7]) {
    assert!(out.errors.is_empty(), "{:?}", out.errors);
    assert_eq!(out.plots.len(), 9);
    for (plot, row) in rows.iter().enumerate() {
        let expected: Vec<_> = row.bytes().map(|b| Some(f64::from(b - b'0'))).collect();
        assert_eq!(floats(&out.plots[plot].values), expected, "plot {plot}");
        if !expected.is_empty() && matches!(plot, 0 | 6) {
            let history = floats(&out.plots[if plot == 0 { 7 } else { 8 }].values);
            assert_eq!(
                &history[1..],
                &expected[..expected.len() - 1],
                "history of {plot}"
            );
        }
    }
}

#[test]
fn extended_hours_separate_the_regular_and_full_trading_day() {
    // A gap skips the regular open and an entire final hour on the second day.
    let mut data = extended_hours(&[4, 9, 10, 15, 16, 19, 29, 35, 38, 41]);
    data.time[1] += HOUR / 2;
    check_sessions(
        &run(&compile(EXTENDED), &data, &RunOptions::default()),
        [
            "0111000110",
            "1000001000",
            "0000110001",
            "1000001000",
            "0000010000",
            "0100000100",
            "0001000000",
        ],
    );
}

#[test]
fn extended_hours_observe_exchange_time_history_and_realtime_ticks() {
    let mut data = extended_hours(&[13, 15, 20]);
    data.syminfo.timezone = "America/New_York".into();
    let p = compile(EXTENDED);
    let options = RunOptions::default();
    check_sessions(
        &run(&p, &data, &options),
        ["011", "100", "000", "100", "000", "010", "001"],
    );
    let mut session = IncrementalSession::new(&p, &data, &options).unwrap();
    for is_bar_close in [false, true] {
        let result = session.advance(&[Tick {
            bar_index: 3,
            open: 10.,
            high: 10.,
            low: 10.,
            close: 10.,
            volume: 1.,
            time: MONDAY + 24 * HOUR,
            trading_day: None,
            is_bar_close,
        }]);
        check_sessions(
            &result,
            ["0110", "1000", "0001", "1000", "0001", "0100", "0010"],
        );
    }
}

#[test]
fn extended_hours_daily_bars_and_legacy_names_do_not_imply_extended_trading() {
    let mut daily = extended_hours(&[0, 24]);
    daily.timeframe = "1D".into();
    let p = compile(EXTENDED);
    check_sessions(
        &run(&p, &daily, &RunOptions::default()),
        ["11", "00", "00", "11", "11", "11", "11"],
    );
    let mut legacy = hourly(&[4, 19], "0400-2000:23456");
    legacy.syminfo.session = "extended".into();
    check_sessions(
        &run(&p, &legacy, &RunOptions::default()),
        ["11", "00", "00", "10", "01", "10", "01"],
    );
}

#[test]
fn extended_hours_reject_missing_times_and_inconsistent_calendars() {
    let original = extended_hours(&[10, 11]);
    let invalid = |data: MarketData| {
        let error = data.validate().unwrap_err();
        assert_eq!(error.kind, crate::RuntimeErrorKind::MalformedMarketData);
        assert!(error.message.contains("regular_session_hours"), "{error:?}");
    };
    for hours in [
        "invalid",
        "24x7",
        "2100-0700",
        "0100-1600:23456",
        "0900-1600:2345",
        "0900-1200,1300-1600:23456",
        "0930-2100:23456",
    ] {
        let mut data = original.clone();
        data.syminfo.regular_session_hours = hours.into();
        invalid(data);
    }
    let mut data = original.clone();
    data.time.clear();
    invalid(data);
    let mut data = original;
    data.syminfo.session_hours.clear();
    invalid(data);
}

#[test]
fn extended_hours_use_the_offset_at_each_open_and_a_host_early_close() {
    // Friday March 8 and Monday March 11 straddle New York's spring clock change.
    // The same UTC hour is premarket on Friday and regular on Monday.
    let mut data = extended_hours(&[67 * 24 + 14, 67 * 24 + 15, 70 * 24 + 14, 70 * 24 + 16]);
    data.time_close = data.time.iter().map(|t| t + HOUR).collect();
    data.syminfo.timezone = "America/New_York".into();
    data.request_time_close.insert(
        "D".into(),
        [68 * 24 + 1, 68 * 24 + 1, 70 * 24 + 17, 70 * 24 + 17]
            .map(|h| MONDAY + h * HOUR)
            .into(),
    );
    check_sessions(
        &run(&compile(EXTENDED), &data, &RunOptions::default()),
        ["0111", "1000", "0000", "1010", "0001", "0110", "0001"],
    );
}

#[test]
fn extended_hours_are_optional_on_the_wire_and_count_toward_memory() {
    let mut data = extended_hours(&[4, 10, 15, 19]);
    let program = compile(EXTENDED);
    let options = RunOptions::default();
    let required = crate::Vm::new(&program, &data, &options)
        .unwrap()
        .bytes_reserved;
    let wire = serde_json::to_value(&data.syminfo).unwrap();
    assert_eq!(
        wire["regular_session_hours"],
        data.syminfo.regular_session_hours
    );
    let round_trip: crate::SymInfo = serde_json::from_value(wire).unwrap();
    assert_eq!(
        round_trip.regular_session_hours,
        data.syminfo.regular_session_hours
    );
    let limit = RunOptions {
        max_vm_bytes_per_run: required - 1,
        ..RunOptions::default()
    };
    assert!(
        matches!(crate::Vm::new(&program, &data, &limit), Err(e) if e.kind == crate::RuntimeErrorKind::VmMemoryLimitExceeded)
    );
    data.syminfo.regular_session_hours.clear();
    assert!(crate::Vm::new(&program, &data, &limit).is_ok());
    let wire = serde_json::to_value(&data.syminfo).unwrap();
    assert!(wire.get("regular_session_hours").is_none());
    let restored: crate::SymInfo = serde_json::from_value(wire).unwrap();
    assert!(restored.regular_session_hours.is_empty());
}

#[test]
fn separate_regular_hours_take_precedence_over_the_trading_day_lane() {
    // The lane alone cannot tell a premarket bar from the regular open.
    let mut data = extended_hours(&[4, 10, 15, 19, 28, 34]);
    data.trading_day = [0, 0, 0, 0, 24, 24].map(|hour| MONDAY + hour * HOUR).into();
    let program = compile(EXTENDED);
    let options = RunOptions::default();
    check_sessions(
        &run(&program, &data, &options),
        [
            "011001", "100010", "000100", "100010", "000100", "010001", "001000",
        ],
    );
    data.syminfo.regular_session_hours.clear();
    check_sessions(
        &run(&program, &data, &options),
        [
            "111111", "000000", "000000", "100010", "000100", "100010", "000100",
        ],
    );
}

#[test]
fn both_session_calendars_read_one_daily_closing_lane() {
    // The second day closes at 11:00. The key is another spelling of one day.
    let mut data = extended_hours(&[4, 10, 15, 28, 30, 34]);
    data.time_close = data.time.iter().map(|open| open + HOUR).collect();
    data.request_time_close.insert(
        "1440".into(),
        [16, 16, 16, 35, 35, 35]
            .map(|hour| MONDAY + hour * HOUR)
            .into(),
    );
    let program = compile(EXTENDED);
    let options = RunOptions::default();
    check_sessions(
        &run(&program, &data, &options),
        [
            "011001", "100110", "000000", "100100", "001001", "010001", "001001",
        ],
    );
    data.syminfo.regular_session_hours.clear();
    check_sessions(
        &run(&program, &data, &options),
        [
            "111111", "000000", "000000", "100100", "001001", "100100", "001001",
        ],
    );
}

#[test]
fn tick_charts_use_the_regular_calendar_and_the_host_closing_times() {
    let mut data = extended_hours(&[4, 10, 15, 19]);
    data.timeframe = "1T".into();
    let program = compile(EXTENDED);
    let options = RunOptions::default();
    check_sessions(
        &run(&program, &data, &options),
        ["0110", "1000", "0001", "1000", "0000", "0100", "0000"],
    );
    data.time_close = [10, 15, 16, 20].map(|hour| MONDAY + hour * HOUR).into();
    check_sessions(
        &run(&program, &data, &options),
        ["0110", "1000", "0001", "1000", "0001", "0100", "0010"],
    );
    data.time.clear();
    data.time_close.clear();
    assert!(data.validate().is_err());
}
