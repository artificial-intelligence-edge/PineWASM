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
        time: time(i),
        trading_day: None,
        is_bar_close: true,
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
fn chart_clocks_are_trimmed_but_independent_candles_keep_their_time_axis() {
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
    assert_eq!(&samples(&out, 0)[3..], &[None, Some(13.), Some(14.)]);
    assert_eq!(&samples(&out, 1)[3..], &[Some(13.), Some(14.), Some(14.)]);
    assert_eq!(
        &samples(&out, 2)[3..],
        &[4, 5, 6].map(|i| Some(time(i) as f64))
    );
    assert_eq!(&samples(&out, 3)[3..], &[None, Some(13.5), Some(14.5)]);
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
    assert_eq!(&samples(&out, 0)[3..], &[None, Some(13.), Some(14.)]);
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
    assert_eq!(&samples(&out, 0)[3..], &[Some(13.), Some(27.), Some(42.)]);
    assert_eq!(&samples(&out, 1)[3..], &[Some(0.), Some(1.), Some(2.)]);
    assert_eq!(&samples(&out, 2)[3..], &[None, None, Some(14.)]);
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
