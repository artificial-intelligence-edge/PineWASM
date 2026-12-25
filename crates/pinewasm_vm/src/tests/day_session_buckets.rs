//! Intraday timeframes on a chart with a day session: buckets start at the
//! session's open and the last one ends at its close. The instants of the
//! trading days below come from another implementation of the IANA rules. Every
//! other expected value is worked out from them, by walking the hours of the
//! session.
use super::{compile, data_from_close, floats, run};
use crate::{resample, IncrementalSession, MarketData, RunOptions, RuntimeErrorKind, Tick};

const MINUTE: i64 = 60_000;
const DAY: i64 = 1_440 * MINUTE;
/// 09:30 in New York on these days. The clocks went forward on Sunday
/// 10 March 2024 and back on Sunday 3 November 2024.
const FRI_8_MAR: i64 = 1_709_908_200_000;
const MON_11_MAR: i64 = 1_710_163_800_000;
const WED_3_JUL: i64 = 1_720_013_400_000;
const FRI_1_NOV: i64 = 1_730_467_800_000;
const MON_4_NOV: i64 = 1_730_730_600_000;
const WED_16_DEC: i64 = 1_797_431_400_000;
const THU_17_DEC: i64 = 1_797_517_800_000;
const FRI_18_DEC: i64 = 1_797_604_200_000;
const MON_21_DEC: i64 = 1_797_863_400_000;
const TUE_22_DEC: i64 = 1_797_949_800_000;

const STOCK: &str = "0930-1600:23456";
/// Minutes from 09:30 to 16:00.
const LENGTH: i64 = 390;

/// A New York feed whose bars open at `times`. The close of each bar is its
/// index.
fn feed(timeframe: &str, session: &str, times: Vec<i64>) -> MarketData {
    let closes: Vec<f64> = (0..times.len()).map(|bar| bar as f64).collect();
    let mut data = data_from_close(&closes);
    data.time = times;
    data.timeframe = timeframe.to_string();
    data.syminfo.timezone = "America/New_York".to_string();
    data.syminfo.session_hours = session.to_string();
    data
}

/// The bars of `step` minutes on the trading days that open at `days`.
fn bars(days: &[i64], step: i64) -> Vec<i64> {
    let day = |open: i64| {
        (0..LENGTH)
            .step_by(step as usize)
            .map(move |minute| open + minute * MINUTE)
    };
    days.iter().flat_map(|open| day(*open)).collect()
}

fn plots(source: &str, data: &MarketData) -> Vec<Vec<Option<f64>>> {
    let source = format!("//@version=6\nindicator(\"T\")\n{source}");
    let outcome = run(&compile(&source), data, &RunOptions::default());
    assert!(outcome.errors.is_empty(), "{source}: {:?}", outcome.errors);
    outcome
        .plots
        .iter()
        .map(|plot| floats(&plot.values))
        .collect()
}

fn refusal(source: &str, data: &MarketData) -> (Option<u32>, String) {
    let source = format!("//@version=6\nindicator(\"T\")\n{source}");
    let outcome = run(&compile(&source), data, &RunOptions::default());
    let error = outcome
        .errors
        .first()
        .unwrap_or_else(|| panic!("{source}: no error"));
    assert_eq!(error.kind, RuntimeErrorKind::Unsupported, "{source}");
    (error.bar_index, error.message.clone())
}

/// Where the `width`-minute bucket of each bar opens and closes, walking from
/// the open of the bar's day.
fn walked(data: &MarketData, days: &[i64], width: i64) -> Vec<(i64, i64)> {
    let bucket = |time: i64| {
        let day = *days
            .iter()
            .rev()
            .find(|open| **open <= time)
            .expect("a trading day");
        let mut open = day;
        while open + width * MINUTE <= time {
            open += width * MINUTE;
        }
        (open, (open + width * MINUTE).min(day + LENGTH * MINUTE))
    };
    data.time.iter().map(|time| bucket(*time)).collect()
}

/// Every built-in that groups bars agrees with [`walked`] on every bar.
fn assert_groups_as_walked(data: &MarketData, days: &[i64], width: i64) {
    let context = format!(
        "{width} minutes, {} bars of {}",
        data.time.len(),
        data.timeframe
    );
    let walked = walked(data, days, width);
    let request =
        |read: &str| format!("plot(request.security(syminfo.tickerid, \"{width}\", {read}))\n");
    let source = format!(
        "plot(time(\"{width}\"))\nplot(time_close(\"{width}\"))\nplot(timeframe.change(\"{width}\") ? 1 : 0)\n{}{}{}",
        request("close"),
        request("close, gaps = barmerge.gaps_on"),
        request("close, lookahead = barmerge.lookahead_on"),
    );
    let plots = plots(&source, data);
    let last_of = |bar: usize| {
        (bar..walked.len())
            .take_while(|next| walked[*next].0 == walked[bar].0)
            .last()
            .expect("itself")
    };
    let mut completed = None;
    for bar in 0..walked.len() {
        let (open, close) = walked[bar];
        let last = last_of(bar);
        if bar == last {
            completed = Some(bar as f64);
        }
        let starts = bar == 0 || walked[bar - 1].0 != open;
        let expected = [
            Some(open as f64),
            Some(close as f64),
            Some(f64::from(u8::from(starts))),
            completed,
            (bar == last).then_some(bar as f64),
            Some(last as f64),
        ];
        for (plot, expected) in plots.iter().zip(expected) {
            assert_eq!(plot[bar], expected, "{context}, bar {bar}: {source}");
        }
    }
}

#[test]
fn intraday_buckets_start_at_the_sessions_open() {
    for days in [[FRI_8_MAR, MON_11_MAR], [FRI_1_NOV, MON_4_NOV]] {
        let data = feed("5", STOCK, bars(&days, 5));
        for width in [7, 10, 45, 60, 90, 240, 389, 390, 391, 720] {
            assert_groups_as_walked(&data, &days, width);
        }
    }
    // The same, written out for 60 minutes: 09:30, 10:30, ... and a last
    // bucket from 15:30 to 16:00.
    let data = feed("5", STOCK, bars(&[FRI_8_MAR, MON_11_MAR], 5));
    let plots = plots(
        "plot(timeframe.change(\"60\") ? bar_index : na)\nplot(time_close(\"60\"))\n",
        &data,
    );
    let starts: Vec<f64> = plots[0].iter().flatten().copied().collect();
    let expected = [0, 12, 24, 36, 48, 60, 72, 78, 90, 102, 114, 126, 138, 150];
    assert_eq!(starts, expected.map(f64::from));
    assert_eq!(plots[1][72], Some((FRI_8_MAR + LENGTH * MINUTE) as f64));
}

#[test]
fn missing_bars_move_no_bucket() {
    // A linear congruential sequence decides which one-minute bars trade.
    let mut state = 0x2140_u64;
    let days = [THU_17_DEC, FRI_18_DEC, MON_21_DEC];
    for keep in [2, 9, 40] {
        let times: Vec<i64> = bars(&days, 1)
            .into_iter()
            .filter(|_| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                (state >> 33) % keep == 0
            })
            .collect();
        assert!(times.len() > 20, "{keep}");
        let data = feed("1", STOCK, times);
        for width in [5, 45, 60, 240, 720] {
            assert_groups_as_walked(&data, &days, width);
        }
    }
    // 09:30, 09:35 and 10:30 are missing: the first bucket still opens at
    // 09:30, and the 10:35 bar, the eleventh, at 10:30.
    let mut times = bars(&[FRI_8_MAR], 5);
    for minute in [0, 5, 60] {
        times.retain(|time| *time != FRI_8_MAR + minute * MINUTE);
    }
    let opens = &plots("plot(time(\"60\"))\n", &feed("5", STOCK, times))[0];
    assert_eq!(opens[0], Some(FRI_8_MAR as f64));
    assert_eq!(opens[9], Some(FRI_8_MAR as f64));
    assert_eq!(opens[10], Some((FRI_8_MAR + 60 * MINUTE) as f64));
    // A bar that runs across a boundary belongs to the bucket it opens in.
    let data = feed("45", STOCK, bars(&[FRI_8_MAR], 45));
    assert_groups_as_walked(&data, &[FRI_8_MAR], 60);
    // The exchange closed at 13:00. The session does not say so: the last
    // bucket keeps the hours it has on other days.
    let mut times = bars(&[WED_3_JUL], 5);
    times.truncate(42);
    assert_groups_as_walked(&feed("5", STOCK, times), &[WED_3_JUL], 60);
}

#[test]
fn a_bar_outside_the_session_has_no_intraday_bucket() {
    let calls = [
        "plot(time(\"60\"))\n",
        "plot(time_close(\"60\"))\n",
        "plot(timeframe.change(\"60\") ? 1 : 0)\n",
        "plot(request.security(syminfo.tickerid, \"60\", close))\n",
        "plot(request.security(syminfo.tickerid, \"60\", ta.sma(close, 2)))\n",
    ];
    let friday = bars(&[FRI_8_MAR], 5);
    for (stray, at) in [
        // The close itself, the minutes before the open, and a Sunday.
        (FRI_8_MAR + LENGTH * MINUTE, 78),
        (FRI_8_MAR - 5 * MINUTE, 0),
        (MON_11_MAR - DAY, 78),
    ] {
        let mut times = friday.clone();
        times.push(stray);
        times.sort_unstable();
        let data = feed("5", STOCK, times);
        for call in calls {
            let (bar, message) = refusal(call, &data);
            assert_eq!(bar, Some(0), "{call}");
            let named = format!("bar {at} (opening at {stray}) is outside session `{STOCK}`");
            assert!(message.contains(&named), "{call}: {message}");
        }
        // Days, the chart's own period and calls that never run do not ask.
        let quiet = "plot(timeframe.change(\"D\") ? 1 : 0)\nplot(time(\"5\"))\nplot(bar_index > 1000 ? time(\"60\") : 0)\n";
        let _ = plots(quiet, &data);
    }
}

#[test]
fn a_clock_change_matters_only_inside_the_session_of_its_own_day() {
    // 01:00 in New York on 8, 10 and 11 March 2024.
    let (friday, sunday, monday) = (1_709_877_600_000, 1_710_050_400_000, 1_710_133_200_000);
    let night = |open: i64| (0..16).map(move |bar| open + bar * 30 * MINUTE);
    let source = "plot(time(\"60\"))\nplot(request.security(syminfo.tickerid, \"60\", close))\n";
    let data = feed(
        "30",
        "0100-0900",
        night(friday).chain(night(monday)).collect(),
    );
    let opens = &plots(source, &data)[0];
    for (bar, open) in opens.iter().enumerate() {
        let day = if bar < 16 { friday } else { monday };
        assert_eq!(
            *open,
            Some((day + (bar as i64 % 16) / 2 * 60 * MINUTE) as f64),
            "bar {bar}"
        );
    }
    let data = feed("30", "0100-0900", night(friday).chain([sunday]).collect());
    for call in source.lines() {
        let (_, message) = refusal(&format!("{call}\n"), &data);
        assert!(
            message.contains("changes inside session `0100-0900`"),
            "{message}"
        );
    }
    // On 3 November the hour from 01:00 came twice: first at 05:00 UTC.
    let hour = |open: i64| (0..4).map(move |bar| open + bar * 15 * MINUTE);
    let first = 1_730_610_000_000;
    let data = feed("15", "0100-0200", hour(first).collect());
    let opens = &plots("plot(time(\"30\"))\n", &data)[0];
    assert_eq!(opens[3], Some((first + 30 * MINUTE) as f64));
    let second = first + 60 * MINUTE;
    let opens = &plots(
        "plot(time(\"30\"))\n",
        &feed("15", "0100-0200", hour(second).collect()),
    )[0];
    assert_eq!(opens[3], Some((second + 30 * MINUTE) as f64));
    let data = feed("15", "0100-0200", hour(first).chain(hour(second)).collect());
    let (_, message) = refusal("plot(time(\"30\"))\n", &data);
    assert!(
        message.contains("changes inside session `0100-0200`"),
        "{message}"
    );
}

#[test]
fn seconds_and_sessions_that_touch_midnight_group_by_the_same_rule() {
    // Five-second bars of the first three minutes and the last one, in
    // 30-second and 45-second buckets. The session has 520 of the latter.
    let seconds = |from: i64, to: i64| {
        (from..to)
            .step_by(5)
            .map(|second| FRI_8_MAR + second * 1_000)
    };
    let length = LENGTH * 60;
    let data = feed(
        "5S",
        STOCK,
        seconds(0, 180)
            .chain(seconds(length - 60, length))
            .collect(),
    );
    for width in [30, 45] {
        let source = format!("plot(time(\"{width}S\"))\nplot(time_close(\"{width}S\"))\n");
        let plots = plots(&source, &data);
        for (bar, time) in data.time.iter().enumerate() {
            let second = (time - FRI_8_MAR) / 1_000;
            let open = second - second % width;
            assert_eq!(
                plots[0][bar],
                Some((FRI_8_MAR + open * 1_000) as f64),
                "{width}S, bar {bar}"
            );
            assert_eq!(
                plots[1][bar],
                Some((FRI_8_MAR + (open + width).min(length) * 1_000) as f64),
                "{width}S, bar {bar}"
            );
        }
    }
    // On a clock 14 hours ahead, Monday begins on Sunday at 10:00 UTC.
    let monday = 1_709_460_000_000 + 7 * DAY;
    for (session, minutes, opens) in [
        (
            "0000-2359:2",
            [0, 1, 59, 60, 1_380, 1_438],
            [0, 0, 0, 60, 1_380, 1_380],
        ),
        ("0001-0002:2", [1; 6], [1; 6]),
    ] {
        let mut times: Vec<i64> = minutes
            .iter()
            .map(|minute| monday + minute * MINUTE)
            .collect();
        times.dedup();
        let mut data = feed("1", session, times);
        data.syminfo.timezone = "UTC+14".to_string();
        let plot = &plots("plot(time(\"60\"))\n", &data)[0];
        for (bar, open) in plot.iter().enumerate() {
            assert_eq!(
                *open,
                Some((monday + opens[bar] * MINUTE) as f64),
                "{session}, bar {bar}"
            );
        }
        data.time[0] -= DAY;
        let (_, message) = refusal("plot(time(\"60\"))\n", &data);
        assert!(message.contains("bar 0 (opening at"), "{message}");
    }
}

#[test]
fn pivot_levels_read_the_bucket_before_by_the_sessions_hours() {
    // The close of each bar is its index and the feed's bars have no range:
    // the levels on the bars from 10:30 come from the twelve bars before.
    let data = feed("5", STOCK, bars(&[FRI_8_MAR, MON_11_MAR], 5));
    let source = "p = ta.pivot_point_levels(\"Traditional\", timeframe.change(\"60\"))\n\
                  plot(array.size(p) > 0 ? array.get(p, 0) : na)\nplot(high)\nplot(low)\n";
    let plots = plots(source, &data);
    let walked = walked(&data, &[FRI_8_MAR, MON_11_MAR], 60);
    for bar in 0..data.time.len() {
        let own = walked[bar].0;
        let before = walked.iter().rposition(|(open, _)| *open < own);
        let expected = before.map(|last| {
            let first = walked
                .iter()
                .position(|bucket| bucket == &walked[last])
                .expect("itself");
            let high = plots[1][first..=last]
                .iter()
                .flatten()
                .fold(f64::MIN, |a, b| a.max(*b));
            let low = plots[2][first..=last]
                .iter()
                .flatten()
                .fold(f64::MAX, |a, b| a.min(*b));
            (high + low + last as f64) / 3.0
        });
        assert_eq!(plots[0][bar].is_some(), expected.is_some(), "bar {bar}");
        if let (Some(actual), Some(expected)) = (plots[0][bar], expected) {
            assert!(
                (actual - expected).abs() < 1e-9,
                "bar {bar}: {actual}, {expected}"
            );
        }
    }
}

#[test]
fn a_hosts_own_bars_settle_a_request_but_not_a_time_bucket() {
    let mut times = bars(&[FRI_8_MAR], 5);
    times.push(FRI_8_MAR + LENGTH * MINUTE);
    let mut data = feed("5", STOCK, times);
    data.request_bars.insert(
        "60".to_string(),
        crate::RequestTimeframeBars {
            time: vec![FRI_8_MAR, FRI_8_MAR + 60 * MINUTE],
            time_close: vec![FRI_8_MAR + 60 * MINUTE, FRI_8_MAR + 420 * MINUTE],
            open: vec![6.0, 7.0],
            high: vec![6.0, 7.0],
            low: vec![6.0, 7.0],
            close: vec![6.0, 7.0],
            volume: vec![1.0; 2],
        },
    );
    let request = "plot(request.security(syminfo.tickerid, \"60\", close))\n";
    // The 10:25 bar closes the first hour of the host's bars.
    assert_eq!(plots(request, &data)[0][11], Some(6.0));
    let (_, message) = refusal("plot(time(\"60\"))\n", &data);
    assert!(
        message.ends_with("Declare the hours these bars trade in syminfo.session_hours"),
        "{message}"
    );
    data.request_bars.clear();
    let (_, message) = refusal(request, &data);
    assert!(
        message.ends_with("or supply the requested timeframe's own bars"),
        "{message}"
    );
}

#[test]
fn the_charts_own_period_keeps_its_grid() {
    // A literal equal to the chart's period walks from midnight, session or
    // not: 09:30 is in the slot from 09:00 and 09:50 in the one from 09:45.
    // From the session's open both would share the slot up to 10:15.
    let data = feed("45", STOCK, vec![FRI_8_MAR, FRI_8_MAR + 20 * MINUTE]);
    let own = &plots(
        "plot(request.security(syminfo.tickerid, \"45\", close))\n",
        &data,
    )[0];
    assert_eq!(own, &[Some(0.0), Some(1.0)]);
    let higher = &plots(
        "plot(request.security(syminfo.tickerid, \"50\", close))\n",
        &data,
    )[0];
    assert_eq!(higher, &[None, Some(1.0)]);
}

#[test]
fn the_charts_own_last_bar_keeps_its_length() {
    // The bar from 15:30 on a 60-minute chart closes at 16:30, however its
    // close is read. The same bucket on a 30-minute chart closes with the
    // session.
    let source = "plot(time_close(\"60\"))\nplot(time_close(\"\"))\nplot(time_close)\n";
    let last = FRI_8_MAR + 360 * MINUTE;
    for (chart, step, closes) in [("60", 60, [60; 3]), ("30", 30, [30; 3])] {
        let plots = plots(source, &feed(chart, STOCK, bars(&[FRI_8_MAR], step)));
        for (plot, length) in plots.iter().zip(closes) {
            let expected = (last + length * MINUTE) as f64;
            assert_eq!(plot.last(), Some(&Some(expected)), "{chart}");
        }
    }
}

#[test]
fn other_sessions_and_widths_stay_refused() {
    let data = |session: &str| feed("5", session, bars(&[FRI_8_MAR], 5));
    let (_, message) = refusal("plot(time(\"60\"))\n", &data("0900-1130,1130-1600"));
    assert!(message.contains("has several periods"), "{message}");
    for (session, timeframe) in [("1700-1600", "60"), ("0930-0000", "60"), (STOCK, "2D")] {
        let (_, message) = refusal(&format!("plot(time(\"{timeframe}\"))\n"), &data(session));
        assert!(
            message.contains("is not settled yet"),
            "{session}, {timeframe}: {message}"
        );
    }
}

/// `time` and `time_close` with an offset, on every bar.
fn offset(
    call: &str,
    timeframe: &str,
    bars_back: i64,
    steps: i64,
    data: &MarketData,
) -> Vec<Option<f64>> {
    let source = format!(
        "plot({call}({timeframe}, bars_back = {bars_back}, timeframe_bars_back = {steps}))\n"
    );
    plots(&source, data).remove(0)
}

#[test]
fn an_offset_steps_through_the_sessions_buckets() {
    let days = [WED_16_DEC, THU_17_DEC, FRI_18_DEC];
    let data = feed("5", STOCK, bars(&days, 5));
    // The nominal 60-minute buckets around the feed, 7 a day. The feed knows
    // nothing of the days before and after it, which count by their weekday.
    let around = [
        WED_16_DEC - 2 * DAY,
        WED_16_DEC - DAY,
        WED_16_DEC,
        THU_17_DEC,
        FRI_18_DEC,
        MON_21_DEC,
        TUE_22_DEC,
    ];
    let buckets: Vec<(i64, i64)> = around
        .iter()
        .flat_map(|day| {
            (0..7).map(move |hour| {
                (
                    day + hour * 60 * MINUTE,
                    day + (hour * 60 + 60).min(LENGTH) * MINUTE,
                )
            })
        })
        .collect();
    let own = walked(&data, &days, 60);
    for steps in [1, 3, 7, 8, 13, -1, -2, -7, -8, -13] {
        let (opens, closes) = (
            offset("time", "\"60\"", 0, steps, &data),
            offset("time_close", "\"60\"", 0, steps, &data),
        );
        for (bar, bucket) in own.iter().enumerate() {
            let at = buckets
                .iter()
                .position(|b| b == bucket)
                .expect("a nominal bucket") as i64;
            let (open, close) = buckets[(at - steps) as usize];
            assert_eq!(opens[bar], Some(open as f64), "steps {steps}, bar {bar}");
            assert_eq!(closes[bar], Some(close as f64), "steps {steps}, bar {bar}");
        }
    }
    // Both offsets at once, on the last bar: first along the chart's bars, then
    // through the buckets, also back over days that the feed does not reach.
    let last = data.time.len() - 1;
    let ahead = bars(&[MON_21_DEC, TUE_22_DEC], 5);
    for (bars_back, steps) in [
        (-1, 1),
        (-1, 8),
        (-79, 1),
        (-79, 8),
        (-79, 15),
        (-79, -1),
        (-100, 3),
        (2, -9),
    ] {
        let from = if bars_back < 0 {
            ahead[(-bars_back - 1) as usize]
        } else {
            data.time[last - bars_back as usize]
        };
        let at = buckets
            .iter()
            .rposition(|(open, _)| *open <= from)
            .expect("a nominal bucket") as i64;
        let (open, close) = buckets[(at - steps) as usize];
        assert_eq!(
            offset("time", "\"60\"", bars_back, steps, &data)[last],
            Some(open as f64),
            "{bars_back}, {steps}"
        );
        assert_eq!(
            offset("time_close", "\"60\"", bars_back, steps, &data)[last],
            Some(close as f64),
            "{bars_back}, {steps}"
        );
    }
    // Chart bars: real ones while the feed has them, then along the session.
    for (bars_back, expected) in [
        (1, FRI_18_DEC + 360 * MINUTE),
        (-1, MON_21_DEC),
        (-5, MON_21_DEC),
        (-14, MON_21_DEC + 60 * MINUTE),
        (-79, TUE_22_DEC),
    ] {
        let opens = offset("time", "\"60\"", bars_back, 0, &data);
        assert_eq!(opens[last], Some(expected as f64), "bars_back {bars_back}");
    }
    assert_eq!(
        offset("time", "timeframe.period", -1, 0, &data)[last],
        Some(MON_21_DEC as f64)
    );
    assert_eq!(
        offset("time", "timeframe.period", -2, 0, &data)[last - 1],
        Some(MON_21_DEC as f64)
    );
    // A width of the whole session has one bucket a day.
    assert_eq!(
        offset("time", "\"720\"", 0, 2, &data)[last],
        Some(WED_16_DEC as f64)
    );
    assert_eq!(
        offset("time", "\"720\"", 0, -2, &data)[last],
        Some(TUE_22_DEC as f64)
    );
}

#[test]
fn offsets_of_thousands_of_buckets_count_every_trading_day() {
    // A walk over the calendar gives the expected days: the weekdays, less the
    // Thursday on which the feed has no bar.
    let data = feed("30", STOCK, bars(&[WED_16_DEC, FRI_18_DEC], 30));
    let weekday = |day: i64| !matches!((day + 4).rem_euclid(7), 0 | 6);
    let wednesday = WED_16_DEC.div_euclid(DAY);
    let days: Vec<i64> = (wednesday - 7_100..wednesday + 800)
        .filter(|day| weekday(*day) && *day != wednesday + 1)
        .collect();
    let at = days
        .iter()
        .position(|day| *day == wednesday)
        .expect("Wednesday") as i64;
    for steps in [
        1, 4, 5, 6, 999, 1_000, 1_001, 5_000, -1, -2, -4, -5, -6, -499, -500,
    ] {
        let opens = offset("time", "\"720\"", 0, steps, &data);
        for (bar, place) in [(0, at), (13, at + 1)] {
            let open = opens[bar].expect("an open") as i64;
            // 09:30 in New York is 13:30 or 14:30 in UTC, on the same date.
            assert_eq!(
                open.div_euclid(DAY),
                days[(place - steps) as usize],
                "steps {steps}, bar {bar}"
            );
        }
    }
}

#[test]
fn an_offset_over_a_huge_gap_finishes() {
    // Two bars at the same hour, 14 billion weeks apart.
    let mut data = feed(
        "30",
        STOCK,
        vec![THU_17_DEC, THU_17_DEC + 14_000_000_000 * 7 * DAY],
    );
    data.syminfo.timezone = "UTC-5".to_string();
    assert_eq!(
        offset("time", "\"60\"", 0, 7, &data)[1],
        Some(THU_17_DEC as f64)
    );
    assert_eq!(
        offset("time", "\"60\"", 0, -7, &data)[0],
        Some((THU_17_DEC + 14_000_000_000 * 7 * DAY) as f64)
    );
}

#[test]
fn an_offset_counts_empty_buckets_but_not_days_without_bars() {
    // Thursday did not trade, and nothing traded on Friday from 11:30 to 12:30.
    let mut times = bars(&[WED_16_DEC, FRI_18_DEC], 5);
    times.retain(|time| !(120..180).contains(&((time - FRI_18_DEC) / MINUTE)));
    let data = feed("5", STOCK, times);
    let opens = offset("time", "\"60\"", 0, 1, &data);
    assert_eq!(opens[78], Some((WED_16_DEC + 360 * MINUTE) as f64));
    assert_eq!(opens[78 + 24], Some((FRI_18_DEC + 120 * MINUTE) as f64));
    // Going forward the holiday is skipped as well: the feed shows it.
    let opens = offset("time", "\"60\"", 0, -7, &data);
    assert_eq!(opens[0], Some(FRI_18_DEC as f64));
    assert_eq!(opens[78], Some(MON_21_DEC as f64));
    // An early close looks like an afternoon without trades, so its hours count
    // too: 3 July ended at 13:00, and 5 July is two days later.
    let friday = WED_3_JUL + 2 * DAY;
    let mut times = bars(&[WED_3_JUL, friday], 5);
    times.retain(|time| !(210..390).contains(&((time - WED_3_JUL) / MINUTE)));
    let data = feed("5", STOCK, times);
    let opens = offset("time", "\"60\"", 0, 1, &data);
    assert_eq!(opens[42], Some((WED_3_JUL + 360 * MINUTE) as f64));
    let opens = offset("time", "\"60\"", 0, -1, &data);
    assert_eq!(opens[41], Some((WED_3_JUL + 240 * MINUTE) as f64));
}

/// `time` and `time_close` of the chart's own period, 1, 2 and 7 bars after the
/// last one.
const AHEAD: &str = "plot(time(\"\", bars_back = -1))\nplot(time(\"\", bars_back = -2))\n\
                     plot(time(\"\", bars_back = -7))\nplot(time_close(\"\", bars_back = -1))\n";

/// What [`AHEAD`] reads on bar `bar`.
fn ahead(data: &MarketData, bar: usize) -> Vec<i64> {
    plots(AHEAD, data)
        .iter()
        .map(|plot| plot[bar].expect("a time") as i64)
        .collect()
}

#[test]
fn a_feed_off_the_sessions_grid_goes_on_at_the_charts_length() {
    let (thursday, friday) = (THU_17_DEC, FRI_18_DEC);
    let midnight = |open: i64| open - 570 * MINUTE;
    // Clock-hour bars inside the session, and half-hour bars from 04:00 to
    // 20:00: the bars after the last one are the chart's length apart.
    let hours = |day: i64, count: i64| (0..count).map(move |hour| day + (30 + hour * 60) * MINUTE);
    let clock = feed(
        "60",
        STOCK,
        hours(thursday, 6).chain(hours(friday, 2)).collect(),
    );
    let last = friday + 90 * MINUTE;
    assert_eq!(
        ahead(&clock, 7),
        [60, 120, 420, 120].map(|minutes| last + minutes * MINUTE)
    );
    let extended =
        |day: i64, count: i64| (0..count).map(move |bar| midnight(day) + (240 + bar * 30) * MINUTE);
    let last = friday + 360 * MINUTE;
    let times: Vec<i64> = extended(thursday, 32).chain(extended(friday, 24)).collect();
    assert_eq!(times.last(), Some(&last));
    assert_eq!(
        ahead(&feed("30", STOCK, times), 55),
        [30, 60, 210, 60].map(|minutes| last + minutes * MINUTE)
    );
    for width in 1..=LENGTH {
        let chart = width.to_string();
        let at = |data: &MarketData, bar: usize| {
            let from = data.time[bar];
            let expected = [1, 2, 7, 2].map(|bars| from + bars * width * MINUTE);
            assert_eq!(ahead(data, bar), expected, "{width} minutes, bar {bar}");
        };
        // Bars counted from midnight. They miss the session's grid unless
        // 09:30 is one of them.
        if 570 % width != 0 {
            let inside = |day: i64| {
                (0..1_440)
                    .step_by(width as usize)
                    .filter(|minute| (570..960).contains(minute))
                    .map(move |minute| midnight(day) + minute * MINUTE)
            };
            let data = feed(
                &chart,
                STOCK,
                inside(thursday).chain(inside(friday)).collect(),
            );
            at(&data, data.time.len() - 1);
        }
        // Bars on the grid go on with Monday's open, until one bar before the
        // first open shows that the feed does not keep to the session.
        let mut data = feed(&chart, STOCK, bars(&[thursday, friday], width));
        let last = data.time.len() - 1;
        assert_eq!(ahead(&data, last)[0], MON_21_DEC, "{width} minutes");
        data = feed(
            &chart,
            STOCK,
            [vec![thursday - width * MINUTE], data.time].concat(),
        );
        at(&data, last + 1);
    }
}

/// `call` on the last bar alone. History bars never run it.
fn on_the_last_bar(call: &str, data: &MarketData) -> i64 {
    let plots = plots(&format!("plot(barstate.islast ? {call} : na)\n"), data);
    plots[0].last().copied().flatten().expect("a time") as i64
}

/// Whether `call` on the last bar alone stops the script with a message that
/// holds `named`.
fn assert_refused_on_the_last_bar(call: &str, named: &str, data: &MarketData) {
    let (bar, message) = refusal(&format!("plot(barstate.islast ? {call} : 0)\n"), data);
    assert_eq!(bar, Some(data.time.len() as u32 - 1), "{call}");
    assert!(message.contains(named), "{call}: {message}");
}

#[test]
fn the_sessions_bars_go_on_after_any_last_bar() {
    // Clock-hour bars on Friday, the last one from 11:00. Four more follow it
    // that day, and then seven a day from Monday's open.
    let hours = (0..2).map(|hour| FRI_18_DEC + (30 + hour * 60) * MINUTE);
    let data = feed("60", STOCK, hours.collect());
    let afternoon = 240 * MINUTE;
    for (call, expected) in [
        ("time(\"240\", bars_back = -1)", FRI_18_DEC),
        (
            "time_close(\"240\", bars_back = -1)",
            FRI_18_DEC + afternoon,
        ),
        ("time(\"240\", bars_back = -4)", FRI_18_DEC + afternoon),
        ("time(\"240\", bars_back = -5)", MON_21_DEC),
        ("time(\"240\", bars_back = -11)", MON_21_DEC + afternoon),
        ("time(\"240\", bars_back = -12)", TUE_22_DEC),
        (
            "time(\"240\", bars_back = -12, timeframe_bars_back = 1)",
            MON_21_DEC + afternoon,
        ),
    ] {
        assert_eq!(on_the_last_bar(call, &data), expected, "{call}");
    }
    // After a last bar outside the session, at 09:00, at 16:00 or on a
    // Saturday, they start at the next open.
    for (last, open) in [
        (FRI_18_DEC - 30 * MINUTE, FRI_18_DEC),
        (FRI_18_DEC + LENGTH * MINUTE, MON_21_DEC),
        (FRI_18_DEC + DAY, MON_21_DEC),
    ] {
        let data = feed("30", STOCK, [bars(&[THU_17_DEC], 30), vec![last]].concat());
        for (count, minutes) in [(1, 0), (2, 0), (3, 60), (13, 360)] {
            let call = format!("time(\"60\", bars_back = -{count})");
            let expected = open + minutes * MINUTE;
            assert_eq!(on_the_last_bar(&call, &data), expected, "{last}: {call}");
        }
    }
}

#[test]
fn a_session_of_one_weekday_goes_on_a_week_later() {
    let monday = MON_21_DEC - 7 * DAY;
    for last in [monday + 360 * MINUTE, THU_17_DEC, FRI_18_DEC] {
        let mut times = bars(&[monday], 30);
        times.extend((last > times[12]).then_some(last));
        let data = feed("30", "0930-1600:2", times);
        for (count, expected) in [(1, MON_21_DEC), (14, MON_21_DEC + 7 * DAY)] {
            let call = format!("time(\"60\", bars_back = -{count})");
            assert_eq!(on_the_last_bar(&call, &data), expected, "{last}: {call}");
        }
    }
}

#[test]
fn bars_are_not_counted_past_a_close_that_the_clock_reads_twice() {
    // Five-minute bars of Thursday 31 October 2024 in Cairo, which had 25
    // hours. The one from 23:00 came twice, and a market may trade in both.
    let midnight = 1_730_322_000_000;
    let at = |bar: usize| midnight + bar as i64 * 5 * MINUTE;
    for last in [258, 275, 276, 287, 288, 293, 299] {
        let mut data = feed("5", "0000-2359:23456", (0..=last).map(at).collect());
        data.syminfo.timezone = "Africa/Cairo".to_string();
        for count in [1, 2, 6, 13, 30] {
            let call = format!("time(\"\", bars_back = -{count})");
            assert_eq!(
                on_the_last_bar(&call, &data),
                at(last + count),
                "{last}: {call}"
            );
            let call = format!("time(\"60\", bars_back = -{count})");
            if last + count < 24 * 12 {
                let open = at((last + count) / 12 * 12);
                assert_eq!(on_the_last_bar(&call, &data), open, "{last}: {call}");
            } else {
                let named = "changes inside session `0000-2359:23456`";
                assert_refused_on_the_last_bar(&call, named, &data);
            }
        }
    }
}

#[test]
fn a_bar_outside_the_session_does_not_hide_the_next_bars_bucket() {
    let days = [WED_16_DEC, THU_17_DEC, FRI_18_DEC, MON_21_DEC];
    // A bar of the closing auction at 16:00, or one before an open.
    for stray in [WED_16_DEC + LENGTH * MINUTE, THU_17_DEC - 5 * MINUTE] {
        for (step, width) in [(5, 60), (5, 240), (30, 60), (30, 240)] {
            let call = format!("time(\"{width}\", bars_back = -1)");
            let clean = bars(&days, step);
            for next in (clean.len() / 2..clean.len()).step_by(if step == 5 { 7 } else { 1 }) {
                let mut times = [&clean[..next], &[stray]].concat();
                times.sort_unstable();
                let data = feed(&step.to_string(), STOCK, times);
                let day = days.iter().rfind(|open| **open <= clean[next]);
                let day = *day.expect("a day");
                let expected = clean[next] - (clean[next] - day) % (width * MINUTE);
                assert_eq!(on_the_last_bar(&call, &data), expected, "{call}: {next}");
            }
        }
        // Another bucket of the same day needs no other bar. The days before
        // are looked up among the feed's bars, which then all need a bucket.
        let mut times = bars(&days[..3], 5);
        times.truncate(times.len() - 55);
        let clean = feed("5", STOCK, times.clone());
        assert_eq!(times.last(), Some(&(FRI_18_DEC + 110 * MINUTE)));
        times.push(stray);
        times.sort_unstable();
        let place = times.iter().position(|time| *time == stray);
        let data = feed("5", STOCK, times);
        let call = "time(\"60\", bars_back = -1, timeframe_bars_back = 1)";
        assert_eq!(on_the_last_bar(call, &data), FRI_18_DEC);
        let call = "time(\"60\", bars_back = -1, timeframe_bars_back = 2)";
        assert_eq!(on_the_last_bar(call, &clean), THU_17_DEC + 360 * MINUTE);
        let named = format!(
            "bar {} (opening at {stray}) is outside",
            place.expect("a bar")
        );
        assert_refused_on_the_last_bar(call, &named, &data);
    }
}

#[test]
fn a_live_bar_outside_the_session_does_not_hide_the_next_bars_bucket() {
    let source = "plot(barstate.islast ? time(\"60\", bars_back = -1) : na)\n";
    let program = compile(&format!("//@version=6\nindicator(\"T\")\n{source}"));
    let data = feed("30", STOCK, bars(&[THU_17_DEC, FRI_18_DEC], 30));
    let mut session =
        IncrementalSession::new(&program, &data, &RunOptions::default()).expect("session");
    let mut times = data.time;
    // The closing auction, and then Monday's first bars.
    for (time, next) in [
        (FRI_18_DEC + LENGTH * MINUTE, MON_21_DEC),
        (MON_21_DEC, MON_21_DEC),
        (MON_21_DEC + 30 * MINUTE, MON_21_DEC + 60 * MINUTE),
        (MON_21_DEC + 60 * MINUTE, MON_21_DEC + 60 * MINUTE),
        (MON_21_DEC + 90 * MINUTE, MON_21_DEC + 120 * MINUTE),
    ] {
        let bar = times.len();
        times.push(time);
        for closing in [false, true] {
            let outcome = session.advance(&[tick(bar, time, 1.0, closing)]);
            assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
            assert_eq!(floats(&outcome.plots[0].values)[bar], Some(next as f64));
        }
        let data = feed("30", STOCK, times.clone());
        assert_eq!(on_the_last_bar("time(\"60\", bars_back = -1)", &data), next);
    }
}

#[test]
fn a_live_feed_that_leaves_the_session_is_projected_like_one_run_over_it() {
    let program = compile(&format!("//@version=6\nindicator(\"T\")\n{AHEAD}"));
    let data = feed("5", STOCK, bars(&[FRI_18_DEC], 5));
    let mut session =
        IncrementalSession::new(&program, &data, &RunOptions::default()).expect("session");
    // Monday's first bar, then one before Tuesday's open: from there on the
    // feed does not keep to the session.
    let mut times = data.time;
    for (time, next) in [
        (MON_21_DEC, MON_21_DEC + 5 * MINUTE),
        (TUE_22_DEC - 5 * MINUTE, TUE_22_DEC),
        (TUE_22_DEC + 385 * MINUTE, TUE_22_DEC + 390 * MINUTE),
    ] {
        let bar = times.len();
        times.push(time);
        for closing in [false, true] {
            let outcome = session.advance(&[tick(bar, time, 1.0, closing)]);
            assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
            let live: Vec<_> = outcome
                .plots
                .iter()
                .map(|plot| floats(&plot.values)[bar].expect("a time") as i64)
                .collect();
            assert_eq!(live[0], next, "bar {bar}");
            assert_eq!(live, ahead(&feed("5", STOCK, times.clone()), bar));
        }
        assert_eq!(session.vm.session_scan.checked, bar + 1);
    }
}

/// Charts of a day session in three time zones, over six weeks that hold a clock
/// change in New York and Sydney.
fn session_charts() -> Vec<MarketData> {
    let mut charts = Vec::new();
    for timezone in ["America/New_York", "Australia/Sydney", "Asia/Kolkata"] {
        let zone = crate::resolve_timezone(timezone).expect("a zone");
        for start in [FRI_8_MAR, FRI_1_NOV].map(|open| open / DAY - 14) {
            // The second session names no weekdays, so it trades all seven.
            for session in [STOCK, "0930-1600"] {
                for step in [30, 65, 240] {
                    let times = (start..start + 42)
                        .filter(|day| session != STOCK || !matches!((day + 4) % 7, 0 | 6))
                        .flat_map(|day| {
                            let minutes = (570..960).step_by(step as usize);
                            minutes.map(move |minute| day * DAY + minute * MINUTE)
                        })
                        .map(|local| crate::session::utc_from_local_ms(&zone, local));
                    let mut data = feed(&step.to_string(), session, times.collect());
                    data.syminfo.timezone = timezone.to_string();
                    charts.push(data);
                }
            }
        }
    }
    charts
}

#[test]
fn a_bar_after_the_feed_is_the_one_a_longer_feed_holds() {
    const COUNTS: [usize; 5] = [1, 2, 3, 8, 30];
    for (number, whole) in session_charts().iter().enumerate() {
        for timeframe in ["", "90", "300", "720"] {
            let calls = ["time", "time_close"];
            if crate::timeframe_in_seconds(timeframe)
                <= crate::timeframe_in_seconds(&whole.timeframe)
                && !timeframe.is_empty()
            {
                continue;
            }
            let real = calls.map(|call| format!("plot({call}(\"{timeframe}\"))\n"));
            let real = plots(&real.concat(), whole);
            // From the last bar, and from the one before it.
            let mut source = String::new();
            for call in calls {
                for count in COUNTS {
                    for bar in [0, 1] {
                        let back = count + bar;
                        source += &format!("plot(last_bar_index - bar_index == {bar} ? {call}(\"{timeframe}\", bars_back = -{back}) : na)\n");
                    }
                }
            }
            for cut in 0..3 {
                // The feeds end at each place of a day, before the clock change and
                // after it.
                let last = 2 + (number * 7 + cut * 11) % (whole.time.len() - 32);
                let mut data = feed(&whole.timeframe, "", whole.time[..=last].to_vec());
                data.syminfo = whole.syminfo.clone();
                let read = plots(&source, &data);
                for (real, read) in real.iter().zip(read.chunks(2 * COUNTS.len())) {
                    for (pair, count) in read.chunks(2).zip(COUNTS) {
                        let context = format!(
                            "{} `{}` {}, \"{timeframe}\", {count} after bar {last}",
                            whole.syminfo.timezone, whole.syminfo.session_hours, whole.timeframe
                        );
                        assert_eq!(pair[0][last], real[last + count], "{context}");
                        assert_eq!(pair[1][last - 1], real[last + count], "{context}");
                    }
                }
            }
        }
    }
}

#[test]
fn a_bar_far_after_the_feed_costs_an_instruction_a_day() {
    // One bar a day: the bar 500 after the last one is 500 trading days on.
    let data = feed("390", STOCK, vec![FRI_18_DEC]);
    let error = |count: i64| {
        let source =
            format!("//@version=6\nindicator(\"T\")\nplot(time(\"\", bars_back = -{count}))\n");
        let options = RunOptions {
            max_instructions_per_run: 200,
            ..RunOptions::default()
        };
        let outcome = run(&compile(&source), &data, &options);
        outcome.errors.first().map(|error| error.kind)
    };
    assert_eq!(error(1), None);
    let limit = RuntimeErrorKind::RunInstructionLimitExceeded;
    assert_eq!(error(500), Some(limit));
}

/// What `time(timeframe)` reads for the bar `count` after bar `bar`, which the
/// feed does not hold, wherever a day session has no say: the bars after bar `bar`
/// are the chart's length apart, and buckets of the timeframe's length count from
/// the feed's first bar.
fn counted_from_the_first_bar(data: &MarketData, bar: usize, count: i64, timeframe: &str) -> i64 {
    let length = |timeframe: &str| crate::timeframe_in_seconds(timeframe) * 1_000;
    let (first, target) = (
        data.time[0],
        data.time[bar] + count * length(&data.timeframe),
    );
    target - (target - first) % length(timeframe)
}

#[test]
fn any_other_bucket_after_the_feed_counts_from_its_first_bar() {
    // Monday 1 January 2024, 00:00 UTC.
    let new_year = 1_704_067_200_000;
    let new_york = "America/New_York";
    // Chart, session, timezone, days, and the first and last minute of a day.
    for (chart, session, timezone, days, from, to) in [
        // Days and longer on a day session: on its grid and off it, in daily bars
        // from the open and from midnight, and in weekly ones.
        ("30", STOCK, new_york, 12, 870, 1_260),
        ("60", STOCK, new_york, 12, 900, 1_260),
        ("D", STOCK, new_york, 40, 870, 871),
        ("D", STOCK, new_york, 40, 0, 1),
        ("W", STOCK, new_york, 100, 870, 871),
        // Around the clock, from 05:15, and in bars that open again at midnight.
        ("15", "24x7", "UTC", 1, 315, 4_000),
        ("50", "24x7", "UTC", 5, 0, 1_440),
        ("50", "", "UTC", 5, 0, 1_440),
        ("D", "24x7", new_york, 40, 300, 301),
        // Several periods, a session that opens the evening before, and none.
        ("30", "0900-1130,1230-1500", "UTC", 5, 540, 690),
        ("30", "1700-1600", new_york, 5, 0, 1_260),
        ("30", "", new_york, 5, 870, 1_260),
    ] {
        let step = crate::timeframe_in_seconds(chart) as usize / 60;
        let times: Vec<i64> = (0..days)
            .filter(|day| session != STOCK || day % 7 < 5 && (chart != "W" || day % 7 == 0))
            .flat_map(|day| {
                let minutes = (from..to).step_by(step);
                minutes.map(move |minute| new_year + day * DAY + minute * MINUTE)
            })
            .collect();
        for lanes in 0..4 {
            let last = times.len() - 1 - lanes;
            let mut data = feed(chart, session, times[..=last].to_vec());
            data.syminfo.timezone = timezone.to_string();
            if lanes % 2 == 1 {
                data.time_close = data.time.iter().map(|open| open + 10 * MINUTE).collect();
            }
            if lanes / 2 == 1 {
                let dates = data.time.iter().map(|open| open / DAY * DAY);
                data.trading_day = dates.collect();
            }
            let mut source = String::new();
            let mut expected = Vec::new();
            for timeframe in ["60", "240", "D", "W", "2W", "M", "3M"] {
                let seconds = crate::timeframe_in_seconds(timeframe);
                if seconds as usize <= step * 60 || session == STOCK && seconds < 86_400 {
                    continue;
                }
                for count in [1, 9, 499] {
                    let open = counted_from_the_first_bar(&data, last, count, timeframe);
                    for (call, time) in [("time", open), ("time_close", open + seconds * 1_000)] {
                        let call = format!("{call}(\"{timeframe}\", bars_back = -{count})");
                        source += &format!("plot(barstate.islast ? {call} : na)\n");
                        expected.push((call, time));
                    }
                }
            }
            for (plot, (call, time)) in plots(&source, &data).iter().zip(expected) {
                let context = format!("{call}: {chart} `{session}` {timezone}, lanes {lanes}");
                assert_eq!(plot[last], Some(time as f64), "{context}");
            }
        }
    }
}

#[test]
fn the_count_from_the_first_bar_finds_these_buckets_of_a_longer_feed() {
    // Monday 1 January 2024, 00:00 UTC.
    let new_year = 1_704_067_200_000;
    let chart = |chart: &str, session: &str, timezone: &str, times: Vec<i64>| {
        let mut data = feed(chart, session, times);
        data.syminfo.timezone = timezone.to_string();
        data
    };
    // 50-minute bars that open again at midnight, to Tuesday at 23:20.
    let bars = (0..3).flat_map(|day| (0..29).map(move |bar| day * DAY + bar * 50 * MINUTE));
    let bars = bars.map(|since| new_year + since).collect();
    let midnight = chart("50", "24x7", "UTC", bars);
    // Four-hour bars in Berlin from Tuesday 2 January at 01:10 to 17:10 on the
    // 31st. The last one of each day is 50 minutes long.
    let days = (1..31).filter(|day| day % 7 < 5);
    let bars = days.flat_map(|day| (0..6).map(move |bar| day * DAY + (10 + bar * 240) * MINUTE));
    let bars = bars.map(|since| new_year + since).collect();
    let mut evening = chart("240", "0110-2200:23456", "Europe/Berlin", bars);
    let closes = |(bar, open): (usize, &i64)| open + if bar % 6 == 5 { 50 } else { 240 } * MINUTE;
    evening.time_close = evening.time.iter().enumerate().map(closes).collect();
    // Daily bars from New York's midnights to the ninth of March. The next one is
    // an hour short.
    let bars = (0..70).map(|day| new_year + day * DAY + 300 * MINUTE);
    let mut short = chart("D", "24x7", "America/New_York", bars.collect());
    short.time_close = short.time[1..].to_vec();
    short.time_close.push(new_year + 70 * DAY + 240 * MINUTE);
    for (whole, last, timeframe, open) in [
        (&midnight, 57, "60", new_year + 2 * DAY),
        (&midnight, 57, "240", new_year + 2 * DAY),
        (&midnight, 57, "D", new_year + 2 * DAY),
        (&evening, 130, "M", evening.time[0]),
        (&short, 68, "W", short.time[63]),
    ] {
        let real = &plots(&format!("plot(time(\"{timeframe}\"))\n"), whole)[0];
        assert_eq!(real[last + 1], Some(open as f64), "{timeframe}, {last}");
        let mut data = feed(&whole.timeframe, "", whole.time[..=last].to_vec());
        data.syminfo = whole.syminfo.clone();
        data.time_close = whole.time_close.iter().take(last + 1).copied().collect();
        let call = format!("time(\"{timeframe}\", bars_back = -1)");
        assert_eq!(on_the_last_bar(&call, &data), open, "{call}, {last}");
    }
}

#[test]
fn an_offset_from_or_onto_a_day_that_opens_twice_is_refused() {
    // The hour from 01:00 on Sunday 3 November 2024 came twice, first at 05:00
    // UTC. Friday and Saturday had it once.
    let sunday = 1_730_610_000_000;
    let hour = |open: i64| (0..4).map(move |bar| open + bar * 15 * MINUTE);
    let refused = |data: &MarketData, call: &str| {
        let (_, message) = refusal(&format!("plot(barstate.islast ? {call} : 0)\n"), data);
        assert!(
            message.contains("changes inside session `0100-0200`"),
            "{call}: {message}"
        );
    };
    let before = feed(
        "15",
        "0100-0200",
        hour(sunday - 2 * DAY).chain(hour(sunday - DAY)).collect(),
    );
    refused(&before, "time(\"30\", timeframe_bars_back = -1)");
    refused(&before, "time(\"30\", bars_back = -1)");
    // The chart's own period needs no bucket: the bars are its length apart.
    let next = |data: &MarketData| on_the_last_bar("time(\"\", bars_back = -1)", data);
    assert_eq!(next(&before), sunday - DAY + 60 * MINUTE);
    assert_eq!(
        offset("time", "\"30\"", 0, 3, &before)[7],
        Some((sunday - 2 * DAY) as f64)
    );
    // The clock is an hour behind from then on.
    let monday = sunday + DAY + 60 * MINUTE;
    let call = "plot(barstate.islast ? time(\"30\", timeframe_bars_back = -3) : na)\n";
    assert_eq!(plots(call, &before)[0][7], Some(monday as f64));
    for once in [sunday, sunday + 60 * MINUTE] {
        let data = feed("15", "0100-0200", hour(once).collect());
        refused(&data, "time(\"30\", timeframe_bars_back = 2)");
        refused(&data, "time(\"30\", bars_back = -1)");
        assert_eq!(next(&data), once + 60 * MINUTE);
    }
}

#[test]
fn an_offset_onto_a_day_whose_clock_changes_in_the_session_is_refused() {
    // Friday 8 March 2024, 01:00 to 09:00. Nine buckets on is Sunday.
    let friday = 1_709_877_600_000;
    let data = feed(
        "30",
        "0100-0900",
        (0..16).map(|bar| friday + bar * 30 * MINUTE).collect(),
    );
    let saturday = offset("time", "\"60\"", 0, -8, &data);
    assert_eq!(saturday[0], Some((friday + DAY) as f64));
    // Seventeen chart bars on is Sunday as well, and 33 pass over it to a day
    // that no count of bars finds.
    for call in [
        "time(\"60\", timeframe_bars_back = -16)",
        "time(\"60\", bars_back = -17)",
        "time(\"60\", bars_back = -33)",
        "time(\"60\", bars_back = -16, timeframe_bars_back = -8)",
    ] {
        let (_, message) = refusal(&format!("plot(barstate.islast ? {call} : 0)\n"), &data);
        assert!(
            message.contains("changes inside session `0100-0900`"),
            "{call}: {message}"
        );
    }
    // The chart's own period has no buckets to refuse. It follows the session to
    // Saturday, and is the chart's length apart when Sunday is on the way.
    let own = |count: i64| {
        let call = format!("time(timeframe.period, bars_back = -{count})");
        on_the_last_bar(&call, &data)
    };
    assert_eq!(own(16), friday + DAY + 15 * 30 * MINUTE);
    for count in [17, 33] {
        assert_eq!(own(count), friday + (15 + count) * 30 * MINUTE);
    }
    // A Sunday that the feed shows without trades is no trading day.
    let monday = friday + 3 * DAY - 60 * MINUTE;
    let nights = [friday - DAY, friday, monday]
        .into_iter()
        .flat_map(|open| (0..16).map(move |bar| open + bar * 30 * MINUTE));
    let data = feed("30", "0100-0900", nights.collect());
    let opens = offset("time", "\"60\"", 0, 9, &data);
    assert_eq!(opens[32], Some((friday - DAY + 7 * 60 * MINUTE) as f64));
}

#[test]
fn the_charts_next_bar_follows_a_clock_that_changes_inside_the_session() {
    // A session of nearly the whole day, over 9 and 10 March 2024, when New York
    // skipped the hour from 02:00.
    let saturday = FRI_8_MAR - 570 * MINUTE + DAY;
    let quarters =
        |bars: i64| -> Vec<i64> { (0..bars).map(|bar| saturday + bar * 15 * MINUTE).collect() };
    for session in ["0000-2359", "0000-2359:1234567"] {
        // The last bar opens on Saturday at 12:00 and 23:45, and on Sunday at 01:45
        // and 12:45.
        for bars in [49, 96, 104, 144] {
            let data = feed("15", session, quarters(bars));
            let last = data.time.len() - 1;
            // Some counts pass the change, and some do not.
            for count in [1, 3, 47, 60, 300] {
                let steps = |count: i64| data.time[last] + count * 15 * MINUTE;
                let call = |name, more| format!("{name}(\"\", bars_back = -{count}{more})");
                let context = format!("{session}, {bars} bars, {count} on");
                for (call, open) in [
                    (call("time", ""), steps(count)),
                    (call("time_close", ""), steps(count + 1)),
                    (call("time", ", timeframe_bars_back = -2"), steps(count + 2)),
                ] {
                    assert_eq!(on_the_last_bar(&call, &data), open, "{context}: {call}");
                }
            }
            // Days go on too: the next bar is on Saturday or Sunday.
            let day = saturday + if bars < 96 { 0 } else { DAY };
            assert_eq!(on_the_last_bar("time(\"D\", bars_back = -1)", &data), day);
            // An hour of that Sunday is not settled, whichever bar reads it.
            let call = "plot(barstate.islast ? time(\"60\", bars_back = -60) : 0)\n";
            let (_, message) = refusal(call, &data);
            assert!(message.contains("clock"), "{message}");
        }
    }
}

fn tick(bar_index: usize, time: i64, close: f64, is_bar_close: bool) -> Tick {
    Tick {
        bar_index,
        open: close,
        high: close,
        low: close,
        close,
        volume: 1.0,
        time,
        trading_day: None,
        is_bar_close,
    }
}

#[test]
fn a_live_session_groups_like_one_run_over_its_bars() {
    let source = "//@version=6\nindicator(\"T\")\nplot(time(\"60\"))\nplot(time_close(\"60\"))\n\
                  plot(time(\"60\", timeframe_bars_back = 1))\n\
                  plot(request.security(syminfo.tickerid, \"60\", close))\n";
    let program = compile(source);
    // The first bars of three of Monday's buckets are missing.
    let mut times = bars(&[FRI_8_MAR, MON_11_MAR], 5);
    times.retain(|time| ![0, 5, 60, 240].contains(&((time - MON_11_MAR) / MINUTE)));
    let whole = feed("5", STOCK, times);
    let expected = run(&program, &whole, &RunOptions::default());
    assert!(expected.errors.is_empty(), "{:?}", expected.errors);
    let expected: Vec<_> = expected
        .plots
        .iter()
        .map(|plot| floats(&plot.values))
        .collect();
    let history = 70;
    let data = feed("5", STOCK, whole.time[..history].to_vec());
    let mut session =
        IncrementalSession::new(&program, &data, &RunOptions::default()).expect("session");
    let mut reserved = Vec::new();
    for bar in history..whole.time.len() {
        for (close, closing) in [(0.5, false), (0.25, false), (bar as f64, true)] {
            let outcome = session.advance(&[tick(bar, whole.time[bar], close, closing)]);
            assert!(outcome.errors.is_empty(), "bar {bar}: {:?}", outcome.errors);
            for (plot, expected) in outcome.plots.iter().zip(&expected).take(3) {
                assert_eq!(floats(&plot.values), expected[..=bar], "bar {bar}");
            }
            if closing {
                // A request shows a bucket on the last bar supplied for it, so
                // a run that ends at this bar tells what it must show here.
                let so_far = feed("5", STOCK, whole.time[..=bar].to_vec());
                let fresh = run(&program, &so_far, &RunOptions::default());
                let shown = |plots: &[crate::PlotSeries]| floats(&plots[3].values)[bar];
                assert_eq!(shown(&outcome.plots), shown(&fresh.plots), "bar {bar}");
            }
        }
        let grouped = resample::resample_timeframe(&session.vm.data, "60");
        let opens = &session.vm.time_func_memo["60"];
        for (bar, bucket) in grouped.bucket_of.iter().enumerate() {
            assert_eq!(
                opens.get(bar),
                Some(grouped.bars[*bucket].time),
                "bar {bar}"
            );
        }
        assert_eq!(opens.scan_ref().session_checked, bar + 1);
        reserved.push(session.vm.bytes_reserved);
    }
    let growth: Vec<usize> = reserved.windows(2).map(|pair| pair[1] - pair[0]).collect();
    assert!(
        growth.windows(2).all(|pair| pair[0] == pair[1]),
        "{growth:?}"
    );
}

#[test]
fn a_live_session_refuses_the_first_bar_outside_its_hours() {
    let program = compile("//@version=6\nindicator(\"T\")\nplot(time(\"60\"))\n");
    let data = feed("5", STOCK, bars(&[FRI_8_MAR], 5));
    let mut session =
        IncrementalSession::new(&program, &data, &RunOptions::default()).expect("session");
    let close = FRI_8_MAR + LENGTH * MINUTE;
    let outcome = session.advance(&[tick(78, close, 1.0, false)]);
    let error = outcome.errors.first().expect("a refusal");
    assert_eq!(error.kind, RuntimeErrorKind::Unsupported);
    assert!(error.message.contains("bar 78"), "{}", error.message);
}
