//! Where a daily bar ends when the host sends no `timeClose`, and how the closes that
//! it does send reach `time_close(timeframe)`. The instants come from another
//! implementation of the IANA rules.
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

/// A request that names the chart's timeframe reads the closes of requested bars, and
/// only the host knows those. It stops, and does not return a close worked out here.
#[test]
fn a_request_that_names_the_day_still_needs_a_supplied_close() {
    let program = compile("//@version=6\nindicator(\"T\")\nplot(request.security(syminfo.tickerid, \"1D\", time_close))\n");
    let mut data = march(STAMPS[0]);
    let outcome = run(&program, &data, &RunOptions::default());
    let error = outcome.errors.first().expect("an error");
    assert_eq!(error.kind, RuntimeErrorKind::Unsupported);
    assert!(error.message.contains("requestTimeClose"), "{error:?}");
    let closes: Vec<i64> = (0..5).map(|day| MONDAY_CLOSE + day * DAY).collect();
    data.time_close = closes.clone();
    data.request_time_close.insert("1D".into(), closes.clone());
    let outcome = run(&program, &data, &RunOptions::default());
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(floats(&outcome.plots[0].values), all(closes));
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

/// A 120-minute chart: two bars of 3 July 2024, when New York closed at 13:00, and
/// one of 5 July.
fn early_close() -> (MarketData, [i64; 2]) {
    let friday = WED_3_JUL + 2 * DAY;
    let opens = vec![WED_3_JUL, WED_3_JUL + 2 * HOUR, friday];
    let mut data = feed("120", STOCK, opens);
    let closes = [WED_3_JUL + 210 * MINUTE, friday + 390 * MINUTE];
    data.time_close = vec![WED_3_JUL + 2 * HOUR, closes[0], friday + 2 * HOUR];
    (data, closes)
}

#[test]
fn a_supplied_close_of_a_day_or_more_ends_the_period_on_a_lower_chart() {
    let (plain, [wednesday, friday]) = early_close();
    let source = "plot(time_close(\"1D\"))\nplot(time_close(\"D\", \"0930-1600\"))\nplot(time_close(\"1D\", timeframe_bars_back = 1))\nplot(time(\"1D\"))\nplot(time_close(\"60\"))\nplot(time_close(\"1W\"))\n";
    let usual = plots(source, &plain);
    let session_end = WED_3_JUL + 390 * MINUTE;
    assert_eq!(usual[0], all([session_end, session_end, friday]));

    let mut lanes = Vec::new();
    let mut lane = plain.clone();
    lane.request_time_close
        .insert("1D".into(), vec![wednesday, wednesday, friday]);
    lanes.push(lane);
    // At the session's open, at local midnight and at 00:00 UTC.
    for back in [0, 570 * MINUTE, 810 * MINUTE] {
        for key in ["D", "1D", "1440"] {
            let mut lane = plain.clone();
            let opens = vec![WED_3_JUL - back, friday - 390 * MINUTE - back];
            let bars = host_bars(opens, vec![wednesday, friday]);
            lane.request_bars.insert(key.into(), bars);
            lanes.push(lane);
        }
    }
    for data in &lanes {
        let values = plots(source, data);
        for plot in &values[..2] {
            assert_eq!(*plot, all([wednesday, wednesday, friday]));
        }
        assert_eq!(values[2][2], Some(wednesday as f64));
        // The opens, an intraday period and another period stay as they are.
        assert_eq!(values[3..], usual[3..]);
        // The bars after the feed have no supplied close.
        let monday = on_the_last_bar("time_close(\"1D\", timeframe_bars_back = -1)", data);
        assert_eq!(monday, friday + 3 * DAY);
    }

    // A week that ends early, and a period of seven days, which is not a week.
    let end = friday - 3 * HOUR;
    for (key, expected) in [("1W", end), ("7D", friday)] {
        let mut data = plain.clone();
        data.request_time_close.insert(key.into(), vec![end; 3]);
        let values = plots("plot(time_close(\"W\"))\nplot(time_close(\"D\"))\n", &data);
        assert_eq!(values[0], all([expected; 3]), "{key}");
        assert_eq!(values[1], usual[0], "{key}");
    }
}

/// The chart's own closes tell the end of the chart's own timeframe, and an intraday
/// one follows the session's grid.
#[test]
fn a_supplied_close_does_not_end_the_charts_own_or_an_intraday_period() {
    let (mut data, _) = early_close();
    let source = "plot(time_close(\"\"))\nplot(time_close(\"120\"))\nplot(time_close(\"240\"))\n";
    let usual = plots(source, &data);
    let closes = data.time_close.clone();
    data.request_time_close.insert("120".into(), closes);
    let (opens, ends) = (data.time.clone(), data.time_close.clone());
    data.request_bars
        .insert("240".into(), host_bars(opens, ends));
    assert_eq!(plots(source, &data), usual);
}

/// The lanes of the host are searched by their keys, which the run counts.
#[test]
fn the_search_for_a_supplied_close_is_counted() {
    let program = compile("//@version=6\nindicator(\"T\")\nplot(time_close(\"1D\"))\n");
    let needs = |data: &MarketData| {
        let fits = |limit: u64| {
            let options = RunOptions {
                max_instructions_per_run: limit,
                ..RunOptions::default()
            };
            let outcome = run(&program, data, &options);
            match outcome.errors.first().map(|error| error.kind) {
                None => true,
                Some(RuntimeErrorKind::RunInstructionLimitExceeded) => false,
                Some(other) => panic!("{other:?}"),
            }
        };
        (1..5_000).find(|limit| fits(*limit)).expect("a limit")
    };
    let (mut data, [wednesday, friday]) = early_close();
    let plain = needs(&data);
    // One binary search and one key for each of the three bars.
    let lane = vec![wednesday, wednesday, friday];
    data.request_time_close.insert("1D".into(), lane.clone());
    assert_eq!(needs(&data), plain + 3 * (64 + 32));
    for days in 2..10 {
        let end = vec![friday + 20 * DAY; 3];
        data.request_time_close.insert(format!("{days}D"), end);
    }
    assert_eq!(needs(&data), plain + 3 * (64 + 9 * 32));
}
