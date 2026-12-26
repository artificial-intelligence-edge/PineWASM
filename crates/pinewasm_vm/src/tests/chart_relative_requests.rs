//! Chart-relative `request.security` calls read the chart's own bars.
//!
//! A request is chart-relative when its timeframe is `""` or
//! `timeframe.period` written in the call, a timeframe input or input
//! expression whose selected value is exactly `""` or `na`, or a string that is
//! worked out from the chart's properties and names the chart's own timeframe.
//! Each chart bar is then
//! its own requested bar, on every chart timeframe and feed. A literal equal
//! to the chart period still groups on that period's grid, so the two must
//! not share a cached series, and a host's requested lanes for the chart's
//! timeframe are not read. A blank `" "` is one day, not the chart's period.
use super::{compile, data_from_close, floats, run};
use crate::{MarketData, RequestTimeframeBars, RunOptions};
use pinewasm_hir::InputValue;

const MINUTE: i64 = 60_000;
/// 2023-11-15 00:00 UTC.
const T0: i64 = 1_700_006_400_000;

/// Bars at `times` on chart timeframe `timeframe`, opening at 10, 20, 30, ...
fn feed(times: &[i64], timeframe: &str) -> MarketData {
    let opens: Vec<f64> = (1..=times.len()).map(|i| 10.0 * i as f64).collect();
    let mut data = data_from_close(&opens);
    data.time = times.to_vec();
    data.timeframe = timeframe.to_string();
    data
}

/// The 5-minute feed with bars at 00:04, 00:05 and 00:06: the first two
/// share the 00:00 slot of the 5-minute grid only by the first's start.
fn off_grid() -> MarketData {
    feed(&[4, 5, 6].map(|m| T0 + m * MINUTE), "5")
}

fn plots_with(source: &str, data: &MarketData, options: &RunOptions) -> Vec<Vec<Option<f64>>> {
    let outcome = run(&compile(source), data, options);
    assert!(outcome.errors.is_empty(), "{source}: {:?}", outcome.errors);
    outcome
        .plots
        .iter()
        .map(|plot| floats(&plot.values))
        .collect()
}

fn plots(source: &str, data: &MarketData) -> Vec<Vec<Option<f64>>> {
    plots_with(source, data, &RunOptions::default())
}

fn script(declarations: &str, timeframe: &str, lookahead: &str) -> String {
    format!(
        "//@version=6\nindicator(\"Chart-relative\")\n{declarations}\
         plot(request.security(syminfo.tickerid, {timeframe}, open, lookahead = barmerge.lookahead_{lookahead}))\n\
         plot(request.security(syminfo.tickerid, {timeframe}, ta.sma(open, 1), lookahead = barmerge.lookahead_{lookahead}))\n"
    )
}

/// Every chart-relative spelling, as `(declarations, timeframe argument)`.
const CHART_RELATIVE: &[(&str, &str)] = &[
    ("", "\"\""),
    ("", "timeframe.period"),
    (
        "tf = input.timeframe(\"\", \"TF\", options = [\"\", \"60\"])\n",
        "tf",
    ),
    ("tf = input.timeframe(\"\", \"TF\")\n", "tf"),
    (
        "useChart = input.bool(true, \"Chart\")\ntf = useChart ? \"\" : \"60\"\n",
        "tf",
    ),
    (
        "useChart = input.bool(true, \"Chart\")\n",
        "useChart ? na : \"60\"",
    ),
    (
        "useChart = input.bool(true, \"Chart\")\n",
        "useChart ? timeframe.period : \"60\"",
    ),
    ("", "timeframe.multiplier > 0 ? timeframe.period : \"60\""),
    ("", "timeframe.multiplier > 0 ? na : \"60\""),
    ("", "timeframe.from_seconds(timeframe.in_seconds())"),
];

fn own_bars(data: &MarketData) -> Vec<Option<f64>> {
    data.open.iter().copied().map(Some).collect()
}

#[test]
fn every_chart_relative_form_reads_the_charts_own_bars_on_an_off_grid_feed() {
    for timezone in ["UTC", "+05:30"] {
        let mut data = off_grid();
        data.syminfo.timezone = timezone.to_string();
        data.syminfo.session_hours = "24x7".to_string();
        for (declarations, timeframe) in CHART_RELATIVE {
            for lookahead in ["on", "off"] {
                let source = script(declarations, timeframe, lookahead);
                for plot in plots(&source, &data) {
                    assert_eq!(plot, own_bars(&data), "{timezone} {lookahead}: {source}");
                }
            }
        }
        // The equal literal still groups on the 5-minute grid.
        let literal = plots(&script("", "\"5\"", "on"), &data);
        assert_eq!(literal[0], vec![Some(10.0), Some(20.0), Some(20.0)]);
    }
}

#[test]
fn a_held_timeframe_input_selecting_the_empty_string_is_chart_relative() {
    let data = off_grid();
    for declarations in [
        "tf = input.timeframe(\"60\", \"TF\", options = [\"\", \"60\"])\n",
        "tf = input.timeframe(\"60\", \"TF\")\n",
    ] {
        let mut options = RunOptions::default();
        options.inputs.insert(0, InputValue::String(String::new()));
        let source = script(declarations, "tf", "on");
        for plot in plots_with(&source, &data, &options) {
            assert_eq!(plot, own_bars(&data), "{source}");
        }
        // Held at the equal literal, the input groups on the grid.
        options.inputs.insert(0, InputValue::String("5".into()));
        let literal = plots_with(&source, &data, &options);
        assert_eq!(literal[0], vec![Some(10.0), Some(20.0), Some(20.0)]);
    }
}

#[test]
fn chart_relative_and_equal_literal_requests_keep_separate_series() {
    // Both sites resolve to 300 seconds. Whichever runs first must not
    // decide the other's values, for plain and compound requests alike.
    let data = off_grid();
    let chart = vec![Some(10.0), Some(20.0), Some(30.0)];
    let grid = vec![Some(10.0), Some(20.0), Some(20.0)];
    for (first, second, expected) in [
        ("\"\"", "\"5\"", [&chart, &grid]),
        ("\"5\"", "\"\"", [&grid, &chart]),
        ("timeframe.period", "\"5\"", [&chart, &grid]),
        ("\"5\"", "timeframe.period", [&grid, &chart]),
    ] {
        for expression in ["open", "ta.sma(open, 1)"] {
            let source = format!(
                "//@version=6\nindicator(\"Both\")\n\
                 plot(request.security(syminfo.tickerid, {first}, {expression}, lookahead = barmerge.lookahead_on))\n\
                 plot(request.security(syminfo.tickerid, {second}, {expression}, lookahead = barmerge.lookahead_on))\n"
            );
            let values = plots(&source, &data);
            assert_eq!(&values[0], expected[0], "{source}");
            assert_eq!(&values[1], expected[1], "{source}");
        }
    }
    // An input selecting `""` beside the literal, in one script.
    let source = "//@version=6\nindicator(\"Both\")\ntf = input.timeframe(\"\", \"TF\")\n\
                  plot(request.security(syminfo.tickerid, \"5\", open, lookahead = barmerge.lookahead_on))\n\
                  plot(request.security(syminfo.tickerid, tf, open, lookahead = barmerge.lookahead_on))\n";
    assert_eq!(plots(source, &data), vec![grid, chart]);
}

#[test]
fn a_blank_timeframe_is_one_day_not_the_charts_period() {
    let data = off_grid();
    for (declarations, timeframe) in [
        ("", "\" \""),
        ("tf = input.timeframe(\" \", \"TF\")\n", "tf"),
    ] {
        let source = script(declarations, timeframe, "on");
        let values = plots(&source, &data);
        // One daily bucket: every bar reads the day's open.
        assert_eq!(values[0], vec![Some(10.0); 3], "{source}");
    }
}

#[test]
fn chart_relative_requests_ignore_host_requested_lanes_for_the_charts_timeframe() {
    let mut data = off_grid();
    data.request_bars.insert(
        "5".into(),
        RequestTimeframeBars {
            time: vec![T0, T0 + 5 * MINUTE],
            time_close: vec![T0 + 5 * MINUTE, T0 + 10 * MINUTE],
            open: vec![1.0, 2.0],
            high: vec![1.0, 2.0],
            low: vec![1.0, 2.0],
            close: vec![1.0, 2.0],
            volume: vec![1.0, 1.0],
        },
    );
    let chart = own_bars(&data);
    for (declarations, timeframe) in CHART_RELATIVE {
        let source = script(declarations, timeframe, "on");
        for plot in plots(&source, &data) {
            assert_eq!(plot, chart, "{source}");
        }
    }
    // The literal still reads the host's requested bars.
    let literal = plots(&script("", "\"5\"", "on"), &data);
    assert_eq!(literal[0], vec![Some(1.0), Some(2.0), Some(2.0)]);

    let mut closes = off_grid();
    closes.time_close = [5, 6, 7].map(|m| T0 + m * MINUTE).to_vec();
    closes.request_time_close.insert(
        "5".into(),
        vec![T0 + 10 * MINUTE, T0 + 10 * MINUTE, T0 + 10 * MINUTE],
    );
    for (declarations, timeframe) in CHART_RELATIVE {
        let source = script(declarations, timeframe, "off");
        for plot in plots(&source, &closes) {
            assert_eq!(plot, own_bars(&closes), "{source}");
        }
    }
    // The literal reads the host's closes: one bucket, confirmed by none.
    let literal = plots(&script("", "\"5\"", "off"), &closes);
    assert_ne!(literal[0], own_bars(&closes));
}

#[test]
fn daily_bars_stamped_at_london_midnight_across_spring_dst_stay_separate() {
    // 2025-03-28, 29 and 30 at 00:00 UTC (GMT), then 2025-03-30 and 31 at
    // 23:00 UTC (BST midnight). Grouped on a UTC day grid, the third and
    // fourth bars share 2025-03-30.
    let times = [
        1_743_120_000_000,
        1_743_206_400_000,
        1_743_292_800_000,
        1_743_375_600_000,
        1_743_462_000_000,
    ];
    let mut data = feed(&times, "1D");
    data.syminfo.timezone = "Europe/London".to_string();
    data.syminfo.session_hours = "24x7".to_string();
    for (declarations, timeframe) in CHART_RELATIVE {
        for lookahead in ["on", "off"] {
            let source = script(declarations, timeframe, lookahead);
            for plot in plots(&source, &data) {
                assert_eq!(plot, own_bars(&data), "{lookahead}: {source}");
            }
        }
    }
}

#[test]
fn weekly_and_monthly_charts_read_their_own_bars_with_or_without_a_trading_day_lane() {
    const DAY: i64 = 86_400_000;
    // 2024-01-02 (Tuesday, after the New Year holiday), then three Mondays.
    let weekly = [
        1_704_153_600_000,
        1_704_672_000_000,
        1_705_276_800_000,
        1_705_881_600_000,
    ];
    // The first of each month from 2023-01 to 2024-02.
    let monthly = [
        1_672_531_200_000,
        1_675_209_600_000,
        1_677_628_800_000,
        1_680_307_200_000,
        1_682_899_200_000,
        1_685_577_600_000,
        1_688_169_600_000,
        1_690_848_000_000,
        1_693_526_400_000,
        1_696_118_400_000,
        1_698_796_800_000,
        1_701_388_800_000,
        1_704_067_200_000,
        1_706_745_600_000,
    ];
    for (times, timeframe) in [(&weekly[..], "1W"), (&monthly[..], "1M")] {
        for lane in [false, true] {
            let mut data = feed(times, timeframe);
            data.syminfo.session_hours = "24x7".to_string();
            if lane {
                data.trading_day = times.iter().map(|t| t - t.rem_euclid(DAY)).collect();
            }
            for (declarations, chart) in CHART_RELATIVE {
                for lookahead in ["on", "off"] {
                    let source = script(declarations, chart, lookahead);
                    for plot in plots(&source, &data) {
                        assert_eq!(plot, own_bars(&data), "{timeframe} lane={lane}: {source}");
                    }
                }
            }
        }
    }
}

/// State carried across bars inside a chart-relative request (`ta.ema`, a
/// history read) and `gaps_on` follow the chart's own series bar for bar, on
/// an off-grid feed with holes in the 5-minute grid.
#[test]
fn chart_relative_requests_carry_state_and_gaps_like_the_chart() {
    let data = feed(
        &[4, 5, 6, 11, 12, 13, 20, 21, 22, 23].map(|m| T0 + m * MINUTE),
        "5",
    );
    for timeframe in ["\"\"", "timeframe.period"] {
        let source = format!(
            "//@version=6\nindicator(\"Chart-relative state\")\n\
             plot(ta.ema(close, 3))\n\
             plot(request.security(syminfo.tickerid, {timeframe}, ta.ema(close, 3)))\n\
             plot(close[1])\n\
             plot(request.security(syminfo.tickerid, {timeframe}, close[1]))\n\
             plot(request.security(syminfo.tickerid, {timeframe}, ta.ema(close, 3), gaps = barmerge.gaps_on))\n\
             plot(request.security(syminfo.tickerid, {timeframe}, close, gaps = barmerge.gaps_on, lookahead = barmerge.lookahead_on))\n"
        );
        let plots = plots(&source, &data);
        assert_eq!(plots[1], plots[0], "ta.ema: {timeframe}");
        assert_eq!(plots[3], plots[2], "close[1]: {timeframe}");
        assert_eq!(plots[4], plots[0], "gaps_on ta.ema: {timeframe}");
        assert_eq!(
            plots[5],
            own_bars(&data),
            "gaps_on lookahead_on close: {timeframe}"
        );
    }
}
