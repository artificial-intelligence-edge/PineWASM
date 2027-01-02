//! Where a daily bar ends when the host sends no `timeClose`, and what does not move
//! its close or `time_close(timeframe)`. The instants come from another implementation
//! of the IANA rules.
use super::day_session_buckets::{
    feed, on_the_last_bar, plots, tick, DAY, FRI_8_MAR, MINUTE, MON_11_MAR, STOCK, WED_3_JUL,
};
use super::{compile, floats, run};
use crate::{IncrementalSession, MarketData, RequestTimeframeBars, RunOptions, RuntimeErrorKind};

const HOUR: i64 = 60 * MINUTE;
/// 16:00 in New York on Monday 4 March 2024.
const MONDAY_CLOSE: i64 = 1_709_586_000_000;
/// From 16:00 in New York back to 09:30, to midnight, and to 00:00 UTC, in winter.
const STAMPS: [i64; 3] = [390 * MINUTE, 16 * HOUR, 21 * HOUR];

/// 4 to 8 March 2024 in New York, each bar stamped `back` before 16:00.
fn march(back: i64) -> MarketData {
    let opens = (0..5).map(|day| MONDAY_CLOSE + day * DAY - back);
    feed("1D", STOCK, opens.collect())
}

fn all(values: impl IntoIterator<Item = i64>) -> Vec<Option<f64>> {
    let values = values.into_iter();
    values.map(|value| Some(value as f64)).collect()
}

/// Bars whose prices are 1, 2, 3 and so on.
fn host_bars(time: Vec<i64>, time_close: Vec<i64>) -> RequestTimeframeBars {
    let price: Vec<f64> = (1..=time.len()).map(|bar| bar as f64).collect();
    RequestTimeframeBars {
        open: price.clone(),
        high: price.clone(),
        low: price.clone(),
        close: price.clone(),
        volume: price,
        time,
        time_close,
    }
}

#[test]
fn a_daily_bar_closes_with_its_session() {
    let reads = "plot(time_close)\nplot(time_close(\"\"))\nplot(time_close(\"1D\"))\nplot(time_close(\"D\"))\nplot(time_close(\"1440\"))\nplot(request.security(syminfo.tickerid, \"\", time_close))\n";
    let once = "plot(timenow)\nplot(time_close(\"1W\"))\n";
    let opens = "plot(time)\nplot(time(\"\"))\nplot(time(\"1D\"))\n";
    let closes = all((0..5).map(|day| MONDAY_CLOSE + day * DAY));
    for stamp in STAMPS {
        for chart in ["1D", "D", "1440"] {
            let mut data = march(stamp);
            data.timeframe = chart.into();
            for plot in plots(reads, &data) {
                assert_eq!(plot, closes, "{chart}, {stamp}");
            }
            for plot in plots(once, &data) {
                assert_eq!(plot, all([MONDAY_CLOSE + 4 * DAY; 5]), "{chart}, {stamp}");
            }
            for plot in plots(opens, &data) {
                assert_eq!(plot, all(data.time.iter().copied()), "{chart}, {stamp}");
            }
        }
    }
}

#[test]
fn every_way_to_ask_for_a_daily_close_gives_the_same_one() {
    let body = "tf = input.timeframe(\"1D\", \"Period\")\n\
        own = input.timeframe(\"\", \"Own\")\n\
        changing = bar_index % 2 == 0 ? \"1D\" : \"\"\n\
        end(simple string period) => time_close(period)\n\
        float inside = na\n\
        if close >= 0\n    for i = 0 to 1\n        inside := time_close(\"1D\")\n\
        [a, b] = request.security(syminfo.tickerid, \"\", [time_close, close])\n\
        plot(time_close(tf))\n\
        plot(time_close(own))\n\
        plot(time_close(changing))\n\
        plot(time_close(timeframe = \"1D\", bars_back = 0))\n\
        plot(time_close(timeframe.period, session.regular))\n\
        plot(end(\"1D\"))\n\
        plot(inside)\n\
        plot(a)\n\
        plot(time_close[1] + 86400000)\n\
        plot(time_close(\"1D\", bars_back = 1) + 86400000)\n\
        plot(time_close(\"1D\", timeframe_bars_back = 1) + 86400000)\n";
    let closes = all((0..5).map(|day| MONDAY_CLOSE + day * DAY));
    for declaration in ["indicator(\"T\")", "strategy(\"T\")"] {
        let program = compile(&format!("//@version=6\n{declaration}\n{body}"));
        let outcome = run(&program, &march(STAMPS[0]), &RunOptions::default());
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        assert_eq!(outcome.plots.len(), 11);
        for (index, plot) in outcome.plots.iter().enumerate() {
            let from = usize::from(index >= 8);
            assert_eq!(
                floats(&plot.values)[from..],
                closes[from..],
                "{declaration}: {index}"
            );
        }
    }
}

/// A request that names the chart's timeframe reads the chart's own bars, so it has
/// their closes. The closes of longer bars are known to the host only. Such a request
/// stops, and does not return a close worked out here.
#[test]
fn a_request_that_names_a_longer_timeframe_still_needs_a_supplied_close() {
    let source = |timeframe: &str| {
        format!("plot(request.security(syminfo.tickerid, \"{timeframe}\", time_close))\n")
    };
    let mut data = march(STAMPS[0]);
    let closes: Vec<i64> = (0..5).map(|day| MONDAY_CLOSE + day * DAY).collect();
    for own in ["1D", "D"] {
        assert_eq!(plots(&source(own), &data), [all(closes.iter().copied())]);
    }
    let program = compile(&format!("//@version=6\nindicator(\"T\")\n{}", source("1W")));
    let outcome = run(&program, &data, &RunOptions::default());
    let error = outcome.errors.first().expect("an error");
    assert_eq!(error.kind, RuntimeErrorKind::Unsupported);
    assert!(error.message.contains("requestTimeClose"), "{error:?}");
    data.time_close = closes.clone();
    data.request_time_close
        .insert("1W".into(), vec![closes[4]; 5]);
    let outcome = run(&program, &data, &RunOptions::default());
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    let mut weekly = vec![None; 4];
    weekly.push(Some(closes[4] as f64));
    assert_eq!(floats(&outcome.plots[0].values), weekly);
}

/// A session argument can end the bar earlier, and not later.
#[test]
fn a_session_argument_clips_the_daily_close() {
    let source = "plot(time_close(\"1D\", \"0930-1600\"))\nplot(time_close(\"1D\", \"0400-2000\"))\nplot(time_close(\"1D\", \"0400-1200\"))\n";
    let values = plots(source, &march(STAMPS[0]));
    let closes = |back: i64| all((0..5).map(|day| MONDAY_CLOSE + day * DAY - back));
    assert_eq!(values, [closes(0), closes(0), closes(4 * HOUR)]);
    // Midnight is outside those hours.
    let values = plots(source, &march(STAMPS[1]));
    assert_eq!(values[0], [None; 5]);
}

#[test]
fn a_daily_bar_after_the_feed_closes_like_the_one_of_a_longer_feed() {
    // Monday's bar comes after the clocks went forward on Sunday.
    let close = MON_11_MAR + 390 * MINUTE;
    // The stamp of 00:00 UTC does not move with the clock.
    for (stamp, summer) in [(STAMPS[0], 0), (STAMPS[1], 0), (STAMPS[2], HOUR)] {
        let short = march(stamp);
        let mut long = short.clone();
        long.time.push(close - stamp + summer);
        for lane in [
            &mut long.open,
            &mut long.high,
            &mut long.low,
            &mut long.close,
            &mut long.volume,
        ] {
            lane.push(1.0);
        }
        assert_eq!(on_the_last_bar("time_close", &long), close, "{stamp}");
        for call in [
            "time_close(\"1D\", bars_back = -1)",
            "time_close(\"\", timeframe_bars_back = -1)",
        ] {
            assert_eq!(on_the_last_bar(call, &short), close, "{call}, {stamp}");
        }
    }
}

/// The evening before opens the trading day, and Friday evening opens Monday's, also
/// when no period crosses midnight.
#[test]
fn a_bar_from_friday_evening_closes_on_monday() {
    // 21:00 in Shanghai on Thursday 4 and Friday 5 January 2024.
    let (thursday, friday) = (1_704_373_200_000, 1_704_459_600_000);
    for hours in [
        "2100-2300,0900-1500:23456",
        "2100-2300,0900-1130,1330-1500:23456",
        "2100-0230,0900-1500:23456",
    ] {
        let mut data = feed("1D", hours, vec![thursday, friday]);
        data.syminfo.timezone = "Asia/Shanghai".into();
        let source = "plot(time_close)\nplot(time_close(\"1D\"))\n";
        for plot in plots(source, &data) {
            assert_eq!(plot, all([thursday + 18 * HOUR, friday + 66 * HOUR]));
        }
        // The next bar opens on Monday evening and closes on Tuesday.
        let next = friday + 3 * DAY;
        let read = |call: &str| on_the_last_bar(call, &data);
        assert_eq!(read("time(\"1D\", bars_back = -1)"), next, "{hours}");
        assert_eq!(
            read("time_close(\"1D\", bars_back = -1)"),
            next + 18 * HOUR,
            "{hours}"
        );
    }
}

/// A currency feed whose bars start at midnight has a bar of its own for Sunday, a day
/// that the session leaves out. It ends before Monday's bar opens, so a request does
/// not read Monday's close on it.
#[test]
fn a_bar_on_a_closed_sunday_ends_before_mondays_opens() {
    // Midnight in New York on 6, 7, 9 and 10 June 2024, a Thursday, Friday, Sunday
    // and Monday.
    const THURSDAY: i64 = 1_717_646_400_000;
    let opens: Vec<i64> = [0, 1, 3, 4].map(|day| THURSDAY + day * DAY).to_vec();
    for (hours, end) in [
        ("1700-1700:23456", 17),
        ("1800-1700:23456", 17),
        ("1700-1600:23456", 16),
    ] {
        let data = feed("1D", hours, opens.clone());
        let source = "plot(time_close)\nplot(time_close[1] > time ? 1 : 0)\n";
        let read = plots(source, &data);
        assert_eq!(read[0], all(opens.iter().map(|open| open + end * HOUR)));
        assert_eq!(read[1], all([0; 4]), "{hours}");
        // Monday's bar follows a feed that ends on Sunday.
        let sunday = feed("1D", hours, opens[..3].to_vec());
        let last = |call: &str| on_the_last_bar(call, &sunday);
        assert_eq!(last("timenow"), opens[2] + end * HOUR, "{hours}");
        assert_eq!(last("time(\"1D\", bars_back = -1)"), opens[3], "{hours}");
    }
    // Days from 17:00 to 17:00 that end on Thursday, Friday and Monday.
    let mut data = feed("1D", "1700-1700:23456", opens);
    let ends = [17, 41, 113].map(|hour| THURSDAY + hour * HOUR);
    let days = host_bars(ends.map(|end| end - DAY).to_vec(), ends.to_vec());
    for symbol in ["E:Y", "E:Z"] {
        let feeds = data.request_feeds.entry(symbol.into()).or_default();
        feeds.insert("1D".into(), days.clone());
    }
    let source = "plot(request.security(close >= 0 ? \"E:Y\" : \"E:Z\", \"1D\", close))\n";
    assert_eq!(plots(source, &data)[0], all([1, 2, 2, 3]));
}

/// A feed can have bars of its own for evenings that the session leaves out. No bar
/// ends after the next one opens, so a request reads nothing of the next bar.
#[test]
fn a_calculated_close_does_not_pass_the_next_bar() {
    // 17:00 in New York on Thursday 6 June 2024.
    const THURSDAY: i64 = 1_717_707_600_000;
    let evenings = |days: &[i64]| days.iter().map(|day| THURSDAY + day * DAY).collect();
    let read = |hours: &str, opens: Vec<i64>| {
        let data = feed("1D", hours, opens);
        let lengths = plots("plot(time_close - time)\n", &data).swap_remove(0);
        let hours = lengths.iter().map(|ms| ms.expect("a close") as i64 / HOUR);
        hours.collect::<Vec<_>>()
    };
    let hours = "1700-1700:23456";
    assert_eq!(read(hours, evenings(&[0, 1, 2, 3, 4])), [24; 5]);
    // A bar for Friday evening only, then Sunday evening's.
    assert_eq!(read(hours, evenings(&[0, 1, 3, 4])), [24, 48, 24, 24]);
    // Without a later bar, Friday evening opens Monday's trading day.
    assert_eq!(read(hours, evenings(&[0, 1])), [24, 72]);
    // 00:00 UTC is 20:00 in New York, when this session opens.
    let utc = (0..5).map(|day| THURSDAY + 3 * HOUR + day * DAY).collect();
    assert_eq!(read("2000-2000:23456", utc), [24; 5]);
    // A request on Friday evening's bar reads what has closed by Saturday evening.
    let mut data = feed("1D", hours, evenings(&[0, 1, 2, 3]));
    let days = host_bars(evenings(&[-1, 0, 1, 2, 3]), evenings(&[0, 1, 2, 3, 4]));
    for symbol in ["E:Y", "E:Z"] {
        let feeds = data.request_feeds.entry(symbol.into()).or_default();
        feeds.insert("1D".into(), days.clone());
    }
    let source = "plot(request.security(close >= 0 ? \"E:Y\" : \"E:Z\", \"1D\", close))\n";
    assert_eq!(plots(source, &data)[0], all([2, 3, 4, 5]));
}

/// New York closed at 13:00 on 3 July 2024. Only the host knows that.
#[test]
fn a_supplied_close_wins_over_the_sessions() {
    let source = "plot(time_close)\nplot(time_close(\"\"))\nplot(time_close(\"1D\"))\nplot(timenow)\nplot(request.security(syminfo.tickerid, \"\", time_close))\n";
    let mut data = feed("1D", STOCK, vec![WED_3_JUL]);
    for plot in plots(source, &data) {
        assert_eq!(plot, all([WED_3_JUL + 390 * MINUTE]));
    }
    data.time_close = vec![WED_3_JUL + 210 * MINUTE];
    for plot in plots(source, &data) {
        assert_eq!(plot, all([WED_3_JUL + 210 * MINUTE]));
    }
}

#[test]
fn a_live_daily_bar_closes_like_one_of_the_history() {
    let program = compile("//@version=6\nindicator(\"T\")\nplot(time_close)\nplot(time_close(\"1D\"))\nplot(time_close(\"1D\", bars_back = -1))\nplot(request.security(syminfo.tickerid, \"\", time_close))\nplot(timenow)\n");
    let saved = serde_json::from_str(&program.to_json()).expect("a saved program");
    // Thursday, Friday, and the Monday and Tuesday after the clocks went forward.
    let opens = [FRI_8_MAR - DAY, FRI_8_MAR, MON_11_MAR, MON_11_MAR + DAY];
    let closes = opens.map(|open| open + 390 * MINUTE);
    for program in [program, saved] {
        let history = feed("1D", STOCK, opens[..2].to_vec());
        let mut session =
            IncrementalSession::new(&program, &history, &RunOptions::default()).expect("session");
        for bar in 1..opens.len() {
            for (price, closing) in [(5.0, false), (6.0, false), (7.0, true)] {
                let live = session.advance(&[tick(bar, opens[bar], price, closing)]);
                assert!(live.errors.is_empty(), "{:?}", live.errors);
                for plot in [0, 1, 3] {
                    let values = floats(&live.plots[plot].values);
                    assert_eq!(values, all(closes[..=bar].iter().copied()), "{plot}");
                }
                let last = |plot: usize| floats(&live.plots[plot].values)[bar];
                let next = closes
                    .get(bar + 1)
                    .map_or(closes[bar] + DAY, |close| *close);
                assert_eq!(last(2), Some(next as f64), "bar {bar}");
                assert_eq!(last(4), Some(closes[bar] as f64), "bar {bar}");
            }
        }
    }
}

/// A daily bar counts as 24 hours long when it is dated for a week, so the earlier
/// close moves no Sunday into the week before.
#[test]
fn the_close_of_a_day_does_not_move_it_to_another_week() {
    // 10:00 in Riyadh from Sunday 7 to Thursday 11 January 2024, and on Sunday 14.
    let sunday = 1_704_610_800_000;
    let opens = [0, 1, 2, 3, 4, 7].map(|day| sunday + day * DAY);
    let mut long = feed("1D", "1000-1500:12345", opens.to_vec());
    long.syminfo.timezone = "Asia/Riyadh".into();
    let source = "plot(time_close)\nplot(time(\"1W\"))\nplot(request.security(syminfo.tickerid, \"1W\", open, lookahead = barmerge.lookahead_on))\n";
    let values = plots(source, &long);
    assert_eq!(values[0], all(opens.map(|open| open + 5 * HOUR)));
    assert_eq!(values[0][0], Some(1_704_628_800_000.0));
    let weeks = [0, 0, 0, 0, 0, 5];
    assert_eq!(values[1], all(weeks.map(|bar: usize| opens[bar])));
    assert_eq!(values[2], weeks.map(|bar| Some(long.open[bar])));
    let mut short = feed("1D", "1000-1500:12345", opens[..5].to_vec());
    short.syminfo.timezone = "Asia/Riyadh".into();
    let next = on_the_last_bar("time(\"1W\", bars_back = -1)", &short);
    assert_eq!(next, opens[5]);
}

/// A host can send daily bars that close 24 hours after their open. Nothing trades
/// between the end of the session and then, so the last one is still known.
#[test]
fn the_hosts_own_daily_bars_are_known_on_their_chart_bar() {
    let mut data = march(STAMPS[0]);
    let closes = data.time.iter().map(|open| open + DAY).collect();
    let bars = host_bars(data.time.clone(), closes);
    data.request_bars.insert("1D".into(), bars);
    let source = "plot(request.security(syminfo.tickerid, \"1D\", close))\n";
    assert_eq!(plots(source, &data)[0], all(1..=5));
}

/// The trading day that a host names is no closing time. Only `timeClose` moves the
/// close of a daily bar.
#[test]
fn a_supplied_trading_day_does_not_move_the_daily_close() {
    // 17:00 in Chicago on Sunday 1 September 2024. Monday was a holiday, so the
    // bar belongs to Tuesday 3 September.
    let sunday = 1_725_228_000_000;
    let source = "plot(time_close)\nplot(time_tradingday)\n";
    let mut data = feed("1D", "1700-1600:23456", vec![sunday]);
    data.syminfo.timezone = "America/Chicago".into();
    data.trading_day = vec![1_725_321_600_000];
    let values = plots(source, &data);
    assert_eq!(values[0], all([sunday + 23 * HOUR]));
    assert_eq!(values[1], all([1_725_321_600_000]));
    data.time_close = vec![sunday + 47 * HOUR];
    assert_eq!(plots(source, &data)[0], all([sunday + 47 * HOUR]));
}

/// The bars and closes that a host sends for requests can follow other hours than the
/// chart, or be stamped on another date than the one on which the trading day opens.
/// `time_close(timeframe)` keeps to the session, and never ends before its chart bar.
#[test]
fn the_closes_of_requested_bars_do_not_move_time_close() {
    // Midnight in New York on Tuesday 2 July 2024.
    const TUESDAY: i64 = 1_719_892_800_000;
    let every =
        |hours: i64, from: i64, count: i64| (0..count).map(move |bar| from + bar * hours * HOUR);
    // The end of each day, first day first, and the chart bars in it.
    let days = |ends: &[(i64, usize)]| -> Vec<i64> {
        let day = |&(end, bars): &(i64, usize)| std::iter::repeat_n(end, bars);
        ends.iter().flat_map(day).collect()
    };
    let end = |day: i64, hour: i64| TUESDAY + day * DAY + hour * HOUR;
    let host = |first: i64, hours: i64| {
        let opens: Vec<i64> = (0..5).map(|day| first + day * DAY).collect();
        let closes = opens.iter().map(|open| open + hours * HOUR).collect();
        host_bars(opens, closes)
    };
    let cases = [
        // Around the clock, where the host's days end at 17:00.
        (
            feed("240", "24x7", every(4, end(0, 9), 9).collect()),
            days(&[(end(1, 0), 4), (end(2, 0), 5)]),
            host(end(-1, 17), 24),
        ),
        // Extended hours, where the host's days end at 16:00.
        (
            feed(
                "120",
                "0400-2000:23456",
                every(2, end(0, 4), 8)
                    .chain(every(2, end(1, 4), 8))
                    .collect(),
            ),
            days(&[(end(0, 20), 8), (end(1, 20), 8)]),
            host(end(0, 0), 16),
        ),
        // Overnight, where the host's days are stamped at midnight and last 24 hours.
        (
            feed(
                "60",
                "1800-1700:23456",
                every(1, end(-1, 18), 23)
                    .chain(every(1, end(0, 18), 23))
                    .collect(),
            ),
            days(&[(end(0, 18), 23), (end(1, 18), 23)]),
            host(end(-1, 0), 24),
        ),
        // The day session, where the host's days last until the next open.
        (
            feed("120", STOCK, every(2, end(0, 9) + 30 * MINUTE, 4).collect()),
            days(&[(end(0, 16), 4)]),
            host(end(0, 9) + 30 * MINUTE, 24),
        ),
    ];
    let source = "plot(time_close(\"1D\"))\nplot(time(\"1D\"))\nplot(time_close(\"1W\"))\nplot(time_close(\"1D\", timeframe_bars_back = 1))\n";
    for (mut plain, closes, requested) in cases {
        let hours = plain.syminfo.session_hours.clone();
        if hours.starts_with("1800") {
            // 00:00 UTC of Tuesday and of Wednesday.
            plain.trading_day = days(&[(end(0, -4), 23), (end(1, -4), 23)]);
        }
        let usual = plots(source, &plain);
        assert_eq!(usual[0], all(closes), "{hours}");
        let mut data = plain;
        data.request_bars.insert("1D".into(), requested);
        assert_eq!(plots(source, &data), usual, "{hours}");
    }
}

/// New York closed at 13:00 on 3 July 2024. A request for the day reads the close that
/// the host sends for it. `time_close("1D")` does not know it, and costs the same.
#[test]
fn a_request_reads_the_early_close_that_time_close_does_not_know() {
    let (early, usual) = (WED_3_JUL + 210 * MINUTE, WED_3_JUL + 390 * MINUTE);
    let mut plain = feed("120", STOCK, vec![WED_3_JUL, WED_3_JUL + 2 * HOUR]);
    plain.time_close = vec![WED_3_JUL + 2 * HOUR, early];
    let mut lane = plain.clone();
    lane.request_time_close.insert("1D".into(), vec![early; 2]);
    let mut bars = plain.clone();
    let day = host_bars(vec![WED_3_JUL], vec![early]);
    bars.request_bars.insert("1D".into(), day);
    let source = "plot(time_close(\"1D\"))\nplot(request.security(syminfo.tickerid, \"1D\", time_close, lookahead = barmerge.lookahead_on))\n";
    for data in [&lane, &bars] {
        assert_eq!(plots(source, data), [all([usual; 2]), all([early; 2])]);
    }
    for call in ["time(\"1D\")", "time_close(\"1D\")"] {
        let program = compile(&format!("//@version=6\nindicator(\"T\")\nplot({call})\n"));
        let needs = |data: &MarketData| {
            let fits = |limit: &u64| {
                let options = RunOptions {
                    max_instructions_per_run: *limit,
                    ..RunOptions::default()
                };
                run(&program, data, &options).errors.is_empty()
            };
            (1..1_000).find(fits).expect("a limit")
        };
        assert_eq!(needs(&lane), needs(&plain), "{call}");
        assert_eq!(needs(&bars), needs(&plain), "{call}");
    }
}

/// A tick chart has the nominal length of a day, but none of its bars is a day.
#[test]
fn a_tick_bar_does_not_end_with_the_session() {
    let opens: Vec<i64> = (-3..3).map(|hour| MONDAY_CLOSE + hour * HOUR).collect();
    let closes = all(opens.iter().map(|open| open + DAY));
    for chart in ["T", "1T", "100T"] {
        for hours in [STOCK, "0400-2000:23456", "1700-1600:23456"] {
            let data = feed(chart, hours, opens.clone());
            let read = plots("plot(time_close)\nplot(timenow)\n", &data);
            assert_eq!(read[0], closes, "{chart}, {hours}");
            assert_eq!(read[1], vec![closes[5]; 6], "{chart}, {hours}");
        }
    }
}

/// Each daily bar covers a whole session, wherever its close is: the flags of the
/// first and the last bar of a session stay true, also over midnight.
#[test]
fn the_session_flags_of_a_daily_bar_do_not_follow_its_close() {
    let reads = "plot(session.isfirstbar ? 1 : 0)\nplot(session.islastbar ? 1 : 0)\nplot(session.islastbar_regular ? 1 : 0)\nplot(session.ismarket ? 1 : 0)\n";
    for (hours, regular) in [
        (STOCK, ""),
        ("0400-2000:23456", STOCK),
        ("1700-1600:23456", ""),
        ("2100-0400:23456", ""),
        ("2100-2300,0900-1500:23456", ""),
    ] {
        for stamp in STAMPS {
            let mut data = march(stamp);
            data.syminfo.session_hours = hours.into();
            data.syminfo.regular_session_hours = regular.into();
            for (index, plot) in plots(reads, &data).into_iter().enumerate() {
                assert_eq!(plot, all([1; 5]), "{hours}, {stamp}, {index}");
            }
        }
    }
}
