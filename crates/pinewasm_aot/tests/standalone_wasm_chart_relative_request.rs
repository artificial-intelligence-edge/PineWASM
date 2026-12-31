//! Chart-relative `request.security` calls in the interpreter and in the
//! standalone module.
//!
//! A request for `""`, `timeframe.period`, or a timeframe input whose
//! selected value is `""` reads the chart's own bars: each chart bar is its
//! own requested bar. The module has always done this. The interpreter used
//! to group such a request on the chart period's grid, which merged bars on
//! feeds that do not sit on that grid. Every test here runs both over the
//! same bars and requires the same plot lanes, bar for bar, and the chart's
//! own values, including when an explicit timeframe equals the chart period.

use pinewasm_aot::{
    compile_standalone_wasm_program_with_config, StandaloneWasmBuildConfig,
    StandaloneWasmModuleType, StandaloneWasmOptions,
};
use pinewasm_compiler::{compile, CompileOptions};
use pinewasm_mir::Value;
use pinewasm_vm::{run, MarketData, RunOptions};
use std::collections::BTreeMap;

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
/// 2023-11-15 00:00 UTC.
const T0: i64 = 1_700_006_400_000;
/// 2025-06-02 00:00 UTC, a Monday in New York summer time (UTC-4).
const JUN_2: i64 = 1_748_822_400_000;

fn compile_csil(source: &str) -> pinewasm_csil::CsilProgram {
    let result = compile(source, CompileOptions::all());
    assert!(
        !result
            .diagnostics
            .iter()
            .any(pinewasm_span::Diagnostic::is_error),
        "{source}: {:?}",
        result.diagnostics
    );
    result.program.expect("program")
}

/// A strategy module (which reports every plot lane), with input 0 held
/// at `held` when given, as a host holds a free-text input.
fn build(source: &str, held: Option<&str>) -> Vec<u8> {
    compile_standalone_wasm_program_with_config(
        &compile_csil(source),
        &StandaloneWasmOptions {
            signal_plot: None,
            module_type: StandaloneWasmModuleType::Strategy,
        },
        &StandaloneWasmBuildConfig {
            held_text_inputs: held
                .map(|value| BTreeMap::from([(0, value.to_string())]))
                .unwrap_or_default(),
            ..StandaloneWasmBuildConfig::default()
        },
    )
    .unwrap_or_else(|error| panic!("{source}: {error:?}"))
}

/// The interpreter's run options for the same held input.
fn options(held: Option<&str>) -> RunOptions {
    let mut options = RunOptions::default();
    if let Some(value) = held {
        options
            .inputs
            .insert(0, pinewasm_hir::InputValue::String(value.to_string()));
    }
    options
}

/// One evaluation on a fresh instance: the output document, or the error.
fn evaluate(wasm: &[u8], input: &str) -> Result<serde_json::Value, String> {
    let engine = wasmi::Engine::default();
    let module = wasmi::Module::new(&engine, wasm).expect("wasmi accepts the module");
    let mut store = wasmi::Store::new(&engine, ());
    let instance = <wasmi::Linker<()>>::new(&engine)
        .instantiate_and_start(&mut store, &module)
        .expect("instantiate with an empty linker");
    let memory = instance.get_memory(&store, "memory").expect("memory");
    let ptr = instance
        .get_typed_func::<i32, i32>(&store, "alloc")
        .expect("alloc")
        .call(&mut store, input.len() as i32)
        .expect("alloc call") as usize;
    memory.data_mut(&mut store)[ptr..ptr + input.len()].copy_from_slice(input.as_bytes());
    let packed = instance
        .get_typed_func::<(i32, i32), i64>(&store, "evaluate_indicator_cabi")
        .expect("evaluate")
        .call(&mut store, (ptr as i32, input.len() as i32))
        .expect("evaluate call") as u64;
    let read = |store: &wasmi::Store<()>, packed: u64| {
        let (at, len) = ((packed >> 32) as usize, (packed & 0xffff_ffff) as usize);
        memory.data(store)[at..at + len].to_vec()
    };
    if packed == 0 {
        let error = instance
            .get_typed_func::<(), i64>(&store, "last_error")
            .expect("last_error")
            .call(&mut store, ())
            .expect("last_error call") as u64;
        return Err(String::from_utf8(read(&store, error)).expect("UTF-8 error"));
    }
    Ok(serde_json::from_slice(&read(&store, packed)).expect("output JSON"))
}

/// A feed: bars at `times` opening at 10, 20, 30, ..., on chart timeframe
/// `timeframe` and the exchange `timezone` with session `session`.
struct Feed {
    times: Vec<i64>,
    timeframe: &'static str,
    timezone: &'static str,
    session: &'static str,
}

impl Feed {
    fn open(&self, bar: usize) -> f64 {
        10.0 * (bar + 1) as f64
    }

    fn market_data(&self) -> MarketData {
        let mut data = MarketData::default();
        for bar in 0..self.times.len() {
            let open = self.open(bar);
            data.open.push(open);
            data.high.push(open + 1.0);
            data.low.push(open - 1.0);
            data.close.push(open + 0.5);
            data.volume.push(1.0);
        }
        data.time.clone_from(&self.times);
        data.timeframe = self.timeframe.to_string();
        data.syminfo.timezone = self.timezone.to_string();
        data.syminfo.session_hours = self.session.to_string();
        data
    }

    /// The module's JSON request, with `fields` (a `"key":value,` run)
    /// in place of the exchange fields when given.
    fn request(&self, fields: Option<&str>) -> String {
        let exchange = fields.map_or_else(
            || {
                format!(
                    "\"timeframe\":{},\"timezone\":{},\"session_hours\":{},",
                    serde_json::Value::from(self.timeframe),
                    serde_json::Value::from(self.timezone),
                    serde_json::Value::from(self.session),
                )
            },
            str::to_string,
        );
        let mut out = format!(
            "{{\"version\":1,\"params\":{{}},\"include_results\":true,{exchange}\"bars\":["
        );
        for (bar, time) in self.times.iter().enumerate() {
            if bar > 0 {
                out.push(',');
            }
            let open = self.open(bar);
            out.push_str(&format!(
                "{{\"time\":{time},\"open\":{open:?},\"high\":{:?},\"low\":{:?},\"close\":{:?},\"volume\":1.0}}",
                open + 1.0,
                open - 1.0,
                open + 0.5
            ));
        }
        out.push_str("]}");
        out
    }
}

fn cell(value: &Value) -> Option<f64> {
    match value {
        Value::Float(f) if f.is_finite() => Some(*f),
        Value::Int(i) => Some(*i as f64),
        _ => None,
    }
}

/// Run `source` in the interpreter (over `data`) and in its module (over
/// `feed`'s request), require the same plot lanes, and return them.
fn both(source: &str, held: Option<&str>, feed: &Feed, data: &MarketData) -> Vec<Vec<Option<f64>>> {
    let expected = run(&compile_csil(source), data, &options(held));
    assert!(
        expected.errors.is_empty(),
        "{source}: {:?}",
        expected.errors
    );
    let expected: Vec<Vec<Option<f64>>> = expected
        .plots
        .iter()
        .map(|plot| plot.values.iter().map(cell).collect())
        .collect();
    let actual = evaluate(&build(source, held), &feed.request(None))
        .unwrap_or_else(|error| panic!("{source}: {error}"));
    let actual: Vec<Vec<Option<f64>>> = actual["plots"]
        .as_array()
        .unwrap_or_else(|| panic!("{source}: {actual}"))
        .iter()
        .map(|lane| {
            lane.as_array()
                .expect("plot lane")
                .iter()
                .map(serde_json::Value::as_f64)
                .collect()
        })
        .collect();
    assert_eq!(actual, expected, "{source}: module against interpreter");
    expected
}

/// Every chart-relative spelling, as `(declarations, timeframe argument,
/// value input 0 is held at)`. A module holds a free-text input at a fixed
/// value; the interpreter receives the same value as a run input.
const CHART_RELATIVE: &[(&str, &str, Option<&str>)] = &[
    ("", "\"\"", None),
    ("", "timeframe.period", None),
    (
        "tf = input.timeframe(\"\", \"TF\", options = [\"\", \"60\"])\n",
        "tf",
        None,
    ),
    ("tf = input.timeframe(\"\", \"TF\")\n", "tf", Some("")),
    ("tf = input.timeframe(\"60\", \"TF\")\n", "tf", Some("")),
];

/// A plain and a compound request of `open` through `timeframe`.
fn script(declarations: &str, timeframe: &str, lookahead: &str) -> String {
    format!(
        "//@version=6\nstrategy(\"Chart-relative\")\n{declarations}\
         plot(request.security(syminfo.tickerid, {timeframe}, open, lookahead = barmerge.lookahead_{lookahead}))\n\
         plot(request.security(syminfo.tickerid, {timeframe}, ta.sma(open, 1), lookahead = barmerge.lookahead_{lookahead}))\n"
    )
}

/// Every chart-relative form, with lookahead on and off, reads each chart
/// bar's own open on both routes.
fn assert_own_bars(feed: &Feed, data: &MarketData) {
    let own: Vec<Option<f64>> = (0..feed.times.len())
        .map(|bar| Some(feed.open(bar)))
        .collect();
    for (declarations, timeframe, held) in CHART_RELATIVE {
        for lookahead in ["on", "off"] {
            let source = script(declarations, timeframe, lookahead);
            for lane in both(&source, *held, feed, data) {
                assert_eq!(lane, own, "{} {}: {source}", feed.timeframe, feed.timezone);
            }
        }
    }
}

#[test]
fn an_off_grid_feed_reads_the_charts_own_bars_on_both_routes() {
    for (timezone, session) in [("UTC", ""), ("UTC", "24x7"), ("+05:30", "24x7")] {
        let feed = Feed {
            times: [4, 5, 6].map(|m| T0 + m * MINUTE).to_vec(),
            timeframe: "5",
            timezone,
            session,
        };
        assert_own_bars(&feed, &feed.market_data());
        assert_explicit_period(&feed, "5");
    }
}

fn assert_explicit_period(feed: &Feed, timeframe: &str) {
    let timeframe = format!("{timeframe:?}");
    let data = feed.market_data();
    for lookahead in ["on", "off"] {
        let result = both(&script("", &timeframe, lookahead), None, feed, &data);
        let chart: Vec<_> = data.open.iter().copied().map(Some).collect();
        assert_eq!(result, vec![chart.clone(), chart]);
    }
}

#[test]
fn a_chart_label_without_a_length_equals_no_explicit_timeframe() {
    // Tick charts, unknown units, malformed counts and an empty label have a
    // nominal length of one day. A daily request still groups their bars.
    for (timeframe, requested) in [
        ("1T", "\"D\""),
        ("10t", "\"1D\""),
        ("1H", "\"D\""),
        ("", "\"D\""),
        ("0D", "\"D\""),
        ("+1D", "\"D\""),
        ("x5", "\"1\""),
    ] {
        let step = if requested == "\"1\"" {
            MINUTE / 4
        } else {
            HOUR
        };
        let feed = Feed {
            times: [0, 1, 2].map(|bar| T0 + bar * step).to_vec(),
            timeframe,
            timezone: "UTC",
            session: "24x7",
        };
        let data = feed.market_data();
        for lane in both(&script("", requested, "on"), None, &feed, &data) {
            assert_eq!(lane, [Some(10.0); 3], "{timeframe:?}");
        }
        // A chart-relative request always reads the chart's own bars.
        assert_own_bars(&feed, &data);
    }
    for timeframe in ["D", "1d", " 1D ", "01D"] {
        let feed = Feed {
            times: [0, 1, 2].map(|bar| T0 + bar * HOUR).to_vec(),
            timeframe,
            timezone: "UTC",
            session: "24x7",
        };
        assert_explicit_period(&feed, "D");
    }
}

#[test]
fn explicit_intraday_period_keeps_bars_across_both_clock_changes() {
    // New York local 00:00, 04:00 and 08:00, on each transition day in 2024.
    for times in [
        [1_710_046_800_000, 1_710_057_600_000, 1_710_072_000_000],
        [1_730_606_400_000, 1_730_624_400_000, 1_730_638_800_000],
    ] {
        let feed = Feed {
            times: times.to_vec(),
            timeframe: "240",
            timezone: "America/New_York",
            session: "24x7",
        };
        assert_explicit_period(&feed, "240");
    }
}

#[test]
fn us_equity_bars_cut_by_the_regular_open_stay_separate() {
    // Extended hours, New York summer time. The 09:00 bar is cut at 09:30
    // by the regular open, so the next bars sit on the half hour.
    let hourly = Feed {
        times: [12 * 60, 13 * 60, 13 * 60 + 30, 14 * 60 + 30, 15 * 60 + 30]
            .map(|m| JUN_2 + m * MINUTE)
            .to_vec(),
        timeframe: "60",
        timezone: "America/New_York",
        session: "0400-2000",
    };
    assert_own_bars(&hourly, &hourly.market_data());
    let four_hourly = Feed {
        times: [8 * 60, 12 * 60, 13 * 60 + 30, 17 * 60 + 30, 20 * 60]
            .map(|m| JUN_2 + m * MINUTE)
            .to_vec(),
        timeframe: "240",
        timezone: "America/New_York",
        session: "0400-2000",
    };
    assert_own_bars(&four_hourly, &four_hourly.market_data());
}

#[test]
fn a_futures_bar_cut_short_at_a_session_restart_stays_separate() {
    // 15-minute bars at 08:15, 08:20 (the short bar after the restart),
    // 08:30 and 08:45 Chicago time.
    let feed = Feed {
        times: [13 * 60 + 15, 13 * 60 + 20, 13 * 60 + 30, 13 * 60 + 45]
            .map(|m| JUN_2 + m * MINUTE)
            .to_vec(),
        timeframe: "15",
        timezone: "America/Chicago",
        session: "1700-1600",
    };
    assert_own_bars(&feed, &feed.market_data());
}

#[test]
fn daily_bars_stamped_at_london_midnight_across_spring_dst_stay_separate() {
    // 2025-03-28, 29 and 30 at 00:00 UTC (GMT midnight), then 2025-03-30
    // and 31 at 23:00 UTC (BST midnight).
    let feed = Feed {
        times: vec![
            1_743_120_000_000,
            1_743_206_400_000,
            1_743_292_800_000,
            1_743_375_600_000,
            1_743_462_000_000,
        ],
        timeframe: "1D",
        timezone: "Europe/London",
        session: "24x7",
    };
    assert_own_bars(&feed, &feed.market_data());
    assert_explicit_period(&feed, "D");
}

#[test]
fn explicit_daily_period_keeps_bars_across_the_fall_clock_change() {
    // New York midnight from November 2 through November 5, 2024.
    let feed = Feed {
        times: vec![
            1_730_520_000_000,
            1_730_606_400_000,
            1_730_696_400_000,
            1_730_782_800_000,
        ],
        timeframe: "D",
        timezone: "America/New_York",
        session: "24x7",
    };
    assert_explicit_period(&feed, "1D");
}

#[test]
fn weekly_and_monthly_charts_read_their_own_bars_with_or_without_a_trading_day_lane() {
    // 2024-01-02 (a Tuesday, after the New Year holiday), then Mondays.
    let weekly = Feed {
        times: vec![
            1_704_153_600_000,
            1_704_672_000_000,
            1_705_276_800_000,
            1_705_881_600_000,
        ],
        timeframe: "1W",
        timezone: "UTC",
        session: "24x7",
    };
    // The first of each month from 2023-01 to 2024-02.
    let monthly = Feed {
        times: vec![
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
        ],
        timeframe: "1M",
        timezone: "UTC",
        session: "24x7",
    };
    for feed in [weekly, monthly] {
        let mut data = feed.market_data();
        assert_own_bars(&feed, &data);
        assert_explicit_period(&feed, feed.timeframe);
        // The module has no trading-day lane; the interpreter's lane does
        // not change a chart-relative request.
        data.trading_day = feed.times.iter().map(|t| t - t.rem_euclid(DAY)).collect();
        assert_own_bars(&feed, &data);
    }
}

#[test]
fn the_module_still_requires_the_exchange_fields() {
    let feed = Feed {
        times: [4, 5, 6].map(|m| T0 + m * MINUTE).to_vec(),
        timeframe: "5",
        timezone: "UTC",
        session: "",
    };
    for (declarations, timeframe, held) in CHART_RELATIVE {
        let wasm = build(&script(declarations, timeframe, "on"), *held);
        for fields in [
            "\"timezone\":\"UTC\",\"session_hours\":\"\",",
            "\"timeframe\":\"5\",\"session_hours\":\"\",",
            "\"timeframe\":\"5\",\"timezone\":\"UTC\",",
        ] {
            let error = evaluate(&wasm, &feed.request(Some(fields)))
                .expect_err("the module ran without an exchange field");
            assert!(!error.is_empty(), "{fields}");
        }
    }
}

/// Only a module that can group bars carries the time zones to group them on.
#[test]
fn a_module_that_reads_only_the_charts_own_bars_carries_no_time_zones() {
    let zones = |wasm: &[u8]| wasm.windows(5).filter(|bytes| *bytes == b"TZif2").count();
    let own = |declarations: &str, held: Option<&str>| {
        zones(&build(
            &script(declarations, "timeframe.period", "on"),
            held,
        ))
    };
    assert_eq!(own("", None), 0);
    // Blank text is the chart's own period, and so is a held blank input.
    let blank = build(&script("", "\"\"", "on"), None);
    let held = "tf = input.timeframe(\"60\", \"TF\")\n";
    assert_eq!(zones(&blank), 0);
    assert_eq!(zones(&build(&script(held, "tf", "on"), Some(""))), 0);
    // Each of these can group: a literal, a calendar week, a held timeframe,
    // one option of an input, and the hour a script asks of `time`.
    let options = "tf = input.string(\"\", \"TF\", options = [\"\", \"60\"])\n";
    for (declarations, timeframe, held) in [
        ("", "\"60\"", None),
        ("", "\"W\"", None),
        (held, "tf", Some("60")),
        (options, "tf", None),
    ] {
        let wasm = build(&script(declarations, timeframe, "on"), held);
        assert!(zones(&wasm) > 50, "{declarations}{timeframe}");
        assert!(wasm.len() > blank.len() + 50_000, "{}", wasm.len());
    }
    let change = "plot(timeframe.change(\"60\") ? 1 : 0)\n";
    assert!(own(change, None) > 50);
}
