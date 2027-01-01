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
            time_now: None,
            is_bar_close,
            standard_ohlc: None,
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

/// The first weekday and a dated change of weekdays in the chart's hours do
/// not touch the hours of the day.
#[test]
fn extended_hours_follow_a_named_first_weekday_and_its_change() {
    let program = compile(EXTENDED);
    let options = RunOptions::default();
    // Two bars a day, 04:00 and 10:00, from Sunday 7 to Tuesday 16 January 2024.
    let opens: Vec<i64> = (6..16)
        .flat_map(|day| [day * 24 + 4, day * 24 + 10])
        .collect();
    let with = |chart: &str, regular: &str| {
        let mut data = extended_hours(&opens);
        data.syminfo.session_hours = chart.into();
        data.syminfo.regular_session_hours = regular.into();
        data
    };
    let flags = |data: &MarketData| {
        let out = run(&program, data, &options);
        assert!(out.errors.is_empty(), "{:?}", out.errors);
        [0, 1].map(|plot| {
            let on = floats(&out.plots[plot].values);
            on.iter()
                .map(|v| u8::from(*v == Some(1.0)))
                .collect::<Vec<u8>>()
        })
    };
    let days = |trades: [u8; 10]| -> [Vec<u8>; 2] {
        [
            trades.iter().flat_map(|&day| [0, day]).collect(),
            trades.iter().flat_map(|&day| [day, 0]).collect(),
        ]
    };
    let (chart, regular) = ("0400-2000:12345", "0930-1600:12345");
    // Sunday to Thursday, twice.
    let sunday = days([1, 1, 1, 1, 1, 0, 0, 1, 1, 1]);
    for regular in [regular.to_string(), format!("1;{regular}")] {
        for chart in [chart.to_string(), format!("1;{chart}")] {
            assert_eq!(flags(&with(&chart, &regular)), sunday, "{chart} {regular}");
        }
    }
    // Monday to Friday from the 15th on, or from the 8th on.
    let changed = |date: &str, hours: &str| format!("1;{hours}:12345#{date}/2;{hours}:23456");
    let chart = changed("20240109", "0400-2000");
    let data = with(&chart, &changed("20240109", "0930-1600"));
    assert_eq!(flags(&data), days([1, 1, 1, 1, 1, 0, 0, 1, 1, 1]));
    let data = with(
        &changed("20240108", "0400-2000"),
        &changed("20240108", "0930-1600"),
    );
    assert_eq!(flags(&data), days([1, 1, 1, 1, 1, 1, 0, 0, 1, 1]));
    // The regular hours have to name the same change.
    for regular in [
        regular.to_string(),
        "0930-1600:23456".into(),
        changed("20240108", "0930-1600"),
        "1;0930-1600:12345#20240109/3;0930-1600:23456".into(),
    ] {
        let error = with(&chart, &regular).validate().unwrap_err();
        assert!(error.message.contains("regular_session_hours"), "{regular}");
    }
}

#[test]
fn an_evening_session_that_closes_before_midnight_opens_the_next_day() {
    // Shanghai futures: 21:00 to 23:00, then the day session with its lunch.
    // Tuesday's evening opens Wednesday's trading day.
    let shanghai = |days: [i64; 2]| {
        let mut data = hourly(&[0; 14], "2100-2300,0900-1130,1330-1500:23456");
        data.syminfo.timezone = "Asia/Shanghai".into();
        data.syminfo.regular_session_hours = "0900-1130,1330-1500:23456".into();
        let hours = [-3., -2., 9., 10., 11., 13.5, 14.5].map(|h| (h * HOUR as f64) as i64);
        data.time = (days.iter())
            .flat_map(|day| hours.map(|hour| MONDAY + day * 24 * HOUR - 8 * HOUR + hour))
            .collect();
        data.time_close = data.time.iter().map(|open| open + HOUR / 2).collect();
        data
    };
    let program = compile(EXTENDED);
    let options = RunOptions::default();
    let regular = [
        "00111110011111",
        "11000001100000",
        "00000000000000",
        "10000001000000",
        "00000010000001",
        "00100000010000",
        "00000010000001",
    ];
    check_sessions(&run(&program, &shanghai([1, 2]), &options), regular);
    // The same calendar on both sides has no premarket.
    let mut data = shanghai([1, 2]);
    data.syminfo.regular_session_hours = data.syminfo.session_hours.clone();
    let first = "10000001000000";
    let last = "00000010000001";
    let (all, none) = ("11111111111111", "00000000000000");
    check_sessions(
        &run(&program, &data, &options),
        [all, none, none, first, last, first, last],
    );
    // Two evening periods belong to the next day as well.
    let mut data = shanghai([1, 2]);
    data.syminfo.session_hours = "2100-2200,2200-2300,0900-1130,1330-1500:23456".into();
    check_sessions(&run(&program, &data, &options), regular);
    // A day that ends after midnight does not tell which date it belongs to.
    data.syminfo.session_hours = "0900-1500,2100-0230:23456".into();
    data.syminfo.regular_session_hours = "0900-1500:23456".into();
    assert!(data.validate().is_err());
}

#[test]
fn session_flags_do_not_depend_on_the_order_of_their_reads() {
    // Both calendars, read forward, backward and again, on days with a gap,
    // an evening, a lunch and bars outside of the session.
    let source = |offsets: &str| {
        format!(
            r#"//@version=6
indicator("Order")
flags(int back) =>
    int bits = 0
    bits += session.isfirstbar[back] ? 1 : 0
    bits += session.islastbar[back] ? 2 : 0
    bits += session.isfirstbar_regular[back] ? 4 : 0
    bits += session.islastbar_regular[back] ? 8 : 0
    bits += session.ismarket[back] ? 16 : 0
    bits += session.ispremarket[back] ? 32 : 0
    bits += session.ispostmarket[back] ? 64 : 0
    bits
int seen = 0
for back in array.from({offsets})
    seen := bar_index >= back ? flags(back) : -1
plot(seen)
plot(bar_index >= 3 ? flags(3) : -1)
"#
        )
    };
    let options = RunOptions::default();
    for (hours, regular) in [
        ("0400-2000:23456", "0930-1600:23456"),
        ("0400-2000:23456", ""),
        (
            "2100-2300,0900-1130,1330-1500:23456",
            "0900-1130,1330-1500:23456",
        ),
        ("1700-1600:23456", ""),
        ("24x7", ""),
        ("", ""),
    ] {
        let opens: Vec<i64> = (0..120).filter(|hour| hour % 7 != 3).collect();
        let mut data = hourly(&opens, hours);
        data.syminfo.regular_session_hours = regular.into();
        data.syminfo.timezone = "America/New_York".into();
        let forward = run(&compile(&source("3")), &data, &options);
        assert!(forward.errors.is_empty(), "{:?}", forward.errors);
        for offsets in ["0, 3", "7, 0, 1, 3", "1, 2, 3, 3"] {
            let out = run(&compile(&source(offsets)), &data, &options);
            assert_eq!(
                out.plots[0].values, forward.plots[0].values,
                "{hours} {offsets}"
            );
            assert_eq!(
                out.plots[1].values, forward.plots[0].values,
                "{hours} {offsets}"
            );
        }
        let plain = run(&compile(&source("0")), &data, &options);
        assert_eq!(
            &plain.plots[0].values[..opens.len() - 3],
            &forward.plots[0].values[3..],
            "{hours}"
        );
    }
}

#[test]
fn a_session_that_closes_in_the_skipped_hour_reopens_on_the_next_bar() {
    // New York, 10 March 2024: the clock goes from 02:00 to 03:00, so the
    // close at 02:30 is the instant 03:30, after the next open at 03:00.
    let source = |flag: &str| {
        format!(
            "//@version=6\nindicator(\"Spring\")\nplot({flag} ? 1 : 0)\n\
             late = hour == 3 and {flag}\nplot(late ? 1 : 0)\n"
        )
    };
    let mut data = hourly(&[0; 6], "0300-0230");
    data.syminfo.timezone = "America/New_York".into();
    data.time = (0..6).map(|i| 1_710_046_800_000 + i * HOUR).collect();
    let values = |data: &MarketData, flag: &str| {
        let out = run(&compile(&source(flag)), data, &RunOptions::default());
        assert!(out.errors.is_empty(), "{:?}", out.errors);
        [0, 1].map(|plot| {
            floats(&out.plots[plot].values)
                .into_iter()
                .map(|v| v == Some(1.0))
                .collect::<Vec<_>>()
        })
    };
    // The third bar opens at 03:00. Reading the bars before it changes nothing.
    let third = [false, false, true, false, false, false];
    let [all, late] = values(&data, "session.isfirstbar");
    assert_eq!(all, [true, false, true, false, false, false]);
    assert_eq!(late, third);
    let [all, late] = values(&data, "session.islastbar");
    assert_eq!((all, late), (vec![false; 6], vec![false; 6]));
    data.syminfo.regular_session_hours = "2000-0230".into();
    let [all, late] = values(&data, "session.ismarket");
    assert_eq!(all, [true, true, false, false, false, false]);
    assert_eq!(late, vec![false; 6]);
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
