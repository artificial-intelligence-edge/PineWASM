//! The engines of `request.security_lower_tf` expressions between live ticks. No public
//! call can change the rows of a running session yet, so these tests change them here.
use super::{compile, data_from_close, floats, run};
use crate::{IncrementalSession, MarketData, RunOptions, Tick, Value};

const KEY: &str = "security_lower_tf/syminfo.tickerid/60/";

/// `bars` daily bars with `rows` closes in each, all different.
fn chart(bars: usize, rows: usize) -> MarketData {
    let closes: Vec<f64> = (0..bars).map(|bar| (bar % 7) as f64).collect();
    let mut data = data_from_close(&closes);
    let close = |bar: usize, at: usize| ((bar * rows + at) * 7 % 23) as f64;
    let row = |bar: usize| (0..rows).map(|at| close(bar, at)).collect();
    let rows: Vec<Vec<f64>> = (0..bars).map(row).collect();
    data.security_lower_tf_data
        .insert(format!("{KEY}Close"), rows);
    data
}

fn tick(data: &MarketData, bar: usize, close: f64, is_bar_close: bool) -> Tick {
    Tick {
        standard_ohlc: None,
        bar_index: bar,
        open: 1.0,
        high: 50.0,
        low: 0.0,
        close,
        volume: 1.0,
        time: data.time_at(0) + bar as i64 * crate::MS_PER_DAY,
        trading_day: None,
        is_bar_close,
        time_now: None,
    }
}

/// Set the row of every price of chart bar `bar`.
fn set_row(session: &mut IncrementalSession, bar: usize, row: &[f64]) {
    for (price, scale) in [("Close", 1.0), ("Hl2", 10.0)] {
        let table = &mut session.vm.data.security_lower_tf_data;
        let entry = table.entry(format!("{KEY}{price}")).or_default();
        entry.resize(entry.len().max(bar + 1), Vec::new());
        entry[bar] = row.iter().map(|value| value * scale).collect();
    }
}

/// When the last chart bar runs again with another row, the calculation goes on from the
/// state before that chart bar. The values are those of a chart of the rows, also where
/// the history is deeper than one bar and older cells of it were written since.
#[test]
fn new_rows_start_from_the_state_before_the_chart_bar() {
    let functions = "f() =>\n    var float t = 0\n    var a = array.new_float(0)\n    t += close\n    a.push(close)\n    if a.size() > 4\n        a.shift()\n    t + a.sum()\n";
    let expression = "f() + nz(close[7]) * 100 + nz(ta.sma(close, 3)) + ta.ema(close, 4) + nz(hl2[2]) + bar_index";
    let request = format!("x = request.security_lower_tf(syminfo.tickerid, \"60\", {expression})");
    let shown: String = (0..12)
        .map(|at| format!("plot(x.size() > {at} ? x.get({at}) : na)\n"))
        .collect();
    let program = compile(&format!(
        "//@version=6\nindicator(\"Rows\")\n{functions}{request}\nplot(x.size())\n{shown}"
    ));
    let direct = compile(&format!(
        "//@version=6\nindicator(\"Direct\")\n{}plot({})\n",
        functions,
        expression.replace("hl2", "open")
    ));
    let mut data = chart(9, 3);
    let closes = data.security_lower_tf_data[&format!("{KEY}Close")].clone();
    let hl2 = closes
        .iter()
        .map(|row| row.iter().map(|x| x * 10.0).collect());
    data.security_lower_tf_data
        .insert(format!("{KEY}Hl2"), hl2.collect());
    let mut rows = closes;
    let mut session =
        IncrementalSession::new(&program, &data, &RunOptions::default()).expect("a session");
    let mut check = |bar: usize, row: &[f64], closes: bool| {
        rows.truncate(bar);
        rows.push(row.to_vec());
        set_row(&mut session, bar, row);
        let live = session.advance(&[tick(&data, bar, 2.0, closes)]);
        assert!(live.errors.is_empty(), "{:?}", live.errors);
        let lower: Vec<f64> = rows.concat();
        let mut flat = data_from_close(&lower);
        flat.open = lower.iter().map(|value| value * 10.0).collect();
        let direct = run(&direct, &flat, &RunOptions::default());
        let direct = floats(&direct.plots[0].values);
        let expected = &direct[lower.len() - row.len()..];
        let last = |plot: usize| live.plots[plot].values[bar].clone();
        assert_eq!(
            last(0),
            Value::Float(row.len() as f64),
            "bar {bar}: {row:?}"
        );
        let shown: Vec<_> = (1..=row.len()).map(last).collect();
        assert_eq!(floats(&shown), expected, "bar {bar}: {row:?}");
    };
    // The last bar of the history runs again, first with its own row.
    let own = row_of(&data, 8);
    check(8, &own, false);
    check(8, &[4.0], true);
    let long: Vec<f64> = (0..12).map(|at| f64::from(at * 5 % 13)).collect();
    for bar in 9..12 {
        check(bar, &[3.0, 5.0], false);
        check(bar, &[2.0, 9.0, 1.0, 8.0, 6.0], false);
        check(bar, &[], false);
        check(bar, &long, false);
        check(bar, &long[..11], false);
        check(bar, &[7.0], true);
        // A closed bar can run again.
        check(bar, &[7.0, 7.5], true);
    }
}

fn row_of(data: &MarketData, bar: usize) -> Vec<f64> {
    data.security_lower_tf_data[&format!("{KEY}Close")][bar].clone()
}

/// The instructions and the reserved bytes of each of `ticks` ticks on one live bar.
fn costs(source: &str, bars: usize, row: impl Fn(usize) -> Vec<f64>) -> Vec<(u64, usize)> {
    let program = compile(source);
    let data = chart(bars, 4);
    let mut session =
        IncrementalSession::new(&program, &data, &RunOptions::default()).expect("a session");
    let costs = (0..12).map(|at| {
        set_row(&mut session, bars, &row(at));
        let before = session.vm.instructions_remaining;
        let live = session.advance(&[tick(&data, bars, at as f64, false)]);
        assert!(live.errors.is_empty(), "{:?}", live.errors);
        let used = before - session.vm.instructions_remaining;
        let held = session.vm.bytes_reserved + session.vm.request_runs.bytes();
        (used, held)
    });
    costs.collect()
}

const REQUEST: &str = "//@version=6\nindicator(\"Rows\")\nx = request.security_lower_tf(syminfo.tickerid, \"60\", ta.ema(close, 4) + close[2])\nplot(x.size() > 0 ? x.last() : na)\n";

#[test]
fn a_tick_with_the_same_row_runs_no_bar_again() {
    let same = |bars| costs(REQUEST, bars, |_| vec![1.0, 2.0, 3.0]);
    let (short, long) = (same(100), same(1_000));
    assert_eq!(short[1..], vec![short[1]; 11]);
    let of = |costs: &[(u64, usize)]| costs[1..].iter().map(|cost| cost.0).collect::<Vec<_>>();
    assert_eq!(of(&short), of(&long));
    assert!(short[1].0 < 60, "{short:?}");
    // The first tick runs its own row alone, whatever came before it.
    assert_eq!(short[0].0, long[0].0);
    // Another row starts the calculation again.
    let other = costs(REQUEST, 1_000, |at| vec![at as f64, 2.0]);
    assert!(other[1].0 > 4_000, "{other:?}");
}

/// The last bar of the history becomes live when a tick runs it again. That starts the
/// calculation again once, and not on each of its ticks.
#[test]
fn a_history_bar_that_becomes_live_starts_the_calculation_again_once() {
    let program = compile(REQUEST);
    let data = chart(500, 4);
    let mut session =
        IncrementalSession::new(&program, &data, &RunOptions::default()).expect("a session");
    let mut used = Vec::new();
    for closes in [false, false, false, true] {
        let before = session.vm.instructions_remaining;
        let live = session.advance(&[tick(&data, 499, 3.0, closes)]);
        assert!(live.errors.is_empty(), "{:?}", live.errors);
        used.push(before - session.vm.instructions_remaining);
    }
    assert!(used[0] > 10_000, "{used:?}");
    assert!(used[1..].iter().all(|used| *used < 100), "{used:?}");
}

/// A session can start again on every tick without holding more and more memory.
#[test]
fn a_calculation_that_starts_again_reserves_nothing_twice() {
    let costs = costs(REQUEST, 300, |at| vec![at as f64, 2.0]);
    let held: Vec<usize> = costs.iter().map(|cost| cost.1).collect();
    assert_eq!(held[1..], vec![held[1]; 11]);
}

/// The first read of a bar that ticks have skipped runs the rows of every bar since.
#[test]
fn rows_of_skipped_bars_count_when_the_call_runs_again() {
    let program = compile("//@version=6\nindicator(\"Rows\")\nfloat y = na\nif bar_index % 3 == 0\n    y := request.security_lower_tf(syminfo.tickerid, \"60\", ta.cum(close)).last()\nplot(y)\n");
    let data = chart(6, 2);
    let mut session =
        IncrementalSession::new(&program, &data, &RunOptions::default()).expect("a session");
    let mut total: f64 = data.security_lower_tf_data[&format!("{KEY}Close")]
        .iter()
        .flatten()
        .sum();
    for bar in 6..16 {
        // The row of a skipped tick does not count once another one replaces it.
        for (row, closes) in [([50.0, 60.0], false), ([bar as f64, 1.0], true)] {
            set_row(&mut session, bar, &row);
            let live = session.advance(&[tick(&data, bar, 1.0, closes)]);
            assert!(live.errors.is_empty(), "{:?}", live.errors);
            if closes {
                total += bar as f64 + 1.0;
            }
            if closes && bar % 3 == 0 {
                assert_eq!(live.plots[0].values[bar], Value::Float(total), "bar {bar}");
            }
        }
    }
}

/// A program can start without any bar and get its first ones on live chart bars.
#[test]
fn the_first_rows_can_come_with_a_live_bar() {
    let program = compile("//@version=6\nindicator(\"Rows\")\nx = request.security_lower_tf(syminfo.tickerid, \"60\", ta.cum(close) + nz(hl2[3]))\nplot(x.sum())\n");
    let data = chart(3, 0);
    for history in [vec![], vec![Vec::new(); 3]] {
        let mut data = data.clone();
        for price in ["Close", "Hl2"] {
            let entry = format!("{KEY}{price}");
            data.security_lower_tf_data.insert(entry, history.clone());
        }
        let mut session =
            IncrementalSession::new(&program, &data, &RunOptions::default()).expect("a session");
        let (mut closes, mut total) = (Vec::new(), 0.0);
        for bar in 3..40 {
            let row = [bar as f64, 1.0];
            set_row(&mut session, bar, &row);
            let live = session.advance(&[tick(&data, bar, 1.0, true)]);
            assert!(live.errors.is_empty(), "{:?}", live.errors);
            let mut sum = 0.0;
            for close in row {
                closes.push(close);
                total += close;
                let back = closes
                    .len()
                    .checked_sub(4)
                    .map_or(0.0, |at| closes[at] * 10.0);
                sum += total + back;
            }
            assert_eq!(live.plots[0].values[bar], Value::Float(sum), "bar {bar}");
        }
    }
}

/// Rows of a live chart bar are realtime bars, and each of them is the last one when it
/// runs. Those of the history know all of its rows.
#[test]
fn live_rows_know_that_they_are_live() {
    let program = compile("//@version=6\nindicator(\"Rows\")\nx = request.security_lower_tf(syminfo.tickerid, \"60\", (barstate.islast ? 1 : 0) + (barstate.isrealtime ? 10 : 0) + (barstate.isnew ? 100 : 0) + last_bar_index * 1000)\nplot(x.first())\nplot(x.last())\n");
    let data = chart(3, 2);
    let mut session =
        IncrementalSession::new(&program, &data, &RunOptions::default()).expect("a session");
    let mut advance = |bar: usize, row: Option<&[f64]>| {
        if let Some(row) = row {
            set_row(&mut session, bar, row);
        }
        let live = session.advance(&[tick(&data, bar, 1.0, bar == 2)]);
        assert!(live.errors.is_empty(), "{:?}", live.errors);
        let last = |plot: usize| live.plots[plot].values[bar].clone();
        floats(&[last(0), last(1)])
    };
    // The history has six bars, and all of them know it when its last chart bar runs again.
    assert_eq!(advance(2, None), [Some(5111.0); 2]);
    let rows = [1.0, 2.0, 3.0];
    assert_eq!(advance(3, Some(&rows[..2])), [Some(6111.0), Some(7111.0)]);
    assert_eq!(advance(3, Some(&rows)), [Some(6111.0), Some(8111.0)]);
}

/// A strategy that runs each history bar once for each of its ticks reads the same rows
/// each time. The program runs once.
#[test]
fn a_replay_of_the_history_runs_the_rows_once() {
    let used = |bars: usize, request: &str| -> u64 {
        let program = compile(&format!("//@version=6\nstrategy(\"Rows\", calc_on_every_history_tick = true)\nif bar_index % 5 == 0\n    strategy.entry(\"L\", strategy.long)\nplot({request})\n"));
        let data = chart(bars, 20);
        let runs = |limit: u64| {
            let options = RunOptions {
                max_instructions_per_run: limit,
                ..RunOptions::default()
            };
            run(&program, &data, &options).errors.is_empty()
        };
        // The smallest limit that is enough.
        let (mut fails, mut enough) = (0_u64, 1 << 32);
        while enough - fails > 1 {
            let middle = fails + (enough - fails) / 2;
            if runs(middle) {
                enough = middle;
            } else {
                fails = middle;
            }
        }
        enough
    };
    let request = "request.security_lower_tf(syminfo.tickerid, \"60\", ta.ema(close, 4)).size()";
    let cost = |bars: usize| used(bars, request) - used(bars, "1");
    let (short, long) = (cost(50), cost(200));
    assert!(long < short * 5, "{short} for 50 bars, {long} for 200");
}

/// Two programs that the memory does not hold together keep their values.
#[test]
fn an_engine_that_was_given_up_starts_again_with_the_same_values() {
    let source = "//@version=6\nindicator(\"Rows\")\nf(float x) =>\n    var a = array.new_float(200, x)\n    var float t = 0\n    t += x\n    t + a.get(0)\na = request.security_lower_tf(syminfo.tickerid, \"60\", f(close))\nb = request.security_lower_tf(syminfo.tickerid, \"60\", f(close * 2))\nplot(a.sum() + b.sum())\n";
    let program = compile(source);
    let data = chart(20, 3);
    let values = |elements: usize| {
        let options = RunOptions {
            max_collection_elements: elements,
            ..RunOptions::default()
        };
        let mut session = IncrementalSession::new(&program, &data, &options).expect("a session");
        let mut values = Vec::new();
        for bar in 20..26 {
            set_row(&mut session, bar, &[bar as f64, 3.0]);
            for closes in [false, true] {
                let live = session.advance(&[tick(&data, bar, 1.0, closes)]);
                assert!(live.errors.is_empty(), "{:?}", live.errors);
                values.push(live.plots[0].values[bar].clone());
            }
        }
        (values, session.vm.request_runs.checked_len())
    };
    let (roomy, both) = values(1_000);
    let (tight, one) = values(450);
    assert_eq!((both, one), (2, 1));
    assert_eq!(roomy, tight);
}

/// A symbol that the run works out is checked on every tick, and the rows of a live bar
/// are those of a fresh run.
#[test]
fn a_symbol_from_the_run_is_checked_on_live_ticks() {
    let calls = ["close", "close * 2", "close, calc_bars_count = 3"];
    for call in calls {
        let program = compile(&format!("//@version=6\nindicator(\"Rows\")\ns = input.symbol(\"\")\nx = request.security_lower_tf(barstate.isrealtime and close > 20 ? \"NYSE:IBM\" : s, \"60\", {call})\nplot(x.sum())\n"));
        let mut data = chart(3, 2);
        data.syminfo.ticker = "AAPL".into();
        for symbol in ["", "AAPL"] {
            let mut options = RunOptions::default();
            let input = crate::InputValue::String(symbol.into());
            options.inputs.insert(0, input);
            let mut session =
                IncrementalSession::new(&program, &data, &options).expect("a session");
            let mut fresh = data.clone();
            for bar in 3..6 {
                let row = vec![bar as f64, 4.0];
                set_row(&mut session, bar, &row);
                let table = &mut fresh.security_lower_tf_data;
                table
                    .get_mut(&format!("{KEY}Close"))
                    .expect("rows")
                    .push(row);
                for prices in [
                    &mut fresh.open,
                    &mut fresh.high,
                    &mut fresh.low,
                    &mut fresh.close,
                    &mut fresh.volume,
                ] {
                    prices.push(10.0);
                }
                if !fresh.time.is_empty() {
                    fresh
                        .time
                        .push(data.time_at(0) + bar as i64 * crate::MS_PER_DAY);
                }
                let expected = run(&program, &fresh, &options);
                assert!(expected.errors.is_empty(), "{:?}", expected.errors);
                for is_bar_close in [false, true] {
                    let live = session.advance(&[tick(&data, bar, 10.0, is_bar_close)]);
                    assert!(live.errors.is_empty(), "{:?}", live.errors);
                    let value = &live.plots[0].values[bar];
                    assert_eq!(value, &expected.plots[0].values[bar], "{call}");
                    assert_ne!(value, &Value::Na, "{call}");
                }
            }
            let live = session.advance(&[tick(&data, 6, 30.0, false)]);
            assert_eq!(live.errors.len(), 1, "{call}: {:?}", live.errors);
            let message = &live.errors[0].message;
            assert!(message.ends_with("not `NYSE:IBM`"), "{message}");
        }
    }
}
