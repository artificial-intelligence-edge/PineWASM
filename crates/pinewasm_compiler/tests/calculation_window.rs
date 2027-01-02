//! Calculation windows change the script's coordinates, never the host's.
use pinewasm_compiler::{
    compile, run_program, CompileOptions, ExternalSourceLane, ExternalSourceRef,
    IncrementalSession, InputValue, MarketData, PreparedProgram, Program, RealtimeSim, RunOptions,
    RunResult, Tick, Value,
};

fn time(i: usize) -> i64 {
    1704067200000 + i64::try_from(i).unwrap() * 60000
}
fn tick(i: usize) -> Tick {
    let price = 10.0 + i as f64;
    Tick {
        bar_index: i,
        open: price,
        high: price,
        low: price,
        close: price,
        volume: price,
        standard_ohlc: None,
        time: time(i),
        trading_day: None,
        is_bar_close: true,
        time_now: None,
    }
}
fn market(n: usize) -> MarketData {
    let v = (0..n).map(|i| tick(i).close).collect::<Vec<_>>();
    MarketData {
        open: v.clone(),
        high: v.clone(),
        low: v.clone(),
        close: v.clone(),
        volume: v,
        time: (0..n).map(time).collect(),
        timeframe: "1".into(),
        ..Default::default()
    }
}
fn program(decl: &str, body: &str) -> Program {
    let source = format!("//@version=6\n{decl}\n{body}\n");
    let c = compile(&source, CompileOptions::default());
    assert!(c.success, "{source}: {:?}", c.diagnostics);
    c.program.unwrap()
}
fn samples(out: &RunResult, slot: usize) -> Vec<Option<f64>> {
    out.plots[slot]
        .values
        .iter()
        .map(|value| match value {
            Value::Na => None,
            Value::Float(value) => Some(*value),
            other => panic!("unexpected plot value {other:?}"),
        })
        .collect()
}

fn checked(p: &Program, data: &MarketData, options: &RunOptions) -> RunResult {
    let out = run_program(p, data, options);
    assert!(out.runtime_errors.is_empty(), "{:?}", out.runtime_errors);
    let restored = serde_json::from_slice(&serde_json::to_vec(p).unwrap()).unwrap();
    let prepared = PreparedProgram::new(restored)
        .unwrap()
        .run_profiled(data, options, None);
    assert_eq!(out.plots, prepared.plots);
    assert_eq!(out.strategy, prepared.strategy);
    assert_eq!(out.runtime_errors, prepared.runtime_errors);
    out
}

#[test]
fn calculated_bars_fence_history_and_rebase_indices() {
    for kind in ["indicator", "strategy"] {
        let p = program(
            &format!("{kind}('Window',calc_bars_count=1+2)"),
            r"
var int n = 0
n += 1
x = close
plot(bar_index)
plot(last_bar_index)
plot(barstate.isfirst ? 1 : 0)
plot(close[1])
plot(close[bar_index > 0 ? 1 : 2])
plot(ta.sma(close,2))
plot(time)
plot(n)
plot(x[bar_index+1])
plot(open[1])
plot(last_bar_time)
plot(barstate.islast ? 1 : 0)",
        );
        let out = checked(&p, &market(6), &RunOptions::default());
        assert_eq!(out.bars_executed, 6);
        for (i, expected) in [
            [Some(0.), Some(1.), Some(2.)],
            [Some(2.); 3],
            [Some(1.), Some(0.), Some(0.)],
            [None, Some(13.), Some(14.)],
            [None, Some(13.), Some(14.)],
            [None, Some(13.5), Some(14.5)],
            [
                Some(time(3) as f64),
                Some(time(4) as f64),
                Some(time(5) as f64),
            ],
            [Some(1.), Some(2.), Some(3.)],
            [None; 3],
            [None, Some(13.), Some(14.)],
            [Some(time(5) as f64); 3],
            [Some(0.), Some(0.), Some(1.)],
        ]
        .iter()
        .enumerate()
        {
            let lane = samples(&out, i);
            assert_eq!(&lane[..3], &[None; 3]);
            assert_eq!(&lane[3..], expected, "{kind} lane {i}");
        }
    }
}

#[test]
fn full_empty_oversized_prefix_and_strategy_override() {
    for (kind, count, n, max_bars, over, start) in [
        ("indicator", 0, 6, None, None, 0),
        ("indicator", 3, 0, None, None, 0),
        ("indicator", 12345, 6, None, None, 0),
        ("strategy", 12345, 6, None, None, 0),
        ("indicator", 1, 6, None, None, 5),
        ("indicator", 3, 6, Some(5), None, 2),
        ("strategy", 3, 6, Some(5), None, 2),
        ("strategy", 3, 6, None, Some(0), 0),
        ("strategy", 3, 6, None, Some(1), 5),
        ("indicator", 3, 6, None, Some(1), 3),
    ] {
        let p = program(
            &format!("{kind}('Window',calc_bars_count={count})"),
            "plot(bar_index)\nplot(close)",
        );
        let mut options = RunOptions {
            max_bars,
            ..Default::default()
        };
        options.strategy.calc_bars_count = over;
        let out = checked(&p, &market(n), &options);
        assert_eq!(out.bars_executed as usize, max_bars.unwrap_or(n));
        let lane = samples(&out, 0);
        assert_eq!(lane.len(), max_bars.unwrap_or(n));
        assert!(lane[..start].iter().all(Option::is_none));
        if n > 0 {
            assert_eq!(lane[start], Some(0.));
            assert_eq!(samples(&out, 1)[start], Some(10. + start as f64));
        }
    }
}

#[test]
fn reruns_and_appends_do_not_slide_the_boundary() {
    for kind in ["indicator", "strategy"] {
        let p = program(
            &format!("{kind}('Window',calc_bars_count=3)"),
            "plot(bar_index)\nplot(close[1])",
        );
        let ticks = [5, 6, 7].map(tick);
        let options = RunOptions {
            realtime: Some(RealtimeSim {
                ticks: ticks.to_vec(),
            }),
            realtime_trace: true,
            ..Default::default()
        };
        let out = checked(&p, &market(6), &options);
        assert_eq!(
            samples(&out, 0),
            [
                None,
                None,
                None,
                Some(0.),
                Some(1.),
                Some(2.),
                Some(3.),
                Some(4.)
            ]
        );
        assert_eq!(out.bars_executed, 8);
        let trace = out.realtime_trace.as_ref().unwrap();
        assert_eq!(
            trace.iter().map(|x| x.bar_index).collect::<Vec<_>>(),
            [5, 6, 7]
        );
        let mut session = IncrementalSession::new(&p, &market(6), &options).unwrap();
        assert_eq!(session.committed_bars(), 6);
        assert_eq!(session.resident_bars(), 6);
        assert_eq!(session.advance_samples(&ticks[..1]).unwrap()[0], trace[0]);
        for t in &ticks[1..] {
            assert!(session
                .advance(std::slice::from_ref(t))
                .runtime_errors
                .is_empty());
        }
        assert_eq!(session.committed_bars(), 8);
        assert_eq!(session.resident_bars(), 8);
        assert_eq!(session.result().plots, out.plots);
        assert_eq!(session.result().strategy, out.strategy);
        let err = session.advance_samples(&[tick(1)]).unwrap_err();
        assert_eq!(err.bar_index, Some(1));
        assert_eq!(session.result().runtime_errors[0], err);
    }
}

#[test]
fn full_input_is_validated_and_synthetic_time_keeps_its_epoch() {
    let p = program(
        "indicator('Clock',calc_bars_count=3)",
        "plot(time)\nplot(time_close)",
    );
    let mut data = market(6);
    data.time.clear();
    let out = checked(&p, &data, &RunOptions::default());
    assert_eq!(samples(&out, 0)[3], Some(data.time_at(3) as f64));
    assert_eq!(samples(&out, 1)[3], Some(data.time_close_at(3) as f64));
    let mut bad = market(6);
    bad.time[1] = bad.time[0];
    assert!(!run_program(&p, &bad, &RunOptions::default())
        .runtime_errors
        .is_empty());
    let mut options = RunOptions {
        max_bars: Some(5),
        ..Default::default()
    };
    assert!(IncrementalSession::new(&p, &market(6), &options).is_err());
    options.realtime = Some(RealtimeSim {
        ticks: vec![tick(6)],
    });
    assert!(!run_program(&p, &market(6), &options)
        .runtime_errors
        .is_empty());
}

#[test]
fn broker_results_and_accessors_use_their_respective_coordinates() {
    let p = program(
        "strategy('Trade',calc_bars_count=3,currency=currency.USD)",
        r"
if bar_index==0
    strategy.entry('L',strategy.long)
if bar_index==1
    strategy.close_all()
plot(strategy.closedtrades.entry_bar_index(0))
plot(strategy.closedtrades.exit_bar_index(0))
plot(strategy.closedtrades.entry_time(0))
plot(strategy.equity[1])",
    );
    let mut data = market(6);
    data.syminfo.currency = "EUR".into();
    data.request_data
        .insert("currency_rate/EUR/USD".into(), vec![1., 2., 3., 4., 5., 6.]);
    let out = checked(&p, &data, &RunOptions::default());
    let report = out.strategy.as_ref().unwrap();
    let trade = &report.trades[0];
    assert_eq!((trade.entry_bar, trade.exit_bar), (4, 5));
    assert_eq!(report.first_entry_bar, Some(4));
    assert_eq!(report.equity.len(), 6);
    assert_eq!(report.margin_used.len(), 6);
    assert_eq!(report.currency_rates, [1., 2., 3., 4., 5., 6.].map(Some));
    assert_eq!(&report.equity[..3], &[report.initial_capital; 3]);
    assert_eq!(&report.margin_used[..3], &[0.; 3]);
    assert_eq!(samples(&out, 0)[5], Some(1.));
    assert_eq!(samples(&out, 1)[5], Some(2.));
    assert_eq!(samples(&out, 2)[5], Some(time(4) as f64));
    assert_eq!(samples(&out, 3)[3], None);
}

#[test]
fn events_drawings_and_paint_remain_aligned_to_the_chart() {
    let p = program(
        "indicator('Event',calc_bars_count=3)",
        r#"
if barstate.isfirst
    label.new(bar_index,close)
    label.new(time,close,xloc=xloc.bar_time)
    line.new(0,close,2,close)
    box.new(0,high,1,low)
    polyline.new(array.from(chart.point.from_index(0, close), chart.point.from_index(1, close)))
    log.info("start")
    alert("start",alert.freq_all)
a=plot(close,color=color.red)
b=plot(close+1)
fill(a,b,color.blue)
bgcolor(color.green)"#,
    );
    let out = checked(&p, &market(6), &RunOptions::default());
    assert_eq!(out.logs[0].bar, 3);
    assert_eq!(out.alerts[0].bar, 3);
    assert_eq!(out.drawings.labels[0].fields["x"], Value::Int(3));
    assert_eq!(out.drawings.labels[1].fields["x"], Value::Int(time(3)));
    assert_eq!(out.drawings.lines[0].fields["x2"], Value::Int(5));
    assert_eq!(out.drawings.polylines[0].points[1].index, Value::Int(4));
    assert_eq!(out.drawings.boxes[0].fields["right"], Value::Int(4));
    for colors in [
        &out.plots[0].colors,
        &out.fills[0].colors,
        &out.visuals[0].colors,
    ] {
        assert_eq!(colors[0].values.len(), 6);
        assert!(colors[0].values[..3].iter().all(|v| v == &Value::Na));
        assert_eq!(&colors[0].palette_indices[..3], &[None; 3]);
        assert!(colors[0].palette_indices[3].is_some());
    }
    let p = program(
        "indicator('Error',calc_bars_count=3)",
        "if bar_index==1\n    runtime.error('stop')\nplot(bar_index)",
    );
    let out = run_program(&p, &market(6), &RunOptions::default());
    assert_eq!(out.runtime_errors[0].bar_index, Some(4));
    assert_eq!(out.bars_executed, 4);
    assert_eq!(samples(&out, 0), [None, None, None, Some(0.)]);
}

#[test]
fn external_sources_keep_physical_identity_and_validation() {
    let p = program(
        "indicator('Source',calc_bars_count=3)",
        "plot(input.source(close))",
    );
    let source = ExternalSourceRef {
        script_id: "side".into(),
        plot_slot: 0,
        plot_label: "signal".into(),
    };
    let mut opts = RunOptions::default();
    opts.inputs
        .insert(0, InputValue::ExternalSource(source.clone()));
    opts.external_sources.insert(
        0,
        ExternalSourceLane {
            source,
            values: vec![Some(7.), None, Some(9.), Some(10.), None, Some(12.)],
        },
    );
    let out = checked(&p, &market(6), &opts);
    assert_eq!(&samples(&out, 0)[3..], &[Some(10.), None, Some(12.)]);
    opts.external_sources.get_mut(&0).unwrap().values[0] = Some(f64::INFINITY);
    let out = checked(&p, &market(6), &opts);
    assert_eq!(&samples(&out, 0)[3..], &[Some(13.), Some(14.), Some(15.)]);
}

#[test]
fn requests_read_the_full_chart_and_independent_candles_keep_their_time_axis() {
    let mut data = market(6);
    data.time_close = (1..=6).map(time).collect();
    data.request_time_close
        .insert("2".into(), [2, 2, 4, 4, 6, 6].map(time).to_vec());
    let p = program(
        "indicator('Feeds',calc_bars_count=3)",
        r#"
plot(request.security(syminfo.tickerid, "", close[1]))
plot(request.security(syminfo.tickerid, "2", open, lookahead=barmerge.lookahead_on))
plot(time_close)
plot(request.security(syminfo.tickerid, "", ta.sma(close,2)))"#,
    );
    let out = checked(&p, &data, &RunOptions::default());
    assert_eq!(&samples(&out, 0)[3..], &[Some(12.), Some(13.), Some(14.)]);
    assert_eq!(&samples(&out, 1)[3..], &[Some(12.), Some(14.), Some(14.)]);
    assert_eq!(
        &samples(&out, 2)[3..],
        &[4, 5, 6].map(|i| Some(time(i) as f64))
    );
    assert_eq!(
        &samples(&out, 3)[3..],
        &[Some(12.5), Some(13.5), Some(14.5)]
    );
    data.request_bars.insert(
        "2".into(),
        pinewasm_compiler::RequestTimeframeBars {
            time: [0, 2, 4].map(time).to_vec(),
            time_close: [2, 4, 6].map(time).to_vec(),
            open: vec![1., 2., 3.],
            high: vec![1., 2., 3.],
            low: vec![1., 2., 3.],
            close: vec![1., 2., 3.],
            volume: vec![1., 2., 3.],
        },
    );
    let out = checked(&p, &data, &RunOptions::default());
    assert_eq!(&samples(&out, 1)[3..], &[Some(2.), Some(3.), Some(3.)]);
    assert_eq!(&samples(&out, 0)[3..], &[Some(12.), Some(13.), Some(14.)]);
}

#[test]
fn calculated_bars_preserve_request_programs_and_input_lengths() {
    let p = program(
        "indicator('Feeds',calc_bars_count=3)",
        r"
n = input.int(2)
f() =>
    var float total = 0.0
    total += close
    [total, bar_index]
[a, b] = request.security(syminfo.tickerid, timeframe.period, f())
plot(a)
plot(b)
plot(ta.sma(close, n+1))",
    );
    let out = checked(&p, &market(6), &RunOptions::default());
    assert_eq!(&samples(&out, 0)[3..], &[Some(46.), Some(60.), Some(75.)]);
    assert_eq!(&samples(&out, 1)[3..], &[Some(3.), Some(4.), Some(5.)]);
    assert_eq!(&samples(&out, 2)[3..], &[None, None, Some(14.)]);
}

#[test]
fn a_requested_bar_that_straddles_the_window_start_is_whole() {
    let p = program(
        "indicator('Straddle',calc_bars_count=2)",
        r#"
plot(request.security(syminfo.tickerid, "3", open))
plot(request.security(syminfo.tickerid, "3", close))
plot(time("3"))
plot(time_close("3"))
plot(close[1])
plot(bar_index)"#,
    );
    let out = checked(&p, &market(6), &RunOptions::default());
    let at = |i| Some(time(i) as f64);
    assert_eq!(&samples(&out, 0)[4..], &[Some(10.), Some(13.)]);
    assert_eq!(&samples(&out, 1)[4..], &[Some(12.), Some(15.)]);
    assert_eq!(&samples(&out, 2)[4..], &[at(3), at(3)]);
    assert_eq!(&samples(&out, 3)[4..], &[at(6), at(6)]);
    assert_eq!(&samples(&out, 4)[4..], &[None, Some(14.)]);
    assert_eq!(&samples(&out, 5)[4..], &[Some(0.), Some(1.)]);
}

/// Everything here comes from the chart's bars, never from the script's own
/// history, so a declaration window must not change it.
const FEED_READS: &str = r#"
running(float x) =>
    var float total = 0.0
    total += x
    [total, bar_index, time, close[2]]
plot(request.security(syminfo.tickerid, TF, open))
plot(request.security(syminfo.tickerid, TF, high, lookahead=barmerge.lookahead_on))
plot(request.security(syminfo.tickerid, TF, close, barmerge.gaps_on))
plot(request.security(syminfo.tickerid, TF, low, barmerge.gaps_on, barmerge.lookahead_on))
plot(request.security(syminfo.tickerid, TF, ta.sma(close, 3)))
plot(request.security(syminfo.tickerid, TF, ta.ema(close, 2)[1], lookahead=barmerge.lookahead_on))
plot(request.security(syminfo.tickerid, TF, barstate.islast ? 1 : 0))
[a, b, c, d] = request.security(syminfo.tickerid, TF, running(close))
plot(a)
plot(b)
plot(c)
plot(d)
[e, f, g, h] = request.security(syminfo.tickerid, TF, running(volume), barmerge.gaps_on, barmerge.lookahead_on)
plot(e)
plot(f)
plot(g)
plot(h)
plot(request.security(ticks % 2 == 0 ? syminfo.tickerid : "", TF, close))
plot(time(TF))
plot(time_close(TF))
plot(time(TF, bars_back = -1))
plot(time(TF, bars_back = -2, timeframe_bars_back = -1))
"#;

/// Compare a window of 1, 2, 5 and 8 bars with the run over the whole chart.
fn assert_windows_read_the_same_feed(data: &MarketData, timeframe: &str, options: &RunOptions) {
    let body = format!(
        "ticks = minute\n{}",
        FEED_READS.replace("TF", &format!("{timeframe:?}"))
    );
    for kind in [
        "indicator('F'",
        "strategy('F'",
        "strategy('F',calc_on_order_fills=true",
    ] {
        let whole = checked(&program(&format!("{kind})"), &body), data, options);
        for count in [1, 2, 5, 8] {
            let p = program(&format!("{kind},calc_bars_count={count})"), &body);
            let out = checked(&p, data, options);
            let start = data.bars().saturating_sub(count);
            for slot in 0..whole.plots.len() {
                let (own, full) = (samples(&out, slot), samples(&whole, slot));
                assert!(own[..start].iter().all(Option::is_none));
                assert_eq!(
                    own[start..],
                    full[start..],
                    "{kind} {timeframe} {count} lane {slot}"
                );
            }
            let Some(sim) = &options.realtime else {
                continue;
            };
            let mut session = IncrementalSession::new(&p, data, options).unwrap();
            for tick in &sim.ticks {
                let out = session.advance(std::slice::from_ref(tick));
                assert!(out.runtime_errors.is_empty(), "{:?}", out.runtime_errors);
            }
            assert_eq!(
                session.result().plots,
                out.plots,
                "{kind} {timeframe} {count}"
            );
        }
    }
}

/// Bars of `minutes`, from `from` on, whose prices go up and down.
fn waves(n: usize, from: i64, minutes: i64, timeframe: &str) -> MarketData {
    let mut data = market(n);
    let price = |i: usize, salt: usize| 100. + ((i * 7 + salt) % 11) as f64;
    data.open = (0..n).map(|i| price(i, 0)).collect();
    data.close = (0..n).map(|i| price(i, 3)).collect();
    data.high = (0..n).map(|i| price(i, 0).max(price(i, 3)) + 1.).collect();
    data.low = (0..n).map(|i| price(i, 0).min(price(i, 3)) - 1.).collect();
    data.time = (0..n).map(|i| from + i as i64 * minutes * 60_000).collect();
    data.timeframe = timeframe.into();
    data
}

/// Two ticks on the last bar of `data`, then three on each of four new bars.
fn live_ticks(data: &MarketData, days: bool) -> RunOptions {
    let (last, step) = (data.bars() - 1, data.time[1] - data.time[0]);
    let mut ticks = Vec::new();
    for bar in last..last + 5 {
        let count = if bar == last { 2 } else { 3 };
        for at in 0..count {
            let close = 104. + ((bar * 5 + at * 3) % 7) as f64;
            let open = if bar == last { data.open[last] } else { 104. };
            let time = data.time[last] + (bar - last) as i64 * step;
            ticks.push(Tick {
                standard_ohlc: None,
                bar_index: bar,
                open,
                high: close.max(open) + 1.,
                low: close.min(open) - 1.,
                close,
                volume: 1. + at as f64,
                time,
                trading_day: (days && bar > last).then(|| time.div_euclid(86_400_000) * 86_400_000),
                is_bar_close: at + 1 == count,
                time_now: None,
            });
        }
    }
    RunOptions {
        realtime: Some(RealtimeSim { ticks }),
        ..Default::default()
    }
}

#[test]
fn a_window_does_not_change_what_requests_and_clocks_read() {
    let history = RunOptions::default();
    let minutes = waves(20, time(0), 1, "1");
    for timeframe in ["", "1", "3", "7", "60"] {
        assert_windows_read_the_same_feed(&minutes, timeframe, &history);
        let live = live_ticks(&minutes, false);
        assert_windows_read_the_same_feed(&minutes, timeframe, &live);
    }
    // Wednesday 2024-01-03, so that weeks and months straddle the start too.
    let days = waves(40, 1_704_240_000_000, 1440, "1D");
    for timeframe in ["1W", "1M", "2D"] {
        assert_windows_read_the_same_feed(&days, timeframe, &history);
        // The first appended day brings a trading-day lane to the chart.
        for lane in [false, true] {
            let live = live_ticks(&days, lane);
            assert_windows_read_the_same_feed(&days, timeframe, &live);
        }
    }
}

#[test]
fn a_window_keeps_session_buckets_trading_days_and_supplied_clocks() {
    // 09:30 to 16:00 in New York, thirteen half hours a day.
    let mut data = waves(39, 0, 30, "30");
    data.time = (0..39)
        .map(|i| 1_704_205_800_000 + (i / 13) * 86_400_000 + (i % 13) * 1_800_000)
        .collect();
    data.syminfo.timezone = "America/New_York".into();
    data.syminfo.session_hours = "0930-1600".into();
    let options = RunOptions::default();
    for timeframe in ["60", "120", "1D"] {
        assert_windows_read_the_same_feed(&data, timeframe, &options);
    }
    data.trading_day = data
        .time
        .iter()
        .map(|time| time.div_euclid(86_400_000) * 86_400_000)
        .collect();
    assert_windows_read_the_same_feed(&data, "1D", &options);
    let mut data = waves(12, time(0), 1, "1");
    data.time_close = (1..=12).map(time).collect();
    let closes = (0..12).map(|i| time(i / 5 * 5 + 5)).collect();
    data.request_time_close.insert("5".into(), closes);
    assert_windows_read_the_same_feed(&data, "5", &options);
}

#[test]
fn replayed_history_ticks_do_not_leak_into_a_windowed_request() {
    let body = "plot(request.security(syminfo.tickerid, '3', close))
plot(request.security(syminfo.tickerid, '3', ta.sma(high, 2), lookahead=barmerge.lookahead_on))
plot(time('3'))
if bar_index % 2 == 0
    strategy.entry('L', strategy.long)
else
    strategy.close_all()";
    let data = waves(20, time(0), 1, "1");
    for ticks in ["calc_on_order_fills=true", "calc_on_every_tick=true"] {
        let mut options = RunOptions::default();
        options.strategy.calc_on_every_history_tick = Some(ticks.contains("every"));
        let whole = checked(
            &program(&format!("strategy('T',{ticks})"), body),
            &data,
            &options,
        );
        let p = program(&format!("strategy('T',{ticks},calc_bars_count=7)"), body);
        let out = checked(&p, &data, &options);
        for slot in 0..3 {
            assert_eq!(
                samples(&out, slot)[13..],
                samples(&whole, slot)[13..],
                "{ticks} {slot}"
            );
        }
    }
}

#[test]
fn a_failing_request_names_the_chart_bar() {
    let p = program(
        "indicator('Below',calc_bars_count=2)",
        "f() =>\n    if bar_index == 3\n        runtime.error('stop')\n    close\nplot(barstate.isfirst ? 0.0 : request.security(syminfo.tickerid, '1', f()))",
    );
    let out = run_program(&p, &market(6), &RunOptions::default());
    assert_eq!(
        out.runtime_errors[0].bar_index,
        Some(5),
        "{:?}",
        out.runtime_errors
    );
}

#[test]
fn per_bar_requests_use_local_indices_and_full_chart_host_rows() {
    let mut data = market(6);
    for (symbol, offset) in [("X:A", 10.), ("Y:B", 20.)] {
        data.request_data.insert(
            format!("security/{symbol}/1/close"),
            (0..6).map(|i| offset + f64::from(i)).collect(),
        );
    }
    let script = program(
        "indicator('Dynamic', calc_bars_count=3)",
        "sym = bar_index % 2 == 0 ? 'X:A' : 'Y:B'\nplot(request.security(sym, '1', close))",
    );
    let out = checked(&script, &data, &RunOptions::default());
    assert_eq!(
        samples(&out, 0),
        [None, None, None, Some(13.), Some(24.), Some(15.)]
    );
}

#[test]
fn invalid_calculation_counts_are_diagnostics() {
    for declaration in ["indicator", "strategy"] {
        for count in ["-1", "4294967296", "bar_index"] {
            let source = format!(
                "//@version=6\n{declaration}('Bad',calc_bars_count={count})\nplot(close)\n"
            );
            assert!(
                !compile(&source, CompileOptions::default()).success,
                "{source}"
            );
        }
    }
}

#[test]
fn a_window_works_beside_later_program_features() {
    use pinewasm_csil::{
        CALCULATED_BARS_ABI_VERSION, TA_RUNTIME_LENGTH_ABI_VERSION,
        TA_RUNTIME_PARAMETER_ABI_VERSION, VARIP_FIELDS_ABI_VERSION,
    };
    let length = "n = input.int(2)\nplot(ta.stdev(close, 1 + n / 2))";
    let parameter = "m = input.int(2)\nplot(ta.bbw(close, 2, 1 + m * 0.5))";
    let field = "type T\n    varip int n = 0\nvar t = T.new()\nt.n += 1\nplot(t.n)";
    for kind in ["indicator", "strategy"] {
        for (body, without, with) in [
            (
                length,
                TA_RUNTIME_LENGTH_ABI_VERSION,
                CALCULATED_BARS_ABI_VERSION,
            ),
            (
                parameter,
                TA_RUNTIME_PARAMETER_ABI_VERSION,
                CALCULATED_BARS_ABI_VERSION,
            ),
            (field, VARIP_FIELDS_ABI_VERSION, VARIP_FIELDS_ABI_VERSION),
        ] {
            let whole = program(&format!("{kind}('Both')"), body);
            assert_eq!(whole.header.runtime_abi_version, without, "{body}");
            let p = program(&format!("{kind}('Both',calc_bars_count=3)"), body);
            assert_eq!(p.header.runtime_abi_version, with, "{body}");
            // The window gives what a chart of its bars alone gives.
            let mut last = market(6);
            for lane in [
                &mut last.open,
                &mut last.high,
                &mut last.low,
                &mut last.close,
                &mut last.volume,
            ] {
                lane.drain(..3);
            }
            last.time.drain(..3);
            let options = RunOptions::default();
            assert_eq!(
                samples(&checked(&p, &market(6), &options), 0)[3..],
                samples(&checked(&whole, &last, &options), 0),
                "{kind} {body}"
            );
            // Neither half of the capability is accepted alone.
            let mut forged = p.clone();
            forged.metadata.rebase_calculated_bars = false;
            assert!(pinewasm_csil::validate(&forged).is_err());
            let mut forged = whole.clone();
            forged.metadata.rebase_calculated_bars = true;
            assert!(pinewasm_csil::validate(&forged).is_err());
        }
    }
}

#[test]
fn a_history_buffer_grows_inside_a_window() {
    let options = RunOptions::default();
    let p = program(
        "indicator('Deep',calc_bars_count=600)",
        "x = close * 1\nplot(x[bar_index])\nplot(bar_index)",
    );
    let out = checked(&p, &market(700), &options);
    let first = Some(110.);
    assert!(samples(&out, 0)[..100].iter().all(Option::is_none));
    assert!(samples(&out, 0)[100..].iter().all(|value| *value == first));
    assert_eq!(samples(&out, 1)[100], Some(0.));
    assert_eq!(samples(&out, 1)[699], Some(599.));
    // The request counts the bars of the whole chart.
    let p = program(
        "indicator('Deep',calc_bars_count=600)",
        "f() =>\n    x = close * 1\n    x[bar_index]\nplot(request.security(syminfo.tickerid, '1', f()))",
    );
    let out = checked(&p, &market(700), &options);
    let first = Some(10.);
    assert!(samples(&out, 0)[100..].iter().all(|value| *value == first));
    // A live bar does not grow it, and the error names the bar of the chart.
    let p = program(
        "indicator('Deep',calc_bars_count=501)",
        "x = close * 1\nplot(x[bar_index])",
    );
    let options = RunOptions {
        realtime: Some(RealtimeSim {
            ticks: (600..610).map(tick).collect(),
        }),
        ..Default::default()
    };
    let out = run_program(&p, &market(600), &options);
    assert_eq!(out.runtime_errors[0].bar_index, Some(600));
    assert_eq!(samples(&out, 0)[599], Some(109.));
}

#[test]
fn a_window_keeps_the_supplied_daily_clock_for_session_flags() {
    let mut data = waves(12, time(0), 60, "60");
    let hour = |i: i64| time(0) + i * 3_600_000;
    data.time_close = (1..=12).map(hour).collect();
    // Two trading days of five and seven hours, which only the host knows.
    data.request_time_close.insert(
        "1D".into(),
        (0..12).map(|i| hour(if i < 5 { 5 } else { 12 })).collect(),
    );
    data.syminfo.session_hours = "0000-1200".into();
    let body = "plot(session.isfirstbar ? 1 : 0)\nplot(session.islastbar ? 1 : 0)";
    let options = RunOptions::default();
    for regular in ["", "0200-1100"] {
        data.syminfo.regular_session_hours = regular.into();
        let whole = checked(&program("indicator('S')", body), &data, &options);
        let p = program("indicator('S',calc_bars_count=10)", body);
        let out = checked(&p, &data, &options);
        for slot in 0..2 {
            // The first bar of the script opens its session.
            let from = if slot == 0 { 3 } else { 2 };
            assert_eq!(
                samples(&out, slot)[from..],
                samples(&whole, slot)[from..],
                "{regular} {slot}"
            );
        }
        assert_eq!(samples(&out, 1)[4], Some(1.), "{regular}");
    }
}

#[test]
fn a_window_keeps_a_supplied_clock_of_the_chart_timeframe() {
    let mut data = waves(8, time(0), 1, "1");
    data.time_close = (1..=8).map(time).collect();
    let closes = (0..8).map(|i| time(i / 2 * 2 + 2)).collect();
    data.request_time_close.insert("1".into(), closes);
    assert_windows_read_the_same_feed(&data, "1", &RunOptions::default());
}

#[test]
fn a_window_reads_the_clocks_of_its_ticks() {
    let body = "plot(timenow)\nplot(timenow[1])\nplot(timenow[4])
plot(request.security(syminfo.tickerid, '2', timenow))";
    let data = waves(20, time(0), 1, "1");
    for run_clock in [None, Some(7)] {
        let mut options = live_ticks(&data, false);
        options.time_now = run_clock;
        for (i, tick) in options
            .realtime
            .as_mut()
            .unwrap()
            .ticks
            .iter_mut()
            .enumerate()
        {
            // The first ticks supply none, and later ones can skip it.
            tick.time_now = (i > 3 && i % 3 != 0).then_some(1_000 + i as i64);
        }
        let whole = checked(&program("indicator('C')", body), &data, &options);
        let p = program("indicator('C',calc_bars_count=7)", body);
        let out = checked(&p, &data, &options);
        for slot in 0..4 {
            let from = if slot == 2 { 17 } else { 14 };
            assert_eq!(
                samples(&out, slot)[from..],
                samples(&whole, slot)[from..],
                "{run_clock:?} {slot}"
            );
        }
        let mut session = IncrementalSession::new(&p, &data, &options).unwrap();
        for tick in &options.realtime.as_ref().unwrap().ticks {
            let out = session.advance(std::slice::from_ref(tick));
            assert!(out.runtime_errors.is_empty(), "{:?}", out.runtime_errors);
        }
        assert_eq!(session.result().plots, out.plots);
    }
}

#[test]
fn the_bar_magnifier_walks_the_lower_bars_of_a_window() {
    // Each chart bar goes 10, 7, 13, 11 in its lower bars. Its own four prices
    // alone would reach the high and the low in another order.
    let n = 6;
    let mut data = market(n);
    data.time = (0..n).map(|i| time(i * 5)).collect();
    data.time_close = (1..=n).map(|i| time(i * 5)).collect();
    data.timeframe = "5".into();
    data.mintick = 0.01;
    data.open = vec![10.; n];
    data.high = vec![12.; n];
    data.low = vec![7.; n];
    data.close = vec![11.; n];
    let prices = [[10., 10., 7., 7.], [7., 12., 7., 12.], [12., 12., 11., 11.]];
    let lower = |at: usize| (0..3 * n).map(|i| prices[i % 3][at]).collect::<Vec<_>>();
    let open = |i: usize| time(i / 3 * 5) + (i % 3) as i64 * 30_000;
    data.request_bars.insert(
        "30S".into(),
        pinewasm_compiler::RequestTimeframeBars {
            time: (0..3 * n).map(open).collect(),
            time_close: (0..3 * n).map(|i| open(i) + 30_000).collect(),
            open: lower(0),
            high: lower(1),
            low: lower(2),
            close: lower(3),
            volume: vec![1.; 3 * n],
        },
    );
    let body = "if bar_index == 0
    strategy.entry('L', strategy.long)
    strategy.exit('X', 'L', stop = 7.5, limit = 11.5)
plot(strategy.closedtrades)
plot(strategy.closedtrades.exit_price(0))";
    let p = program(
        "strategy('M',calc_bars_count=3,use_bar_magnifier=true)",
        body,
    );
    let out = checked(&p, &data, &RunOptions::default());
    let report = out.strategy.as_ref().unwrap();
    assert_eq!(
        (report.trades[0].entry_bar, report.trades[0].exit_bar),
        (4, 4)
    );
    assert_eq!(report.trades[0].exit_price, 7.5);
    let magnifier = report.bar_magnifier.as_ref().unwrap();
    assert_eq!(
        (magnifier.bars_magnified, magnifier.bars_without_data),
        (3, 0)
    );
}
