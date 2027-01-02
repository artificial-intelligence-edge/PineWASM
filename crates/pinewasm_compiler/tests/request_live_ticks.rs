//! A `request.security` program on live ticks.
//!
//! The program's engine is kept between ticks and runs only the requested bars
//! that changed. Its values, its bar state and its errors must be the ones that
//! the same code has on a live chart of the requested timeframe, whatever ticks
//! the script reads the request on.

use pinewasm_compiler::{
    compile, run_program, BuiltinSeries, CompileOptions, IncrementalSession, InputValue,
    MarketData, Program, RunOptions, RunResult, RuntimeErrorKind, Tick, Value,
};

const FIVE_MINUTES: i64 = 300_000;
/// Monday, January 1, 2024, 00:00 UTC.
const START: i64 = 1_704_067_200_000;

/// Five-minute bars with whole prices and volumes, so sums are exact in any
/// order.
fn chart(bars: usize) -> MarketData {
    let close: Vec<f64> = (0..bars).map(|bar| (100 + bar * 37 % 41) as f64).collect();
    let open: Vec<f64> = (0..bars).map(|bar| (101 + bar * 53 % 43) as f64).collect();
    let mut data = MarketData {
        high: (0..bars)
            .map(|bar| open[bar].max(close[bar]) + 1.0)
            .collect(),
        low: (0..bars)
            .map(|bar| open[bar].min(close[bar]) - 1.0)
            .collect(),
        volume: (0..bars).map(|bar| (1000 + bar * 7 % 101) as f64).collect(),
        time: (0..bars)
            .map(|bar| START + bar as i64 * FIVE_MINUTES)
            .collect(),
        timeframe: "5".into(),
        open,
        close,
        ..MarketData::default()
    };
    data.syminfo.session_hours = "24x7".into();
    data
}

fn program(source: &str) -> Program {
    let result = compile(source, CompileOptions::default());
    assert!(result.success, "{source}\n{:?}", result.diagnostics);
    result.program.expect("a compiled program")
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
    data
}

/// Three ticks on each of the chart bars `bars`: two that wander and the closing
/// one, which leaves what `data` holds.
fn ticks(data: &MarketData, bars: std::ops::Range<usize>) -> Vec<Tick> {
    bars.flat_map(|bar| {
        let tick = |close: f64, volume: f64, is_bar_close: bool| Tick {
            bar_index: bar,
            open: data.open[bar],
            high: data.open[bar].max(close) + 1.0,
            low: data.open[bar].min(close) - 1.0,
            close,
            volume,
            time: data.time[bar],
            trading_day: None,
            time_now: None,
            is_bar_close,
            standard_ohlc: None,
        };
        let close = data.close[bar];
        [
            tick(close + 3.0, 5.0, false),
            tick(close - 4.0, 9.0, false),
            tick(close, data.volume[bar], true),
        ]
    })
    .collect()
}

/// The bars of `width` chart bars each, and the ticks on them that `ticks` make.
fn requested_chart(
    data: &MarketData,
    history: usize,
    ticks: &[Tick],
    width: usize,
) -> (MarketData, Vec<Tick>) {
    let mut feed = truncated(data, history);
    let group = |feed: &MarketData, first: usize| Tick {
        bar_index: first / width,
        open: feed.open[first],
        high: feed.high[first..].iter().copied().fold(f64::MIN, f64::max),
        low: feed.low[first..].iter().copied().fold(f64::MAX, f64::min),
        close: feed.close[feed.close.len() - 1],
        volume: feed.volume[first..].iter().sum(),
        time: feed.time[first],
        trading_day: None,
        time_now: None,
        is_bar_close: false,
        standard_ohlc: None,
    };
    let mut requested = chart(0);
    requested.timeframe = (5 * width).to_string();
    for first in (0..history / width).map(|bar| bar * width) {
        let bar = group(&truncated(&feed, first + width), first);
        requested.open.push(bar.open);
        requested.high.push(bar.high);
        requested.low.push(bar.low);
        requested.close.push(bar.close);
        requested.volume.push(bar.volume);
        requested.time.push(bar.time);
    }
    let ticks = ticks.iter().map(|tick| {
        let bar = tick.bar_index;
        feed = truncated(&feed, bar);
        feed.open.push(tick.open);
        feed.high.push(tick.high);
        feed.low.push(tick.low);
        feed.close.push(tick.close);
        feed.volume.push(tick.volume);
        feed.time.push(tick.time);
        Tick {
            is_bar_close: tick.is_bar_close && (bar + 1) % width == 0,
            ..group(&feed, bar - bar % width)
        }
    });
    let ticks = ticks.collect();
    (requested, ticks)
}

/// The plotted values after each tick.
fn session(program: &Program, data: &MarketData, ticks: &[Tick]) -> Vec<Vec<Option<f64>>> {
    let mut session =
        IncrementalSession::new(program, data, &RunOptions::default()).expect("a session");
    ticks
        .iter()
        .map(|tick| last_values(&session.advance(std::slice::from_ref(tick))))
        .collect()
}

/// The plotted values of `run`, by plot.
fn plotted(run: &RunResult) -> Vec<Vec<Option<f64>>> {
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    let value = |value: &Value| match value {
        Value::Float(value) => Some(*value),
        Value::Int(value) => Some(*value as f64),
        Value::Na => None,
        other => panic!("a plot of {other:?}"),
    };
    let plots = run.plots.iter();
    plots
        .map(|plot| plot.values.iter().map(value).collect())
        .collect()
}

fn last_values(run: &RunResult) -> Vec<Option<f64>> {
    let plots = plotted(run).into_iter();
    plots.map(|plot| *plot.last().expect("a bar")).collect()
}

/// State of every kind: variables, arrays, indicators, history, and how often
/// the bar was seen new, live, last or in history.
const STATE: &str = "f() =>
    var float total = 0.0
    var a = array.new_float(0)
    var int live = 0
    var int last = 0
    var int history = 0
    var int opened = 0
    var float first = na
    total += close
    if close > open
        a.push(high)
    if a.size() > 5
        a.shift()
    if barstate.isrealtime
        live += 1
        first := na(first) ? close : first
    if barstate.islast
        last += 1
    if barstate.ishistory
        history += 1
    if barstate.isnew
        opened += 1
    [total + a.sum(), live, last * 1000 + history, last_bar_index, first, ta.ema(close, 3), ta.sma(close, 1 + bar_index % 4), total[2], volume, time, opened]
";
const NAMES: &str = "v0, v1, v2, v3, v4, v5, v6, v7, v8, v9, v10";

fn plots(names: &str) -> String {
    let names = names.split(", ").map(|name| format!("plot({name})\n"));
    names.collect()
}

/// The script that requests [`STATE`] of bars of `width` chart bars, on the bars
/// where `condition` holds.
fn requesting(width: usize, condition: &str) -> Program {
    let names = NAMES.replace('v', "w");
    let empty: String = names
        .split(", ")
        .map(|name| format!("float {name} = na\n"))
        .collect();
    let copies: String = (names.split(", ").zip(NAMES.split(", ")))
        .map(|(own, value)| format!("    {own} := {value}\n"))
        .collect();
    program(&format!(
        "//@version=6\nindicator(\"t\")\n{STATE}{empty}if {condition}\n    [{NAMES}] = request.security(syminfo.tickerid, \"{}\", f(), lookahead = barmerge.lookahead_on)\n{copies}{}",
        5 * width,
        plots(&names)
    ))
}

/// The script that runs [`STATE`] on the chart's own bars.
fn on_the_chart() -> Program {
    program(&format!(
        "//@version=6\nindicator(\"t\")\n{STATE}[{NAMES}] = f()\n{}",
        plots(NAMES)
    ))
}

/// The requested values are the ones of a live chart of the requested timeframe
/// on every tick, wherever the history ends, and also when the first tick runs
/// the last bar of the history again.
#[test]
fn a_live_request_is_a_live_chart_of_its_timeframe() {
    let data = chart(90);
    let direct = on_the_chart();
    for width in [2, 3, 4] {
        let requesting = requesting(width, "true");
        for history in 36..36 + 2 * width {
            // With three ticks to a chart bar, and with one.
            for (first, only_closing) in [(1, false), (0, false), (0, true)] {
                let first = history - first;
                let mut ticks = ticks(&data, first..history + 14);
                ticks.retain(|tick| tick.is_bar_close || !only_closing);
                let live = session(&requesting, &truncated(&data, history), &ticks);
                let (requested, requested_ticks) = requested_chart(&data, history, &ticks, width);
                let expected = session(&direct, &requested, &requested_ticks);
                // A bar that the history opened is not new on its first tick. A
                // chart of its timeframe that starts there has not seen it yet.
                let compared = if history % width == 0 && first == history {
                    11
                } else {
                    10
                };
                for (at, (live, expected)) in live.iter().zip(&expected).enumerate() {
                    assert_eq!(
                        live[..compared],
                        expected[..compared],
                        "tick {at} from bar {first}, {history} bars of history, {width} to a bar"
                    );
                }
            }
        }
    }
}

/// The period of `ta.pivot_point_levels` in a request goes back with the requested bar
/// that runs again on each tick.
#[test]
fn live_pivot_levels_are_those_of_a_live_chart() {
    let data = chart(90);
    let function = "f() =>\n    done = ta.pivot_point_levels(\"DM\", bar_index % 3 == 0)\n    grows = ta.pivot_point_levels(\"Fibonacci\", bar_index % 3 == 0, true)\n    [done.get(0), done.get(1), grows.get(1)]\n";
    let source = |values: &str| {
        program(&format!(
            "//@version=6\nindicator(\"t\")\n{function}[a, b, c] = {values}\nplot(a)\nplot(b)\nplot(c)\n"
        ))
    };
    let direct = source("f()");
    for width in [2, 3, 4] {
        let requesting = source(&format!(
            "request.security(syminfo.tickerid, \"{}\", f(), lookahead = barmerge.lookahead_on)",
            5 * width
        ));
        for history in 36..36 + 2 * width {
            for (first, only_closing) in [(1, false), (0, false), (0, true)] {
                let first = history - first;
                let mut ticks = ticks(&data, first..history + 14);
                ticks.retain(|tick| tick.is_bar_close || !only_closing);
                let live = session(&requesting, &truncated(&data, history), &ticks);
                let (requested, requested_ticks) = requested_chart(&data, history, &ticks, width);
                let expected = session(&direct, &requested, &requested_ticks);
                assert!(expected.iter().flatten().all(Option::is_some));
                assert_eq!(
                    live, expected,
                    "from bar {first}, {history} bars of history, {width} to a bar"
                );
            }
        }
    }
}

/// Three days of history, then two ticks of the day whose anchor closes their period. The
/// second tick must not close a period that the first one began.
#[test]
fn a_tick_does_not_close_the_period_that_the_tick_before_it_began() {
    const HALF_DAY: i64 = 43_200_000;
    let mut history = MarketData {
        open: vec![10.0, 11.0, 12.0, 13.5, 15.0, 15.5],
        high: vec![14.0, 12.0, 16.0, 15.0, 18.0, 15.5],
        low: vec![10.0, 8.0, 12.0, 11.0, 15.0, 13.0],
        close: vec![11.0, 12.0, 13.5, 15.0, 15.5, 14.0],
        volume: vec![1.0; 6],
        time: (0..6).map(|bar| START + bar * HALF_DAY).collect(),
        timeframe: "720".into(),
        ..MarketData::default()
    };
    history.syminfo.session_hours = "24x7".into();
    let program = program(
        "//@version=6\nindicator(\"t\")\nf(grows) =>\n    p = ta.pivot_point_levels(\"DM\", bar_index % 3 == 0, grows)\n    [p.get(0), p.get(1), p.get(2)]\n[a, b, c] = request.security(syminfo.tickerid, \"1D\", f(false), lookahead = barmerge.lookahead_on)\n[d, e, g] = request.security(syminfo.tickerid, \"1D\", f(true), lookahead = barmerge.lookahead_on)\nplot(a)\nplot(b)\nplot(c)\nplot(d)\nplot(e)\nplot(g)\n",
    );
    let tick = |high: f64, low: f64, close: f64| Tick {
        bar_index: 6,
        open: 14.0,
        high,
        low,
        close,
        volume: 1.0,
        time: START + 6 * HALF_DAY,
        trading_day: None,
        is_bar_close: false,
        time_now: None,
        standard_ohlc: None,
    };
    let live = session(
        &program,
        &history,
        &[tick(14.5, 13.5, 14.0), tick(16.0, 13.0, 15.0)],
    );
    // The finished period has the prices 10, 18, 8 and 14.
    assert_eq!(live[0], [14.5, 21.0, 11.0, 14.0, 14.5, 13.5].map(Some));
    assert_eq!(live[1], [14.5, 21.0, 11.0, 15.0, 17.0, 14.0].map(Some));
}

/// A script can skip ticks and bars between two reads. What it then reads is
/// what a script that reads every tick has there.
#[test]
fn a_request_that_misses_ticks_catches_up() {
    let data = chart(120);
    let every = requesting(3, "true");
    for (history, condition) in [
        (40, "bar_index % 5 == 0"),
        (41, "bar_index % 7 == 1"),
        (42, "close % 3 == 0"),
        (42, "barstate.isconfirmed"),
        // Not read before the chart is live.
        (43, "bar_index > 70"),
    ] {
        let ticks = ticks(&data, history..115);
        let feed = truncated(&data, history);
        let whole = session(&every, &feed, &ticks);
        let some = session(&requesting(3, condition), &feed, &ticks);
        let mut read = 0;
        for (at, (whole, some)) in whole.iter().zip(&some).enumerate() {
            if some[0].is_some() {
                read += 1;
                assert_eq!(some, whole, "{condition}: tick {at}");
            }
        }
        assert!((10..ticks.len()).contains(&read), "{condition}: {read}");
    }
    // A bar that had one tick was new on it, also for a request that reads it later. On
    // the chart's own timeframe the values are those of the code on the chart.
    let mut ticks = ticks(&data, 40..115);
    ticks.retain(|tick| tick.is_bar_close);
    let feed = truncated(&data, 40);
    let whole = session(&on_the_chart(), &feed, &ticks);
    let late = session(&requesting(1, "bar_index % 6 == 5"), &feed, &ticks);
    for (tick, (whole, late)) in ticks.iter().zip(whole.iter().zip(&late)) {
        if tick.bar_index % 6 == 5 {
            assert_eq!(late, whole, "{tick:?}");
        }
    }
}

/// A tick after the closing one runs the committed bar again, in the request as
/// on the chart.
#[test]
fn a_committed_bar_can_run_again() {
    let data = chart(60);
    let source = |values: &str| {
        program(&format!(
            "//@version=6\nindicator(\"t\")\n{STATE}[{NAMES}] = {values}\n{}",
            plots(NAMES)
        ))
    };
    let direct = source("f()");
    let requested = source("request.security(syminfo.tickerid, timeframe.period, f())");
    let mut ticks = ticks(&data, 40..45);
    let again = ticks[2].clone();
    ticks.insert(
        3,
        Tick {
            close: 77.0,
            ..again.clone()
        },
    );
    ticks.insert(
        4,
        Tick {
            is_bar_close: false,
            ..again.clone()
        },
    );
    ticks.insert(5, again);
    let feed = truncated(&data, 40);
    assert_eq!(
        session(&requested, &feed, &ticks),
        session(&direct, &feed, &ticks)
    );
}

/// A tick costs the requested bar it changes, not the ones before it: a session
/// goes on for as long as the chart's own code would.
#[test]
fn a_live_tick_does_not_run_the_closed_requested_bars_again() {
    let bars = 3_000;
    let data = chart(bars + 4);
    let source = |call: &str| {
        program(&format!(
            "//@version=6\nindicator(\"t\")\nf() =>\n    float s = 0.0\n    for i = 0 to 49\n        s += nz(close[i]) * (50 - i)\n    s + str.length(str.tostring(close) + \"a\")\nplot({call})\n"
        ))
    };
    let requesting = source("request.security(syminfo.tickerid, \"15\", f())");
    let history = truncated(&data, bars);
    // What a run over the history needs, by halving.
    let needed = |set: &dyn Fn(&mut RunOptions, u64)| {
        let (mut fails, mut runs) = (0, 1 << 32);
        while runs - fails > 1 {
            let middle = fails + (runs - fails) / 2;
            let mut options = RunOptions::default();
            set(&mut options, middle);
            if IncrementalSession::new(&requesting, &history, &options).is_ok() {
                runs = middle;
            } else {
                fails = middle;
            }
        }
        runs
    };
    let instructions = needed(&|options, limit| options.max_instructions_per_run = limit);
    let strings = needed(&|options, limit| options.max_string_bytes_per_run = limit as usize);
    let options = RunOptions {
        max_instructions_per_run: instructions * 2,
        max_string_bytes_per_run: strings as usize * 2,
        ..RunOptions::default()
    };
    let mut session = IncrementalSession::new(&requesting, &history, &options).expect("a session");
    // Two history runs would be spent by the second tick.
    let opening = ticks(&data, bars..bars + 1)[0].clone();
    for tick in 0..60 {
        let close = 100.0 + f64::from(tick % 7);
        let live = session.advance(&[Tick {
            close,
            ..opening.clone()
        }]);
        assert!(
            live.runtime_errors.is_empty(),
            "tick {tick}: {:?}",
            live.runtime_errors
        );
    }
}

/// The kept engines count toward the memory limit. Where they do not fit, a
/// tick runs the program from its first bar, to the same values.
#[test]
fn a_kept_request_never_costs_a_session_its_memory() {
    let data = chart(400);
    let names = ["a", "b", "c"];
    let requests: String = names
        .iter()
        .zip(["10", "15", "20"])
        .map(|(name, timeframe)| {
            format!("{name} = request.security(syminfo.tickerid, \"{timeframe}\", f() + ta.highest(high, 200))\n")
        })
        .collect();
    // Tables take memory on every tick, until the script needs what the engines
    // hold.
    let program = program(&format!(
        "//@version=6\nindicator(\"t\")\nf() =>\n    var float sum = 0.0\n    sum += close\n    sum\n{requests}if barstate.islast\n    t = table.new(position.top_left, 1, 1)\n    t.cell(0, 0, \"x\")\nplot(a)\nplot(b)\nplot(c)\n"
    ));
    let history = truncated(&data, 380);
    let ticks = ticks(&data, 380..395);
    let run = |bytes: usize, instructions: u64| {
        let options = RunOptions {
            max_vm_bytes_per_run: bytes,
            max_instructions_per_run: instructions,
            ..RunOptions::default()
        };
        let mut session = IncrementalSession::new(&program, &history, &options)?;
        let mut values = Vec::new();
        for tick in &ticks {
            let live = session.advance(std::slice::from_ref(tick));
            if let Some(error) = live.runtime_errors.first() {
                return Err(error.clone());
            }
            values.push(last_values(&live));
        }
        Ok(values)
    };
    let defaults = RunOptions::default();
    let (bytes, instructions) = (
        defaults.max_vm_bytes_per_run,
        defaults.max_instructions_per_run,
    );
    let expected = run(bytes, instructions).expect("room for all");
    let (mut fails, mut least) = (0, bytes);
    while least - fails > 64 {
        let middle = fails + (least - fails) / 2;
        match run(middle, instructions) {
            Ok(values) => {
                assert_eq!(values, expected, "with {middle} bytes");
                least = middle;
            }
            Err(error) => {
                assert_eq!(error.kind, RuntimeErrorKind::VmMemoryLimitExceeded);
                fails = middle;
            }
        }
    }
    // With the least that is enough, no engine stays: the ticks do more work
    // than a session that keeps them can.
    let (mut short, mut enough) = (0, instructions);
    while enough - short > enough / 64 {
        let middle = short + (enough - short) / 2;
        if run(bytes, middle).is_ok() {
            enough = middle;
        } else {
            short = middle;
        }
    }
    let error = run(least, enough * 2).expect_err("all requested bars on each tick");
    assert_eq!(error.kind, RuntimeErrorKind::RunInstructionLimitExceeded);
}

/// A requested bar keeps the `timenow` of its last tick, and a bar of the
/// history that of the history's end, however often the program has to run them:
/// without memory for the kept engine, after a history that turns out to be
/// longer, and in a script that reads the request late.
#[test]
fn a_closed_requested_bar_keeps_its_timenow() {
    let mut data = chart(120);
    // Bars without trades change nothing but the clock.
    for bar in 80..90 {
        for lane in [&mut data.open, &mut data.high, &mut data.low] {
            lane[bar] = data.close[79];
        }
        data.close[bar] = data.close[79];
        data.volume[bar] = 0.0;
    }
    let source = |condition: &str| {
        let code = "f() =>\n    var float seen = 0\n    seen += (timenow - time) / 60000 * (bar_index + 1)\n    [seen, timenow, seen[1]]\nfloat a = na\nfloat b = na\nfloat c = na\n";
        let request = "[x, y, z] = request.security(syminfo.tickerid, \"15\", f(), lookahead = barmerge.lookahead_on)";
        program(&format!("//@version=6\nindicator(\"t\")\n{code}if {condition}\n    {request}\n    a := x\n    b := y\n    c := z\nplot(a)\nplot(b)\nplot(c)\n"))
    };
    let run = |program: &Program, history: usize, ticks: &[Tick], bytes: Option<usize>| {
        let mut options = RunOptions::default();
        options.max_vm_bytes_per_run = bytes.unwrap_or(options.max_vm_bytes_per_run);
        let feed = truncated(&data, history);
        let mut session = IncrementalSession::new(program, &feed, &options).ok()?;
        let mut values = Vec::new();
        for tick in ticks {
            let live = session.advance(std::slice::from_ref(tick));
            if !live.runtime_errors.is_empty() {
                return None;
            }
            values.push(last_values(&live));
        }
        Some(values)
    };
    // The history ends with a requested bar, or inside one that the first tick
    // goes on with, or finds to be over because the next chart bar is missing.
    for (history, first) in [(60, 60), (61, 61), (62, 63)] {
        let mut feed_ticks = ticks(&data, first..110);
        for tick in &mut feed_ticks {
            tick.bar_index -= first - history;
        }
        let every = source("true");
        let whole = run(&every, history, &feed_ticks, None).expect("room for all");
        // By hand, from the requested bars that the chart bars make.
        for (at, (tick, values)) in feed_ticks.iter().zip(&whole).enumerate() {
            let now = tick.time + FIVE_MINUTES;
            assert_eq!(values[1], Some(now as f64), "tick {at}");
            let bar = |time: i64| (time - START) / (3 * FIVE_MINUTES);
            let known = data.time[history - 1] + FIVE_MINUTES;
            let live = bar(feed_ticks[0].time);
            let seen: i64 = (0..=bar(tick.time))
                .map(|bar| {
                    let opens = START + bar * 3 * FIVE_MINUTES;
                    let clock = if bar < live {
                        known
                    } else {
                        (opens + 3 * FIVE_MINUTES).min(now)
                    };
                    (clock - opens) / 60_000 * (bar + 1)
                })
                .sum();
            assert_eq!(values[0], Some(seen as f64), "{history}: tick {at}");
        }
        // Read on some ticks only.
        for condition in ["bar_index % 4 == 1", "bar_index > 100", "close % 2 == 0"] {
            let some = run(&source(condition), history, &feed_ticks, None).expect("room");
            let read = some
                .iter()
                .zip(&whole)
                .filter(|(some, _)| some[0].is_some());
            let mut reads = 0;
            for (some, whole) in read {
                assert_eq!(some, whole, "{history}: {condition}");
                reads += 1;
            }
            assert!(reads > 0, "{condition}");
        }
        // With the least memory that is enough.
        let (mut fails, mut least) = (0, RunOptions::default().max_vm_bytes_per_run);
        while least - fails > 64 {
            let middle = fails + (least - fails) / 2;
            match run(&every, history, &feed_ticks, Some(middle)) {
                Some(values) => {
                    assert_eq!(values, whole, "{history}: {middle} bytes");
                    least = middle;
                }
                None => fails = middle,
            }
        }
    }
}

/// The plotted values after each tick of a session with `options`, or `None` where a
/// tick or the history stops it.
fn session_with(
    program: &Program,
    data: &MarketData,
    ticks: &[Tick],
    options: &RunOptions,
) -> Option<Vec<Vec<Option<f64>>>> {
    let mut session = IncrementalSession::new(program, data, options).ok()?;
    let values = ticks.iter().map(|tick| {
        let live = session.advance(std::slice::from_ref(tick));
        live.runtime_errors.is_empty().then(|| last_values(&live))
    });
    values.collect()
}

/// Search the least memory with which `run` still succeeds, and check that every run
/// that succeeds gives `expected`.
fn with_the_least_memory(
    expected: &[Vec<Option<f64>>],
    run: impl Fn(usize) -> Option<Vec<Vec<Option<f64>>>>,
) {
    let (mut fails, mut least) = (0, RunOptions::default().max_vm_bytes_per_run);
    while least - fails > 16 {
        let middle = fails + (least - fails) / 2;
        match run(middle) {
            Some(values) => {
                assert_eq!(values, expected, "{middle} bytes");
                least = middle;
            }
            None => fails = middle,
        }
    }
}

const DAY: i64 = 86_400_000;
/// 2020-01-01 UTC, the first bar of a chart without times.
const FIRST_DAY: i64 = 1_577_836_800_000;

fn daily(bars: usize) -> MarketData {
    MarketData {
        open: vec![10.0; bars],
        high: vec![10.0; bars],
        low: vec![10.0; bars],
        close: vec![10.0; bars],
        volume: vec![1.0; bars],
        ..MarketData::default()
    }
}

fn daily_tick(bar_index: usize, time_now: Option<i64>, is_bar_close: bool) -> Tick {
    Tick {
        bar_index,
        open: 10.0,
        high: 10.0,
        low: 10.0,
        close: 10.0,
        volume: 1.0,
        time: FIRST_DAY + bar_index as i64 * DAY,
        trading_day: None,
        time_now,
        is_bar_close,
        standard_ohlc: None,
    }
}

/// The history of a request's `timenow` counts requested bars. The offset can be fixed
/// or change on every bar.
#[test]
fn a_request_reads_the_supplied_clock() {
    let source = |timeframe: &str| {
        program(&format!("//@version=6\nindicator(\"t\")\nf() =>\n    var int kept = 0\n    kept := timenow\n    offset = bar_index - bar_index + 2\n    [kept, timenow[1], timenow[2], timenow[offset], kept[1]]\n[a, b, c, d, e] = request.security(syminfo.tickerid, {timeframe}, f(), lookahead = barmerge.lookahead_on)\nplot(a)\nplot(b)\nplot(c)\nplot(d)\nplot(e)\nplot(timenow)\nplot(timenow[1])\nplot(timenow[2])\n"))
    };
    let end = FIRST_DAY + 4 * DAY;
    let [a, b, c, d] = [
        end + 1_000,
        end + 2_000,
        end + DAY + 2_000,
        end + 2 * DAY + 2_000,
    ];
    let ticks = [
        daily_tick(4, Some(a), false),
        daily_tick(4, Some(b), true),
        daily_tick(5, Some(c), true),
        daily_tick(6, Some(d), false),
    ];
    for time_now in [None, Some(1_600_000_000_123)] {
        let h = time_now.unwrap_or(end);
        let options = RunOptions {
            time_now,
            ..RunOptions::default()
        };
        // Requested bars of days 0-1, 2-3, 4-5 and 6-7.
        let live = session_with(&source("\"2D\""), &daily(4), &ticks, &options).expect("room");
        for (at, [now, before]) in [[a, h], [b, h], [c, h], [d, c]].into_iter().enumerate() {
            let expected = [now, before, h, h, before].map(|value| Some(value as f64));
            assert_eq!(live[at][..5], expected, "{time_now:?}: tick {at}");
        }
        // The chart's own timeframe.
        let live = session_with(&source("timeframe.period"), &daily(4), &ticks, &options);
        let live = live.expect("room");
        let clocks = [[a, h, h], [b, h, h], [c, b, h], [d, c, b]];
        for (at, [now, before, second]) in clocks.into_iter().enumerate() {
            let expected = [now, before, second, second, before, now, before, second]
                .map(|value| Some(value as f64));
            assert_eq!(live[at], expected, "{time_now:?}: tick {at}");
        }
    }
}

/// The first clock can be equal to the close that `timenow` read before. `timenow[1]`
/// then changes, although nothing else does. The kept engine, one that starts anew and a
/// request that is first read on that tick give the same, and so does the chart.
#[test]
fn the_first_clock_counts_when_it_equals_the_close_of_the_bar() {
    let source = |timeframe: &str, condition: &str| {
        program(&format!("//@version=6\nindicator(\"t\")\nf() =>\n    var int kept = 0\n    kept := timenow\n    [kept, timenow[1]]\nint a = na\nint b = na\nif {condition}\n    [x, y] = request.security(syminfo.tickerid, {timeframe}, f(), lookahead = barmerge.lookahead_on)\n    a := x\n    b := y\nplot(a)\nplot(b)\nplot(timenow)\nplot(timenow[1])\n"))
    };
    let history = FIRST_DAY + 4 * DAY;
    let close = history + DAY;
    let ticks = [
        daily_tick(4, None, false),
        daily_tick(4, None, false),
        daily_tick(4, None, false),
        daily_tick(4, Some(close), true),
    ];
    let run = |program: &Program, bytes: usize| {
        let options = RunOptions {
            max_vm_bytes_per_run: bytes,
            ..RunOptions::default()
        };
        session_with(program, &daily(4), &ticks, &options)
    };
    let default = RunOptions::default().max_vm_bytes_per_run;
    let now = [Some(close as f64); 2];
    let last = [close, history].map(|value| Some(value as f64));
    for timeframe in ["\"2D\"", "timeframe.period"] {
        let every = source(timeframe, "true");
        let kept = run(&every, default).expect("room");
        for tick in &kept[..3] {
            assert_eq!([&tick[..2], &tick[2..]], [now, now], "{timeframe}");
        }
        assert_eq!([&kept[3][..2], &kept[3][2..]], [last, last], "{timeframe}");
        with_the_least_memory(&kept, |bytes| run(&every, bytes));
        // No tick before the closing one reads the request.
        let late = source(timeframe, "barstate.isrealtime and barstate.isconfirmed");
        let late = run(&late, default).expect("room");
        assert_eq!(late[2][..2], [None, None], "{timeframe}");
        assert_eq!(late[3], kept[3], "{timeframe}");
    }
}

/// [`a_closed_requested_bar_keeps_its_timenow`] with clocks on some of the ticks. The
/// state adds up `timenow` and `timenow[1]` of every requested bar, also of those that
/// were over before the first clock.
#[test]
fn a_closed_requested_bar_keeps_its_supplied_clock() {
    let data = chart(100);
    let source = |condition: &str| {
        let code = "f() =>\n    var float seen = 0\n    seen += (timenow - time) * (bar_index % 7 + 1) + (timenow - nz(timenow[1])) % 1000003\n    [seen, timenow, seen[1]]\nfloat a = na\nfloat b = na\nfloat c = na\n";
        let request = "[x, y, z] = request.security(syminfo.tickerid, \"15\", f(), lookahead = barmerge.lookahead_on)";
        program(&format!("//@version=6\nindicator(\"t\")\n{code}if {condition}\n    {request}\n    a := x\n    b := y\n    c := z\nplot(a)\nplot(b)\nplot(c)\n"))
    };
    let every = source("true");
    for (history, first) in [(60, 60), (61, 61), (62, 63)] {
        for (time_now, clocks_from) in [(None, 0), (None, 40), (Some(START + 17), 40)] {
            let mut feed_ticks = ticks(&data, first..90);
            for (at, tick) in feed_ticks.iter_mut().enumerate() {
                tick.bar_index -= first - history;
                // Two ticks of three bring a clock.
                let clock = tick.time + 60_000 * (at as i64 % 3) + at as i64 + 7;
                tick.time_now = (at >= clocks_from && at % 3 != 1).then_some(clock);
            }
            let run = |program: &Program, bytes: usize| {
                let options = RunOptions {
                    time_now,
                    max_vm_bytes_per_run: bytes,
                    ..RunOptions::default()
                };
                session_with(program, &truncated(&data, history), &feed_ticks, &options)
            };
            let default = RunOptions::default().max_vm_bytes_per_run;
            let whole = run(&every, default).expect("room for all");
            let what = format!("{history}, {time_now:?}, {clocks_from}");

            // By hand: the clock of each requested bar is that of the last tick in it.
            let known = time_now.unwrap_or(data.time[history - 1] + FIVE_MINUTES);
            let bar = |time: i64| ((time - START) / (3 * FIVE_MINUTES)) as usize;
            // For each requested bar its clock, and whether a tick supplied it.
            let mut bars = vec![(known, false); bar(feed_ticks[0].time)];
            let mut supplied = None;
            for (at, (tick, values)) in feed_ticks.iter().zip(&whole).enumerate() {
                supplied = tick.time_now.or(supplied);
                let own = time_now.unwrap_or(tick.time + FIVE_MINUTES);
                bars.resize(bar(tick.time) + 1, (0, false));
                *bars.last_mut().expect("a bar") = (supplied.unwrap_or(own), supplied.is_some());
                let sum = |bars: &[(i64, bool)]| -> i64 {
                    let of = |index: usize| {
                        let (clock, supplied) = bars[index];
                        let before = match index.checked_sub(1) {
                            None => 0,
                            Some(before) if supplied => bars[before].0,
                            Some(_) => clock,
                        };
                        let opens = START + index as i64 * 3 * FIVE_MINUTES;
                        (clock - opens) * (index as i64 % 7 + 1) + (clock - before) % 1_000_003
                    };
                    (0..bars.len()).map(of).sum()
                };
                let now = bars[bars.len() - 1].0;
                let expected = [sum(&bars), now, sum(&bars[..bars.len() - 1])];
                let expected = expected.map(|value| Some(value as f64));
                assert_eq!(values[..], expected, "{what}: tick {at}");
            }
            for condition in ["bar_index % 4 == 1", "bar_index > 80", "close % 2 == 0"] {
                let some = run(&source(condition), default).expect("room");
                let mut reads = 0;
                for (some, whole) in some.iter().zip(&whole) {
                    if some[0].is_some() {
                        assert_eq!(some, whole, "{what}: {condition}");
                        reads += 1;
                    }
                }
                assert!(reads > 0, "{condition}");
            }
            with_the_least_memory(&whole, |bytes| run(&every, bytes));
        }
    }
}

/// `timenow` is one clock: a request reads the chart's, also on a tick that
/// changes nothing else.
#[test]
fn a_request_reads_the_timenow_of_the_chart() {
    let mut data = chart(60);
    // Nothing trades on the last bars, so only the clock moves on them.
    for bar in 44..60 {
        for lane in [&mut data.open, &mut data.high, &mut data.low] {
            lane[bar] = data.close[43];
        }
        data.close[bar] = data.close[43];
        data.volume[bar] = 0.0;
    }
    let program = program("//@version=6\nindicator(\"t\")\nr(x) => request.security(syminfo.tickerid, \"60\", x, lookahead = barmerge.lookahead_on)\nplot(timenow)\nplot(r(timenow))\nplot(time(\"60\"))\nplot(r(time))\nplot(r((timenow - time) / 60000))\n");
    let ticks = ticks(&data, 40..60);
    let live = session(&program, &truncated(&data, 40), &ticks);
    for (tick, live) in ticks.iter().zip(live) {
        let bar = tick.bar_index;
        let reloaded = run_program(&program, &truncated(&data, bar + 1), &RunOptions::default());
        let now = START + (bar as i64 + 1) * FIVE_MINUTES;
        let minutes = (bar % 12 + 1) * 5;
        for values in [live, last_values(&reloaded)] {
            assert_eq!(values[0], Some(now as f64), "bar {bar}");
            assert_eq!(values[1], values[0], "bar {bar}");
            assert_eq!(values[3], values[2], "bar {bar}");
            assert_eq!(values[4], Some(minutes as f64), "bar {bar}");
        }
    }
}

/// The tree and a program take the same requested bars for live ones. On a tick it
/// is the bar that holds the chart bar of the tick. A run over history has none,
/// and its last requested bar is no exception, over or not.
#[test]
fn a_tree_and_a_program_take_the_same_bar_for_a_live_one() {
    let data = chart(60);
    let modes = [
        "",
        ", barmerge.gaps_on",
        ", lookahead = barmerge.lookahead_on",
        ", barmerge.gaps_on, barmerge.lookahead_on",
    ];
    // Each value as the tree reads it, and from a variable of a function, which
    // takes a program.
    let values = [
        ("bool", "barstate.isrealtime", " ? 1 : 0"),
        ("float", "close[barstate.isrealtime ? 1 : 0]", ""),
        ("float", "high[not barstate.isrealtime ? 0 : 2]", ""),
        ("float", "ta.sma(low, 3)[barstate.isrealtime ? 1 : 0]", ""),
    ];
    let mut functions = String::new();
    let mut plots = String::new();
    for (index, (kind, value, shown)) in values.into_iter().enumerate() {
        functions += &format!(
            "f{index}() =>\n    var {kind} kept = {value}\n    kept := {value}\n    kept\n"
        );
        for mode in modes {
            for form in [value, &format!("f{index}()")] {
                plots += &format!(
                    "plot(request.security(syminfo.tickerid, \"20\", {form}{mode}){shown})\n"
                );
            }
        }
    }
    let history = "h() =>\n    var bool kept = true\n    kept := barstate.ishistory\n    kept\nplot(request.security(syminfo.tickerid, \"20\", h(), lookahead = barmerge.lookahead_on) ? 0 : 1)\n";
    let program = program(&format!(
        "//@version=6\nindicator(\"t\")\n{functions}{plots}{history}"
    ));
    let forms = values.len() * modes.len();
    assert_eq!(program.request_programs.len(), forms + 1);
    let agree = |plots: &[Vec<Option<f64>>], what: &str| {
        for (index, pair) in plots[..2 * forms].chunks(2).enumerate() {
            assert_eq!(pair[0], pair[1], "{what}: form {index}");
        }
    };
    // Four chart bars to a requested one.
    for bars in 1..14 {
        let run = run_program(&program, &truncated(&data, bars), &RunOptions::default());
        let plots = plotted(&run);
        agree(&plots, &format!("{bars} bars of history"));
        for live in [&plots[4], &plots[5], &plots[2 * forms]] {
            assert!(
                live.iter().all(|&live| live == Some(0.0)),
                "{bars}: {live:?}"
            );
        }
    }
    for history in 28..36 {
        for first in [history - 1, history] {
            let feed = truncated(&data, history);
            let mut session = IncrementalSession::new(&program, &feed, &RunOptions::default())
                .expect("a session");
            let ticks = ticks(&data, first..history + 10);
            for tick in &ticks {
                let run = session.advance(std::slice::from_ref(tick));
                let live = plotted(&run);
                let what = format!("bar {} from {first} after {history}", tick.bar_index);
                agree(&live, &what);
                for live in [&live[4], &live[5], &live[2 * forms]] {
                    let (before, now) = live.split_at(first);
                    assert!(
                        before.iter().all(|&live| live == Some(0.0)),
                        "{what}: {live:?}"
                    );
                    assert!(
                        now.iter().all(|&live| live == Some(1.0)),
                        "{what}: {live:?}"
                    );
                }
            }
        }
    }
}

/// A requested bool is false on each tick on which the request has no value. The
/// number that the same request gives decides what it must be.
#[test]
fn a_requested_bool_without_a_value_is_false_on_a_tick() {
    let data = chart(60);
    let mut source = String::from(
        "//@version=6\nindicator(\"t\")\nf() =>\n    var float kept = na\n    kept := close\n    kept > 115\n",
    );
    for mode in ["", ", barmerge.gaps_on"] {
        for value in ["close > 115", "f()"] {
            source += &format!(
                "plot(request.security(syminfo.tickerid, \"20\", close{mode}))\nb{0} = request.security(syminfo.tickerid, \"20\", {value}{mode})\nplot(b{0} ? 1 : not b{0} ? 2 : 3)\n",
                source.len()
            );
        }
    }
    let program = program(&source);
    assert_eq!(program.request_programs.len(), 2);
    let mut seen = [0; 3];
    for history in [2, 3, 33, 34, 35, 36] {
        let ticks = ticks(&data, history..history + 10);
        let mut session =
            IncrementalSession::new(&program, &truncated(&data, history), &RunOptions::default())
                .expect("a session");
        for tick in &ticks {
            let live = plotted(&session.advance(std::slice::from_ref(tick)));
            for pair in live.chunks(2) {
                for (number, shown) in pair[0].iter().zip(&pair[1]) {
                    let expected = match number {
                        Some(number) if *number > 115.0 => 1.0,
                        _ => 2.0,
                    };
                    seen[number.map_or(0, |_| expected as usize)] += 1;
                    assert_eq!(*shown, Some(expected), "{history}: {tick:?}");
                }
            }
        }
        // What a run over the same bars gives.
        let bars = history + 10;
        let whole = plotted(&run_program(
            &program,
            &truncated(&data, bars),
            &RunOptions::default(),
        ));
        for pair in whole.chunks(2) {
            for (number, shown) in pair[0].iter().zip(&pair[1]) {
                let above = number.is_some_and(|number| number > 115.0);
                assert_eq!(*shown, Some(if above { 1.0 } else { 2.0 }));
            }
        }
    }
    assert!(seen.iter().all(|&seen| seen > 20), "{seen:?}");
}

/// The bars of `data` but those with a number in `gone`.
fn without(data: &MarketData, gone: &[usize]) -> MarketData {
    let kept = |bar: &usize| !gone.contains(bar);
    let bars: Vec<usize> = (0..data.time.len()).filter(kept).collect();
    let lane = |values: &[f64]| bars.iter().map(|&bar| values[bar]).collect();
    MarketData {
        open: lane(&data.open),
        high: lane(&data.high),
        low: lane(&data.low),
        close: lane(&data.close),
        volume: lane(&data.volume),
        time: bars.iter().map(|&bar| data.time[bar]).collect(),
        ..data.clone()
    }
}

/// A request does not say when its bar is over, but the bar before the one in
/// progress is. So `close[1]` with lookahead on, which the refusal of
/// `barstate.isconfirmed` advises, has the same value live, after a reload and in
/// history. For an intraday timeframe `time_close(timeframe)` on the chart is where
/// the session ends the bar.
#[test]
fn what_a_refusal_advises_is_right_on_every_bar() {
    const MINUTE: i64 = 60_000;
    /// 09:30 in New York in winter, in minutes after 00:00 UTC.
    const OPEN: i64 = 870;
    // Hourly bars of three days, which close at 16:00 and at 13:00. The last bar of a
    // whole day would end at 16:30.
    let days = [(20_054, 7), (20_056, 4), (20_059, 7)];
    let bars = days
        .iter()
        .flat_map(|&(day, bars)| (0..bars).map(move |bar| (day * 1440 + OPEN + bar * 60) * MINUTE));
    let times: Vec<i64> = bars.collect();
    let mut new_york = MarketData {
        timeframe: "60".into(),
        ..chart(times.len())
    };
    new_york.time = times;
    new_york.syminfo.timezone = "America/New_York".into();
    new_york.syminfo.session_hours = "0930-1600:23456".into();
    let whole = chart(90);
    // The first, the second or the last chart bar of a requested bar is missing, or
    // all but the last.
    let holes = without(&whole, &[42, 46, 50, 54, 55]);
    for (data, minutes, history) in [(whole, 15, 40), (holes, 15, 40), (new_york, 240, 2)] {
        // A missing opening trade does not move the end of a scheduled
        // quarter hour. A day session clips its last bucket at the close.
        let holder = |bar: usize| {
            let minute = data.time[bar] / MINUTE - OPEN;
            (minute.div_euclid(1440), minute.rem_euclid(1440) / minutes)
        };
        let ends = |bar: usize| {
            let (day, number) = holder(bar);
            let minute = match minutes {
                15 => (data.time[bar].div_euclid(15 * MINUTE) + 1) * 15,
                _ => day * 1440 + OPEN + (number * 240 + 240).min(390),
            };
            Some((minute * MINUTE) as f64)
        };
        let expected = |bar: usize| {
            let before = (0..bar).rfind(|&before| holder(before) != holder(bar));
            vec![before.map(|before| data.close[before]), ends(bar)]
        };
        let program = program(&format!("//@version=6\nindicator(\"t\")\nplot(request.security(syminfo.tickerid, \"{minutes}\", close[1], lookahead = barmerge.lookahead_on))\nplot(time_close(\"{minutes}\"))\n"));
        let options = RunOptions::default();
        let ticks = ticks(&data, history..data.time.len());
        let live = session(&program, &truncated(&data, history), &ticks);
        for (tick, live) in ticks.iter().zip(live) {
            let bar = tick.bar_index;
            assert_eq!(live, expected(bar), "{minutes}: {tick:?}");
            let reloaded = run_program(&program, &truncated(&data, bar + 1), &options);
            assert_eq!(
                last_values(&reloaded),
                expected(bar),
                "{minutes}: bar {bar}"
            );
        }
        let run = plotted(&run_program(&program, &data, &options));
        for (bar, values) in run[0].iter().zip(&run[1]).enumerate() {
            assert_eq!(
                [*values.0, *values.1],
                *expected(bar),
                "{minutes}: bar {bar}"
            );
        }
    }
}

/// An error in a requested bar stops the session on the tick that reads it, and
/// names the requested bar.
#[test]
fn a_live_error_names_the_requested_bar() {
    let data = chart(60);
    let program = program(
        "//@version=6\nindicator(\"t\")\nf() =>\n    if bar_index == 14\n        runtime.error(\"fourteen\")\n    close\nplot(request.security(syminfo.tickerid, \"15\", f()))\n",
    );
    let mut session =
        IncrementalSession::new(&program, &truncated(&data, 41), &RunOptions::default())
            .expect("a session");
    let mut stopped = None;
    for tick in ticks(&data, 41..50) {
        let live = session.advance(std::slice::from_ref(&tick));
        if let Some(error) = live.runtime_errors.first() {
            stopped = Some((tick.bar_index, tick.is_bar_close, error.message.clone()));
            break;
        }
    }
    // Chart bar 42 opens requested bar 14.
    let message = "`request.security` on timeframe `15`, bar 14: fourteen".to_owned();
    assert_eq!(stopped, Some((42, false, message)));
}

/// A source input that is `volume`, by its default or by the choice of the host,
/// follows the volume of the open bar on each tick, on the chart and on the
/// requested bars.
#[test]
fn a_volume_source_follows_live_ticks() {
    const HISTORY: usize = 8;
    let data = chart(14);
    let ticks = ticks(&data, HISTORY..14);
    let chosen = RunOptions {
        inputs: [(0, InputValue::Source(BuiltinSeries::Volume))].into(),
        ..RunOptions::default()
    };
    for (default, options) in [("volume", RunOptions::default()), ("close", chosen)] {
        let program = program(&format!(
            "//@version=6\nindicator(\"t\")\nsrc = input.source({default})\nplot(src)\nplot(src - src[1])\nplot(ta.cum(src))\nplot(request.security(syminfo.tickerid, \"10\", src, lookahead = barmerge.lookahead_on))\n"
        ));
        let mut session = IncrementalSession::new(&program, &truncated(&data, HISTORY), &options)
            .expect("a session");
        for tick in &ticks {
            let bar = tick.bar_index;
            let before: f64 = data.volume[..bar].iter().sum();
            // Two chart bars make a requested bar.
            let first_half = if bar % 2 == 1 {
                data.volume[bar - 1]
            } else {
                0.0
            };
            let live = session.advance(std::slice::from_ref(tick));
            assert_eq!(
                last_values(&live),
                [
                    Some(tick.volume),
                    Some(tick.volume - data.volume[bar - 1]),
                    Some(before + tick.volume),
                    Some(first_half + tick.volume),
                ],
                "{default}: {tick:?}"
            );
        }
    }
}
