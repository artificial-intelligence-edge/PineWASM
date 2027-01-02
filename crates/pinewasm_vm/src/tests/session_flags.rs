use super::{compile, data_from_close, floats, run};
use crate::{IncrementalSession, MarketData, RunOptions, RunOutcome, Tick};

const HOUR: i64 = 3_600_000;
const MONDAY: i64 = 19_723 * 24 * HOUR; // 2024-01-01 00:00 UTC
const FLAGS: &str = r#"//@version=6
indicator("Session boundaries")
plot(session.isfirstbar ? 1 : 0)
plot(session.islastbar ? 1 : 0)
plot(session.isfirstbar_regular ? 1 : 0)
plot(session.islastbar_regular ? 1 : 0)
plot(session.islastbar[1] ? 1 : 0)
"#;

fn hourly(hours: &[i64], schedule: &str) -> MarketData {
    let mut feed = data_from_close(&vec![10.; hours.len()]);
    feed.timeframe = "60".into();
    feed.time = hours.iter().map(|hour| MONDAY + hour * HOUR).collect();
    feed.syminfo.session_hours = schedule.into();
    feed
}

fn assert_flags(out: &RunOutcome, first: &[f64], last: &[f64]) {
    assert!(out.errors.is_empty(), "{:?}", out.errors);
    for (i, expected) in [first, last, first, last].iter().enumerate() {
        assert_eq!(
            floats(&out.plots[i].values),
            expected.iter().copied().map(Some).collect::<Vec<_>>(),
            "plot {i}"
        );
    }
    let prior = floats(&out.plots[4].values);
    assert_eq!(&prior[1..], &floats(&out.plots[1].values)[..last.len() - 1]);
}

#[test]
fn session_flags_follow_the_calendar_without_predicting_a_final_trade() {
    let program = compile(FLAGS);
    let options = RunOptions::default();
    // The first session has a shortened 15:00 bar. Tuesday has no trade
    // in that slot. Wednesday is still in progress at the end of the feed.
    let data = hourly(&[9, 15, 34, 38, 57], "0900-1530:23456");
    assert_flags(
        &run(&program, &data, &options),
        &[1., 0., 1., 0., 1.],
        &[0., 1., 0., 0., 0.],
    );
    let split = hourly(&[9, 11, 13, 15, 33], "0900-1200,1300-1600:23456");
    assert_flags(
        &run(&program, &split, &options),
        &[1., 0., 0., 0., 1.],
        &[0., 0., 0., 1., 0.],
    );
}

#[test]
fn session_flags_respect_overnight_dates_and_a_host_early_close() {
    let mut feed = hourly(&[-7, 0, 15, 17, 37], "1700-1600");
    feed.trading_day = [0, 0, 0, 24, 24].map(|hour| MONDAY + hour * HOUR).into();
    feed.time_close = feed.time.iter().map(|open| open + HOUR).collect();
    feed.request_time_close.insert(
        "D".into(),
        [16, 16, 16, 38, 38].map(|hour| MONDAY + hour * HOUR).into(),
    );
    let program = compile(FLAGS);
    for _ in 0..2 {
        assert_flags(
            &run(&program, &feed, &RunOptions::default()),
            &[1., 0., 0., 1., 0.],
            &[0., 0., 1., 0., 1.],
        );
        feed.trading_day.clear();
    }
}

#[test]
fn session_flags_use_exchange_midnight_and_do_not_depend_on_future_ticks() {
    let mut data = hourly(&[13, 14], "24x7");
    data.syminfo.timezone = "Asia/Tokyo".into();
    let program = compile(FLAGS);
    let options = RunOptions::default();
    assert_flags(&run(&program, &data, &options), &[1., 0.], &[0., 1.]);
    let mut live = IncrementalSession::new(&program, &data, &options).unwrap();
    for is_bar_close in [false, true] {
        let out = live.advance(&[Tick {
            bar_index: 2,
            open: 10.,
            high: 10.,
            low: 10.,
            close: 10.,
            volume: 1.,
            time: MONDAY + 15 * HOUR,
            trading_day: None,
            time_now: None,
            is_bar_close,
            standard_ohlc: None,
        }]);
        assert_flags(&out, &[1., 0., 1.], &[0., 1., 0.]);
    }
}

#[test]
fn session_flags_mark_each_dated_daily_bar() {
    let mut data = hourly(&[0, 24, 48], "");
    data.timeframe = "1D".into();
    assert_flags(
        &run(&compile(FLAGS), &data, &RunOptions::default()),
        &[1.; 3],
        &[1.; 3],
    );
}

#[test]
fn session_flags_treat_tick_charts_as_intraday() {
    // A tick bar has no nominal length. Without the host's closing times no
    // bar is known to reach the close.
    let mut data = hourly(&[9, 12, 15, 33, 39], "0900-1600:23456");
    data.timeframe = "10T".into();
    let program = compile(FLAGS);
    let options = RunOptions::default();
    assert_flags(
        &run(&program, &data, &options),
        &[1., 0., 0., 1., 0.],
        &[0.; 5],
    );
    data.syminfo.session_hours = "24x7".into();
    assert_flags(
        &run(&program, &data, &options),
        &[1., 0., 0., 1., 0.],
        &[0.; 5],
    );
    data.syminfo.session_hours = "0900-1600:23456".into();
    data.time_close = [12, 15, 16, 39, 40].map(|hour| MONDAY + hour * HOUR).into();
    assert_flags(
        &run(&program, &data, &options),
        &[1., 0., 0., 1., 0.],
        &[0., 0., 1., 0., 1.],
    );
}

#[test]
fn overnight_without_a_host_clock_stays_on_one_trading_day() {
    // UTC midnight falls inside the session. Tuesday's missing final
    // interval cannot turn its last visible bar into the closing one.
    let data = hourly(&[-7, 0, 15, 17, 24, 36], "1700-1600:23456");
    assert_flags(
        &run(&compile(FLAGS), &data, &RunOptions::default()),
        &[1., 0., 0., 1., 0., 0.],
        &[0., 0., 1., 0., 0., 0.],
    );
}

#[test]
fn new_york_sessions_follow_both_clock_changes() {
    let mut data = hourly(&[0; 8], "0930-1600:23456");
    data.syminfo.timezone = "America/New_York".into();
    // 09:30 and 15:30 in New York on the Fridays and Mondays around
    // both 2024 transitions. Each closing bar lasts half an hour.
    data.time = [(67, 14), (70, 13), (305, 13), (308, 14)]
        .into_iter()
        .flat_map(|(day, hour)| {
            let start = MONDAY + (24 * day + hour) * HOUR + HOUR / 2;
            [start, start + 6 * HOUR]
        })
        .collect();
    assert_flags(
        &run(&compile(FLAGS), &data, &RunOptions::default()),
        &[1., 0., 1., 0., 1., 0., 1., 0.],
        &[0., 1., 0., 1., 0., 1., 0., 1.],
    );
}
