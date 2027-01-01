//! Per-execution request.security selectors over historical and realtime bars.
use super::{compile, floats, nineteen_daily_closes, run, security_error_codes, tick};
use crate::{IncrementalSession, MarketData, RealtimeSim, RunOptions, RuntimeErrorKind};
use pinewasm_csil::{validate, CsilInstr, CsilProgram, DYNAMIC_SECURITY_ABI_VERSION};
use pinewasm_mir::Value;

const HEAD: &str = "//@version=6\nindicator('Per-bar')\n";
const SYMBOL: &str = "bar_index % 2 == 0 ? 'NASDAQ:AAPL' : 'NAS/DAQ:MSFT'";
const PERIOD: &str = "bar_index % 2 == 0 ? '1W' : '2W'";

fn request(symbol: &str, timeframe: &str, expr: &str) -> CsilProgram {
    compile(&format!(
        "{HEAD}plot(request.security({symbol}, {timeframe}, {expr}))\n"
    ))
}

fn prices() -> MarketData {
    let mut data = nineteen_daily_closes();
    data.request_data
        .insert("security/NASDAQ:AAPL/1D/close".into(), vec![31.0; 19]);
    data.request_data
        .insert("security/NAS/DAQ:MSFT/1D/close".into(), vec![47.0; 19]);
    data
}

fn plot(program: &CsilProgram, data: &MarketData) -> Vec<Option<f64>> {
    let outcome = run(program, data, &RunOptions::default());
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    floats(&outcome.plots[0].values)
}

#[test]
fn alternating_weekly_reads_use_independent_buckets_and_merge_modes() {
    let data = nineteen_daily_closes();
    for mode in [
        "",
        ", gaps=barmerge.gaps_on",
        ", lookahead=barmerge.lookahead_on",
    ] {
        let read = |period| {
            plot(
                &request("syminfo.tickerid", period, &format!("close{mode}")),
                &data,
            )
        };
        let (one, two, alternating) = (read("'1W'"), read("'2W'"), read(PERIOD));
        for i in 0..19 {
            assert_eq!(
                alternating[i],
                if i % 2 == 0 { one[i] } else { two[i] },
                "bar {i} {mode}"
            );
        }
        if mode.is_empty() {
            assert_eq!(
                [8, 9, 13, 18].map(|i| alternating[i]),
                [Some(106.0), None, Some(113.0), Some(118.0)]
            );
        }
    }
}

#[test]
fn selecting_both_operands_and_returning_to_a_feed_uses_the_current_bar() {
    let mut data = prices();
    let program = request(SYMBOL, "timeframe.period", "close");
    assert_eq!(
        plot(&program, &data)[..4],
        [Some(31.0), Some(47.0), Some(31.0), Some(47.0)]
    );
    data.request_data
        .insert("security/NASDAQ:AAPL/1W/open".into(), vec![5.0, 6.0, 7.0]);
    data.request_data
        .insert("security/NAS/DAQ:MSFT/2W/open".into(), vec![8.0, 9.0]);
    assert_eq!(
        plot(&request(SYMBOL, PERIOD, "open"), &data)[..4],
        [Some(5.0), Some(9.0), Some(7.0), None]
    );
}

#[test]
fn repeated_symbols_in_a_loop_are_read_in_order() {
    let program = compile(&format!("{HEAD}symbols = array.from('NASDAQ:AAPL', 'NAS/DAQ:MSFT', 'NASDAQ:AAPL')\nfloat total = 0.0\nfor symbol in symbols\n    total := total * 100 + request.security(symbol, '1D', close)\nplot(total)\n"));
    assert_eq!(plot(&program, &prices()), vec![Some(314731.0); 19]);
}

#[test]
fn missing_host_price_is_discoverable_then_can_be_supplied() {
    let program = request(SYMBOL, "'1D'", "close");
    let mut data = prices();
    let key = "security/NAS/DAQ:MSFT/1D/close";
    data.request_data.remove(key);
    let outcome = run(&program, &data, &RunOptions::default());
    assert!(outcome.errors.is_empty());
    assert_eq!(
        floats(&outcome.plots[0].values)[..3],
        [Some(31.0), None, Some(31.0)]
    );
    assert_eq!(
        serde_json::to_value(&outcome.requested_feeds).unwrap(),
        serde_json::json!([
            {"symbol":"NASDAQ:AAPL","timeframe":"1D","supplied":true},
            {"symbol":"NAS/DAQ:MSFT","timeframe":"1D","supplied":false}
        ])
    );
    data.request_data.insert(key.into(), vec![47.0; 19]);
    assert_eq!(plot(&program, &data)[1], Some(47.0));
    // Fixed selectors retain their existing behavior.
    assert_eq!(
        plot(&request("'NO:SUCH'", "'1D'", "close"), &data),
        vec![None; 19]
    );
}

#[test]
fn changing_to_an_invalid_or_lower_period_fails_on_the_first_affected_bar() {
    for (period, kind) in [
        ("'1'", RuntimeErrorKind::SecurityTimeframeBelowChart),
        ("'bad'", RuntimeErrorKind::Unsupported),
        ("'4H'", RuntimeErrorKind::Unsupported),
        ("na", RuntimeErrorKind::Unsupported),
    ] {
        let program = request(
            "syminfo.tickerid",
            &format!("bar_index < 4 ? '1W' : {period}"),
            "close",
        );
        let outcome = run(&program, &prices(), &RunOptions::default());
        let error = outcome
            .errors
            .first()
            .unwrap_or_else(|| panic!("unexpectedly accepted {period}"));
        assert_eq!(error.kind, kind);
        assert_eq!(error.bar_index, Some(4));
        assert!(error.span.is_some());
    }
}

#[test]
fn fresh_live_context_fails_even_if_supplied_and_used_by_another_site() {
    let program = compile(&format!("{HEAD}plot(request.security({SYMBOL}, '1D', close))\nplot(request.security(barstate.isrealtime ? 'NAS/DAQ:MSFT' : 'NASDAQ:AAPL', '1D', close))\n"));
    let data = prices();
    let ticks = vec![tick(18, 121.0, false)];
    let opts = RunOptions {
        realtime: Some(RealtimeSim {
            ticks: ticks.clone(),
        }),
        ..RunOptions::default()
    };
    let once = run(&program, &data, &opts);
    let mut session = IncrementalSession::new(&program, &data, &opts).unwrap();
    let first = session.advance(&ticks);
    let second = session.advance(&[tick(18, 122.0, true)]);
    assert_eq!(once.errors, first.errors);
    assert_eq!(first.errors, second.errors);
    assert_eq!(first.errors[0].kind, RuntimeErrorKind::Unsupported);
    assert!(
        first.errors[0].message.contains("realtime"),
        "{:?}",
        first.errors
    );
    assert_eq!(first.errors[0].bar_index, Some(18));
}

#[test]
fn live_period_must_have_run_in_history_even_if_the_chart_has_data() {
    let opts = RunOptions {
        realtime: Some(RealtimeSim {
            ticks: vec![tick(18, 120.0, true)],
        }),
        ..RunOptions::default()
    };
    for (period, allowed) in [
        ("barstate.isrealtime ? '2W' : '1W'", false),
        (
            "barstate.isrealtime ? '2W' : (bar_index == 0 ? '2W' : '1W')",
            true,
        ),
    ] {
        let outcome = run(
            &request("syminfo.tickerid", period, "close"),
            &nineteen_daily_closes(),
            &opts,
        );
        assert_eq!(outcome.errors.is_empty(), allowed, "{:?}", outcome.errors);
        if allowed {
            assert_eq!(floats(&outcome.plots[0].values)[18], Some(120.0));
        } else {
            assert!(outcome.errors[0].message.contains("realtime"));
        }
    }
}

#[test]
fn static_declarations_and_unsupported_expressions_remain_strict() {
    for (symbol, period) in [(SYMBOL, "'1D'"), ("syminfo.tickerid", PERIOD)] {
        let codes = security_error_codes(&format!("//@version=6\nindicator('S', dynamic_requests=false)\nplot(request.security({symbol}, {period}, close))\n"));
        assert!(codes.iter().any(|code| code == "E0242"), "{codes:?}");
    }
    let fixed = compile("//@version=6\nindicator('S', dynamic_requests=false)\nplot(request.security(syminfo.tickerid, timeframe.from_seconds(timeframe.in_seconds()*7), close))\n");
    assert!(fixed.header.runtime_abi_version < DYNAMIC_SECURITY_ABI_VERSION);
    let codes = security_error_codes(&format!(
        "{HEAD}plot(request.security({SYMBOL}, '1D', close + 1))\n"
    ));
    assert!(codes.iter().any(|code| code == "E0244"), "{codes:?}");
}

#[test]
fn the_dynamic_opcode_requires_its_abi_and_rejects_non_price_sources() {
    let mut program = request(SYMBOL, PERIOD, "close");
    assert_eq!(
        program.header.runtime_abi_version,
        DYNAMIC_SECURITY_ABI_VERSION
    );
    program.header.runtime_abi_version -= 1;
    assert!(validate(&program).is_err());
    program.header.runtime_abi_version += 1;
    for instr in &mut program.functions[0].code {
        if let CsilInstr::ReadDynamicSecurity { spec } = instr {
            spec.source = pinewasm_hir::BuiltinSeries::BarIndex;
        }
    }
    assert!(validate(&program).is_err());
}

#[test]
fn explicitly_empty_period_reads_the_chart_and_a_named_chart_symbol_stays_external() {
    let mut data = prices();
    data.syminfo.tickerid = "NASDAQ:AAPL".into();
    let period = "bar_index == 0 ? '1W' : string(na)";
    // The existing cast lowers string(na) to an empty string.
    assert_eq!(
        plot(&request("syminfo.tickerid", period, "close"), &data)[1],
        Some(101.0)
    );
    data.request_data
        .insert("security/NASDAQ:AAPL/1W/close".into(), vec![43.0; 19]);
    assert_eq!(
        plot(&request("'NASDAQ:AAPL'", period, "close"), &data)[..2],
        [Some(43.0), Some(31.0)]
    );
    data.request_data.remove("security/NASDAQ:AAPL/1D/close");
    assert_eq!(
        plot(&request(SYMBOL, "'1D'", "close"), &data)[..2],
        [Some(100.0), Some(47.0)]
    );
}

#[test]
fn historical_feed_keys_are_charged_once_and_limited() {
    let prices = prices();
    let source = request(SYMBOL, "'1D'", "close");
    let bytes = "security/NASDAQ:AAPL/1D/close".len() + "security/NAS/DAQ:MSFT/1D/close".len();
    // SELECT evaluates both string literals, and the timeframe is also
    // pushed on every bar. The formatted host names are charged once each.
    let pushed = "NASDAQ:AAPL".len() + "NAS/DAQ:MSFT".len() + "1D".len();
    let run_with = |max_string_bytes_per_run| {
        run(
            &source,
            &prices,
            &RunOptions {
                max_string_bytes_per_run,
                ..RunOptions::default()
            },
        )
    };
    assert!(run_with(bytes + pushed * prices.bars()).errors.is_empty());
    let error = run_with(bytes + pushed * 2 - 1).errors.remove(0);
    assert_eq!(error.kind, RuntimeErrorKind::StringLimitExceeded);
    assert_eq!(error.bar_index, Some(1));
    let run_with = |max_vm_bytes_per_run| {
        run(
            &source,
            &prices,
            &RunOptions {
                max_vm_bytes_per_run,
                ..RunOptions::default()
            },
        )
    };
    let (mut short, mut enough) = (0, 1 << 28);
    assert!(run_with(enough).errors.is_empty());
    while enough - short > 1 {
        let mid = usize::midpoint(short, enough);
        if run_with(mid).errors.is_empty() {
            enough = mid;
        } else {
            short = mid;
        }
    }
    let error = run_with(short).errors.remove(0);
    assert_eq!(error.kind, RuntimeErrorKind::VmMemoryLimitExceeded);
    assert_eq!(error.bar_index, Some(1));
}

#[test]
fn a_default_cannot_stand_in_for_a_different_feed_requested_dynamically() {
    let program = compile(&format!("{HEAD}s=input.symbol('NASDAQ:AAPL')\nplot(request.security(s, '1D', close))\nplot(request.security({SYMBOL}, '1D', close))\n"));
    let mut opts = RunOptions::default();
    opts.inputs
        .insert(0, pinewasm_hir::InputValue::String("X:OTHER".into()));
    let result = run(&program, &prices(), &opts);
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert_eq!(floats(&result.plots[0].values), vec![None; 19]);
    assert_eq!(floats(&result.plots[1].values)[0], Some(31.0));
}

#[test]
fn a_reassigned_input_in_a_helper_reads_the_new_period() {
    let program = compile(&format!("{HEAD}var tf = input.timeframe('1W')\nfetch(x) => request.security(syminfo.tickerid, x, close)\nplot(fetch(tf))\ntf := '2W'\n"));
    let expected = plot(&request("syminfo.tickerid", "'2W'", "close"), &prices());
    assert_eq!(plot(&program, &prices()), expected);
}

fn daily(data: &MarketData) -> crate::RequestTimeframeBars {
    crate::RequestTimeframeBars {
        time: data.time.clone(),
        time_close: (0..data.bars()).map(|i| data.time_close_at(i)).collect(),
        open: data.open.clone(),
        high: data.high.clone(),
        low: data.low.clone(),
        close: data.close.clone(),
        volume: data.volume.clone(),
    }
}

#[test]
fn discovery_merges_sites_and_host_series_override_bars_per_price() {
    let program = compile(&format!("{HEAD}plot(request.security({SYMBOL}, '1D', close))\nplot(request.security({SYMBOL}, '1D', open))\n"));
    let mut data = prices();
    let missing = run(&program, &data, &RunOptions::default());
    assert!(missing.errors.is_empty());
    assert_eq!(missing.requested_feeds.len(), 2);
    assert!(missing.requested_feeds.iter().all(|f| !f.supplied));
    let bars = daily(&data);
    for feed in &missing.requested_feeds {
        data.request_feeds
            .entry(feed.symbol.clone())
            .or_default()
            .insert(feed.timeframe.clone(), bars.clone());
    }
    let found = run(&program, &data, &RunOptions::default());
    assert!(found.errors.is_empty(), "{:?}", found.errors);
    assert_eq!(found.requested_feeds.len(), 2);
    assert!(found.requested_feeds.iter().all(|f| f.supplied));
    assert_eq!(
        floats(&found.plots[0].values)[..3],
        [Some(31.0), Some(47.0), Some(31.0)]
    );
    assert_eq!(
        floats(&found.plots[1].values)[..3],
        [Some(100.0), Some(101.0), Some(102.0)]
    );
    let wire = crate::chart_request_json(&data, &RunOptions::default(), data.bars());
    let wire: serde_json::Value = serde_json::from_str(&wire).unwrap();
    let loaded: MarketData = serde_json::from_value(wire["data"].clone()).unwrap();
    assert_eq!(loaded.request_feeds, data.request_feeds);
    let mut session = IncrementalSession::new(&program, &data, &RunOptions::default()).unwrap();
    let live = session.advance(&[tick(18, 123.0, true)]);
    assert!(live.errors.is_empty(), "{:?}", live.errors);
    assert_eq!(live.requested_feeds, found.requested_feeds);
    assert_eq!(
        session.advance(&[tick(19, 124.0, true)]).errors[0].kind,
        RuntimeErrorKind::MalformedMarketData
    );
}

#[test]
fn supplied_feed_buckets_follow_chart_publication_and_do_not_leak_future_prices() {
    let mut data = nineteen_daily_closes();
    let mut bars = daily(&data);
    let selection = [0, 7, 14];
    bars.time = selection.map(|i| data.time_at(i)).to_vec();
    bars.time_close = [6, 13, 18].map(|i| data.time_close_at(i)).to_vec();
    bars.close = vec![77.0, 81.0, 91.0];
    bars.open = bars.close.clone();
    bars.high = bars.close.clone();
    bars.low = bars.close.clone();
    bars.volume = vec![1.0; 3];
    let mut reference = data.clone();
    reference.request_bars.insert("1W".into(), bars.clone());
    for symbol in ["NASDAQ:AAPL", "NAS/DAQ:MSFT"] {
        data.request_feeds
            .entry(symbol.into())
            .or_default()
            .insert("1W".into(), bars.clone());
    }
    let host = request(SYMBOL, "'1W'", "hlc3");
    let expected = request("syminfo.tickerid", "'1W'", "hlc3");
    for n in [1, 6, 7, 14, 19] {
        let options = RunOptions {
            max_bars: Some(n),
            ..RunOptions::default()
        };
        let got = run(&host, &data, &options);
        let want = run(&expected, &reference, &options);
        assert!(
            got.errors.is_empty() && want.errors.is_empty(),
            "{:?} {:?}",
            got.errors,
            want.errors
        );
        assert_eq!(got.plots[0].values, want.plots[0].values);
    }
    let all = plot(&host, &data);
    assert_eq!(
        [0, 5, 6, 12, 13, 18].map(|i| all[i]),
        [None, None, Some(77.0), Some(77.0), Some(81.0), Some(91.0)]
    );
}

#[test]
fn invalid_named_bars_are_rejected_before_any_execution() {
    let mut data = nineteen_daily_closes();
    let program = request(SYMBOL, "'1D'", "close");
    for mutation in 0..7 {
        let mut bars = daily(&data);
        let mut tf = "1D";
        let mut symbol = "NASDAQ:AAPL";
        match mutation {
            0 => bars.open.clear(),
            1 => bars.volume[2] = f64::NAN,
            2 => bars.time[3] = bars.time[2],
            3 => bars.time_close[18] = bars.time[18],
            4 => tf = "15",
            5 => tf = "BAD",
            _ => symbol = "",
        }
        data.request_feeds.clear();
        data.request_feeds
            .entry(symbol.into())
            .or_default()
            .insert(tf.into(), bars);
        let out = run(&program, &data, &RunOptions::default());
        assert_eq!(out.errors[0].kind, RuntimeErrorKind::MalformedMarketData);
        assert_eq!(out.bars_executed, 0);
        assert!(out.requested_feeds.is_empty());
    }
}

#[test]
fn discovery_is_bounded_with_a_new_symbol_on_every_bar() {
    let data = super::data_from_close(&vec![1.0; 4097]);
    let symbol = "'X:' + str.tostring(bar_index)";
    let observed = request(symbol, "'1D'", "close");
    let outcome = run(&observed, &data, &RunOptions::default());
    assert_eq!(outcome.requested_feeds.len(), 64);
    assert_eq!(outcome.errors.len(), 1);
    assert!(outcome.errors[0].message.contains("64 unique"));
    assert_eq!(outcome.errors[0].bar_index, Some(64));

    // A discarded value is still reported to the host. The independent
    // discovery bound must remain in force even without a plotted price.
    let discarded = compile(&format!(
        "{HEAD}unused = request.security({symbol}, '1D', close)\nplot(close)\n"
    ));
    let outcome = run(&discarded, &data, &RunOptions::default());
    assert_eq!(outcome.requested_feeds.len(), 4096);
    assert_eq!(outcome.errors.len(), 1);
    assert_eq!(outcome.errors[0].kind, RuntimeErrorKind::Unsupported);
    assert!(outcome.errors[0]
        .message
        .contains("4096 distinct feed contexts"));
    assert_eq!(outcome.errors[0].bar_index, Some(4096));
}

/// Hourly chart bars on a Friday evening and the next Monday, and weekly bars
/// of a symbol that trades all week, for both names of [`SYMBOL`].
fn chart_with_a_weekend() -> MarketData {
    const HOUR: i64 = 3_600_000;
    let friday = 1_704_412_800_000; // 2024-01-05, 00:00 UTC
    let monday = friday + 72 * HOUR;
    let week = 168 * HOUR;
    let mut data = super::data_from_close(&[1.0, 2.0, 3.0, 4.0]);
    data.timeframe = "60".into();
    data.time = [19, 20, 86, 87].map(|hour| friday + hour * HOUR).to_vec();
    let price = vec![10.0, 20.0, 30.0];
    let bars = crate::RequestTimeframeBars {
        time: vec![monday - 2 * week, monday - week, monday],
        time_close: vec![monday - week, monday, monday + week],
        open: price.clone(),
        high: price.clone(),
        low: price.clone(),
        close: price,
        volume: vec![1.0; 3],
    };
    for symbol in ["NASDAQ:AAPL", "NAS/DAQ:MSFT"] {
        let feeds = data.request_feeds.entry(symbol.into()).or_default();
        feeds.insert("1W".into(), bars.clone());
    }
    data
}

/// Another symbol trades while the chart is closed. Its week that ends on
/// Sunday night is not known on Friday, also when Monday is in the run.
#[test]
fn a_supplied_bar_that_closes_while_the_chart_is_closed_waits_for_the_next_chart_bar() {
    let data = chart_with_a_weekend();
    let program = request(SYMBOL, "'1W'", "close");
    let whole = plot(&program, &data);
    assert_eq!(whole, [Some(10.0), Some(10.0), Some(20.0), Some(20.0)]);
    for bars in 1..=4 {
        let options = RunOptions {
            max_bars: Some(bars),
            ..RunOptions::default()
        };
        let part = run(&program, &data, &options);
        assert!(part.errors.is_empty(), "{:?}", part.errors);
        let last = part.plots[0].values.last().expect("a value").clone();
        assert_eq!(last, Value::Float(whole[bars - 1].expect("a price")));
    }
}

/// A symbol can be listed after the chart starts and end before it does.
#[test]
fn supplied_bars_need_not_cover_the_chart() {
    let mut data = nineteen_daily_closes();
    let mut bars = daily(&data);
    for lane in [&mut bars.time, &mut bars.time_close] {
        *lane = lane[5..9].to_vec();
    }
    for lane in [
        &mut bars.open,
        &mut bars.high,
        &mut bars.low,
        &mut bars.close,
        &mut bars.volume,
    ] {
        *lane = lane[5..9].to_vec();
    }
    let (first, last) = (bars.close[0], bars.close[3]);
    for symbol in ["NASDAQ:AAPL", "NAS/DAQ:MSFT"] {
        let feeds = data.request_feeds.entry(symbol.into()).or_default();
        feeds.insert("1D".into(), bars.clone());
    }
    let values = plot(&request(SYMBOL, "'1D'", "close"), &data);
    assert_eq!(values[..5], [None; 5]);
    assert_eq!(values[5], Some(first));
    assert_eq!(values[8..], vec![Some(last); 11]);
}

#[test]
fn an_error_about_supplied_bars_names_the_symbol_and_the_timeframe() {
    let program = request(SYMBOL, "'1D'", "close");
    for (timeframe, spoil) in [("1D", true), ("15", false), ("BAD", false)] {
        let mut data = nineteen_daily_closes();
        let mut bars = daily(&data);
        if spoil {
            bars.volume[2] = f64::NAN;
        }
        let feeds = data.request_feeds.entry("X:ODD".into()).or_default();
        feeds.insert(timeframe.into(), bars);
        let outcome = run(&program, &data, &RunOptions::default());
        let message = &outcome.errors[0].message;
        let label = format!("requestFeeds `X:ODD` `{timeframe}`");
        assert!(message.contains(&label), "{message}");
    }
}

/// Supplied bars hold only whole bars, so a strategy that replays the ticks
/// of a historical bar cannot read them.
#[test]
fn historical_tick_replay_refuses_supplied_bars() {
    let source = |flags: &str| {
        format!(
            "//@version=6\nstrategy('Replay'{flags})\nplot(request.security({SYMBOL}, '1W', close))\n"
        )
    };
    let data = chart_with_a_weekend();
    let normal = run(&compile(&source("")), &data, &RunOptions::default());
    assert!(normal.errors.is_empty(), "{:?}", normal.errors);
    let replay = compile(&source(", calc_on_every_history_tick=true"));
    let replay = run(&replay, &data, &RunOptions::default());
    assert_eq!(replay.errors[0].kind, RuntimeErrorKind::Unsupported);
    assert!(replay.errors[0]
        .message
        .contains("cannot replay supplied bars"));
}

#[test]
fn a_changing_timeframe_can_last_at_most_36_600_days() {
    let at = |days: u32| {
        let program = request(
            "syminfo.tickerid",
            &format!("close > 0 ? '{days}D' : '1D'"),
            "close",
        );
        run(&program, &nineteen_daily_closes(), &RunOptions::default()).errors
    };
    assert!(at(36_600).is_empty());
    let errors = at(36_601);
    assert_eq!(errors[0].kind, RuntimeErrorKind::Unsupported);
    assert!(
        errors[0].message.contains("`36601D` is out of range"),
        "{errors:?}"
    );
}

/// One string changes from bar to bar. The other could be worked out before
/// the run, but a loop around the call changes it, so it is read again too.
#[test]
fn a_loop_can_change_the_other_worked_out_string() {
    let program = compile(&format!(
        "{HEAD}string s = 'NASDAQ:' + syminfo.ticker\nfloat a = na\nfor i = 0 to 1\n    \
         a := request.security(s, close > 0 ? '1D' : '1W', close)\n    s := 'NAS/DAQ:MSFT'\nplot(a)\n"
    ));
    assert_eq!(plot(&program, &prices()), vec![Some(47.0); 19]);
}

/// Gaps and lookahead place the chart's own bars. Neither the compiler nor
/// the validator lets a price that can come from the host have them.
#[test]
fn merge_modes_need_the_charts_own_symbol() {
    for mode in ["barmerge.gaps_on", "lookahead=barmerge.lookahead_on"] {
        let request = |symbol: &str| {
            format!("{HEAD}plot(request.security({symbol}, {PERIOD}, close, {mode}))\n")
        };
        assert_eq!(security_error_codes(&request(SYMBOL)), ["E0242"], "{mode}");
        let mut program = compile(&request("syminfo.tickerid"));
        assert!(validate(&program).is_ok(), "{mode}");
        for symbol in [
            pinewasm_hir::SecuritySymbol::Named,
            pinewasm_hir::SecuritySymbol::Selected,
        ] {
            for instr in &mut program.functions[0].code {
                if let CsilInstr::ReadDynamicSecurity { spec } = instr {
                    spec.symbol = symbol;
                }
            }
            assert!(validate(&program).is_err(), "{mode} {symbol:?}");
        }
    }
}

/// Another symbol's bar is read once it has closed by the close of the chart bar. A
/// daily chart bar closes with its session, whether or not the host says so. So a
/// close 24 hours after the open comes too late for the chart bar of its day.
#[test]
fn a_daily_chart_reads_the_bars_that_closed_by_the_end_of_its_session() {
    const HOUR: i64 = 3_600_000;
    let monday = 1_709_562_600_000; // 2024-03-04, 09:30 in New York
    let mut data = super::data_from_close(&[1.0; 5]);
    data.timeframe = "1D".into();
    data.time = (0..5).map(|day| monday + day * 24 * HOUR).collect();
    data.syminfo.timezone = "America/New_York".into();
    data.syminfo.session_hours = "0930-1600:23456".into();
    let session_ends: Vec<i64> = data.time.iter().map(|open| open + 390 * 60_000).collect();
    let program = request(SYMBOL, "'1D'", "close");
    let same: Vec<_> = (1..=5).map(|day| Some(f64::from(day))).collect();
    let before = [None, Some(1.0), Some(2.0), Some(3.0), Some(4.0)];
    for (after_open, expected) in [
        (390 * 60_000, &same[..]),
        (570 * 60_000, &before[..]),
        (24 * HOUR, &before[..]),
    ] {
        let mut bars = daily(&data);
        bars.time_close = data.time.iter().map(|open| open + after_open).collect();
        bars.close = vec![1.0, 2.0, 3.0, 4.0, 5.0];
        for symbol in ["NASDAQ:AAPL", "NAS/DAQ:MSFT"] {
            let feeds = data.request_feeds.entry(symbol.into()).or_default();
            feeds.insert("1D".into(), bars.clone());
        }
        for closes in [Vec::new(), session_ends.clone()] {
            data.time_close = closes;
            assert_eq!(plot(&program, &data), expected, "{after_open}");
        }
        data.time_close.clear();
    }
}
