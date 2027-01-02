//! Declaration periods change the evaluation feed. Gap policy changes
//! publication only, without replaying the script on the intervening rows.
use pinewasm_compiler::{
    compile, run_program, CompileOptions, IncrementalSession, InputValue, MarketData,
    PreparedProgram, Program, RealtimeSim, RequestTimeframeBars, RunOptions, RunResult,
    RuntimeErrorKind as Error, Tick, Value,
};
use pinewasm_csil::{validate, INDICATOR_TIMEFRAME_ABI_VERSION};

const START: i64 = 1_704_067_200_000;
const HOUR: i64 = 3_600_000;

fn market(n: i32) -> MarketData {
    let mut d = MarketData {
        open: (0..n).map(f64::from).collect(),
        close: (1..=n).map(f64::from).collect(),
        low: (0..n).map(|v| f64::from(v - 1)).collect(),
        high: (0..n).map(|v| f64::from(v + 2)).collect(),
        volume: vec![10.0; usize::try_from(n).unwrap()],
        time: (0..n).map(|i| START + i64::from(i) * HOUR).collect(),
        time_close: (1..=n).map(|i| START + i64::from(i) * HOUR).collect(),
        timeframe: "60".into(),
        ..MarketData::default()
    };
    d.syminfo.session_hours = "24x7".into();
    d
}

fn program(args: &str, body: &str) -> Program {
    let source = format!("//@version=6\nindicator('Clock', {args})\n{body}\n");
    let c = compile(&source, CompileOptions::default());
    assert!(c.success, "{source}: {:?}", c.diagnostics);
    c.program.unwrap()
}

fn checked(p: &Program, d: &MarketData, opts: &RunOptions) -> RunResult {
    let result = run_program(p, d, opts);
    assert!(
        result.runtime_errors.is_empty(),
        "{:?}",
        result.runtime_errors
    );
    let prepared = PreparedProgram::new(Program::from_json(&p.to_json()).unwrap()).unwrap();
    let again = prepared.run_profiled(d, opts, None);
    assert_eq!(again.runtime_errors, result.runtime_errors);
    assert_eq!(again.bars_executed, result.bars_executed);
    assert_eq!(again.plots, result.plots);
    assert_eq!(again.alerts, result.alerts);
    assert_eq!(again.logs, result.logs);
    assert_eq!(again.fills, result.fills);
    assert_eq!(again.visuals, result.visuals);
    result
}

fn lane(result: &RunResult, slot: usize) -> Vec<Option<f64>> {
    result.plots[slot]
        .values
        .iter()
        .map(|v| match v {
            Value::Na => None,
            Value::Float(x) => Some(*x),
            v => panic!("unexpected plot value {v:?}"),
        })
        .collect()
}

#[test]
fn declared_period_drives_ohlcv_history_state_inputs_and_clock() {
    let p = program(
        "timeframe='120'",
        r"
n=input.int(1)
var count=0
count+=1
plot(open)
plot(high)
plot(low)
plot(close)
plot(volume)
plot(close[1])
plot(ta.sma(close,n))
plot(bar_index)
plot(count)
plot(timeframe.in_seconds())
plot(time)
plot(time_close)
plot(timeframe.period == '120' and timeframe.main_period == '120' ? 1 : 0)",
    );
    let mut options = RunOptions::default();
    options.inputs.insert(0, InputValue::Int(2));
    let result = checked(&p, &market(5), &options);
    assert_eq!(result.bars_executed, 5);
    for (slot, (first, second)) in [
        (Some(0.), 2.),
        (Some(3.), 5.),
        (Some(-1.), 1.),
        (Some(2.), 4.),
        (Some(20.), 20.),
        (None, 2.),
        (None, 3.),
        (Some(0.), 1.),
        (Some(1.), 2.),
        (Some(7200.), 7200.),
        (Some(START as f64), (START + 2 * HOUR) as f64),
        (Some((START + 2 * HOUR) as f64), (START + 4 * HOUR) as f64),
        (Some(1.), 1.),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(
            lane(&result, slot),
            [None, first, None, Some(second), None],
            "slot {slot}"
        );
    }
}

#[test]
fn filled_rows_repeat_values_and_colors_but_never_repeat_events() {
    for gaps in [true, false] {
        let p = program(
            &format!("timeframe='120',timeframe_gaps={gaps}"),
            r"
p=plot(close, color=color.red)
q=plot(open)
bgcolor(color.green)
fill(p,q,color.blue)
log.info(str.tostring(bar_index))
alertcondition(close > 1, 'positive', 'yes')",
        );
        let out = checked(&p, &market(5), &RunOptions::default());
        let hold = |v| (!gaps).then_some(v);
        assert_eq!(
            lane(&out, 0),
            [None, Some(2.), hold(2.), Some(4.), hold(4.)]
        );
        assert_eq!(out.logs.iter().map(|l| l.bar).collect::<Vec<_>>(), [1, 3]);
        assert_eq!(out.alerts.iter().map(|a| a.bar).collect::<Vec<_>>(), [1, 3]);
        for row in [
            &out.plots[0].colors[0],
            &out.visuals[0].colors[0],
            &out.fills[0].colors[0],
        ] {
            assert_eq!(
                row.values
                    .iter()
                    .map(|v| !matches!(v, Value::Na))
                    .collect::<Vec<_>>(),
                [false, true, !gaps, true, !gaps]
            );
            assert_eq!(row.palette_indices.len(), 5);
            assert_eq!(row.palette_indices[0], None);
            if !gaps {
                assert_eq!(row.palette_indices[2], row.palette_indices[1]);
            }
        }
    }
}

#[test]
fn only_confirmed_bars_in_the_chart_prefix_are_evaluated() {
    let p = program(
        "timeframe='120',timeframe_gaps=false",
        "plot(close)\nplot(bar_index)\nplot(last_bar_index)\nplot(close[1])",
    );
    let opts = RunOptions {
        max_bars: Some(7),
        ..RunOptions::default()
    };
    let out = checked(&p, &market(10), &opts);
    assert_eq!(out.bars_executed, 7);
    assert_eq!(
        lane(&out, 0),
        [
            None,
            Some(2.),
            Some(2.),
            Some(4.),
            Some(4.),
            Some(6.),
            Some(6.)
        ]
    );
    assert_eq!(
        lane(&out, 1),
        [
            None,
            Some(0.),
            Some(0.),
            Some(1.),
            Some(1.),
            Some(2.),
            Some(2.)
        ]
    );
    assert_eq!(
        lane(&out, 2),
        [
            None,
            Some(2.),
            Some(2.),
            Some(2.),
            Some(2.),
            Some(2.),
            Some(2.)
        ]
    );
    assert_eq!(
        lane(&out, 3),
        [None, None, None, Some(2.), Some(2.), Some(4.), Some(4.)]
    );
    for n in [0, 1] {
        let out = checked(&p, &market(n), &RunOptions::default());
        assert_eq!(lane(&out, 0), vec![None; usize::try_from(n).unwrap()]);
    }
}

#[test]
fn sparse_hours_need_an_actual_close_and_an_authoritative_feed_wins() {
    let mut d = market(4);
    d.time = [9, 15, 33, 39].map(|h| START + h * HOUR).into();
    d.time_close = d.time.iter().map(|t| t + HOUR).collect();
    d.syminfo.session_hours.clear();
    d.syminfo.session = "0900-1600:23456".into();
    let p = program("timeframe='D'", "plot(close)");
    assert_eq!(
        run_program(&p, &d, &RunOptions::default()).runtime_errors[0].kind,
        Error::Unsupported
    );
    d.syminfo.session_hours = d.syminfo.session.clone();
    assert_eq!(
        lane(&checked(&p, &d, &RunOptions::default()), 0),
        [None, Some(2.), None, Some(4.)]
    );
    d.syminfo.session_hours.clear();
    d.request_time_close.insert(
        "1D".into(),
        [16, 16, 40, 40].map(|h| START + h * HOUR).into(),
    );
    assert_eq!(
        lane(&checked(&p, &d, &RunOptions::default()), 0),
        [None, Some(2.), None, Some(4.)]
    );
    d.request_time_close.clear();
    d.request_bars.insert(
        "D".into(),
        RequestTimeframeBars {
            time: vec![d.time[0], d.time[2]],
            time_close: vec![d.time_close[1], d.time_close[3]],
            open: vec![1., 1.],
            high: vec![20., 40.],
            low: vec![0., 0.],
            close: vec![20., 40.],
            volume: vec![10., 10.],
        },
    );
    assert_eq!(
        lane(&checked(&p, &d, &RunOptions::default()), 0),
        [None, Some(20.), None, Some(40.)]
    );
}

#[test]
fn runtime_failure_and_fuel_cuts_use_the_chart_publication_row() {
    let d = market(5);
    let p = program(
        "timeframe='120'",
        "if bar_index==1\n    runtime.error('stop')\nplot(close)",
    );
    let out = run_program(&p, &d, &RunOptions::default());
    assert_eq!(out.runtime_errors[0].kind, Error::UserError);
    assert_eq!(out.runtime_errors[0].bar_index, Some(3));
    assert_eq!(out.bars_executed, 3);
    assert_eq!(lane(&out, 0), [None, Some(2.), None]);
    let simple = program("timeframe='120'", "plot(close)");
    let per = u64::try_from(simple.main().code.len()).unwrap();
    let mut opts = RunOptions {
        profile: true,
        max_instructions_per_run: 2 * per,
        ..RunOptions::default()
    };
    let out = checked(&simple, &d, &opts);
    assert_eq!(
        out.profile.unwrap().count,
        vec![2.; simple.main().code.len()]
    );
    opts.max_instructions_per_run -= 1;
    let exhausted = run_program(&simple, &d, &opts);
    assert_eq!(
        exhausted.runtime_errors[0].kind,
        Error::RunInstructionLimitExceeded
    );
    assert_eq!(exhausted.runtime_errors[0].bar_index, Some(3));
    opts.max_vm_bytes_per_run = 1;
    assert_eq!(
        run_program(&simple, &d, &opts).runtime_errors[0].kind,
        Error::VmMemoryLimitExceeded
    );
}

#[test]
fn absent_and_matching_periods_keep_chart_behavior_and_unavailable_inputs_fail_closed() {
    let mut d = market(3);
    d.time.clear();
    d.time_close.clear();
    for tf in ["", "60"] {
        let p = program(&format!("timeframe='{tf}'"), "plot(close)");
        assert_eq!(
            lane(&checked(&p, &d, &RunOptions::default()), 0),
            [Some(1.), Some(2.), Some(3.)]
        );
    }
    let p = program("timeframe='120'", "plot(close)");
    assert_eq!(
        run_program(&p, &d, &RunOptions::default()).runtime_errors[0].kind,
        Error::Unsupported
    );
    let d = market(3);
    let lower = program("timeframe='5'", "plot(close)");
    assert_eq!(
        run_program(&lower, &d, &RunOptions::default()).runtime_errors[0].kind,
        Error::Unsupported
    );
    assert!(IncrementalSession::new(&p, &d, &RunOptions::default()).is_err());
    let opts = RunOptions {
        realtime: Some(RealtimeSim {
            ticks: vec![Tick {
                standard_ohlc: None,
                bar_index: 3,
                open: 1.,
                high: 1.,
                low: 1.,
                close: 1.,
                volume: 0.,
                time: START + 3 * HOUR,
                trading_day: None,
                is_bar_close: true,
                time_now: None,
            }],
        }),
        ..RunOptions::default()
    };
    assert_eq!(
        run_program(&p, &d, &opts).runtime_errors[0].kind,
        Error::Unsupported
    );
}

#[test]
fn period_and_optional_capabilities_are_checked_together_after_serialization() {
    for body in [
        "plot(close)",
        "n=input.int(2)\nplot(ta.sma(close,n))",
        "plot(request.security('', '1W', close))",
        "plot(request.security(ticker.standard(), '1W', close))",
        "plot(request.security(bar_index % 2 == 0 ? 'X' : 'Y', '1W', close))",
    ] {
        let p = program("timeframe='D'", body);
        assert_eq!(
            p.header.runtime_abi_version,
            INDICATOR_TIMEFRAME_ABI_VERSION
        );
        validate(&Program::from_json(&p.to_json()).unwrap()).unwrap();
        for abi in 0..INDICATOR_TIMEFRAME_ABI_VERSION {
            let mut forged = p.clone();
            forged.header.runtime_abi_version = abi;
            assert!(validate(&forged).is_err(), "{body} ABI {abi}");
            assert_eq!(
                pinewasm_vm::run(&forged, &market(3), &RunOptions::default()).errors[0].kind,
                Error::InvalidProgram
            );
        }
        let mut forged = p.clone();
        let meta = forged.metadata.indicator.as_mut().unwrap();
        meta.timeframe = Some("1H".into());
        assert!(validate(&forged).is_err());
        let mut forged = p;
        forged.metadata.indicator.as_mut().unwrap().timeframe_gaps = None;
        assert!(validate(&forged).is_err());
    }
    let mut old = program("overlay=true", "plot(close)");
    old.header.runtime_abi_version = INDICATOR_TIMEFRAME_ABI_VERSION;
    assert!(validate(&old).is_err());
}

#[test]
fn calendar_close_and_delayed_confirmation_never_show_developing_values() {
    // The chart starts on Monday. The following Monday is still forming.
    let mut days = market(8);
    days.timeframe = "1D".into();
    days.time = (0..8).map(|day| START + day * 24 * HOUR).collect();
    days.time_close = days.time.iter().map(|t| t + 24 * HOUR).collect();
    let week = program("timeframe='W'", "plot(close)");
    let out = checked(&week, &days, &RunOptions::default());
    assert_eq!(
        lane(&out, 0),
        [None, None, None, None, None, None, Some(7.), None]
    );

    let mut d = market(3);
    d.time = [0, 2, 3].map(|h| START + h * HOUR).into();
    d.time_close = d.time.iter().map(|t| t + HOUR).collect();
    d.request_time_close
        .insert("120".into(), [2, 4, 4].map(|h| START + h * HOUR).into());
    let p = program("timeframe='120'", "plot(close)\nlog.info('closed')");
    let out = checked(&p, &d, &RunOptions::default());
    assert_eq!(lane(&out, 0), [None, Some(1.), Some(3.)]);
    assert_eq!(out.logs.iter().map(|e| e.bar).collect::<Vec<_>>(), [1, 2]);
    let one = RunOptions {
        max_bars: Some(1),
        ..RunOptions::default()
    };
    let out = checked(&p, &d, &one);
    assert_eq!(lane(&out, 0), [None]);
    assert!(out.logs.is_empty());
}

#[test]
fn malformed_periods_unaligned_closes_and_forged_effects_are_rejected() {
    for invalid in [
        "H", "1H", "60S", "2T", "1441", "0D", "366D", "53W", "13M", "10x", "99.0",
    ] {
        let source = format!("//@version=6\nindicator('Bad',timeframe='{invalid}')\nplot(close)\n");
        let c = compile(&source, CompileOptions::default());
        assert!(!c.success, "{invalid}");
        assert!(c
            .diagnostics
            .iter()
            .any(|d| d.code.as_deref() == Some("E0219")));
    }
    let positional = program(
        "'T',true,format.price,2,scale.right,500,'D',false",
        "plot(close)",
    );
    let info = positional.metadata.indicator.as_ref().unwrap();
    assert_eq!(info.timeframe.as_deref(), Some("1D"));
    assert_eq!(info.timeframe_gaps, Some(false));
    let chart = market(4);
    let p = program("timeframe='90'", "plot(close)");
    assert_eq!(
        run_program(&p, &chart, &RunOptions::default()).runtime_errors[0].kind,
        Error::Unsupported
    );
    for effect in ["alert('x')", "x=label.new(bar_index,close,'x')"] {
        let mut forged = program("overlay=true", &format!("{effect}\nplot(close)"));
        forged.metadata.indicator = positional.metadata.indicator.clone();
        forged.header.runtime_abi_version = INDICATOR_TIMEFRAME_ABI_VERSION;
        assert!(validate(&forged).is_err());
        assert_eq!(
            pinewasm_vm::run(&forged, &chart, &RunOptions::default()).errors[0].kind,
            Error::InvalidProgram
        );
    }
}

#[test]
fn scalar_source_inputs_and_state_flags_use_the_calculation_bar() {
    let p = program(
        "timeframe='120'",
        r"
src=input.source(close)
plot(src)
plot(barstate.isfirst ? 1 : 0)
plot(barstate.islast ? 1 : 0)
plot(barstate.isconfirmed ? 1 : 0)",
    );
    let mut opts = RunOptions::default();
    opts.inputs
        .insert(0, InputValue::Source(pinewasm_hir::BuiltinSeries::High));
    let out = checked(&p, &market(4), &opts);
    assert_eq!(lane(&out, 0), [None, Some(3.), None, Some(5.)]);
    assert_eq!(lane(&out, 1), [None, Some(1.), None, Some(0.)]);
    assert_eq!(lane(&out, 2), [None, Some(0.), None, Some(1.)]);
    assert_eq!(lane(&out, 3), [None, Some(1.), None, Some(1.)]);
    let request = program(
        "timeframe='120'",
        "plot(request.security('OTHER', '1D', close))",
    );
    let denied = run_program(&request, &market(4), &RunOptions::default());
    assert_eq!(denied.runtime_errors[0].kind, Error::Unsupported);
}

#[test]
fn const_calculation_settings_must_fold_instead_of_using_chart_defaults() {
    let p = program(
        "timeframe='1' + '20',timeframe_gaps=not true",
        "plot(close)",
    );
    let info = p.metadata.indicator.as_ref().unwrap();
    assert_eq!(info.timeframe.as_deref(), Some("120"));
    assert_eq!(info.timeframe_gaps, Some(false));
    for arg in [
        "timeframe=str.upper('d')",
        "timeframe='D',timeframe_gaps=str.contains('D','5')",
    ] {
        let src = format!("//@version=6\nindicator('Clock',{arg})\nplot(close)\n");
        let c = compile(&src, CompileOptions::default());
        // A future evaluator may fold these calls. It must preserve their values.
        if let Some(p) = c.program {
            let i = p.metadata.indicator.as_ref().unwrap();
            assert_eq!(i.timeframe.as_deref(), Some("1D"));
            assert_eq!(i.timeframe_gaps, Some(!arg.contains("timeframe_gaps")));
        } else {
            assert!(c
                .diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some("E0219")));
        }
    }
}

#[test]
fn source_lanes_are_chart_relative_and_ticks_have_no_conversion_ratio() {
    use pinewasm_compiler::{ExternalSourceLane, ExternalSourceRef};
    let source = ExternalSourceRef {
        script_id: "side".into(),
        plot_slot: 0,
        plot_label: "signal".into(),
    };
    let mut opts = RunOptions::default();
    opts.inputs
        .insert(0, InputValue::ExternalSource(source.clone()));
    let p = program("timeframe='120'", "plot(input.source(close))");
    let mut chart = market(4);
    for supply in [false, true] {
        if supply {
            opts.external_sources.insert(
                0,
                ExternalSourceLane {
                    source: source.clone(),
                    values: vec![Some(7.), None, Some(9.), Some(10.)],
                },
            );
        }
        let out = run_program(&p, &chart, &opts);
        assert_eq!(out.runtime_errors[0].kind, Error::Unsupported);
        assert!(out.plots.is_empty());
    }
    let same = program("timeframe='60'", "plot(input.source(close))");
    assert_eq!(
        lane(&checked(&same, &chart, &opts), 0),
        [Some(7.), None, Some(9.), Some(10.)]
    );
    let ticks = program("timeframe='10T'", "plot(close)");
    let denied = run_program(&ticks, &chart, &RunOptions::default());
    assert_eq!(denied.runtime_errors[0].kind, Error::Unsupported);
    chart.timeframe = "10T".into();
    let identical = checked(&ticks, &chart, &RunOptions::default());
    assert_eq!(
        lane(&identical, 0),
        [Some(1.), Some(2.), Some(3.), Some(4.)]
    );
    let denied = run_program(&same, &chart, &RunOptions::default());
    assert_eq!(denied.runtime_errors[0].kind, Error::Unsupported);
}

#[test]
fn local_requests_run_on_confirmed_calculation_bars() {
    let p = program(
        "timeframe='120'",
        r"
plot(request.security('', '120', open))
plot(request.security('', '240', close))
plot(request.security('', '240', ta.sma(close,2)))",
    );
    let d = market(9);
    let result = checked(&p, &d, &RunOptions::default());
    assert_eq!(
        lane(&result, 0),
        [
            None,
            Some(0.),
            None,
            Some(2.),
            None,
            Some(4.),
            None,
            Some(6.),
            None
        ]
    );
    assert_eq!(
        lane(&result, 1),
        [
            None,
            None,
            None,
            Some(4.),
            None,
            Some(4.),
            None,
            Some(8.),
            None
        ]
    );
    assert_eq!(
        lane(&result, 2),
        [None, None, None, None, None, None, None, Some(6.), None]
    );
    // A host clock is aligned to chart bars, not to the four computed bars.
    let mut d = market(8);
    d.request_time_close.insert(
        "240".into(),
        (0..8).map(|i| START + (i / 4 + 1) * 4 * HOUR).collect(),
    );
    assert_eq!(
        run_program(&p, &d, &RunOptions::default()).runtime_errors[0].kind,
        Error::Unsupported
    );
}

#[test]
fn a_request_counts_its_bars_from_the_last_confirmed_one() {
    let p = program(
        "timeframe='120'",
        "plot(request.security('', '120', bar_index, calc_bars_count=3))
plot(request.security('', '240', ta.cum(close), calc_bars_count=1))
plot(request.security('', '240', close))",
    );
    let result = checked(&p, &market(11), &RunOptions::default());
    // Five calculation bars are over, and the last three are bars 0 to 2 of the request.
    let counted = lane(&result, 0);
    assert_eq!(counted[5..10], [Some(0.), None, Some(1.), None, Some(2.)]);
    assert!(counted[..5].iter().all(Option::is_none));
    // The third four-hour bar alone is in the window of one bar.
    let mut last = vec![None; 11];
    last[9] = Some(10.);
    assert_eq!(lane(&result, 1), last);
    assert_eq!(lane(&result, 2)[9], Some(10.));
}

#[test]
fn changing_unconfirmed_prices_never_changes_an_earlier_output() {
    for gaps in [true, false] {
        let p = program(
            &format!("timeframe='180',timeframe_gaps={gaps}"),
            r"
plot(close)
plot(high)
plot(volume)
plot(ta.sma(close,2))
log.info(str.tostring(bar_index))",
        );
        let d = market(11);
        for prefix in 0..=11 {
            let options = RunOptions {
                max_bars: Some(prefix),
                ..RunOptions::default()
            };
            let expected = checked(&p, &d, &options);
            assert_eq!(expected.logs.len(), prefix / 3);
            let mut altered = d.clone();
            let boundary = prefix / 3 * 3;
            altered.close[boundary..].fill(10_000.);
            altered.high[boundary..].fill(20_000.);
            altered.volume[boundary..].fill(15_000.);
            let actual = checked(&p, &altered, &options);
            assert_eq!(actual.plots, expected.plots, "prefix {prefix}");
            assert_eq!(actual.logs, expected.logs, "prefix {prefix}");
            assert_eq!(actual.bars_executed as usize, prefix);
        }
    }
}

#[test]
fn projection_is_charged_before_the_first_calculation_bar() {
    let p = program("timeframe='120'", "plot(close)\nlog.info('ran')");
    let denied = run_program(
        &p,
        &market(500),
        &RunOptions {
            max_vm_bytes_per_run: 1024,
            ..RunOptions::default()
        },
    );
    assert_eq!(denied.runtime_errors[0].kind, Error::VmMemoryLimitExceeded);
    assert!(denied.logs.is_empty());
    assert_eq!(denied.bars_executed, 0);
}

#[test]
fn a_trading_day_lane_covers_a_period_whose_first_chart_bar_is_missing() {
    const DAY: i64 = 24 * HOUR;
    let day = |time: &i64| time - time.rem_euclid(DAY);
    let p = program(
        "timeframe='120'",
        "plot(close)\nplot(time)\nplot(time_tradingday)",
    );
    let mut d = market(3);
    d.time = [1, 2, 3].map(|h| START + h * HOUR).into();
    d.time_close = d.time.iter().map(|t| t + HOUR).collect();
    let bare = checked(&p, &d, &RunOptions::default());
    d.trading_day = d.time.iter().map(day).collect();
    let out = checked(&p, &d, &RunOptions::default());
    assert_eq!(lane(&out, 0), [Some(1.), None, Some(3.)]);
    assert_eq!(
        lane(&out, 1),
        [Some(START as f64), None, Some((START + 2 * HOUR) as f64)]
    );
    assert_eq!(
        lane(&out, 2),
        [Some(START as f64), None, Some(START as f64)]
    );
    assert_eq!(out.plots, bare.plots);

    // Daily charts that start on Wednesday 2024-01-03: the week opened on
    // Monday the first, and so did the month.
    for (tf, days, closed) in [("W", 8, 4), ("M", 30, 28)] {
        let p = program(
            &format!("timeframe='{tf}'"),
            "plot(open)\nplot(time)\nplot(time_tradingday)",
        );
        let mut d = market(days);
        d.timeframe = "1D".into();
        d.time = (0..i64::from(days))
            .map(|i| START + (2 + i) * DAY)
            .collect();
        d.time_close = d.time.iter().map(|t| t + DAY).collect();
        let bare = checked(&p, &d, &RunOptions::default());
        d.trading_day.clone_from(&d.time);
        let out = checked(&p, &d, &RunOptions::default());
        assert_eq!(lane(&out, 0)[closed], Some(0.), "{tf}");
        assert_eq!(lane(&out, 1)[closed], Some(START as f64), "{tf}");
        assert_eq!(lane(&out, 2)[closed], Some(START as f64), "{tf}");
        assert_eq!(out.plots, bare.plots, "{tf}");
    }

    // One session a day, whose first two hours did not trade.
    let mut d = market(2);
    d.syminfo.session_hours = "0900-1600:23456".into();
    d.time = [11, 12].map(|h| START + h * HOUR).into();
    d.time_close = [12, 16].map(|h| START + h * HOUR).into();
    d.trading_day = vec![START; 2];
    let p = program(
        "timeframe='D'",
        "plot(open)\nplot(time)\nplot(time_tradingday)",
    );
    let out = checked(&p, &d, &RunOptions::default());
    assert_eq!(lane(&out, 0), [None, Some(0.)]);
    assert_eq!(lane(&out, 1), [None, Some((START + 9 * HOUR) as f64)]);
    assert_eq!(lane(&out, 2), [None, Some(START as f64)]);
}

#[test]
fn equal_periods_keep_the_chart_bars_however_they_are_written() {
    let every = [Some(1.), Some(2.), Some(3.)];
    for (tf, chart) in [
        ("1440", "1D"),
        ("1440", "D"),
        ("D", "1440"),
        ("1D", "D"),
        ("W", "1W"),
        ("M", "1M"),
        ("60", "60"),
    ] {
        let p = program(&format!("timeframe='{tf}'"), "plot(close)");
        let mut d = market(3);
        d.time.clear();
        d.time_close.clear();
        d.timeframe = chart.into();
        let out = checked(&p, &d, &RunOptions::default());
        assert_eq!(lane(&out, 0), every, "{tf} on {chart}");
        assert!(IncrementalSession::new(&p, &d, &RunOptions::default()).is_ok());
    }
    // A week of the calendar and seven days are as long, not the same.
    for (tf, chart) in [("7D", "1W"), ("W", "7D")] {
        let p = program(&format!("timeframe='{tf}'"), "plot(close)");
        let mut d = market(3);
        d.timeframe = chart.into();
        d.time = (0..3).map(|i| START + i * 7 * 24 * HOUR).collect();
        d.time_close.clear();
        let out = run_program(&p, &d, &RunOptions::default());
        assert_eq!(
            out.runtime_errors[0].kind,
            Error::Unsupported,
            "{tf} on {chart}"
        );
    }
}

#[test]
fn a_plot_offset_leaves_the_projected_values_on_their_chart_rows() {
    let p = program("timeframe='120'", "plot(close, offset=1)\nplot(close)");
    let out = checked(&p, &market(5), &RunOptions::default());
    assert_eq!(lane(&out, 0), [None, Some(2.), None, Some(4.), None]);
    assert_eq!(out.plots[0].values, out.plots[1].values);
    assert_ne!(
        serde_json::to_value(&out.plots[0]).unwrap()["style"],
        serde_json::to_value(&out.plots[1]).unwrap()["style"]
    );
}

#[test]
fn sparse_prices_do_not_move_calculation_opens() {
    let run = |d: &MarketData, tf: &str| {
        let p = program(
            &format!("timeframe='{tf}'"),
            "plot(time)\nplot(time_close)\nplot(open)",
        );
        checked(&p, d, &RunOptions::default())
    };
    let mut d = market(2);
    d.time = [1, 3].map(|h| START + h * HOUR).into();
    d.time_close = d.time.iter().map(|t| t + HOUR).collect();
    let out = run(&d, "120");
    assert_eq!(
        lane(&out, 0),
        [Some(START as f64), Some((START + 2 * HOUR) as f64)]
    );
    assert_eq!(
        lane(&out, 1),
        [
            Some((START + 2 * HOUR) as f64),
            Some((START + 4 * HOUR) as f64)
        ]
    );
    assert_eq!(lane(&out, 2), [Some(0.), Some(1.)]);

    // A late trade in a shortened final bucket cannot shift its open
    // backward past midnight, even if the nominal width is five hours.
    let mut d = market(1);
    d.time[0] = START + 23 * HOUR;
    d.time_close[0] = START + 24 * HOUR;
    assert_eq!(lane(&run(&d, "300"), 0), [Some((START + 20 * HOUR) as f64)]);

    d.syminfo.session_hours = "0900-1600:23456".into();
    d.time[0] = START + 15 * HOUR;
    d.time_close[0] = START + 16 * HOUR;
    assert_eq!(lane(&run(&d, "D"), 0), [Some((START + 9 * HOUR) as f64)]);

    // 2024 starts on a Monday. Only the final day of each period traded.
    let mut d = market(1);
    d.timeframe = "1D".into();
    for (tf, day) in [("W", 6), ("M", 30)] {
        d.time[0] = START + day * 24 * HOUR;
        d.time_close[0] = d.time[0] + 24 * HOUR;
        assert_eq!(lane(&run(&d, tf), 0), [Some(START as f64)]);
    }
}

#[test]
fn footprints_and_other_host_rows_are_refused() {
    let mut d = market(4);
    d.footprint_data.insert("footprint".into(), vec![None; 4]);
    for body in [
        "fp = request.footprint(100)\nplot(na(fp) ? 0 : fp.delta())",
        "fp = request.footprint(100, 70, 300)\nplot(na(fp) ? 0 : fp.rows().size())",
        "n = input.int(100)\nfp = request.footprint(n)\nplot(na(fp) ? 0 : fp.delta())",
        "plot(request.security_lower_tf(syminfo.tickerid, '30', close).size())",
        "plot(request.security_lower_tf(syminfo.tickerid, '30', close * 2).size())",
        "plot(request.dividends('NYSE:A'))",
        "plot(request.security(bar_index % 2 == 0 ? 'X' : 'Y', '240', close))",
    ] {
        let p = program("timeframe='120'", body);
        let out = run_program(&p, &d, &RunOptions::default());
        assert_eq!(out.runtime_errors[0].kind, Error::Unsupported, "{body}");
        assert!(
            out.runtime_errors[0].message.contains("host-backed"),
            "{body}: {:?}",
            out.runtime_errors
        );
    }
}

#[test]
fn a_period_works_beside_other_program_features() {
    use pinewasm_csil::VARIP_FIELDS_ABI_VERSION;
    for (args, body, abi, expected) in [
        (
            "",
            "n = input.int(2)\nplot(ta.highestbars(high, 1 + n / 2) + ta.stdev(close, 1 + n / 2))",
            INDICATOR_TIMEFRAME_ABI_VERSION,
            [None, None, None, Some(1.), None, Some(1.)],
        ),
        (
            "",
            "type T\n    varip int n = 0\nvar t = T.new()\nt.n += 1\nplot(t.n)",
            VARIP_FIELDS_ABI_VERSION,
            [None, Some(1.), None, Some(2.), None, Some(3.)],
        ),
        // The count is one of calculation bars.
        (
            ",calc_bars_count=2",
            "plot(bar_index * 10 + nz(close[1]))",
            INDICATOR_TIMEFRAME_ABI_VERSION,
            [None, None, None, Some(0.), None, Some(14.)],
        ),
    ] {
        let p = program(&format!("timeframe='120'{args}"), body);
        assert_eq!(p.header.runtime_abi_version, abi, "{body}");
        validate(&p).unwrap();
        let out = checked(&p, &market(6), &RunOptions::default());
        assert_eq!(lane(&out, 0), expected, "{body}");
        // The setting alone, not the number, says that there is a period.
        let mut forged = p.clone();
        let meta = forged.metadata.indicator.as_mut().unwrap();
        (meta.timeframe, meta.timeframe_gaps) = (None, None);
        assert_eq!(
            validate(&forged).is_ok(),
            abi != INDICATOR_TIMEFRAME_ABI_VERSION,
            "{body}"
        );
    }
}

#[test]
fn a_history_buffer_grows_on_calculation_bars() {
    let p = program("timeframe='120'", "x = close * 1\nplot(x[bar_index])");
    let out = checked(&p, &market(1_100), &RunOptions::default());
    let values = lane(&out, 0);
    assert!(values
        .iter()
        .skip(1)
        .step_by(2)
        .all(|value| *value == Some(2.)));
}

#[test]
fn session_flags_follow_the_supplied_daily_clock() {
    let mut d = market(12);
    d.syminfo.session_hours = "0000-0800".into();
    let hours = [0, 1, 2, 3, 4, 5, 24, 25, 26, 27, 28, 29];
    d.time = hours.map(|h| START + h * HOUR).into();
    d.time_close = d.time.iter().map(|t| t + HOUR).collect();
    let body = "plot(session.islastbar ? 1 : 0)\nplot(session.isfirstbar ? 1 : 0)";
    let p = program("timeframe='120'", body);
    let (on, off) = (Some(1.), Some(0.));
    let confirmed =
        |values: Vec<Option<f64>>| values.into_iter().flatten().map(Some).collect::<Vec<_>>();
    // The session names two more hours.
    let out = checked(&p, &d, &RunOptions::default());
    assert_eq!(confirmed(lane(&out, 0)), [off; 6]);
    // The host knows that both days closed after six.
    let closes = (0..12).map(|i| START + (i / 6 * 24 + 6) * HOUR).collect();
    d.request_time_close.insert("D".into(), closes);
    let out = checked(&p, &d, &RunOptions::default());
    assert_eq!(confirmed(lane(&out, 0)), [off, off, on, off, off, on]);
    assert_eq!(confirmed(lane(&out, 1)), [on, off, off, on, off, off]);
}

#[test]
fn a_daily_bar_reaches_over_the_hours_after_its_session() {
    // Monday to Friday, twice, without supplied closes.
    let mut d = market(10);
    d.timeframe = "1D".into();
    d.syminfo.session_hours = "0930-1600".into();
    d.time = (0..10)
        .map(|i| START + (i / 5 * 7 + i % 5) * 24 * HOUR + 34_200_000)
        .collect();
    d.time_close.clear();
    let week = |i: i64| START + i * 7 * 24 * HOUR;
    d.request_bars.insert(
        "1W".into(),
        RequestTimeframeBars {
            time: [0, 1].map(|i| week(i) + 34_200_000).into(),
            // Midnight after the last session.
            time_close: [0, 1].map(|i| week(i) + 5 * 24 * HOUR).into(),
            open: vec![0., 5.],
            high: vec![6., 11.],
            low: vec![-1., 4.],
            close: vec![5., 10.],
            volume: vec![50., 50.],
        },
    );
    let p = program("timeframe='W'", "plot(close)");
    let out = checked(&p, &d, &RunOptions::default());
    let request = program(
        "overlay=true",
        "plot(request.security(syminfo.tickerid, 'W', close, barmerge.gaps_on))",
    );
    let requested = checked(&request, &d, &RunOptions::default());
    assert_eq!(lane(&out, 0)[4], Some(5.));
    assert_eq!(lane(&out, 0), lane(&requested, 0));
}
