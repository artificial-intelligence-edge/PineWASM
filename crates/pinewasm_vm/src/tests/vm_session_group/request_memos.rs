//! The memos behind `request.security`. A live tick changes the feed and
//! invalidates the current values. A strategy that replays history builds
//! its memos while the feed holds partial prices.
use super::super::{compile, floats};
use crate::{
    run, vm_resample_reservation, IncrementalSession, MarketData, RunOptions, RunOutcome, Tick,
    Value, RESAMPLE_CACHE_ENTRY_RESERVATION_BYTES, RESAMPLE_CACHE_RESERVATION_BYTES_PER_BAR,
};

const HOUR: i64 = 3_600_000;
const T0: i64 = 18_518 * 24 * HOUR;
const HISTORY: usize = 200;

/// How long after `T0` a bar opens.
type Opens = fn(usize) -> i64;

/// Hourly bars. The first bar of each four-hour bucket has the bucket's
/// highest high, lowest low and largest volume.
fn hourly(bars: usize) -> MarketData {
    let close: Vec<f64> = (0..bars).map(|bar| 100.0 + (bar % 7) as f64).collect();
    let wide = |bar: usize| if bar % 4 == 0 { 9.0 } else { 1.0 };
    MarketData {
        open: close.iter().map(|close| close - 0.5).collect(),
        high: (0..bars).map(|bar| close[bar] + wide(bar)).collect(),
        low: (0..bars).map(|bar| close[bar] - wide(bar)).collect(),
        volume: (0..bars).map(|bar| 10.0 * wide(bar)).collect(),
        close,
        timeframe: "60".to_string(),
        time: (0..bars as i64).map(|bar| T0 + bar * HOUR).collect(),
        ..MarketData::default()
    }
}

fn plots(outcome: &RunOutcome) -> Vec<Vec<Option<f64>>> {
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    outcome.plots.iter().map(|p| floats(&p.values)).collect()
}

/// An update of the bar that forms after the history.
fn update(price: f64, volume: f64) -> Tick {
    Tick {
        bar_index: HISTORY,
        open: 100.0,
        high: 106.0,
        low: 99.0,
        close: price,
        volume,
        time: T0 + HISTORY as i64 * HOUR,
        trading_day: None,
        time_now: None,
        is_bar_close: false,
        standard_ohlc: None,
    }
}

/// A forming bar after the history receives `ticks` updates, one per request.
/// Returns whether the session stays inside `max_vm_bytes_per_run`.
fn stays_within(source: &str, limit: usize, ticks: usize) -> bool {
    let options = RunOptions {
        max_vm_bytes_per_run: limit,
        ..RunOptions::default()
    };
    let program = compile(source);
    let Ok(mut session) = IncrementalSession::new(&program, &hourly(HISTORY), &options) else {
        return false;
    };
    (0..ticks).all(|step| {
        let price = 100.0 + (step % 5) as f64;
        let outcome = session.advance(&[update(price, 1.0 + step as f64)]);
        outcome.errors.is_empty()
    })
}

#[test]
fn live_ticks_reuse_the_memory_of_the_memos_they_drop() {
    for request in [
        "plot(request.security(syminfo.tickerid, \"240\", close))\n",
        "plot(request.security(syminfo.tickerid, \"240\", ta.ema(close, 3) + high))\n",
        "plot(request.security(syminfo.tickerid, \"240\", close))\n\
         plot(request.security(syminfo.tickerid, \"120\", high))\n\
         plot(request.security(syminfo.tickerid, \"240\", ta.rsi(close, 3)))\n",
    ] {
        let source = format!("//@version=6\nindicator(\"R\")\n{request}");
        // The smallest limit, to the kilobyte, at which two updates fit.
        let (mut low, mut high) = (0, 64 * 1024);
        while high - low > 1 {
            let middle = usize::midpoint(low, high);
            if stays_within(&source, middle * 1024, 2) {
                high = middle;
            } else {
                low = middle;
            }
        }
        assert!(stays_within(&source, high * 1024, 2), "{request}");
        assert!(
            stays_within(&source, high * 1024, 60),
            "{request}\nmore updates of the same bar need more than {high} KiB"
        );
    }
}

/// What one plain request reserves for its memo on a feed of `bars` bars.
fn plain_memo(bars: usize) -> usize {
    vm_resample_reservation::project(
        bars,
        RESAMPLE_CACHE_RESERVATION_BYTES_PER_BAR,
        RESAMPLE_CACHE_ENTRY_RESERVATION_BYTES,
    )
    .expect("a small feed")
}

#[test]
fn each_memo_is_charged_once_and_then_only_for_growth() {
    // The second request is read only while the close is above 103.
    let program = compile(
        "//@version=6\nindicator(\"R\")\n\
         plot(request.security(syminfo.tickerid, \"240\", close))\n\
         plot(barstate.isrealtime and close > 103 ? request.security(syminfo.tickerid, \"120\", high) : 0.0)\n",
    );
    let mut session = IncrementalSession::new(&program, &hourly(HISTORY), &RunOptions::default())
        .expect("session");
    let memo = |session: &IncrementalSession| {
        let memo = session.vm.request_memo;
        (memo.used, memo.reserved)
    };
    let (before, after) = (plain_memo(HISTORY), plain_memo(HISTORY + 1));
    assert_eq!(memo(&session), (before, before));
    let mut charged = Vec::new();
    for (price, used, reserved) in [
        (100.0, after, after),
        (101.0, after, after),
        (104.0, 2 * after, 2 * after),
        (102.0, after, 2 * after),
        (105.0, 2 * after, 2 * after),
        (104.5, 2 * after, 2 * after),
    ] {
        let outcome = session.advance(&[update(price, 1.0)]);
        assert!(outcome.errors.is_empty(), "{price}: {:?}", outcome.errors);
        assert_eq!(memo(&session), (used, reserved), "{price}");
        charged.push(session.vm.bytes_reserved);
    }
    // The appended bar is charged with the first update, and the second memo
    // once, where it is first read.
    assert_eq!(charged[1], charged[0]);
    assert_eq!(charged[2], charged[1] + after);
    assert!(
        charged[2..].iter().all(|bytes| *bytes == charged[2]),
        "{charged:?}"
    );
}

/// A linked module's host moves its state in and out of the interpreter; the
/// memos and what they reserve move together.
#[test]
fn a_host_state_round_trip_keeps_the_memo_reservation() {
    let program = std::sync::Arc::new(compile(
        "//@version=6\nindicator(\"R\")\nplot(request.security(syminfo.tickerid, \"240\", close))\n",
    ));
    let options = std::sync::Arc::new(RunOptions::default());
    let pc = program
        .main()
        .code
        .iter()
        .position(|instr| matches!(instr, pinewasm_csil::CsilInstr::ReadSecurity { .. }))
        .expect("a request instruction");
    let mut state = crate::AotVmState::new(&program, hourly(24), &options, 24);
    for bar in 0..3 {
        let mut vm = crate::Vm::from_aot_state(&program, &options, 24, bar, &mut state);
        let mut budget = u64::MAX;
        vm.exec_host_site(pc, &mut budget)
            .expect("the hosted request");
        vm.into_aot_state(&mut state);
        assert_eq!(state.request_memo.used, plain_memo(24), "bar {bar}");
        assert_eq!(state.request_memo.reserved, plain_memo(24), "bar {bar}");
        assert_eq!(state.bytes_reserved, plain_memo(24), "bar {bar}");
    }
}

#[test]
fn each_history_tick_sees_the_request_through_that_tick() {
    let run_with = |flags: &str, body: &str| {
        let source = format!("//@version=6\nstrategy(\"S\"{flags})\n{body}");
        plots(&run(&compile(&source), &hourly(24), &RunOptions::default()))
    };
    for expression in [
        "high",
        "low",
        "close",
        "volume",
        "high - low",
        "ta.sma(high, 2)",
    ] {
        for timeframe in ["\"240\"", "\"\""] {
            for modes in [
                "",
                ", lookahead = barmerge.lookahead_on",
                ", gaps = barmerge.gaps_on",
            ] {
                let request =
                    format!("request.security(syminfo.tickerid, {timeframe}, {expression}{modes})");
                // Read from the first bar on, and from the middle of a bucket.
                let body = format!("plot({request})\nplot(bar_index >= 9 ? {request} : na)\n");
                let closing = run_with("", &body);
                assert_eq!(run_with(", calc_on_order_fills = true", &body), closing);
                // The requested bar is still growing. Each closing tick has
                // the feed up to that tick, including for a late first read.
                let p = compile(&format!("//@version=6\nstrategy(\"S\")\n{body}"));
                let mut prefix = vec![Vec::new(), Vec::new()];
                for bars in 1..=24 {
                    let result = plots(&run(&p, &hourly(bars), &RunOptions::default()));
                    for (lane, values) in prefix.iter_mut().zip(result) {
                        lane.push(values[bars - 1]);
                    }
                }
                for flags in [
                    ", calc_on_every_history_tick = true",
                    ", calc_on_every_history_tick = true, calc_on_order_fills = true",
                ] {
                    assert_eq!(run_with(flags, &body), prefix, "{flags}: {request}");
                }
            }
        }
    }
}

/// Building a memo in the middle of a bar leaves the feed as the tick has it:
/// at the first tick of a bar, its high is still its open.
#[test]
fn a_memo_build_puts_the_prices_of_the_tick_back() {
    let source = "//@version=6\nstrategy(\"S\", calc_on_every_history_tick = true)\n\
                  varip array<float> seen = array.new_float()\n\
                  r = request.security(syminfo.tickerid, \"240\", high)\n\
                  if bar_index == 0\n    array.push(seen, high)\n    array.push(seen, volume)\n\
                  plot(array.get(seen, 0))\nplot(array.get(seen, 1))\nplot(r)\n";
    let data = hourly(8);
    let plots = plots(&run(&compile(source), &data, &RunOptions::default()));
    assert_eq!(plots[0], vec![Some(data.open[0]); 8]);
    assert_eq!(plots[1], vec![Some(data.volume[0] / 4.0); 8]);
}

/// The closing tick writes the extremes of the path into the feed, which
/// differ from supplied prices that are out of order. Tick replay requests
/// see those same developing extremes. Close-only runs use supplied prices.
#[test]
fn a_memo_shows_the_supplied_prices_of_every_bar() {
    let mut data = hourly(6);
    data.high = data.open.clone();
    for flags in ["", ", calc_on_every_history_tick = true"] {
        let source = format!(
            "//@version=6\nstrategy(\"S\"{flags})\nplot(request.security(syminfo.tickerid, \"\", high))\n"
        );
        let plots = plots(&run(&compile(&source), &data, &RunOptions::default()));
        let highs = if flags.is_empty() {
            &data.high
        } else {
            &data.close
        };
        let expected: Vec<_> = highs.iter().copied().map(Some).collect();
        assert_eq!(plots[0], expected, "{flags}");
    }
}

#[test]
fn a_historical_request_cannot_trade_on_a_later_tick() {
    let mut data = hourly(4);
    data.open.fill(100.);
    data.high = vec![100., 100., 100., 110.];
    data.low = vec![100., 100., 100., 95.];
    data.close = vec![100., 100., 100., 108.];
    data.volume.fill(40.);
    for expression in [
        "close",
        "close + (high - high)",
        "ta.sma(close, 1)",
        "price()",
    ] {
        let source = format!(
            r#"//@version=6
strategy("Tick prices", calc_on_every_history_tick=true, calc_on_every_tick=true)
price() =>
    var float last = na
    last := close
    last
r = request.security(syminfo.tickerid, "", {expression})
if r > close + 5
    strategy.entry("L", strategy.long)
plot(strategy.position_size)
plot(r)
"#
        );
        let p = compile(&source);
        let history = run(&p, &data, &RunOptions::default());
        assert_eq!(
            plots(&history)[1],
            vec![Some(100.), Some(100.), Some(100.), Some(108.)]
        );
        let actual = history.strategy.expect("strategy");
        assert_eq!(actual.position.size, 0., "{expression}");
        assert!(actual.trades.is_empty(), "{expression}");
        let mut session =
            IncrementalSession::new(&p, &data.first_bars(3), &RunOptions::default()).unwrap();
        for (i, price) in [100., 95., 110., 108.].into_iter().enumerate() {
            let tick = Tick {
                bar_index: 3,
                open: 100.,
                high: if i >= 2 { 110. } else { 100. },
                low: if i == 0 { 100. } else { 95. },
                close: price,
                volume: (i + 1) as f64 * 10.,
                time: data.time[3],
                trading_day: None,
                time_now: None,
                is_bar_close: i == 3,
                standard_ohlc: None,
            };
            let live = session.advance(&[tick]);
            assert_eq!(
                plots(&live)[1].last(),
                Some(&Some(price)),
                "{expression}, {i}"
            );
            let live = live.strategy.unwrap();
            assert_eq!(live.position.size, actual.position.size);
            assert_eq!(live.trades.len(), actual.trades.len());
        }
    }
}

#[test]
fn a_host_price_with_merge_modes_cannot_supply_historical_ticks() {
    let mut data = hourly(4);
    let program = compile(
        r#"//@version=6
strategy("Replayed host feed", calc_on_every_history_tick=true)
plot(request.security(input.symbol("X:Y"), input.timeframe("240"), close, barmerge.gaps_on))
"#,
    );
    data.request_data
        .insert("security/X:Y/240/close".into(), vec![5.; 4]);
    let missing = run(&program, &data, &RunOptions::default());
    assert!(missing.errors.is_empty(), "{:?}", missing.errors);
    data.request_data.insert(
        "security_expression/X:Y/240/gaps_on/lookahead_off/s5:close".into(),
        vec![5.; 4],
    );
    let result = run(&program, &data, &RunOptions::default());
    assert!(
        result
            .errors
            .iter()
            .any(|e| e.kind == crate::RuntimeErrorKind::Unsupported
                && e.message.contains("requestData")),
        "{:?}",
        result.errors
    );
}

#[test]
fn complete_host_prices_cannot_supply_the_ticks_of_a_request() {
    let mut data = hourly(4);
    let code = |symbol: &str| {
        compile(&format!(
            r#"//@version=6
strategy("Replayed host feed", calc_on_every_history_tick=true)
plot(request.security({symbol}, "240", close))
"#
        ))
    };
    data.request_data
        .insert("security/X:Y/240/close".into(), vec![5.; 4]);
    let result = run(&code("\"X:Y\""), &data, &RunOptions::default());
    assert!(
        result
            .errors
            .iter()
            .any(|e| e.message.contains("requestData")),
        "{:?}",
        result.errors
    );
    data.time_close = data.time.iter().map(|open| open + HOUR).collect();
    data.request_bars.insert(
        "240".into(),
        crate::RequestTimeframeBars {
            time: vec![T0],
            time_close: vec![T0 + 4 * HOUR],
            open: vec![1.],
            high: vec![1.],
            low: vec![1.],
            close: vec![1.],
            volume: vec![1.],
        },
    );
    let p = code("syminfo.tickerid");
    let result = run(&p, &data, &RunOptions::default());
    assert!(
        result
            .errors
            .iter()
            .any(|e| e.message.contains("requestBars")),
        "{:?}",
        result.errors
    );
    data.request_bars.clear();
    data.request_time_close
        .insert("240".into(), vec![T0 + 4 * HOUR; 4]);
    assert_eq!(
        plots(&run(&p, &data, &RunOptions::default()))[0],
        vec![None, None, None, Some(103.)]
    );
}

/// The prices each run of one bar sees, on the path 100, 95, 110, 108. A fill
/// at a tick shares the tick's run, which sees the path so far. A fill between
/// two ticks has its own run before the next tick. That run sees the whole
/// bar, and the tick's run must see the path so far again.
#[test]
fn a_fill_on_a_history_tick_shares_that_ticks_request_snapshot() {
    let mut data = hourly(1);
    data.open[0] = 100.;
    data.high[0] = 110.;
    data.low[0] = 95.;
    data.close[0] = 108.;
    for (order, close, high) in [
        // Fills at the tick at 95.
        (
            "",
            vec![100., 95., 110., 108.],
            vec![100., 100., 110., 110.],
        ),
        // Fills at 97, before the tick at 95.
        (
            ", limit=97",
            vec![100., 108., 95., 110., 108.],
            vec![100., 110., 100., 110., 110.],
        ),
    ] {
        for run_index in 0..close.len() {
            let program = compile(&format!(
                r#"//@version=6
strategy("Fill and tick", calc_on_every_history_tick=true, calc_on_order_fills=true)
varip int executions = 0
varip float seenClose = na
varip float seenHigh = na
varip float requested = na
price = request.security(syminfo.tickerid, "", close)
if executions == 0
    strategy.entry("L", strategy.long{order})
if executions == {run_index}
    seenClose := close
    seenHigh := high
    requested := price
executions += 1
plot(executions)
plot(seenClose)
plot(seenHigh)
plot(requested)
"#
            ));
            let result = run(&program, &data, &RunOptions::default());
            let expected = [
                close.len() as f64,
                close[run_index],
                high[run_index],
                close[run_index],
            ];
            assert_eq!(
                plots(&result),
                expected.map(|value| vec![Some(value)]),
                "run {run_index} with an entry{order}"
            );
        }
    }
}

#[test]
fn historical_replay_rejects_only_host_prices_that_are_read() {
    let mut data = hourly(4);
    data.time_close = data.time.iter().map(|open| open + HOUR).collect();
    data.request_bars.insert(
        "240".into(),
        crate::RequestTimeframeBars {
            time: vec![T0],
            time_close: vec![T0 + 4 * HOUR],
            open: vec![1.],
            high: vec![1.],
            low: vec![1.],
            close: vec![1.],
            volume: vec![1.],
        },
    );
    data.request_data
        .insert("security/X:Y/240/close".into(), vec![5.; 4]);
    data.request_data
        .insert("financial/X:Y/EARNINGS_PER_SHARE/FQ".into(), vec![7.; 4]);
    let source = r#"//@version=6
strategy("Unrelated feeds", calc_on_every_history_tick=true)
plot(request.security(syminfo.tickerid, "", close))
plot(request.financial("X:Y", "EARNINGS_PER_SHARE", "FQ"))
plot(bar_index >= 4 ? request.security("X:Y", "240", close) : na)
"#;
    let result = run(&compile(source), &data, &RunOptions::default());
    let values = plots(&result);
    assert_eq!(
        values[0],
        vec![Some(100.), Some(101.), Some(102.), Some(103.)]
    );
    assert_eq!(values[1], vec![Some(7.); 4]);
    assert_eq!(values[2], vec![None; 4]);
    let normal = compile(
        r#"//@version=6
strategy("Normal", calc_on_order_fills=true)
plot(request.security("X:Y", "240", close))
plot(request.security(syminfo.tickerid, "240", close))
"#,
    );
    let values = plots(&run(&normal, &data, &RunOptions::default()));
    assert_eq!(values[0], vec![Some(5.); 4]);
    assert_eq!(values[1], vec![None, None, None, Some(1.)]);

    for expression in ["high - low", "price()"] {
        let code = format!(
            r#"//@version=6
strategy("Blocked", calc_on_every_history_tick=true)
price() =>
    var float last = na
    last := close
    last
plot(request.security(syminfo.tickerid, "240", {expression}))
"#
        );
        let result = run(&compile(&code), &data, &RunOptions::default());
        assert!(
            result
                .errors
                .iter()
                .any(|error| error.kind == crate::RuntimeErrorKind::Unsupported
                    && error.message.contains("requestBars")),
            "{expression}: {:?}",
            result.errors
        );
    }
}

#[test]
fn a_market_order_uses_the_next_price_in_replay_and_live_trading() {
    let mut feed = hourly(5);
    feed.open.fill(100.);
    feed.high = vec![100., 100., 100., 105., 112.];
    feed.low = vec![100., 100., 100., 88., 95.];
    feed.close = vec![100., 100., 100., 103., 96.];
    feed.volume.fill(40.);
    for price in ["close", r#"request.security(syminfo.tickerid, "", close)"#] {
        let code = format!(
            r#"//@version=6
strategy("Market orders",calc_on_every_tick=true,calc_on_every_history_tick=true)
r={price}
if r < open - 7
    strategy.entry("S",strategy.short)
if r > open + 7
    strategy.entry("L",strategy.long)
plot(r)
"#
        );
        let program = compile(&code);
        let options = RunOptions::default();
        let history = run(&program, &feed, &options);
        assert!(history.errors.is_empty(), "{:?}", history.errors);
        let mut session = IncrementalSession::new(&program, &feed.first_bars(3), &options).unwrap();
        let mut ticks = Vec::new();
        for (bar_index, path) in [(3, [100_f64, 105., 88., 103.]), (4, [100., 95., 112., 96.])] {
            let (mut high, mut low) = (100_f64, 100_f64);
            for (i, close) in path.into_iter().enumerate() {
                high = high.max(close);
                low = low.min(close);
                ticks.push(Tick {
                    bar_index,
                    open: 100.,
                    high,
                    low,
                    close,
                    volume: (i + 1) as f64 * 10.,
                    time: feed.time[bar_index],
                    trading_day: None,
                    time_now: None,
                    is_bar_close: i == 3,
                    standard_ohlc: None,
                });
            }
        }
        let live = session.advance(&ticks);
        assert!(live.errors.is_empty(), "{:?}", live.errors);
        let expected = live.strategy.unwrap();
        assert_eq!(expected.trades.len(), 1);
        let trade = &expected.trades[0];
        assert_eq!((trade.entry_price, trade.exit_price), (103., 96.));
        let actual = history.strategy.unwrap();
        assert_eq!(actual.trades, expected.trades, "{price}");
    }
}

/// A full-history reference for each tick. Replace the last historical
/// candle, update a forming candle, re-run its close, and skip some requests
/// across bucket boundaries. Highs, lows and volume can shrink on a re-run.
#[test]
fn live_security_updates_match_fresh_runs_at_every_tick() {
    let program = compile(
        r#"//@version=6
indicator("Live")
plot(request.security(syminfo.tickerid, "240", high))
plot(request.security(syminfo.tickerid, "240", volume))
plot(request.security(syminfo.tickerid, "240", low, gaps=barmerge.gaps_on, lookahead=barmerge.lookahead_on))
plot(request.security(syminfo.tickerid, "240", close, gaps=barmerge.gaps_on))
plot(request.security(syminfo.tickerid, "240", ta.ema(close, 3)))
plot(request.security(syminfo.tickerid, "240", ta.sma(high[1], 2) + ta.change(close, 2)))
plot(request.security(syminfo.tickerid, "240", ta.wma(close, 3) + ta.vwma(low, 2)))
plot(request.security(syminfo.tickerid, "240", ta.hma(close, 3) + ta.atr(2) + ta.rsi(close, 2)))
plot(request.security(syminfo.tickerid, "", ta.ema(close, 4)))
plot(request.security(syminfo.tickerid, "240", close > open) ? 1 : -1)
plot(close > 103 ? request.security(syminfo.tickerid, "120", ta.ema(volume + high, 3)) : 0)
plot(request.security(syminfo.tickerid, "D", low))
plot(request.security(syminfo.tickerid, "W", volume))
plot(request.security(syminfo.tickerid, "M", ta.ema(high, 2)))
"#,
    );
    let options = RunOptions::default();
    // The second feed has no trades in the last hour of each bucket, so a
    // requested bar waits for the next one before history shows it. The third
    // has seven bars a day, and its buckets start at the session's open.
    let feeds: [(Opens, &str); 3] = [
        (|bar| bar as i64 * HOUR, ""),
        (|bar| (bar + bar / 3) as i64 * HOUR, ""),
        (
            |bar| (bar / 7 * 24 + bar % 7) as i64 * HOUR + 19 * HOUR / 2,
            "0930-1600:1234567",
        ),
    ];
    for (opens, hours) in feeds {
        let time = |bar: usize| T0 + opens(bar);
        let mut history = hourly(HISTORY);
        history.time = (0..HISTORY).map(time).collect();
        history.syminfo.session_hours = hours.into();
        let mut session = IncrementalSession::new(&program, &history, &options).unwrap();
        for bar in HISTORY - 1..HISTORY + 12 {
            for (price, closed) in [(104.0, false), (102.0, true), (101.0, true)] {
                let mut tick = update(price, price - 100.0);
                tick.bar_index = bar;
                tick.time = time(bar);
                tick.low = 200.0 - price;
                tick.high = price + 1.0;
                tick.is_bar_close = closed;
                let samples = session.advance_samples(&[tick]).expect("live update");
                let fresh = run(&program, &session.vm.data, &options);
                assert!(fresh.errors.is_empty(), "{:?}", fresh.errors);
                for (plot, reference) in fresh.plots.iter().enumerate() {
                    assert_eq!(
                        samples[0].values[plot], reference.values[bar],
                        "plot {plot}, bar {bar}, price {price}"
                    );
                }
            }
        }
    }
}

#[test]
fn live_security_still_charges_the_changed_bar_and_keeps_skipped_state_reserved() {
    let program = compile(
        "//@version=6\nindicator('Live')\nplot(close > 102 ? request.security(syminfo.tickerid, '240', ta.ema(close, 20)) : 0)\n",
    );
    let mut session = IncrementalSession::new(&program, &hourly(HISTORY), &RunOptions::default())
        .expect("session");
    session.advance_samples(&[update(105.0, 1.0)]).unwrap();
    let held = session.vm.request_memo.used;
    let bytes = session.vm.bytes_reserved;
    assert!(held > 0);
    session.advance_samples(&[update(100.0, 2.0)]).unwrap();
    assert_eq!(session.vm.request_memo.idle, held);
    let before = session.vm.instructions_remaining;
    session.advance_samples(&[update(105.0, 3.0)]).unwrap();
    let cost = before - session.vm.instructions_remaining;
    assert!(cost >= 20);
    assert_eq!(session.vm.request_memo.idle, 0);
    assert_eq!(session.vm.bytes_reserved, bytes);
    session.vm.instructions_remaining = cost - 1;
    let error = session.advance_samples(&[update(105.0, 4.0)]).unwrap_err();
    assert_eq!(
        error.kind,
        crate::RuntimeErrorKind::RunInstructionLimitExceeded
    );
}

/// Three hourly EMAs over 20,000 five-minute bars. Compute the reference
/// from the twelve-bar closes, sampling the partial hour without committing
/// it until its last five-minute bar closes.
#[test]
fn three_requested_emas_finish_ten_thousand_live_ticks_at_default_limits() {
    use pinewasm_ta::Smoother;

    let program = compile(
        r#"//@version=6
indicator("Hourly averages")
a = request.security(syminfo.tickerid, "60", ta.ema(close, 20))
b = request.security(syminfo.tickerid, "60", ta.ema(close, 50))
c = request.security(syminfo.tickerid, "60", ta.ema(close, 200))
plot(a + b + c)
"#,
    );
    let mut data = hourly(20_000);
    data.timeframe = "5".into();
    data.time = (0..20_000).map(|i| T0 + i * HOUR / 12).collect();
    let mut session = IncrementalSession::new(&program, &data, &RunOptions::default()).unwrap();
    let step = |states: &mut [Smoother; 3], price| -> f64 {
        states
            .iter_mut()
            .zip([20, 50, 200])
            .map(|(s, n)| s.step(price, n, 2.0 / (f64::from(n) + 1.0)))
            .sum()
    };
    let mut previous = [Smoother::default(); 3];
    for hour in data.close.chunks_exact(12) {
        step(&mut previous, hour[11]);
    }
    for i in 0..10_000 {
        let bar = data.bars() + i / 3;
        let price = 100.0 + (i % 6) as f64;
        let mut tick = update(price, 1.0);
        tick.bar_index = bar;
        tick.time = T0 + bar as i64 * HOUR / 12;
        tick.is_bar_close = i % 3 == 2;
        let before = session.vm.instructions_remaining;
        let mut current = previous;
        let expected = step(&mut current, price);
        if tick.is_bar_close && bar % 12 == 11 {
            previous = current;
        }
        let samples = session.advance_samples(&[tick]).expect("live update");
        assert_eq!(samples[0].values[0], Value::Float(expected), "tick {i}");
        if i > 0 {
            let used = before - session.vm.instructions_remaining;
            assert!((1..1_000).contains(&used), "tick {i} charged {used}");
        }
    }
}

/// Calendar buckets read the trading days, so the first one that a tick brings
/// can move earlier bars to another bucket.
#[test]
fn the_first_trading_day_regroups_a_live_weekly_request() {
    const FOUR_HOURS: i64 = 4 * HOUR;
    let program = compile(
        r#"//@version=6
indicator("Live")
plot(request.security(syminfo.tickerid, "1W", open))
plot(request.security(syminfo.tickerid, "1W", volume))
"#,
    );
    // Bars open at 22:00, 02:00 and so on, from Friday, January 5, 2024.
    let first = 1_704_492_000_000_i64;
    let time = |bar: usize| first + bar as i64 * FOUR_HOURS;
    let mut history = hourly(20);
    history.timeframe = "240".into();
    history.time = (0..20).map(time).collect();
    history.open = (0..20).map(|bar| 100.0 + f64::from(bar)).collect();
    let mut session = IncrementalSession::new(&program, &history, &RunOptions::default()).unwrap();
    for (bar, dated) in [(20, false), (21, true)] {
        let mut tick = update(101.0, 1.0);
        tick.bar_index = bar;
        tick.time = time(bar);
        tick.trading_day = dated.then(|| time(bar).div_euclid(24 * HOUR) * 24 * HOUR);
        assert_a_fresh_run_agrees(&program, &mut session, tick);
    }
}

/// A request for the chart's own period keeps repeated local hours separate.
#[test]
fn a_live_request_for_the_charts_period_keeps_both_repeated_hours_apart() {
    let program = compile(
        r#"//@version=6
indicator("Live")
plot(request.security(syminfo.tickerid, "60", open))
plot(request.security(syminfo.tickerid, "60", volume))
"#,
    );
    // Sunday, November 3, 2024, 00:00 in New York. Bars 1 and 2 both open at
    // 01:00.
    let first = 1_730_606_400_000_i64;
    let mut history = hourly(2);
    history.time = vec![first, first + HOUR];
    history.open = vec![1.0, 2.0];
    history.syminfo.timezone = "America/New_York".into();
    history.syminfo.session_hours = "24x7".into();
    let mut session = IncrementalSession::new(&program, &history, &RunOptions::default()).unwrap();
    for bar in 2..6 {
        let mut tick = update(101.0, 1.0);
        tick.bar_index = bar;
        tick.time = first + bar as i64 * HOUR;
        tick.open = bar as f64 + 1.0;
        let values = assert_a_fresh_run_agrees(&program, &mut session, tick);
        assert_eq!(values[0], Value::Float(bar as f64 + 1.0));
    }
}

/// When local bars compress across the spring transition the live request
/// still publishes each bar's own open.
#[test]
fn a_live_request_for_the_charts_period_keeps_spring_bars_apart() {
    let program = compile(
        r#"//@version=6
indicator("Live")
plot(request.security(syminfo.tickerid, "240", open))
plot(request.security(syminfo.tickerid, "240", ta.sma(open, 1)))
"#,
    );
    let first = 1_710_046_800_000_i64;
    let mut history = hourly(1);
    history.timeframe = "240".into();
    history.time = vec![first];
    history.open = vec![1.0];
    history.syminfo.timezone = "America/New_York".into();
    history.syminfo.session_hours = "24x7".into();
    let mut session = IncrementalSession::new(&program, &history, &RunOptions::default()).unwrap();
    for (bar, hours) in [3, 7, 11].into_iter().enumerate() {
        let mut tick = update(101.0, 1.0);
        tick.bar_index = bar + 1;
        tick.time = first + hours * HOUR;
        tick.open = bar as f64 + 2.0;
        let values = assert_a_fresh_run_agrees(&program, &mut session, tick);
        assert_eq!(values, vec![Value::Float(bar as f64 + 2.0); 2]);
    }
}

/// Run `tick`, compare every plot with a run over the same bars, and return
/// the values.
fn assert_a_fresh_run_agrees(
    program: &pinewasm_csil::CsilProgram,
    session: &mut IncrementalSession,
    mut tick: Tick,
) -> Vec<Value> {
    tick.is_bar_close = true;
    let bar = tick.bar_index;
    let samples = session.advance_samples(&[tick]).expect("live update");
    let fresh = run(program, &session.vm.data, &RunOptions::default());
    assert!(fresh.errors.is_empty(), "{:?}", fresh.errors);
    let expected = fresh.plots.iter().map(|plot| plot.values[bar].clone());
    assert_eq!(samples[0].values, expected.collect::<Vec<_>>(), "bar {bar}");
    samples[0].values.clone()
}
