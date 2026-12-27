//! The memos behind `request.security`. A live tick changes the feed and
//! invalidates the current values. A strategy that replays history builds
//! its memos while the feed holds partial prices.
use super::super::{compile, floats};
use crate::{
    run, vm_resample_reservation, IncrementalSession, MarketData, RunOptions, RunOutcome, Tick,
    RESAMPLE_CACHE_ENTRY_RESERVATION_BYTES, RESAMPLE_CACHE_RESERVATION_BYTES_PER_BAR,
};

const HOUR: i64 = 3_600_000;
const T0: i64 = 18_518 * 24 * HOUR;
const HISTORY: usize = 200;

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
        is_bar_close: false,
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
fn a_memo_built_on_a_replayed_history_tick_sees_the_whole_bar() {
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
                for flags in [
                    ", calc_on_every_history_tick = true",
                    ", calc_on_order_fills = true",
                    ", calc_on_every_history_tick = true, calc_on_order_fills = true",
                ] {
                    assert_eq!(run_with(flags, &body), closing, "{flags}: {request}");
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
/// differ from supplied prices that are out of order. A request shows the
/// supplied ones, on the bar that builds the memo as on every other.
#[test]
fn a_memo_shows_the_supplied_prices_of_every_bar() {
    let mut data = hourly(6);
    data.high = data.open.clone();
    for flags in ["", ", calc_on_every_history_tick = true"] {
        let source = format!(
            "//@version=6\nstrategy(\"S\"{flags})\nplot(request.security(syminfo.tickerid, \"\", high))\n"
        );
        let plots = plots(&run(&compile(&source), &data, &RunOptions::default()));
        let supplied: Vec<_> = data.high.iter().copied().map(Some).collect();
        assert_eq!(plots[0], supplied, "{flags}");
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
plot(request.security(syminfo.tickerid, "240", ta.ema(close, 3)))
plot(request.security(syminfo.tickerid, "240", ta.sma(high[1], 2) + ta.change(close, 2)))
plot(request.security(syminfo.tickerid, "240", ta.wma(close, 3) + ta.vwma(low, 2)))
plot(request.security(syminfo.tickerid, "240", ta.hma(close, 3) + ta.atr(2) + ta.rsi(close, 2)))
plot(request.security(syminfo.tickerid, "", ta.ema(close, 4)))
plot(request.security(syminfo.tickerid, "240", close > open) ? 1 : -1)
plot(close > 103 ? request.security(syminfo.tickerid, "120", ta.ema(volume + high, 3)) : 0)
"#,
    );
    let options = RunOptions::default();
    let mut session = IncrementalSession::new(&program, &hourly(HISTORY), &options).unwrap();
    for bar in HISTORY - 1..HISTORY + 12 {
        for (price, closed) in [(104.0, false), (102.0, true), (101.0, true)] {
            let mut tick = update(price, price - 100.0);
            tick.bar_index = bar;
            tick.time = T0 + bar as i64 * HOUR;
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
    use pinewasm_mir::Value;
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
