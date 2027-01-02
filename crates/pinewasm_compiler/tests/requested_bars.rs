//! The bars of a requested timeframe: which chart bars each of them holds, and
//! which bars, days and closing times an expression that runs on them sees.
//!
//! `request.security`, `time(timeframe)` and `timeframe.change` start a week or a
//! month on the same chart bar.

use std::collections::HashMap;

use pinewasm_compiler::{
    compile, run_program, CompileOptions, IncrementalSession, MarketData, Program,
    RequestTimeframeBars, RunOptions, RunResult, Tick, Value,
};

const DAY: i64 = 86_400_000;
const HOUR: i64 = 3_600_000;
const MINUTE: i64 = 60_000;
/// Monday, 21 September 2026, in days since 1970. New York is four hours behind
/// UTC until 1 November.
const SEPTEMBER_21: i64 = 20_717;

fn program(code: &str) -> Program {
    let source = format!("//@version=6\nindicator(\"t\")\n{code}\n");
    let result = compile(&source, CompileOptions::default());
    assert!(result.success, "{source}\n{:?}", result.diagnostics);
    result.program.expect("a compiled program")
}

/// Bars opening at `times`, each with prices of its own.
fn feed(times: Vec<i64>, timeframe: &str, timezone: &str, hours: &str) -> MarketData {
    let price = |step: usize| -> Vec<f64> {
        let prices = (0..times.len()).map(|bar| 100.0 + (bar * step % 101) as f64 * 0.25);
        prices.collect()
    };
    let (open, close) = (price(53), price(37));
    let mut data = MarketData {
        high: open.iter().zip(&close).map(|(a, b)| a.max(*b)).collect(),
        low: open.iter().zip(&close).map(|(a, b)| a.min(*b)).collect(),
        volume: (0..times.len()).map(|bar| 1000.0 + bar as f64).collect(),
        time: times,
        timeframe: timeframe.into(),
        open,
        close,
        ..MarketData::default()
    };
    data.syminfo.timezone = timezone.into();
    data.syminfo.session_hours = hours.into();
    data
}

fn truncated(data: &MarketData, bars: usize) -> MarketData {
    let mut data = data.clone();
    for lane in [
        &mut data.open,
        &mut data.high,
        &mut data.low,
        &mut data.close,
        &mut data.volume,
    ] {
        lane.truncate(bars);
    }
    data.time.truncate(bars);
    data.time_close.truncate(bars);
    data.trading_day.truncate(bars);
    data
}

/// The plotted values of `run`, by bar.
fn plotted(run: &RunResult) -> Vec<Vec<Option<f64>>> {
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    let number = |value: &Value| match value {
        Value::Float(value) => Some(*value),
        Value::Int(value) => Some(*value as f64),
        Value::Na => None,
        other => panic!("a plot of {other:?}"),
    };
    let bars = 0..run.plots[0].values.len();
    bars.map(|bar| {
        run.plots
            .iter()
            .map(|plot| number(&plot.values[bar]))
            .collect()
    })
    .collect()
}

fn values(program: &Program, data: &MarketData) -> Vec<Vec<Option<f64>>> {
    plotted(&run_program(program, data, &RunOptions::default()))
}

/// The plotted values of each bar of `data` after its closing tick, for a session
/// that starts on `history`.
fn live(
    program: &Program,
    data: &MarketData,
    history: &MarketData,
) -> Vec<(usize, Vec<Option<f64>>)> {
    let mut session =
        IncrementalSession::new(program, history, &RunOptions::default()).expect("a session");
    let ticks = (history.time.len()..data.time.len()).map(|bar| Tick {
        bar_index: bar,
        open: data.open[bar],
        high: data.high[bar],
        low: data.low[bar],
        close: data.close[bar],
        volume: data.volume[bar],
        time: data.time[bar],
        trading_day: data.trading_day.get(bar).copied(),
        time_now: None,
        is_bar_close: true,
        standard_ohlc: None,
    });
    ticks
        .map(|tick| {
            let mut run = plotted(&session.advance(std::slice::from_ref(&tick)));
            (tick.bar_index, run.pop().expect("a bar"))
        })
        .collect()
}

/// Weekdays from `first` on, in days since 1970.
fn weekdays(first: i64, count: usize) -> Vec<i64> {
    // Day 4 was a Monday.
    let days = (first..).filter(|day| (day - 4).rem_euclid(7) < 5);
    days.take(count).collect()
}

/// A daily bar belongs to the month of the trading day that it covers, however
/// the host stamps it: at 00:00 UTC of its date, at local midnight, or at the open
/// of its session, which can be in the evening before.
#[test]
fn a_month_holds_its_last_day_for_every_stamp() {
    let program = program("m(x) => request.security(syminfo.tickerid, \"1M\", x, lookahead = barmerge.lookahead_on)\nnew = timeframe.change(\"1M\")\nplot(m(open))\nplot(m(volume))\nplot(time(\"1M\"))\nplot(bar_index > 0 and new ? 1 : 0)");
    let new_york = ("America/New_York", "0930-1600:23456");
    let shanghai = ("Asia/Shanghai", "2100-2300,0900-1130,1330-1500:23456");
    for ((timezone, hours), stamp) in [
        (new_york, 0),
        (new_york, 4 * HOUR),
        (new_york, 13 * HOUR + 30 * MINUTE),
        (shanghai, 0),
        (shanghai, -8 * HOUR),
        (shanghai, -11 * HOUR),
    ] {
        // 30 September is bar 7.
        let days = weekdays(SEPTEMBER_21, 20).into_iter();
        let times = days.map(|day| day * DAY + stamp).collect();
        let data = feed(times, "1D", timezone, hours);
        let run = values(&program, &data);
        for (bar, values) in run.iter().enumerate() {
            let month = if bar <= 7 { 0..8 } else { 8..20 };
            let expected = [
                data.open[month.start],
                data.volume[month.clone()].iter().sum(),
                data.time[month.start] as f64,
                f64::from(u8::from(bar > 0 && bar == month.start)),
            ];
            assert_eq!(*values, expected.map(Some), "{timezone} {stamp}: {bar}");
        }
    }
}

/// A week holds the bars that close in it and starts with the session's week. A daily
/// bar without a supplied close counts as 24 hours long here, so a Sunday bar stamped at the session's open starts
/// the week of the Monday after it. The month rule does not move it.
#[test]
fn a_week_holds_the_bars_that_close_in_it() {
    let program = program("new = timeframe.change(\"1W\")\nplot(request.security(syminfo.tickerid, \"1W\", open, lookahead = barmerge.lookahead_on))\nplot(time(\"1W\"))\nplot(bar_index > 0 and new ? 1 : 0)");
    // Four weeks of Sunday to Thursday, three hours ahead of UTC.
    let sunday = SEPTEMBER_21 - 1;
    let days = (sunday..sunday + 28).filter(|day| (day - sunday) % 7 < 5);
    let days: Vec<i64> = days.collect();
    for (stamp, sunday_starts) in [(0, true), (-3 * HOUR, false), (7 * HOUR, true)] {
        for hours in ["1000-1500:12345", "1000-1500", "1000-1500:23456"] {
            let times = days.iter().map(|day| day * DAY + stamp).collect();
            let data = feed(times, "1D", "Asia/Riyadh", hours);
            let sunday_starts = sunday_starts || hours.ends_with(":12345");
            let starts = |bar: &usize| *bar == 0 || bar % 5 == usize::from(!sunday_starts);
            for (bar, values) in values(&program, &data).iter().enumerate() {
                let first = (0..=bar).rfind(starts).expect("a start");
                let expected = [
                    data.open[first],
                    data.time[first] as f64,
                    f64::from(u8::from(bar > 0 && first == bar)),
                ];
                assert_eq!(*values, expected.map(Some), "{hours} {stamp}: {bar}");
            }
        }
    }
}

#[test]
fn sunday_to_thursday_sessions_group_hourly_bars_into_sunday_weeks() {
    let source = r#"plot(request.security(syminfo.tickerid, "W", open, lookahead=barmerge.lookahead_on))
plot(time("W"))
plot(timeframe.change("W") ? 1 : 0)
plot(time("W", timeframe_bars_back=1))
"#;
    let program = program(source);
    let sunday = SEPTEMBER_21 - 1;
    let times: Vec<_> = [0, 7, 14]
        .into_iter()
        .flat_map(|week| week..week + 5)
        .flat_map(|day| (7..12).map(move |hour| (sunday + day) * DAY + hour * HOUR))
        .collect();
    let mut data = feed(times.clone(), "60", "Asia/Riyadh", "1000-1500:12345");
    for clock in ["calculated", "closes", "trading day"] {
        if clock == "closes" {
            data.time_close = times.iter().map(|time| time + HOUR).collect();
        }
        if clock == "trading day" {
            data.trading_day = times
                .iter()
                .map(|time| time.div_euclid(DAY) * DAY)
                .collect();
        }
        for (bar, actual) in values(&program, &data).iter().enumerate() {
            let first = bar / 25 * 25;
            let expected = [
                Some(data.open[first]),
                Some(times[first] as f64),
                Some(f64::from(u8::from(bar > 0 && bar == first))),
                Some((times[first] - 7 * DAY) as f64),
            ];
            assert_eq!(*actual, expected, "{clock}: bar {bar}");
        }
    }
}

/// What the code of [`calendar`] says of a bar.
const CALENDAR: &str = "calendar() =>\n    var int bars = 0\n    bars += 1\n    week = time(\"1W\")\n    month = time(\"1M\")\n    [week, month, timeframe.change(\"1W\") ? 1 : 0, timeframe.change(\"1M\") ? 1 : 0, bars, last_bar_index, barstate.islast ? 1 : 0, time(\"1D\")]\n";
const NAMES: &str = "a, b, c, d, e, f, g, h";

/// The script that plots [`CALENDAR`] for the bars of `timeframe`, or for the
/// chart's own.
fn calendar(timeframe: Option<&str>) -> Program {
    let call = timeframe.map_or("calendar()".to_owned(), |timeframe| {
        format!("request.security(syminfo.tickerid, \"{timeframe}\", calendar(), lookahead = barmerge.lookahead_on)")
    });
    let plots: String = NAMES
        .split(", ")
        .map(|name| format!("plot({name})\n"))
        .collect();
    program(&format!("{CALENDAR}[{NAMES}] = {call}\n{plots}"))
}

/// The script that plots `time(read)` for the bars of `timeframe`, or for the chart's
/// own.
fn opening(read: &str, timeframe: Option<&str>) -> Program {
    let time = format!("time(\"{read}\")");
    let call = timeframe.map_or(time.clone(), |timeframe| {
        format!("request.security(syminfo.tickerid, \"{timeframe}\", {time}, lookahead = barmerge.lookahead_on)")
    });
    program(&format!("plot({call})"))
}

/// Six-hour bars of the days `days`, which open at `opens` on each of them.
fn six_hours(days: &[i64], opens: i64, timezone: &str, hours: &str) -> MarketData {
    let times = days
        .iter()
        .flat_map(|day| [0, 6].map(|hour| day * DAY + opens + hour * HOUR));
    feed(times.collect(), "360", timezone, hours)
}

/// `time(timeframe)` and `timeframe.change` give what they give on a chart of the
/// requested timeframe with the same bars. Where the host says when the requested
/// bars close, that chart knows it too, and otherwise it does not.
#[test]
fn the_calendar_of_a_request_is_that_of_a_chart_of_its_timeframe() {
    const HOURS: &str = "1000-2200:12345";
    // From Sunday 30 August 2026, for four weeks of Sunday to Thursday.
    let sunday = SEPTEMBER_21 - 22;
    let days = (sunday..sunday + 28).filter(|day| (day - sunday) % 7 < 5);
    let days: Vec<i64> = days.collect();
    let opens = |day: &i64| day * DAY + 7 * HOUR;
    let closes = |day: &i64| day * DAY + 19 * HOUR;
    let requesting = calendar(Some("1D"));
    let direct = calendar(None);
    let mut weeks = Vec::new();
    for supplied in ["nothing", "requestTimeClose", "requestBars"] {
        for with_days in [false, true] {
            let times = days.iter().map(opens).collect();
            let mut daily = feed(times, "1D", "Asia/Riyadh", HOURS);
            // The host's bars can include a day without a chart bar.
            let traded = |day: &&i64| supplied != "requestBars" || **day != days[7];
            let charted: Vec<i64> = days.iter().filter(traded).copied().collect();
            let mut chart = six_hours(&charted, 7 * HOUR, "Asia/Riyadh", HOURS);
            if with_days {
                daily.trading_day = days.iter().map(|day| day * DAY).collect();
                chart.trading_day = charted.iter().flat_map(|day| [day * DAY; 2]).collect();
            }
            if supplied != "nothing" {
                chart.time_close = chart.time.iter().map(|open| open + 6 * HOUR).collect();
                daily.time_close = days.iter().map(closes).collect();
            }
            if supplied == "requestTimeClose" {
                let lane = days.iter().flat_map(|day| [closes(day); 2]).collect();
                chart.request_time_close = HashMap::from([("D".into(), lane)]);
            }
            if supplied == "requestBars" {
                // And bars that are not here yet.
                let later = days[days.len() - 1] + 1;
                let all: Vec<i64> = days.iter().copied().chain([later, later + 1]).collect();
                let lane = |own: &[f64]| [own, &[1.0, 1.0]].concat();
                let bars = RequestTimeframeBars {
                    time: all.iter().map(opens).collect(),
                    time_close: all.iter().map(closes).collect(),
                    open: lane(&daily.open),
                    high: lane(&daily.high),
                    low: lane(&daily.low),
                    close: lane(&daily.close),
                    volume: lane(&daily.volume),
                };
                chart.request_bars = HashMap::from([("D".into(), bars)]);
            }
            let expected = values(&direct, &daily);
            for (bar, values) in values(&requesting, &chart).iter().enumerate() {
                let day = days.iter().position(|day| *day == charted[bar / 2]);
                let expected = &expected[day.expect("a day")];
                assert_eq!(values, expected, "{supplied}, {with_days}: bar {bar}");
            }
            weeks.push(expected.iter().map(|bar| bar[2]).collect::<Vec<_>>());
        }
    }
    // Sunday starts the week with each source of trading dates and closes.
    let expected: Vec<_> = (0..days.len())
        .map(|bar| Some(f64::from(u8::from(bar > 0 && bar % 5 == 0))))
        .collect();
    assert!(weeks.iter().all(|week| *week == expected));
}

/// With the host's trading days a requested bar has the one on which it opens,
/// which it keeps: live, after a reload, and in history.
#[test]
fn a_requested_bar_has_the_trading_day_on_which_it_opens() {
    // From 18:00 to 06:00 in New York, for the date of the next day.
    let days = weekdays(SEPTEMBER_21 - 28, 40);
    let session = |day: &i64| [0, 6].map(|hour| day * DAY + (hour - 2) * HOUR);
    let mut chart = feed(
        days.iter().flat_map(session).collect(),
        "360",
        "America/New_York",
        "1800-0600:23456",
    );
    chart.trading_day = days.iter().flat_map(|day| [day * DAY; 2]).collect();
    for (timeframe, length) in [("1D", 1), ("1W", 5)] {
        let first: Vec<i64> = days.iter().step_by(length).copied().collect();
        let times = first.iter().map(|day| session(day)[0]).collect();
        let mut direct = feed(times, timeframe, "America/New_York", "1800-0600:23456");
        direct.trading_day = first.iter().map(|day| day * DAY).collect();
        let expected = values(&calendar(None), &direct);
        let requesting = calendar(Some(timeframe));
        let run = values(&requesting, &chart);
        for (bar, values) in run.iter().enumerate() {
            assert_eq!(*values, expected[bar / (2 * length)], "{timeframe}: {bar}");
        }
        // A month starts inside a week of the live bars.
        for (bar, live) in live(&requesting, &chart, &truncated(&chart, 9)) {
            let reloaded = values(&requesting, &truncated(&chart, bar + 1));
            assert_eq!(live, reloaded[bar], "{timeframe}: {bar}");
        }
    }
}

/// What a request on `chart` says of the calendar, with `direct` as the host's bars of
/// the requested timeframe: on each chart bar the same as the chart of `direct`, or the
/// error that stops the run.
fn says_the_same(chart: &MarketData, direct: &MarketData) -> Result<(), String> {
    plots_the_same(&calendar, chart, direct)
}

/// [`says_the_same`], for the scripts that `script` makes in place of [`calendar`].
fn plots_the_same(
    script: &dyn Fn(Option<&str>) -> Program,
    chart: &MarketData,
    direct: &MarketData,
) -> Result<(), String> {
    let feed = RequestTimeframeBars {
        time: direct.time.clone(),
        time_close: direct.time_close.clone(),
        open: direct.open.clone(),
        high: direct.high.clone(),
        low: direct.low.clone(),
        close: direct.close.clone(),
        volume: direct.volume.clone(),
    };
    let timeframe = &direct.timeframe;
    let chart = MarketData {
        request_bars: HashMap::from([(timeframe.clone(), feed)]),
        ..chart.clone()
    };
    let expected = values(&script(None), direct);
    let run = run_program(&script(Some(timeframe)), &chart, &RunOptions::default());
    if let Some(error) = run.runtime_errors.first() {
        return Err(error.message.clone());
    }
    for (bar, values) in plotted(&run).iter().enumerate() {
        let open = chart.time[bar];
        let holder = direct.time.partition_point(|time| *time <= open) - 1;
        assert_eq!(*values, expected[holder], "{timeframe}: bar {bar}");
    }
    Ok(())
}

/// A bar that the host supplies for a requested timeframe can hold no chart bar, or
/// open before the first one that it holds. It has its trading day where the chart's
/// bars or a session within one local day leave no doubt. In every other case the run
/// stops where a day, a week or a month above the requested timeframe is read.
#[test]
fn a_requested_bar_has_its_trading_day_without_a_chart_bar_or_stops_the_run() {
    let unknown = |timeframe: &str, longer: &str, open: i64| {
        Err(format!("`request.security` on timeframe `{timeframe}`, bar 0: `time(\"{longer}\")`: the trading day of the requested bar that opens at {open} is not known: `tradingDay` covers only the chart's bars, and none of them opens with this one"))
    };
    // Bars of `length` hours, each with its trading day and the hours of that day in
    // UTC at which it opens. A day ends at 21:00.
    let evening = |timeframe: &str, length: i64, hours: Vec<(i64, i64)>| {
        let times = hours.iter().map(|(day, hour)| day * DAY + hour * HOUR);
        let mut data = feed(
            times.collect(),
            timeframe,
            "America/Chicago",
            "1700-1600:23456",
        );
        let closes = hours
            .iter()
            .map(|(day, hour)| day * DAY + (hour + length).min(21) * HOUR);
        data.time_close = closes.collect();
        data.trading_day = hours.iter().map(|(day, _)| day * DAY).collect();
        data
    };
    // A trading day in Chicago starts at 17:00 of the evening before.
    let days = weekdays(SEPTEMBER_21, 12);
    let hours = |step: usize| -> Vec<(i64, i64)> {
        let opens = |day: &i64| {
            (-2..21)
                .step_by(step)
                .map(|hour| (*day, hour))
                .collect::<Vec<_>>()
        };
        days.iter().flat_map(opens).collect()
    };
    let chart = |kept: &dyn Fn(i64, i64) -> bool| {
        let bars = hours(1).into_iter().filter(|&(day, hour)| kept(day, hour));
        evening("60", 1, bars.collect())
    };
    let (four_hours, daily) = (evening("240", 4, hours(4)), evening("1D", 23, hours(23)));
    for gap in [2..2, 2..6, 6..14] {
        let chart = chart(&|day, hour| day != days[1] || !gap.contains(&hour));
        assert_eq!(says_the_same(&chart, &four_hours), Ok(()), "{gap:?}");
        assert_eq!(says_the_same(&chart, &daily), Ok(()), "{gap:?}");
    }
    // The first chart bars of a day are missing, and then those of the first days.
    let opens = |day: usize| days[day] * DAY - 2 * HOUR;
    let late = chart(&|day, hour| day != days[1] || hour >= 2);
    assert_eq!(says_the_same(&late, &daily), Ok(()));
    assert_eq!(
        says_the_same(&late, &four_hours),
        unknown("240", "1W", opens(1))
    );
    let later = chart(&|day, _| day >= days[2]);
    assert_eq!(
        says_the_same(&later, &four_hours),
        unknown("240", "1W", opens(0))
    );
    assert_eq!(says_the_same(&later, &daily), unknown("1D", "1W", opens(0)));
    // The requested timeframe itself needs no trading day.
    let own = |timeframe: Option<&str>| opening("1D", timeframe);
    assert_eq!(plots_the_same(&own, &later, &daily), Ok(()));

    // Around the clock, with days that start at 05:00. The requested bar of 04:00 opens
    // on one day and holds the first bars of the next.
    let start = SEPTEMBER_21 * DAY;
    let around = |timeframe: &str, length: i64, gone: i64| {
        let bars = (0..96 / length).filter(|bar| *bar != gone);
        let times = bars.map(|bar| start + bar * length * HOUR).collect();
        let mut data = feed(times, timeframe, "UTC", "24x7");
        data.time_close = data.time.iter().map(|open| open + length * HOUR).collect();
        let day = |open: &i64| (open - 5 * HOUR).div_euclid(DAY) * DAY;
        data.trading_day = data.time.iter().map(day).collect();
        data
    };
    let direct = around("240", 4, -1);
    assert_eq!(says_the_same(&around("60", 1, 29), &direct), Ok(()));
    let gone = around("60", 1, 28);
    let refused = unknown("240", "1W", start + 28 * HOUR);
    assert_eq!(says_the_same(&gone, &direct), refused);
    // Neither does a timeframe of hours.
    for read in ["240", "480"] {
        let hours = |timeframe: Option<&str>| opening(read, timeframe);
        assert_eq!(plots_the_same(&hours, &gone, &direct), Ok(()), "{read}");
    }

    // A session within one local day: the date, however a daily or a weekly bar is
    // stamped. The chart starts later, and has no bar on a Monday.
    let days = weekdays(SEPTEMBER_21 - 28, 40);
    let open = 13 * HOUR + 30 * MINUTE;
    let new_york = |timeframe: &str, days: &[i64], length: usize, stamp: i64| {
        let first: Vec<i64> = days.iter().step_by(length).copied().collect();
        let times = first.iter().map(|day| day * DAY + stamp).collect();
        let mut data = feed(times, timeframe, "America/New_York", "0930-1600:23456");
        let last = days.iter().skip(length - 1).step_by(length);
        data.time_close = last.map(|day| day * DAY + 20 * HOUR).collect();
        data.trading_day = first.iter().map(|day| day * DAY).collect();
        data
    };
    let kept = days.iter().skip(6).filter(|day| **day != days[15]);
    let chart = new_york("390", &kept.copied().collect::<Vec<_>>(), 1, open);
    for (timeframe, length) in [("1D", 1), ("1W", 5)] {
        for stamp in [0, 4 * HOUR, open] {
            let direct = new_york(timeframe, &days, length, stamp);
            assert_eq!(says_the_same(&chart, &direct), Ok(()), "{stamp}");
        }
    }
}

/// A tick can bring the trading days that the history does not have. A request that
/// has run then runs anew, with the values that it has where the host sent them all.
#[test]
fn trading_days_that_a_tick_brings_reach_a_request_that_has_run() {
    // The week of Monday, 31 August 2026 closes in September, and opens in August.
    let days = weekdays(SEPTEMBER_21 - 28, 20);
    let times = days.iter().map(|day| day * DAY + 13 * HOUR + 30 * MINUTE);
    let mut chart = feed(times.collect(), "1D", "America/New_York", "0930-1600:23456");
    let requesting = calendar(Some("1W"));
    let without = values(&requesting, &chart);
    chart.trading_day = days.iter().map(|day| day * DAY).collect();
    let mut history = truncated(&chart, 8);
    history.trading_day.clear();
    for (bar, live) in live(&requesting, &chart, &history) {
        let reloaded = values(&requesting, &truncated(&chart, bar + 1));
        assert_eq!(live, reloaded[bar], "{bar}");
        assert_ne!(live[1], without[bar][1], "{bar}");
    }
}

/// `max_bars` leaves the later bars out of a request as well: the same values as a
/// feed that ends there.
#[test]
fn a_request_groups_only_the_bars_of_the_run() {
    let start = SEPTEMBER_21 * DAY;
    let times = (0..300).map(|bar| start + bar * 5 * MINUTE).collect();
    let data = feed(times, "5", "UTC", "24x7");
    let program = program("f() =>\n    var float sum = 0\n    sum += close\n    sum\nr(x) => request.security(syminfo.tickerid, \"60\", x, lookahead = barmerge.lookahead_on)\nplot(r(close))\nplot(r(ta.sma(close, 3)))\nplot(r(volume))\nplot(r(f()))\nplot(r(last_bar_index))\nplot(r(barstate.islast ? 1 : 0))\nplot(r(timenow))\nplot(last_bar_index)");
    let limited = |program: &Program, data: &MarketData, bars: usize| {
        let options = RunOptions {
            max_bars: Some(bars),
            ..RunOptions::default()
        };
        plotted(&run_program(program, data, &options))
    };
    for bars in [100, 108] {
        let run = limited(&program, &data, bars);
        assert_eq!(run, values(&program, &truncated(&data, bars)), "{bars}");
        assert_eq!(run[bars - 1][4], Some(8.0), "the last of nine hours");
    }
    // A bar after them cannot stop the run: this one has no place in the session.
    let days = [(SEPTEMBER_21, 960), (SEPTEMBER_21 + 1, 990)];
    let times = days.into_iter().flat_map(|(day, closes)| {
        let minutes = (570..closes).step_by(30);
        minutes.map(move |minute| day * DAY + 4 * HOUR + minute * MINUTE)
    });
    let hours = feed(times.collect(), "30", "America/New_York", "0930-1600:23456");
    let program = self::program("plot(request.security(syminfo.tickerid, \"60\", close))\nplot(request.security(syminfo.tickerid, \"60\", nz(close)))");
    limited(&program, &hours, 20);
    let whole = run_program(&program, &hours, &RunOptions::default());
    assert_eq!(whole.runtime_errors.len(), 1);
}

#[test]
fn requested_close_uses_host_clocks_across_special_sessions_and_holidays() {
    let p = program(
        "endOfBar() => time_close\n[a, b, c] = request.security(syminfo.tickerid, \"1D\", [endOfBar(), time_close[1], time_close[bar_index % 2]])\nplot(a)\nplot(b)\nplot(c)",
    );
    let first = SEPTEMBER_21 * DAY;
    let next = first + 2 * DAY;
    let mut data = feed(
        vec![first + HOUR, first + 3 * HOUR, next + HOUR, next + 5 * HOUR],
        "60",
        "Asia/Shanghai",
        "0900-1200,1300-1600",
    );
    let early = first + 4 * HOUR;
    let normal = next + 6 * HOUR;
    data.time_close = data.time.iter().map(|t| t + HOUR).collect();
    data.trading_day = vec![first, first, next, next];
    data.request_time_close
        .insert("D".into(), vec![early, early, normal, normal]);
    let a = Some(early as f64);
    let b = Some(normal as f64);
    let expected = vec![
        vec![None; 3],
        vec![a, None, a],
        vec![a, None, a],
        vec![b, a, a],
    ];
    assert_eq!(values(&p, &data), expected);
    data.request_time_close.clear();
    data.request_bars.insert(
        "D".into(),
        RequestTimeframeBars {
            time: vec![first + HOUR, next + HOUR],
            time_close: vec![early, normal],
            open: vec![1.; 2],
            high: vec![1.; 2],
            low: vec![1.; 2],
            close: vec![1.; 2],
            volume: vec![1.; 2],
        },
    );
    assert_eq!(values(&p, &data), expected);
}

#[test]
fn requested_close_on_continuous_utc_is_independent_of_the_first_and_last_prices() {
    let start = SEPTEMBER_21 * DAY;
    let data = feed(
        (7..50).map(|h| start + h * HOUR).collect(),
        "60",
        "UTC",
        "24x7",
    );
    let p = program("plot(request.security(syminfo.tickerid, \"D\", time_close))\nplot(request.security(syminfo.tickerid, \"D\", time_close, lookahead=barmerge.lookahead_on))\nplot(request.security(syminfo.tickerid, \"W\", time_close, lookahead=barmerge.lookahead_on))\nplot(request.security(syminfo.tickerid, \"M\", time_close, lookahead=barmerge.lookahead_on))");
    let rows = values(&p, &data);
    for (i, row) in rows.iter().enumerate() {
        let hour = i + 7;
        let completed = (hour + 1) / 24;
        let end = |days: usize| Some((start + i64::try_from(days).unwrap() * DAY) as f64);
        assert_eq!(
            *row,
            vec![
                // The last bar of a feed shows the day in progress, as it does
                // for a price.
                if i + 1 == rows.len() {
                    end(hour / 24 + 1)
                } else if completed == 0 {
                    None
                } else {
                    end(completed)
                },
                end(hour / 24 + 1),
                end(7),
                end(10)
            ],
            "hour {hour}"
        );
    }
    for history in [0, 2, 16, 17, 20] {
        for (i, tick) in live(&p, &data, &truncated(&data, history)) {
            // A live tick is on the last bar, so it sees the day in progress.
            let mut expected = rows[i].clone();
            expected[0] = expected[1];
            assert_eq!(tick, expected, "history {history}, bar {i}");
        }
    }
}

#[test]
fn requested_close_does_not_guess_across_trading_day_or_session_boundaries() {
    let day = SEPTEMBER_21 * DAY;
    for (period, zone, hours, shifted) in [
        ("60", "UTC", "24x7", true),
        ("2D", "UTC", "24x7", false),
        ("6D", "UTC", "24x7", false),
        ("1W", "Asia/Tokyo", "24x7", false),
        ("60", "Asia/Shanghai", "2100-0230,0900-1130,1330-1500", true),
        ("60", "America/New_York", "0930-1600:23456", false),
    ] {
        let p = program("plot(request.security(syminfo.tickerid, \"M\", time_close))");
        let mut data = feed(vec![day], period, zone, hours);
        if shifted {
            data.trading_day.push(day + DAY);
        }
        let run = run_program(&p, &data, &RunOptions::default());
        assert!(
            run.runtime_errors
                .iter()
                .any(|error| error.message.contains("requestTimeClose")
                    && error.message.contains("requestBars")),
            "{period} {zone}: {:?}",
            run.runtime_errors
        );
    }
}

#[test]
fn requested_close_of_the_chart_uses_its_own_clock() {
    let start = SEPTEMBER_21 * DAY;
    let mut data = feed(
        vec![start + 2 * HOUR, start + 3 * HOUR],
        "60",
        "Asia/Shanghai",
        "0900-1130,1300-1500",
    );
    data.time_close = vec![start + 3 * HOUR, start + 3 * HOUR + 30 * MINUTE];
    let p = program("plot(request.security(syminfo.tickerid, \"\", time_close))\nplot(request.security(syminfo.tickerid, timeframe.period, time_close))");
    let expected: Vec<_> = data
        .time_close
        .iter()
        .map(|&t| vec![Some(t as f64); 2])
        .collect();
    assert_eq!(values(&p, &data), expected);
}

#[test]
fn requested_close_follows_the_calendar_over_new_year_and_gaps() {
    // Thursday Dec 31, 2020 and Monday Jan 4, 2021. The first Monday
    // restarts the two-week grid. The next two-month block ends March 1.
    let dec31 = 18_627 * DAY;
    let jan4 = 18_631 * DAY;
    let data = feed(vec![dec31 + 22 * HOUR, jan4 + HOUR], "60", "UTC", "24x7");
    let p = program("plot(request.security(syminfo.tickerid, \"2W\", time_close, lookahead=barmerge.lookahead_on))\nplot(request.security(syminfo.tickerid, \"2M\", time_close, lookahead=barmerge.lookahead_on))\nplot(request.security(syminfo.tickerid, \"300\", time_close, lookahead=barmerge.lookahead_on))\nplot(request.security(syminfo.tickerid, \"1D\", time_close))");
    let at = |t: i64| Some(t as f64);
    assert_eq!(
        values(&p, &data),
        vec![
            vec![at(jan4), at(dec31 + DAY), at(dec31 + DAY), at(dec31 + DAY)],
            vec![
                at(jan4 + 14 * DAY),
                at(18_687 * DAY),
                at(jan4 + 5 * HOUR),
                at(jan4 + DAY)
            ],
        ]
    );
}

#[test]
fn requested_close_needs_a_clock_for_a_week_with_days_off() {
    let start = SEPTEMBER_21 * DAY;
    let mut data = feed(vec![start], "60", "UTC", "0000-0000:23456");
    let p = program("plot(request.security(syminfo.tickerid, \"W\", time_close, lookahead=barmerge.lookahead_on))");
    let run = run_program(&p, &data, &RunOptions::default());
    assert!(run
        .runtime_errors
        .iter()
        .any(|e| e.message.contains("requestTimeClose")));
    let end = start + 5 * DAY;
    data.time_close.push(start + HOUR);
    data.request_time_close.insert("W".into(), vec![end]);
    assert_eq!(values(&p, &data), vec![vec![Some(end as f64)]]);
}

/// Asking for the close does not change the months or weeks of the chart's own
/// bars. In Tokyo 00:00 UTC is 09:00, so a monthly bar closes in the next month.
#[test]
fn reading_the_close_time_does_not_change_the_date_of_a_bar() {
    // The first days of 2026 and the days from one month to the next.
    let mut months = vec![20_454_i64];
    for days in [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30] {
        months.push(months.last().expect("a month") + days);
    }
    let weeks = (0..12).map(|week| SEPTEMBER_21 + 7 * week).collect();
    for (days, timeframe, period) in [(months, "1M", "3M"), (weeks, "1W", "2W")] {
        for timezone in ["Asia/Tokyo", "Europe/London", "UTC", "America/New_York"] {
            let times = days.iter().map(|day: &i64| day * DAY).collect();
            let data = feed(times, timeframe, timezone, "24x7");
            let p = program(&format!(
                "a = time(\"{period}\")\n[b, c, d] = request.security(syminfo.tickerid, \"\", [time(\"{period}\"), time_close > 0 ? time(\"{period}\") : na, time_close])\nplot(a)\nplot(b)\nplot(c)\nplot(d)\nplot(time_close)"
            ));
            let rows = values(&p, &data);
            for (bar, row) in rows.iter().enumerate() {
                let label = format!("{timezone}, {timeframe}, bar {bar}");
                assert_eq!(row[1], row[0], "{label}");
                assert_eq!(row[2], row[0], "{label}");
                assert_eq!(row[3], row[4], "{label}");
            }
            if timeframe == "1M" {
                let quarter = |bar: usize| Some((days[bar / 3 * 3] * DAY) as f64);
                assert!(
                    (0..12).all(|bar| rows[bar][0] == quarter(bar)),
                    "{timezone}"
                );
            }
        }
    }
}

/// Asking for the close of a requested bar does not move its prices.
#[test]
fn reading_the_close_time_does_not_change_when_a_price_appears() {
    // Three weeks of days with holes, and hours of which some are missing.
    let days = (0..21)
        .filter(|day| ![4, 5, 6, 12, 18].contains(day))
        .map(|day| (SEPTEMBER_21 + day) * DAY)
        .collect();
    let hours = (0..90)
        .filter(|hour| hour % 24 < 21 && hour % 7 != 3)
        .map(|hour| SEPTEMBER_21 * DAY + hour * HOUR)
        .collect();
    for (data, periods) in [
        (feed(days, "1D", "UTC", "24x7"), ["1W", "2W", "1M", "3M"]),
        (feed(hours, "60", "UTC", "24x7"), ["240", "720", "1D", "1W"]),
    ] {
        for period in periods {
            for modes in [
                "",
                ", gaps=barmerge.gaps_on",
                ", lookahead=barmerge.lookahead_on",
            ] {
                let p = program(&format!(
                    "[a, b] = request.security(syminfo.tickerid, \"{period}\", [close, time_close]{modes})\nplot(a)\nplot(request.security(syminfo.tickerid, \"{period}\", close{modes}))"
                ));
                for (bar, row) in values(&p, &data).iter().enumerate() {
                    assert_eq!(row[0], row[1], "{period}{modes}, bar {bar}");
                }
            }
        }
    }
}

#[test]
fn explicit_sunday_weeks_agree_on_hourly_and_daily_charts() {
    let script = program(
        r#"
plot(request.security(syminfo.tickerid, "1W", open, lookahead = barmerge.lookahead_on))
plot(time("1W"))
plot(timeframe.change("1W") ? 1 : 0)
plot(time_close("1W"))
"#,
    );
    let sunday = 20_093; // 2025-01-05
    for (tf, per_day, stamp) in [
        ("60", 5, 7 * HOUR),
        ("1D", 1, -3 * HOUR),
        ("1D", 1, 0),
        ("1D", 1, 7 * HOUR),
    ] {
        for session in ["1;1000-1500:12345", "1;1000-1500"] {
            let times = (sunday..sunday + 21)
                .filter(|day| (day - sunday) % 7 < 5)
                .flat_map(|day| (0..per_day).map(move |h| day * DAY + stamp + h * HOUR))
                .collect();
            let data = feed(times, tf, "Asia/Riyadh", session);
            let width = usize::try_from(5 * per_day).expect("bars per week");
            let historical = values(&script, &data);
            for (bar, row) in live(&script, &data, &truncated(&data, width - 1)) {
                assert_eq!(
                    &row[..3],
                    &historical[bar][..3],
                    "tick {session} {tf} {stamp} {bar}"
                );
            }
            for (bar, row) in historical.iter().enumerate() {
                let first = bar / width * width;
                let expected = [
                    data.open[first],
                    data.time[first] as f64,
                    f64::from(u8::from(bar > 0 && bar == first)),
                ];
                assert_eq!(
                    &row[..3],
                    &expected.map(Some),
                    "{session} {tf} {stamp} {bar}"
                );
                if session.contains(':') {
                    let thursday = sunday + i64::try_from(bar / width).expect("week") * 7 + 4;
                    assert_eq!(
                        row[3],
                        Some((thursday * DAY + 12 * HOUR) as f64),
                        "{session} {tf} {stamp} {bar}"
                    );
                }
            }
        }
    }
}

#[test]
fn explicit_weeks_can_change_once_without_moving_the_request_clock() {
    let script = program(
        r#"
plot(request.security(syminfo.tickerid, "1W", open, lookahead = barmerge.lookahead_on))
plot(time("1W"))
plot(timeframe.change("1W") ? 1 : 0)
plot(time_close("1W"))
plot(time("1W", timeframe_bars_back = -1))
"#,
    );
    let monday = 20_458; // 2026-01-05
    let at = |day: i64, hour: i64| (monday + day) * DAY + hour * HOUR;
    let times = [-8, -4, -1, 0, 4, 7].map(|day| at(day, 7)).to_vec();
    let mut data = feed(
        times,
        "60",
        "UTC+3",
        "1;1000-1500:12345#20260105/2;1000-1500:23456",
    );
    let native = values(&script, &data);
    for (bar, row) in native.iter().enumerate() {
        let (first, last, next) = match bar {
            0 | 1 => (0, -4, -1),
            2 => (2, -1, 0),
            3 | 4 => (3, 4, 7),
            _ => (5, 11, 14),
        };
        let expected = [
            data.open[first],
            data.time[first] as f64,
            f64::from(u8::from(bar > 0 && bar == first)),
            at(last, 12) as f64,
            at(next, 7) as f64,
        ];
        assert_eq!(*row, expected.map(Some), "bar {bar}");
    }
    // Deliberately use a different authoritative clock for requests only.
    data.time_close = data.time.iter().map(|t| t + HOUR).collect();
    data.request_time_close.insert(
        "W".into(),
        [-8, -2, -1, 0, 6, 13].map(|day| at(day, 12)).to_vec(),
    );
    for (bar, row) in values(&script, &data).iter().enumerate() {
        assert_eq!(row[0], Some(data.open[bar]), "host {bar}");
        assert_eq!(&row[1..], &native[bar][1..], "calendar {bar}");
    }
}

#[test]
fn a_week_anchor_is_independent_of_zone_mask_and_observed_bars() {
    let script = program(
        r#"
plot(time("1W"))
plot(timeframe.change("1W") ? 1 : 0)
"#,
    );
    let sunday = 20_093;
    let times = [0, 1, 7, 8].map(|days| (sunday + days) * DAY + 7 * HOUR);
    let monday_weeks = [0, 1, 1, 3];
    let sunday_weeks = [0, 0, 2, 2];
    for zone in ["Asia/Riyadh", "UTC"] {
        for (session, starts) in [
            ("1000-1500:12345", sunday_weeks),
            ("1000-1500", monday_weeks),
            ("24x7", monday_weeks),
            ("1;1000-1500", sunday_weeks),
            ("1;1000-1500:12345", sunday_weeks),
        ] {
            let data = feed(times.to_vec(), "60", zone, session);
            for (bar, row) in values(&script, &data).iter().enumerate() {
                let first = starts[bar];
                let expected = [
                    times[first] as f64,
                    f64::from(u8::from(bar > 0 && bar == first)),
                ];
                assert_eq!(*row, expected.map(Some), "{zone} {session} {bar}");
            }
        }
    }
}
