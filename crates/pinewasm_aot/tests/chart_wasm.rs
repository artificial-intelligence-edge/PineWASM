//! Linked chart modules (`compile_chart_wasm_program`, docs/aot.md §14)
//! against the interpreter.
//!
//! A linked chart module carries the VM as its own host, so it
//! imports nothing. Each case here instantiates the emitted module in `wasmi`
//! with an empty linker, drives it the way a loader does (`prepare`, the
//! lanes and numeric inputs, `chartInit`, `run`, `chartCommand`), and
//! requires what it returns to equal what `pinewasm_vm::run` returns for the
//! same program, data and options: every plot lane bit for bit, and every
//! color series, style, alert, log, drawing and strategy result as the same
//! wire value.
//!
//! The suite compiles only when the `pinewasm_chart_runtime` cfg is set.
#![cfg(pinewasm_chart_runtime)]

use pinewasm_aot::{
    chart_runtime_linked, compile_chart_wasm_program, compile_program, header, status, AotError,
    AotModule,
};
use pinewasm_compiler::{compile, ChartType, CompileOptions};
use pinewasm_csil::CsilProgram;
use pinewasm_hir::InputValue;
use pinewasm_mir::Value;
use pinewasm_vm::{run, MarketData, RunOptions, RunOutcome};
use serde_json::{json, Value as Json};
use std::path::{Path, PathBuf};

#[path = "support/tick_levels.rs"]
mod tick_levels;
#[path = "support/whole_lot.rs"]
mod whole_lot;

#[path = "support/chart.rs"]
mod chart;

use chart::{command, request, u32_at, Chart, Loaded};

#[allow(dead_code)]
#[path = "support/large_strategy.rs"]
mod large_strategy;

#[test]
fn order_workloads_match_the_interpreter_including_alerts_and_colors() {
    use large_strategy::{portable_data, FIXED_COLOR, ORDERS, WEEKLY};

    let data = portable_data(120);
    for spec in [ORDERS, FIXED_COLOR, WEEKLY] {
        let program = compile_csil(&spec.sample().source());
        let module = compile_chart_wasm_program(&program).expect("linked chart");
        let options = RunOptions::default();
        let reference = run(&program, &data, &options);
        let chart = run_chart(&module, &program, &data, &options);
        assert_run_matches(&reference, &chart, data.bars(), spec.name);
    }
}

fn compile_csil(source: &str) -> CsilProgram {
    let result = compile(source, CompileOptions::default());
    if let Some(d) = result.diagnostics.iter().find(|d| d.is_error()) {
        panic!("compile error: {:?} {}", d.code, d.message);
    }
    result.program.expect("compile must produce a program")
}

/// The differential suite's feed (`tests/support/mod.rs`).
fn synthetic_data(n: usize) -> MarketData {
    let mut data = MarketData::default();
    for i in 0..n {
        let base = 100.0 + (i as f64) * 0.05 + ((i as f64) * 0.7).sin() * 2.0;
        data.open.push(base);
        data.high.push(base + 1.0);
        data.low.push(base - 1.0);
        data.close.push(base + ((i as f64) * 1.3).cos() * 0.5);
        data.volume.push(1000.0 + (i % 97) as f64 * 10.0);
        data.time.push(1_000_000_000_000 + (i as i64) * 86_400_000);
    }
    data
}

/// The names a module imports, read from its bytes.
fn imports_of(wasm: &[u8]) -> Vec<String> {
    let mut imports = Vec::new();
    for payload in wasmparser::Parser::new(0).parse_all(wasm) {
        if let wasmparser::Payload::ImportSection(reader) = payload.expect("module parses") {
            for group in reader {
                for entry in group.expect("import group") {
                    let (_, import) = entry.expect("import");
                    imports.push(format!("{}.{}", import.module, import.name));
                }
            }
        }
    }
    imports
}

/// Everything a linked chart module returned for one run.
struct ChartRun {
    status: i32,
    err_bar: u32,
    err_pc: u32,
    plots: Vec<Vec<f64>>,
    /// One series per color lane, in lane order: plots, visuals, fills.
    colors: Vec<Json>,
    styles: Json,
    strategy: Json,
    alerts: Json,
    logs: Json,
    drawings: Json,
    error: Json,
    /// Why the host asked for the interpreter, when it did.
    mismatch: Json,
}

/// Run `module` over `data` as a loader does and read everything back.
fn run_chart(
    module: &AotModule,
    program: &CsilProgram,
    data: &MarketData,
    options: &RunOptions,
) -> ChartRun {
    run_loaded(&Loaded::new(module), module, program, data, options)
}

/// [`run_chart`] for a module the engine has already parsed.
fn run_loaded(
    loaded: &Loaded,
    module: &AotModule,
    program: &CsilProgram,
    data: &MarketData,
    options: &RunOptions,
) -> ChartRun {
    let bars = options
        .max_bars
        .map_or(data.bars(), |max| max.min(data.bars()));
    let mut chart = Chart::instantiate(loaded);
    assert_eq!(chart.prepare(bars), status::OK, "prepare");
    chart.load(module, program, data, options, bars);
    chart
        .init(&request(data, options, bars))
        .expect("the module accepts the request");
    let status = chart.run();
    let memory = chart.memory();
    assert_eq!(
        u32_at(memory, header::OFF_ERR_CODE) as i32,
        status,
        "run's return status and the header's agree"
    );
    let err_bar = u32_at(memory, header::OFF_ERR_BAR);
    let err_pc = u32_at(memory, header::OFF_ERR_PC);
    let plots = chart.plot_lanes(module, bars);
    let visible = if status == status::OK {
        bars as u32
    } else {
        err_bar
    };
    let styles = chart
        .command(command::DISPLAY_STYLES, visible as i32, 0, 0)
        .expect("display styles");
    let mut colors = Vec::new();
    let families = [
        program
            .plots
            .iter()
            .map(|decl| decl.color_roles.len())
            .collect::<Vec<_>>(),
        program
            .visuals
            .iter()
            .map(|decl| decl.color_roles.len())
            .collect(),
        program
            .fills
            .iter()
            .map(|decl| decl.color_roles.len())
            .collect(),
    ];
    for (family, slots) in families.iter().enumerate() {
        for (slot, &roles) in slots.iter().enumerate() {
            for role in 0..roles {
                let reply = chart
                    .command(
                        command::COLOR_SERIES,
                        family as i32,
                        slot as i32,
                        role as i32,
                    )
                    .expect("color series");
                colors.push(expand_color_series(&reply));
            }
        }
    }
    // The strategy first: its order-fill alerts join the alert stream.
    let strategy = chart
        .command(command::DRAIN_STRATEGY, status, visible as i32, 0)
        .expect("strategy");
    let alerts = chart
        .command(command::DRAIN_ALERTS, 0, 0, 0)
        .expect("alerts");
    let logs = chart.command(command::DRAIN_LOGS, 0, 0, 0).expect("logs");
    let drawings = chart
        .command(command::DRAIN_DRAWINGS, 0, 0, 0)
        .expect("drawings");
    let error = chart.command(command::TAKE_ERROR, 0, 0, 0).expect("error");
    let mismatch = chart
        .command(command::ABI_MISMATCH, 0, 0, 0)
        .expect("mismatch");
    ChartRun {
        status,
        err_bar,
        err_pc,
        plots,
        colors,
        styles,
        strategy,
        alerts,
        logs,
        drawings,
        error,
        mismatch,
    }
}

/// A color lane's reply (`{series, index}`: the series of its distinct
/// colors, and which of them each bar shows) as the per-bar series.
fn expand_color_series(reply: &Json) -> Json {
    let series = &reply["series"];
    let index = reply["index"].as_array().expect("index");
    let pick = |field: &str| -> Vec<Json> {
        let entries = series[field].as_array().expect("series field");
        index
            .iter()
            .map(|entry| entries[entry.as_u64().expect("index entry") as usize].clone())
            .collect()
    };
    json!({
        "role": series["role"],
        "values": pick("values"),
        "paletteIndices": pick("paletteIndices"),
    })
}

/// An interpreter result as its wire value. A macro, not a function: the
/// crate's tests name `serde_json` but not `serde` itself.
macro_rules! wire {
    ($value:expr) => {
        serde_json::to_value($value).expect("wire value")
    };
}

/// The first difference between what a linked run returned and the
/// interpreter's results over the `bars` bars both completed: every plot
/// lane bit for bit, and the color series, styles, strategy results, alerts,
/// logs and drawings as wire values.
fn results_differ(reference: &RunOutcome, chart: &ChartRun, bars: usize) -> Option<String> {
    if reference.plots.len() != chart.plots.len() {
        return Some(format!(
            "plots: interpreter {}, module {}",
            reference.plots.len(),
            chart.plots.len()
        ));
    }
    for (plot, lane) in reference.plots.iter().zip(&chart.plots) {
        if plot.values.len() != bars {
            return Some(format!(
                "plot {}: the interpreter holds {} bars of {bars}",
                plot.slot,
                plot.values.len()
            ));
        }
        for (bar, (expected, got)) in plot.values.iter().zip(lane).enumerate() {
            let same = match expected {
                Value::Na => got.is_nan(),
                Value::Float(x) => x.to_bits() == got.to_bits(),
                _ => false,
            };
            if !same {
                return Some(format!(
                    "plot {} bar {bar}: interpreter {expected:?}, module {got}",
                    plot.slot
                ));
            }
        }
    }
    let expected_colors: Vec<Json> = reference
        .plots
        .iter()
        .flat_map(|plot| plot.colors.iter())
        .chain(
            reference
                .visuals
                .iter()
                .flat_map(|visual| visual.colors.iter()),
        )
        .chain(reference.fills.iter().flat_map(|fill| fill.colors.iter()))
        .map(|series| wire!(series))
        .collect();
    if expected_colors.len() != chart.colors.len() {
        return Some(format!(
            "color lanes: interpreter {}, module {}",
            expected_colors.len(),
            chart.colors.len()
        ));
    }
    for (lane, (expected, got)) in expected_colors.iter().zip(&chart.colors).enumerate() {
        if expected != got {
            return Some(format!(
                "color lane {lane}: interpreter {expected}, module {got}"
            ));
        }
    }
    let expected_styles = wire!(&pinewasm_vm::NativeDisplayStyles {
        plots: reference
            .plots
            .iter()
            .map(|plot| plot.style.clone())
            .collect(),
        visuals: reference
            .visuals
            .iter()
            .map(|visual| visual.style.clone())
            .collect(),
        fills: reference
            .fills
            .iter()
            .map(|fill| fill.style.clone())
            .collect(),
    });
    [
        ("display styles", expected_styles, &chart.styles),
        ("strategy", wire!(&reference.strategy), &chart.strategy),
        ("alerts", wire!(&reference.alerts), &chart.alerts),
        ("logs", wire!(&reference.logs), &chart.logs),
        ("drawings", wire!(&reference.drawings), &chart.drawings),
    ]
    .into_iter()
    .find(|(_, expected, got)| expected != *got)
    .map(|(what, expected, got)| format!("{what}: interpreter {expected}, module {got}"))
}

/// Require a linked chart module's run to equal the interpreter's.
fn assert_run_matches(reference: &RunOutcome, chart: &ChartRun, bars: usize, context: &str) {
    assert!(
        reference.errors.is_empty(),
        "{context}: the interpreter run fails: {:?}",
        reference.errors
    );
    assert_eq!(
        chart.status,
        status::OK,
        "{context}: status (bar {}, host: {})",
        chart.err_bar,
        chart.mismatch
    );
    assert_eq!(chart.error, Json::Null, "{context}: no host error");
    if let Some(difference) = results_differ(reference, chart, bars) {
        panic!("{context}: {difference}");
    }
}

/// How a linked run stands to the interpreter's run of the same request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Agreement {
    /// Both finished, with the same results.
    Finished,
    /// Both stopped: on the same bar, at the same instruction, with the same
    /// error, and with the same results over the bars before it.
    Stopped,
    /// The interpreter stopped and the module handed the run back, for the
    /// interpreter to produce that stop.
    HandedBack,
}

/// How `chart` stands to the interpreter's run, or why it stands in none of the three
/// ways a linked run may: a run the interpreter finishes must finish, with
/// its results, and a run the interpreter stops must stop exactly as it does
/// or be handed back.
fn agreement(reference: &RunOutcome, chart: &ChartRun) -> Result<Agreement, String> {
    let bars = reference.bars_executed as usize;
    let Some(error) = reference.errors.first() else {
        if chart.status != status::OK || chart.error != Json::Null {
            return Err(format!(
                "the interpreter finishes; the module returns status {} at bar {} (error {}, host: {})",
                chart.status, chart.err_bar, chart.error, chart.mismatch
            ));
        }
        return results_differ(reference, chart, bars).map_or(Ok(Agreement::Finished), Err);
    };
    if matches!(
        chart.status,
        status::ABI_MISMATCH | status::HEAP_REROUTE | status::RUN_BUDGET_REROUTE
    ) {
        return Ok(Agreement::HandedBack);
    }
    // A stop of its own is the linked host's: status 5 and its error.
    if chart.status != pinewasm_vm::aot_host::vm_status::HOST_ERROR
        || chart.error != wire!(error)
        || Some(chart.err_bar) != error.bar_index
        || Some(chart.err_pc) != error.instruction_offset
    {
        return Err(format!(
            "the interpreter stops with {error:?}; the module returns status {} at bar {} pc {} with {}",
            chart.status, chart.err_bar, chart.err_pc, chart.error
        ));
    }
    results_differ(reference, chart, bars).map_or(Ok(Agreement::Stopped), Err)
}

/// [`agreement`], required.
fn assert_agrees(reference: &RunOutcome, chart: &ChartRun, context: &str) -> Agreement {
    agreement(reference, chart).unwrap_or_else(|why| panic!("{context}: {why}"))
}

#[test]
fn explicit_weeks_follow_the_host_on_a_linked_chart() {
    let program = compile_csil(
        r#"//@version=6
indicator("Weekly calendar")
plot(request.security(syminfo.tickerid, "1W", open, lookahead = barmerge.lookahead_on))
plot(time("1W"))
plot(timeframe.change("1W") ? 1 : 0)
plot(time_close("1W"))
"#,
    );
    let module = compile_chart_wasm_program(&program).expect("linked chart");
    let options = RunOptions::default();
    let monday = 20_458_i64; // 2026-01-05
    for session in [
        "1;1000-1500",
        "1;1000-1500:12345",
        "1;1000-1500:12345#20260105/2;1000-1500:23456",
    ] {
        let times: Vec<_> = (monday - 15..monday + 14)
            .filter(|day| {
                let offset = i64::from(!session.contains('#') || *day < monday);
                (day - monday + offset).rem_euclid(7) < 5
            })
            .flat_map(|day| (7..12).map(move |h| day * 86_400_000 + h * 3_600_000))
            .collect();
        let mut data = synthetic_data(times.len());
        data.time = times;
        data.timeframe = "60".into();
        data.syminfo.session_hours = session.into();
        data.syminfo.timezone = "Asia/Riyadh".into();
        let expected = run(&program, &data, &options);
        assert!(expected.errors.is_empty(), "{:?}", expected.errors);
        let actual = run_chart(&module, &program, &data, &options);
        assert_run_matches(&expected, &actual, data.time.len(), session);
    }
}

/// Compile `source` as a linked chart module and require it to match the
/// interpreter over each of `bar_counts` bars. Returns the module.
fn assert_source_matches(source: &str, options: &RunOptions, bar_counts: &[usize]) -> AotModule {
    let program = compile_csil(source);
    let module = compile_chart_wasm_program(&program)
        .unwrap_or_else(|error| panic!("linked chart compile: {error}\n{source}"));
    assert_eq!(imports_of(&module.wasm), Vec::<String>::new(), "{source}");
    pinewasm_aot::audit_standalone(&module.wasm).expect("the import-free audit accepts it");
    for &bars in bar_counts {
        let data = synthetic_data(bars);
        let reference = run(&program, &data, options);
        let chart = run_chart(&module, &program, &data, options);
        assert_run_matches(
            &reference,
            &chart,
            bars,
            &format!("{bars} bars of\n{source}"),
        );
    }
    module
}

#[test]
fn named_session_strings_match_the_interpreter() {
    let program = compile_csil(
        r#"//@version=6
indicator("Named session")
plot(syminfo.session == session.regular ? 1 : 0)
plot(syminfo.session == session.extended ? 1 : 0)
plot(ticker.new("X", "Y", syminfo.session) == ticker.new("X", "Y", "us_regular") ? 1 : 0)
plot(request.security("", "", syminfo.session == session.extended ? 1 : 0))
"#,
    );
    let module = compile_chart_wasm_program(&program).expect("linked chart compile");
    let loaded = Loaded::new(&module);
    let options = RunOptions::default();
    for session in ["regular", "extended", "us_regular", ""] {
        let mut data = synthetic_data(4);
        session.clone_into(&mut data.syminfo.session);
        let reference = run(&program, &data, &options);
        let chart = run_loaded(&loaded, &module, &program, &data, &options);
        assert_eq!(
            assert_agrees(&reference, &chart, session),
            Agreement::Finished
        );
    }
}

#[test]
fn integer_selections_match_in_linked_charts() {
    let source = r#"//@version=6
indicator("Integer selection")
b = 9007199254740992
a = array.from(b+1, b, b+1, int(na), b+2)
m = matrix.new<int>(1, 3, b+1)
m.set(0, 1, b+3)
plot(a.mode() - b)
plot(a.percentile_nearest_rank(50) - b)
plot(m.min() - b)
plot(matrix.max(m) - b)
plot(matrix.mode(m) - b)
plot(array.abs(array.from(-b-1, -b)).get(0)-b)
plot(array.range(a))
plot(matrix.trace(m) - b)
plot(a.min(2) - b)
plot(a.max() - b)
plot(array.sum(array.from(b, 1, -b)))
plot(array.sum(array.from(-9223372036854775807, -2)))
"#;
    assert_source_matches(source, &RunOptions::default(), &[1, 8]);
}

#[test]
fn full_width_array_sum_preserves_the_linked_host_sentinel_guard() {
    // The mode keeps the array on the checked host heap. A present
    // minimum cannot cross the result lane, so the loader must rerun it.
    let program = compile_csil(
        r#"//@version=6
indicator("Integer sum guard")
a = array.from(-9223372036854775807, -1)
plot(a.mode())
plot(a.sum() + 9223372036854775807)
"#,
    );
    let module = compile_chart_wasm_program(&program).expect("compiles");
    let options = RunOptions::default();
    let data = synthetic_data(1);
    let reference = run(&program, &data, &options);
    assert!(reference.errors.is_empty());
    assert_eq!(reference.plots[1].values[0], Value::Float(-1.0));
    let chart = run_chart(&module, &program, &data, &options);
    assert_eq!(chart.status, status::ABI_MISMATCH);
    assert_eq!(chart.err_bar, 0);
    assert!(chart.mismatch.to_string().contains("valid i64::MIN"));
}

#[test]
fn linked_charts_preserve_historical_collection_restrictions() {
    for (init, write) in [
        ("array.from(0)", "b.set(0, 7)"),
        ("map.new<int, int>()", "b.put(0, 7)"),
        ("matrix.new<int>(1, 1, 0)", "b.set(0, 0, 7)"),
    ] {
        let source = format!("//@version=6\nindicator(\"History\")\nvar a = {init}\nb = bar_index > 1 ? a[1] : a\n{write}\nplot(close)\n");
        let program = compile_csil(&source);
        let reference = run(&program, &synthetic_data(4), &RunOptions::default());
        assert_eq!(reference.errors.len(), 1, "{source}");
        assert!(reference.errors[0].message.contains("previous-bar ID"));
        assert_eq!(
            compile_chart_wasm_program(&program).unwrap_err(),
            AotError::UnsupportedOpcode("historical collection mutation".into()),
            "{source}"
        );
    }
    assert_source_matches(
        "indicator(\"Read\")\nvar a = array.from(0)\na.push(9)\nplot(bar_index > 0 ? a[1].size() : 0)\n",
        &RunOptions::default(),
        &[1, 9],
    );
}

#[test]
fn lower_tf_guard_matches_the_interpreter_on_eligible_ignored_and_stopped_bars() {
    let program = compile_csil(
        "//@version=6\nindicator(\"L\")\nignore=input.bool(true)\nxs=request.security_lower_tf(\"\", \"60\", close, ignore_invalid_timeframe=ignore or bar_index<2)\nplot(na(xs) ? -1 : xs.get(0))\n",
    );
    let module = compile_chart_wasm_program(&program).expect("linked chart compile");
    let loaded = Loaded::new(&module);
    let mut data = synthetic_data(4);
    data.security_lower_tf_data.insert(
        "security_lower_tf/syminfo.tickerid/60/Close".into(),
        vec![vec![7.0]; 4],
    );
    for (tf, flag, outcome) in [
        ("1D", false, Agreement::Finished),
        ("60", true, Agreement::Finished),
        ("15", true, Agreement::Finished),
        ("15", false, Agreement::Stopped),
    ] {
        data.timeframe = tf.into();
        let mut options = RunOptions::default();
        options.inputs.insert(0, InputValue::Bool(flag));
        let reference = run(&program, &data, &options);
        let chart = run_loaded(&loaded, &module, &program, &data, &options);
        assert_eq!(assert_agrees(&reference, &chart, tf), outcome);
        if outcome == Agreement::Stopped {
            assert_eq!(reference.errors[0].bar_index, Some(2));
        }
    }
}

#[test]
fn cftc_codes_match_the_interpreter() {
    let program = compile_csil(
        r#"//@version=6
indicator("CFTC code")
code = syminfo.cftc_code
other = request.security(bar_index == 1 ? "CBOT:ZW1!" : "CBOT:ZC1!", "", syminfo.cftc_code)
plot(na(code) ? 0 : 1)
plot(na(other) ? 0 : 1)
symbol = syminfo.tickerid
int passes = 0
for i = 0 to 1
    passes := passes * 10 + (na(request.security(symbol, "", syminfo.cftc_code)) ? 1 : 2)
    symbol := "CBOT:ZW1!"
plot(passes)
log.info(na(other) ? "none" : other)
"#,
    );
    let module = compile_chart_wasm_program(&program).expect("linked chart compile");
    let loaded = Loaded::new(&module);
    let options = RunOptions::default();
    for (code, plots) in [
        ("", [[0.0, 0.0, 0.0], [0.0, 0.0, 0.0], [11.0, 11.0, 11.0]]),
        (
            "002602",
            [[1.0, 1.0, 1.0], [1.0, 0.0, 1.0], [21.0, 21.0, 21.0]],
        ),
    ] {
        let mut data = synthetic_data(3);
        data.syminfo.prefix = "CBOT".to_string();
        data.syminfo.ticker = "ZC1!".to_string();
        data.syminfo.cftc_code = code.to_string();
        let reference = run(&program, &data, &options);
        let chart = run_loaded(&loaded, &module, &program, &data, &options);
        assert_eq!(assert_agrees(&reference, &chart, code), Agreement::Finished);
        assert_eq!(chart.plots, plots, "{code}");
    }
}

#[test]
fn calendar_offsets_in_linked_charts_match_the_interpreter() {
    const DAY: i64 = 86_400_000;
    const MINUTE: i64 = 60_000;
    // 09:30 in New York, on the two sides of a daylight saving change.
    const FRIDAY: i64 = 1_709_908_200_000;
    const MONDAY: i64 = 1_710_163_800_000;
    let source = concat!(
        "//@version=6\nindicator(\"Calendar offsets\")\n",
        "plot(time(\"D\", bars_back = -1))\n",
        "plot(time(\"W\", timeframe_bars_back = -1))\n",
        "plot(time_close(\"M\", timeframe_bars_back = 1))\n",
        "plot(time_close(\"D\", timeframe_bars_back = -1))\n",
        "plot(time(\"D\", timeframe_bars_back = 1))\n",
    );
    let program = compile_csil(source);
    let module = compile_chart_wasm_program(&program).expect("linked module");
    let options = RunOptions::default();
    for days in [vec![FRIDAY], vec![FRIDAY, MONDAY]] {
        let mut data = synthetic_data(13 * days.len());
        data.time = days
            .iter()
            .flat_map(|&day| (0..13).map(move |i| day + i * 30 * MINUTE))
            .collect();
        data.syminfo.timezone = "America/New_York".into();
        data.syminfo.session_hours = "0930-1600:23456".into();
        data.timeframe = "30".into();
        let reference = run(&program, &data, &options);
        let chart = run_chart(&module, &program, &data, &options);
        assert_run_matches(&reference, &chart, data.bars(), "calendar offsets");
        assert_eq!(chart.plots[0][12], MONDAY as f64);
        assert_eq!(chart.plots[1][12], MONDAY as f64);
        assert_eq!(chart.plots[2][12], 1_709_240_400_000.0); // Feb 29, 16:00 EST
        assert_eq!(chart.plots[3][12], (MONDAY + 390 * MINUTE) as f64);
        if days.len() == 2 {
            assert_eq!(chart.plots[4][13], FRIDAY as f64);
        }
    }
    assert_eq!(MONDAY - FRIDAY, 3 * DAY - 60 * MINUTE);
}

#[test]
fn daily_bars_close_with_their_session_in_linked_charts() {
    const FRIDAY: i64 = 1_709_908_200_000; // March 8 at 09:30 EST
    const FRIDAY_CLOSE: i64 = 1_709_931_600_000;
    const MONDAY_CLOSE: i64 = 1_710_187_200_000; // March 11, 16:00 EDT
    let program = compile_csil(concat!(
        "//@version=6\nindicator(\"Daily bars\")\n",
        "plot(time_close)\n",
        "plot(timenow)\n",
        "plot(time_close(\"1D\"))\n",
        "plot(time_close(\"1D\", bars_back = -1))\n",
    ));
    let module = compile_chart_wasm_program(&program).expect("linked module");
    let options = RunOptions::default();
    // At the open, at local midnight and at 00:00 UTC.
    for open in [FRIDAY, 1_709_874_000_000, 1_709_856_000_000] {
        let mut data = synthetic_data(1);
        data.time = vec![open];
        data.timeframe = "1D".into();
        data.syminfo.timezone = "America/New_York".into();
        data.syminfo.session_hours = "0930-1600:23456".into();
        let reference = run(&program, &data, &options);
        let chart = run_chart(&module, &program, &data, &options);
        assert_run_matches(&reference, &chart, data.bars(), "daily bars");
        for plot in 0..3 {
            assert_eq!(chart.plots[plot][0], FRIDAY_CLOSE as f64);
        }
        assert_eq!(chart.plots[3][0], MONDAY_CLOSE as f64);
    }
}

#[test]
fn projected_monthly_bars_stay_in_their_quarter_in_linked_charts() {
    const MAY: i64 = 1_714_570_200_000; // May 1 at 09:30 EDT
    const JUNE: i64 = 1_717_421_400_000; // June 3 at 09:30 EDT
    let program = compile_csil(concat!(
        "//@version=6\nindicator(\"Monthly bars\")\n",
        "plot(time(\"3M\", bars_back = -1))\n",
        "plot(time_close(\"M\", bars_back = -1))\n",
        "plot(time_close(\"3M\", bars_back = -1))\n",
    ));
    let module = compile_chart_wasm_program(&program).expect("linked module");
    let options = RunOptions::default();
    for times in [vec![MAY], vec![MAY, JUNE]] {
        let mut data = synthetic_data(times.len());
        data.time = times;
        data.timeframe = "M".into();
        data.syminfo.timezone = "America/New_York".into();
        data.syminfo.session_hours = "0930-1600:23456".into();
        let reference = run(&program, &data, &options);
        let chart = run_chart(&module, &program, &data, &options);
        assert_run_matches(&reference, &chart, data.bars(), "June forecast");
        assert_eq!(chart.plots[0][0], MAY as f64);
        assert_eq!(chart.plots[1][0], 1_719_604_800_000.0); // June 28, 16:00 EDT
        assert_eq!(chart.plots[2][0], 1_719_604_800_000.0); // June 28, 16:00 EDT
    }
}

#[test]
fn calendar_offsets_name_the_calls_that_need_a_host() {
    use pinewasm_aot::{
        compile_standalone_wasm_program_explained, StandaloneWasmBuildConfig,
        StandaloneWasmModuleType, StandaloneWasmOptions,
    };
    for (name, tf, offset) in [
        ("time", "D", "bars_back = -1"),
        ("time", "60", "bars_back = -1"),
        ("time", "W", "timeframe_bars_back = 1"),
        ("time_close", "M", "timeframe_bars_back = -1"),
    ] {
        let source =
            format!("//@version=6\nindicator(\"Times\")\nplot({name}(\"{tf}\", {offset}))\n");
        let failure = compile_standalone_wasm_program_explained(
            &compile_csil(&source),
            &StandaloneWasmOptions {
                signal_plot: None,
                module_type: StandaloneWasmModuleType::Indicator,
            },
            &StandaloneWasmBuildConfig::default(),
        )
        .expect_err("offset needs the chart host");
        let refusal = failure.eligibility().expect("eligibility refusal");
        assert!(
            refusal.host_features().iter().any(|call| call == name),
            "{source} {refusal:?}"
        );
    }
}

#[test]
fn primary_non_finite_samples_reach_the_linked_host_without_rerouting() {
    let program = compile_csil(
        "//@version=6\nindicator(\"Primary samples\")\nlabel.new(bar_index, close, str.tostring(volume))\nplot(nz(open))\nplot(nz(high))\nplot(nz(low))\nplot(nz(close))\nplot(nz(volume))\n",
    );
    let module = compile_chart_wasm_program(&program).expect("compiles");
    let mut data = synthetic_data(6);
    let samples = vec![f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -0.0, 0.0, 1.25];
    data.open = samples.clone();
    data.high = samples.clone();
    data.low = samples.clone();
    data.close = samples.clone();
    data.volume = samples;
    let options = RunOptions::default();
    let reference = run(&program, &data, &options);
    let chart = run_chart(&module, &program, &data, &options);
    assert_run_matches(
        &reference,
        &chart,
        data.bars(),
        "non-finite primary samples",
    );
}

#[test]
fn linked_boolean_requests_match_the_interpreter() {
    assert_source_matches(
        r#"//@version=6
indicator("Requested booleans")
plot(request.security(syminfo.tickerid, "1W", close > open) ? 1 : 0)
plot(request.security(syminfo.tickerid, "1W", true) ? 1 : 0)
plot(request.security(syminfo.tickerid, "1W", close))
[up, last, delta] = request.security(syminfo.tickerid, "1W", [close > open, barstate.islast, close - open], barmerge.gaps_on)
plot(up ? 1 : not up ? -1 : 0)
plot(last or up[1] ? delta : 0)
"#,
        &RunOptions::default(),
        &[1, 40],
    );
}

/// A bool without data is false in a linked chart.
#[test]
fn linked_bools_without_data_are_false() {
    let program = compile_csil(
        r#"//@version=6
indicator("Missing bools")
show(bool b) => b ? 1 : not b ? 2 : 3
string s = close > 1e9 ? "a" : na
m = map.new<int, bool>()
a = matrix.new<bool>(1, 1, true)
a.add_row(1)
plot(show(ta.valuewhen(bar_index == 1, true, 0)))
plot(show(array.from(true).get(bar_index == 1 ? na : 0)))
plot(show(str.contains(s, "a")))
plot(show(m.get(bar_index)))
plot(show(a.get(1, 0)))
plot(show(request.security(syminfo.tickerid, "3D", close > 5, barmerge.gaps_on)))
"#,
    );
    let module = compile_chart_wasm_program(&program).expect("a linked chart");
    let mut data = synthetic_data(4);
    data.time = Vec::new();
    let options = RunOptions::default();
    let chart = run_chart(&module, &program, &data, &options);
    let reference = run(&program, &data, &options);
    assert_run_matches(&reference, &chart, 4, "missing bools");
    let expected = [
        [2.0, 1.0, 1.0, 1.0],
        [1.0, 2.0, 1.0, 1.0],
        [2.0; 4],
        [2.0; 4],
        [2.0; 4],
        // The last bar ends the data, and with it the second requested bar.
        [2.0, 2.0, 1.0, 1.0],
    ];
    for (plot, expected) in reference.plots.iter().zip(expected) {
        assert_eq!(plot.values, expected.map(Value::Float));
    }
}

#[test]
fn linked_object_elements_keep_their_handle_without_a_typed_consumer() {
    assert_source_matches(
        r#"//@version=6
indicator("Host values")
type T
    float value
objects = array.from(T.new(1.0), T.new(2.0))
unused = objects.get(0)
int n = 0
for item in objects
    n += 1
m = map.new<string, T>()
m.put("key", T.new(3.0))
unused_map = m.get("key")
plot(n + m.size())
"#,
        &RunOptions::default(),
        &[4],
    );
}

#[test]
fn typed_change_matches_in_linked_chart_and_requested_contexts() {
    let source = r#"//@version=6
indicator("Changes")
n = input.int(1, minval=1, maxval=10)
[d, changed] = request.security(syminfo.tickerid, "W", [ta.change(9007199254740992 + bar_index, n), ta.change(close > open, n)])
plot(d)
plot(changed ? 1 : 0)
plot(ta.change(bar_index, n))
plot(ta.change(close > open, n) ? 1 : 0)
"#;
    for n in [1, 3] {
        let options = RunOptions {
            inputs: std::collections::HashMap::from([(0, InputValue::Int(n))]),
            ..RunOptions::default()
        };
        assert_source_matches(source, &options, &[1, 50]);
    }
}

#[test]
fn typed_change_with_a_changing_length_matches_in_linked_charts() {
    let source = r#"//@version=6
indicator("Changing typed lags")
n = bar_index % 4 + 1
int x = bar_index % 9 == 5 ? na : 9007199254740992 + bar_index
[d, changed] = request.security(syminfo.tickerid, "W", [ta.change(9007199254740992 + bar_index, n), ta.change(close > open, n)])
plot(d)
plot(changed ? 1 : 0)
plot(ta.change(x, n))
plot(ta.change(bar_index / 2, n))
plot(ta.change(close > open, n) ? 1 : 0)
"#;
    assert_source_matches(source, &RunOptions::default(), &[1, 50]);
}

#[test]
fn color_fixnan_keeps_fractional_transparency_in_linked_chart_memory() {
    let source = r#"//@version=6
indicator("Color history")
color c = bar_index % 4 == 2 ? color.rgb(18, 52, 86, 35.5) : na
color saved = fixnan(c)
plot(color.t(saved))
plot(close, color=saved)
"#;
    assert_source_matches(source, &RunOptions::default(), &[1, 9]);
}

/// Rows of 0 to 4 lower-timeframe bars for each of `bars` chart bars.
fn data_with_rows(bars: usize) -> MarketData {
    let mut data = synthetic_data(bars);
    let mut from = 0;
    let lengths: Vec<usize> = (0..bars).map(|bar| (bar * 3 + 2) % 5).collect();
    for (price, add) in [
        ("Open", 0.0),
        ("High", 6.0),
        ("Low", -6.0),
        ("Close", 1.0),
        ("Volume", 50.0),
        ("Hl2", 200.0),
    ] {
        let rows = lengths.iter().map(|length| {
            let row = from..from + length;
            from += length;
            row.map(|at| (at * 7 % 13) as f64 + add).collect()
        });
        let key = format!("security_lower_tf/syminfo.tickerid/60/{price}");
        data.security_lower_tf_data.insert(key, rows.collect());
        from = 0;
    }
    data
}

/// Lower-timeframe expressions run on the module's host. An array of ints or bools has
/// elements of that type in the module too.
#[test]
fn lower_tf_programs_match_the_interpreter() {
    let header = "//@version=6\nindicator(\"Rows\")\nn = input.int(3)\nL(x) => request.security_lower_tf(syminfo.tickerid, \"60\", x)\nf(x) =>\n    var float total = 0.0\n    var a = array.new_float(0)\n    if close > open\n        a.push(x)\n    total += x\n    total + a.size()\n";
    let mut chosen = RunOptions::default();
    chosen.inputs.insert(0, InputValue::Int(2));
    for body in [
        "a = L(f(high))\nb = L(ta.atr(n) + hl2[1])\nplot(a.sum())\nplot(b.size() > 1 ? b.get(1) : na)\nplot(b.avg())\n",
        "[p, i, up] = request.security_lower_tf(syminfo.tickerid, \"60\", [ta.ema(close, n), bar_index, close > open])\nplot(p.sum())\nplot(i.sum())\nplot(i.size() > 0 ? i.get(0) / 2 : na)\nplot(up.size() > 0 and up.get(0) ? 1 : 0)\nplot(up.some() ? 1 : up.every() ? 2 : 3)\n",
        "i = L(bar_index)\ni.push(9)\ni.set(0, 4)\nint t = 0\nfor v in i\n    t += v\nplot(t)\nplot(i.last() % 4)\nplot(i.includes(9) ? 1 : 0)\nif bar_index % 5 == 0\n    label.new(bar_index, close, str.tostring(i.get(0)) + \"/\" + str.tostring(i.last()))\n",
        "up = L(close > 5)\nup.push(true)\nint t = 0\nfor v in up\n    t += v ? 1 : 0\nplot(t)\nplot(up.first() == up.last() ? 1 : 0)\nlabel.new(bar_index, close, str.tostring(up.get(0)))\n",
        "i = L(bar_index / 2)\nplot(i.sum())\nplot(i.size() > 0 ? i.max() - i.min() : na)\nplot(bar_index > 2 ? i[2].size() : 0)\nplot(bar_index > 2 and i[2].size() > 0 ? i[2].get(0) / 2 : 0)\nc = i.copy()\nc.push(1)\nplot(c.size() - i.size())\nplot(c.last())\n",
        "float y = 0\nif bar_index % 3 == 1\n    x = L(ta.cum(close))\n    y := x.size() > 0 ? x.last() : -1\nplot(y)\nvar kept = array.new_int()\nif bar_index % 4 == 0\n    kept := L(bar_index)\nplot(kept.size() > 0 ? kept.first() : -1)\n",
        "x = request.security_lower_tf(syminfo.tickerid, \"1W\", close * 2, ignore_invalid_timeframe = true)\nplot(na(x) ? 1 : 0)\nown = array.from(bar_index, 2)\nown.push(3)\nplot(own.sum())\n",
    ] {
        let program = compile_csil(&format!("{header}{body}"));
        let module = compile_chart_wasm_program(&program)
            .unwrap_or_else(|error| panic!("{error}\n{body}"));
        for options in [&RunOptions::default(), &chosen] {
            for bars in [1, 2, 40, 133] {
                let data = data_with_rows(bars);
                let reference = run(&program, &data, options);
                assert!(reference.errors.is_empty(), "{:?}\n{body}", reference.errors);
                let chart = run_chart(&module, &program, &data, options);
                assert_run_matches(&reference, &chart, bars, body);
            }
        }
    }
}

/// The check of a symbol that the run works out is ordinary code, so a module gives the
/// same values, stops on the same bar and spends the same.
#[test]
fn a_lower_tf_symbol_from_the_run_matches_the_interpreter() {
    let mut data = data_with_rows(40);
    data.syminfo.ticker = "AAPL".into();
    data.syminfo.prefix = "NASDAQ".into();
    data.syminfo.tickerid = "NASDAQ:AAPL".into();
    let header = "//@version=6\nindicator(\"Symbols\")\ns = input.symbol(\"\")\nL(p, x) => request.security_lower_tf(p, \"60\", x)\n";
    for request in [
        "x = L(@, close)\n",
        "x = L(@, ta.ema(high, 3))\n",
        "[x, y] = request.security_lower_tf(@, \"60\", [close, high - close])\nplot(y.sum())\n",
        "x = request.security_lower_tf(@, \"60\", close, calc_bars_count = 9)\n",
        "x = request.security_lower_tf(@, \"15\", close, ignore_invalid_timeframe = true)\n",
    ] {
        for (symbol, changes) in [("s", false), ("bar_index == 25 ? \"NYSE:IBM\" : s", true)] {
            let request = request.replace('@', symbol);
            let program = compile_csil(&format!("{header}{request}plot(x.sum())\n"));
            let module = compile_chart_wasm_program(&program)
                .unwrap_or_else(|error| panic!("{error}\n{request}"));
            for (input, stop) in [
                ("", changes.then_some(25)),
                ("AAPL", changes.then_some(25)),
                ("NASDAQ:AAPL", changes.then_some(25)),
                ("NYSE:IBM", Some(0)),
            ] {
                let mut options = RunOptions::default();
                let value = InputValue::String(input.into());
                options.inputs.insert(0, value);
                let reference = run(&program, &data, &options);
                let chart = run_chart(&module, &program, &data, &options);
                let context = format!("{input:?} in {request}");
                assert_eq!(
                    reference.errors.first().map(|error| error.bar_index),
                    stop.map(Some),
                    "{context}: {:?}",
                    reference.errors
                );
                if stop.is_some() {
                    let message = &reference.errors[0].message;
                    assert!(message.ends_with("not `NYSE:IBM`"), "{message}");
                    let agreed = assert_agrees(&reference, &chart, &context);
                    assert_eq!(agreed, Agreement::Stopped, "{context}");
                } else {
                    assert_run_matches(&reference, &chart, 40, &context);
                }
            }
        }
    }
}

/// Uneven rows, an error of the program and every limit stop the module where they stop
/// the interpreter.
#[test]
fn lower_tf_program_failures_match_the_interpreter() {
    let program = |expression: &str| {
        compile_csil(&format!("//@version=6\nindicator(\"Rows\")\nf() =>\n    if bar_index == 9\n        runtime.error(\"nine\")\n    close * 2\nfloat y = 0\nif bar_index >= 2\n    x = request.security_lower_tf(syminfo.tickerid, \"60\", {expression})\n    y := x.size()\nplot(y)\n"))
    };
    let mut data = data_with_rows(30);
    for (expression, message) in [
        ("f()", "bar 9: nine"),
        ("close - high", "needs the same number of values"),
        ("9007199254740986 + bar_index", "cannot give an int of 2^53"),
    ] {
        if expression.contains("high") {
            let key = "security_lower_tf/syminfo.tickerid/60/High";
            let rows = data.security_lower_tf_data.get_mut(key).expect("rows");
            rows[20].push(1.0);
        }
        let program = program(expression);
        let module = compile_chart_wasm_program(&program).expect("compiles");
        let options = RunOptions::default();
        let reference = run(&program, &data, &options);
        assert!(
            reference.errors[0].message.contains(message),
            "{:?}",
            reference.errors
        );
        let chart = run_chart(&module, &program, &data, &options);
        assert_eq!(
            assert_agrees(&reference, &chart, expression),
            Agreement::Stopped
        );
    }
    let program = program("ta.ema(close, 3)");
    let module = compile_chart_wasm_program(&program).expect("compiles");
    let (mut finished, mut stopped) = (0, 0);
    let mut check = |options: &RunOptions| {
        let reference = run(&program, &data, options);
        let chart = run_chart(&module, &program, &data, options);
        match assert_agrees(&reference, &chart, &format!("{options:?}")) {
            Agreement::Finished => finished += 1,
            Agreement::Stopped | Agreement::HandedBack => stopped += 1,
        }
    };
    for limit in (1..1_500).step_by(13) {
        check(&RunOptions {
            max_instructions_per_bar: limit,
            ..RunOptions::default()
        });
        check(&RunOptions {
            max_collection_elements: limit as usize,
            ..RunOptions::default()
        });
    }
    assert!(finished > 20 && stopped > 20, "{finished} and {stopped}");
}

/// The module without a host names the function.
#[test]
fn a_standalone_module_refuses_lower_tf_programs_by_name() {
    use pinewasm_aot::{
        compile_standalone_wasm_program_explained, StandaloneWasmBuildConfig,
        StandaloneWasmModuleType, StandaloneWasmOptions,
    };
    for (symbol, expression) in [
        ("syminfo.tickerid", "close * 2"),
        ("syminfo.tickerid", "bar_index"),
        ("syminfo.tickerid", "close > open"),
        ("syminfo.tickerid", "close"),
        ("input.symbol(\"\")", "close"),
        ("input.symbol(\"\")", "close * 2"),
        ("input.symbol(\"\")", "close, calc_bars_count = 9"),
    ] {
        let source = format!("//@version=6\nindicator(\"Rows\")\nx = request.security_lower_tf({symbol}, \"1\", {expression})\nplot(x.size())\n");
        let failure = compile_standalone_wasm_program_explained(
            &compile_csil(&source),
            &StandaloneWasmOptions {
                signal_plot: None,
                module_type: StandaloneWasmModuleType::Indicator,
            },
            &StandaloneWasmBuildConfig::default(),
        )
        .expect_err("the rows need a host");
        let refusal = failure.eligibility().expect("eligibility refusal");
        let features: Vec<&str> = refusal.host_features().iter().map(AsRef::as_ref).collect();
        assert!(
            features.contains(&"request.security_lower_tf"),
            "{source} {features:?}"
        );
    }
}

/// Requested expressions that run as programs of their own: the module asks its
/// host for each, so both engines give the same values and spend the same.
#[test]
fn request_programs_match_the_interpreter() {
    let functions = "//@version=6\nindicator(\"Programs\")\nn = input.int(3)\nf(x) =>\n    var float total = 0.0\n    var a = array.new_float(0)\n    if close > open\n        a.push(x)\n    total += x\n    total + a.size()\ng() =>\n    var int rises = 0\n    if close > open\n        rises += 1\n    [rises, rises / 2, close > open]\nr(x, tf) => request.security(syminfo.tickerid, tf, x)\n";
    let sources = [
        format!("{functions}plot(request.security(syminfo.tickerid, \"W\", f(high)))\nplot(request.security(syminfo.tickerid, \"W\", f(high), barmerge.gaps_on))\nplot(request.security(syminfo.tickerid, \"2W\", f(low), lookahead = barmerge.lookahead_on))\nplot(request.security(syminfo.tickerid, timeframe.period, f(close)[1]))\nplot(f(close))\n"),
        format!("{functions}[rises, half, up] = request.security(syminfo.tickerid, \"W\", g())\nplot(rises)\nplot(half)\nplot(up ? 1 : 0)\nplot(half * 2 + rises)\nplot(nz(close[nz(half)]))\nplot(up and half > 1 ? half : rises)\n"),
        format!("{functions}plot(request.security(syminfo.tickerid, \"W\", ta.highest(high, n)))\nplot(request.security(syminfo.tickerid, \"W\", math.round(close * 10) / 10))\nplot(request.security(syminfo.tickerid, \"M\", nz(ta.stdev(close, 2))))\nif close > open\n    label.new(bar_index, request.security(syminfo.tickerid, \"W\", math.max(close, open)), str.tostring(request.security(syminfo.tickerid, \"W\", math.max(close, open))))\n"),
        // The bar state and the calendar of a request, what a condition
        // changes, a guarded length and a constant.
        format!("{functions}var kept = array.from(1.0, 2.0, 3.0)\nstate() =>\n    var int history = 0\n    history += barstate.ishistory ? 1 : 0\n    history * 1000 + (barstate.isrealtime ? 100 : 0) + (barstate.islast ? 10 : 0) + (barstate.isnew ? 1 : 0)\nfloat size = na\nif kept.pop() > 0\n    kept.push(1)\n    size := request.security(syminfo.tickerid, \"W\", kept.size() + kept.sum())\nplot(size)\nplot(request.security(syminfo.tickerid, \"W\", state(), lookahead = barmerge.lookahead_on))\nplot(request.security(syminfo.tickerid, \"W\", timenow - time(\"M\"), lookahead = barmerge.lookahead_on))\nplot(request.security(syminfo.tickerid, \"W\", n > 2 ? ta.sma(close, n * 2 - 1) : close))\nplot(request.security(syminfo.tickerid, \"W\", 7))\n"),
        // Pivot levels, whose array counts toward the script's elements where no other
        // instruction of the request makes one.
        format!("{functions}var own = array.new_float(5, 1.0)\nown.set(0, close)\nlevels(kind, grows) =>\n    p = ta.pivot_point_levels(kind, bar_index % 3 == 0, grows)\n    [p.get(0), p.get(1), p.size()]\nplot(request.security(syminfo.tickerid, \"W\", ta.pivot_point_levels(\"DM\", timeframe.change(\"M\")).get(0)))\n[a, b, c] = request.security(syminfo.tickerid, \"W\", levels(\"Woodie\", false))\nplot(a)\nplot(b)\nplot(c)\n[d, e, h] = request.security(syminfo.tickerid, \"W\", levels(\"Traditional\", true), lookahead = barmerge.lookahead_on)\nplot(d)\nplot(e)\nplot(h)\nplot(request.security(syminfo.tickerid, \"W\", na(ta.pivot_point_levels(\"DM\", close > open)) ? 1 : 2) + own.sum())\n"),
        // Lengths that a tree would keep at the default: one that the requested
        // code reads, and one that sizes a window there.
        format!("{functions}plot(request.security(syminfo.tickerid, \"W\", ta.rsi(close, (n + 5) / 2)))\nplot(request.security(syminfo.tickerid, \"W\", ta.stdev(close, (n + 5) / 2)))\nplot(request.security(syminfo.tickerid, \"W\", f(ta.sma(close, (n + 5) / 2))))\n"),
    ];
    // Text tells a whole int from a float, so a possible fraction written as
    // text stays on the interpreter, like any other `int / int`.
    let text = "label.new(bar_index, close, str.tostring(request.security(syminfo.tickerid, \"W\", bar_index / 2)))\n";
    let error = compile_chart_wasm_program(&compile_csil(&format!("{functions}{text}")))
        .expect_err("a quotient as text");
    assert_eq!(error.to_string(), "unsupported opcode for AOT: PineIntDiv");
    let mut chosen = RunOptions::default();
    chosen.inputs.insert(0, pinewasm_hir::InputValue::Int(2));
    for source in &sources {
        for options in [&RunOptions::default(), &chosen] {
            assert_source_matches(source, options, &[1, 2, 40, 133]);
        }
    }
}

/// A module hands the count of a request to its host, which keeps the first one for an
/// expression from one bar to the next.
#[test]
fn counted_requests_match_the_interpreter() {
    let header = "//@version=6\nindicator(\"Counts\")\nn = input.int(3)\nf(x) =>\n    var float total = 0.0\n    total += x\n    total\nr(x, bars) => request.security(syminfo.tickerid, \"W\", x, calc_bars_count = bars)\nl(x, bars) => request.security_lower_tf(syminfo.tickerid, \"60\", x, calc_bars_count = bars)\n";
    let mut chosen = RunOptions::default();
    chosen.inputs.insert(0, InputValue::Int(2));
    let mut all = RunOptions::default();
    all.inputs.insert(0, InputValue::Int(0));
    for body in [
        "plot(r(close, n))\nplot(r(close, 1))\nplot(r(close, 0))\nplot(r(f(high), n * 2))\nplot(r(bar_index, 7 / 2))\n",
        "[c, i, up] = request.security(syminfo.tickerid, \"W\", [close, bar_index, close > open], barmerge.gaps_off, barmerge.lookahead_on, calc_bars_count = n + 1)\nplot(c)\nplot(i)\nplot(up ? 1 : 0)\n",
        "x = l(close, n * 5)\ny = l(f(close), 20)\nz = l(bar_index, n)\nplot(x.sum())\nplot(x.size())\nplot(y.sum())\nplot(z.size() > 0 ? z.last() : -1)\n",
        "float x = 0\nif bar_index % 3 == 1\n    x := nz(r(close, 2))\nplot(x)\nplot(r(close, 5))\nfor i = 0 to 2\n    x += nz(r(high, n))\nplot(x)\n",
        "int bars = timeframe.isdaily ? n / 2 : 9\nplot(r(bar_index / 2, bars))\n",
    ] {
        let program = compile_csil(&format!("{header}{body}"));
        let module = compile_chart_wasm_program(&program)
            .unwrap_or_else(|error| panic!("{error}\n{body}"));
        for options in [&RunOptions::default(), &chosen, &all] {
            for bars in [1, 2, 40, 133] {
                let data = data_with_rows(bars);
                let reference = run(&program, &data, options);
                assert!(reference.errors.is_empty(), "{:?}\n{body}", reference.errors);
                let chart = run_chart(&module, &program, &data, options);
                assert_run_matches(&reference, &chart, bars, body);
            }
        }
    }
    // A negative count stops both on the bar that reads the request.
    let program = compile_csil(&format!(
        "{header}float x = 0\nif bar_index > 6\n    x := r(close, n)\nplot(x)\n"
    ));
    let module = compile_chart_wasm_program(&program).expect("compiles");
    let mut negative = RunOptions::default();
    negative.inputs.insert(0, InputValue::Int(-4));
    let data = synthetic_data(30);
    let reference = run(&program, &data, &negative);
    assert_eq!(reference.errors[0].bar_index, Some(7));
    let chart = run_chart(&module, &program, &data, &negative);
    assert_eq!(
        assert_agrees(&reference, &chart, "a negative count"),
        Agreement::Stopped
    );
}

/// An error of a request program, and every limit it spends, stop a linked
/// module on the same bar and with the same report as the interpreter, or hand
/// the run back to it.
#[test]
fn request_program_failures_match_the_interpreter() {
    let source = |bar: &str| {
        format!("//@version=6\nindicator(\"Failures\")\nf() =>\n    var a = array.new_float(0)\n    a.push(close)\n    if bar_index == {bar}\n        runtime.error(\"three\")\n    a.size()\nfloat x = 0\nif bar_index >= 5\n    x := request.security(syminfo.tickerid, \"W\", f())\nplot(x)\n")
    };
    let data = synthetic_data(60);
    let check = |program: &CsilProgram, module: &AotModule, options: &RunOptions| {
        let reference = run(program, &data, options);
        let chart = run_chart(module, program, &data, options);
        agreement(&reference, &chart).unwrap_or_else(|why| panic!("{options:?}: {why}"))
    };
    let program = compile_csil(&source("3"));
    let module = compile_chart_wasm_program(&program).expect("compiles");
    assert_eq!(
        check(&program, &module, &RunOptions::default()),
        Agreement::Stopped
    );
    // The error names the script's input by its own number, and one about an int that
    // travels as a float stops the module on the bar that reads it.
    let mut chosen = RunOptions::default();
    chosen.inputs.insert(1, pinewasm_hir::InputValue::Int(0));
    for (requested, message) in [
        (
            "nz(ta.sma(close, slow))",
            "input 1 is outside the legal TA parameter range",
        ),
        (
            "nz(ta.wma(close, slow * 2))",
            "calculated length from inputs {1} is outside",
        ),
        (
            "bar_index > 2 ? ta.ema(close, slow) : close",
            "input 1 is outside the legal TA parameter range",
        ),
        (
            "9007199254740990 + bar_index",
            "cannot give an int of 2^53 or more",
        ),
        (
            "ta.pivot_point_levels(\"Woodie\", close > open, bar_index == 2).get(0)",
            "bar 2: ta.pivot_point_levels cannot use developing=true with Woodie pivots",
        ),
    ] {
        let program = compile_csil(&format!("//@version=6\nindicator(\"Failures\")\nfast = input.int(3)\nslow = input.int(5)\nplot(ta.sma(close, fast))\nplot(request.security(syminfo.tickerid, \"W\", {requested}))\n"));
        let module = compile_chart_wasm_program(&program).expect("compiles");
        assert_eq!(check(&program, &module, &chosen), Agreement::Stopped);
        let error = &run(&program, &data, &chosen).errors[0];
        assert!(error.message.contains(message), "{}", error.message);
    }
    let program = compile_csil(&source("-1"));
    let module = compile_chart_wasm_program(&program).expect("compiles");
    assert_eq!(
        check(&program, &module, &RunOptions::default()),
        Agreement::Finished
    );
    let mut finished = 0;
    let limits = |set: &dyn Fn(&mut RunOptions, u64)| {
        let mut stopped = 0;
        for limit in (1..400).chain((400..4_000).step_by(45)) {
            let mut options = RunOptions::default();
            set(&mut options, limit);
            match check(&program, &module, &options) {
                Agreement::Finished => finished += 1,
                Agreement::Stopped | Agreement::HandedBack => stopped += 1,
            }
        }
        assert!(stopped > 5, "{stopped}");
    };
    let mut limits = limits;
    limits(&|options, limit| options.max_instructions_per_bar = limit);
    limits(&|options, limit| options.max_collection_elements = limit as usize);
    assert!(finished > 100, "{finished}");
    // The collections of the script and of the request count toward one limit, also
    // where the module could keep the script's own.
    let shared = compile_csil("//@version=6\nindicator(\"Shared\")\nf() =>\n    a = array.new_float(50, close)\n    a.sum()\nvar own = array.new_float(80, 1.0)\nown.set(0, close)\nplot(request.security(syminfo.tickerid, \"W\", f()))\nplot(own.sum())\n");
    let linked = compile_chart_wasm_program(&shared).expect("compiles");
    let mut stopped = 0;
    for limit in 40..400 {
        let options = RunOptions {
            max_collection_elements: limit,
            ..RunOptions::default()
        };
        stopped += usize::from(check(&shared, &linked, &options) != Agreement::Finished);
    }
    assert!((90..360).contains(&stopped), "{stopped}");
    // So do the levels of a requested pivot, with no other array in the request.
    let shared = compile_csil("//@version=6\nindicator(\"Shared\")\nvar own = array.new_float(80, 1.0)\nown.set(0, close)\nplot(request.security(syminfo.tickerid, \"W\", na(ta.pivot_point_levels(\"DM\", close > open)) ? 1 : 2))\nplot(own.sum())\n");
    let linked = compile_chart_wasm_program(&shared).expect("compiles");
    let mut agreed = Vec::new();
    for limit in 60..300 {
        let options = RunOptions {
            max_collection_elements: limit,
            ..RunOptions::default()
        };
        agreed.push(check(&shared, &linked, &options) == Agreement::Finished);
    }
    assert!(agreed.contains(&true) && agreed[..31].iter().all(|finished| !finished));
    // Once less is left of the run's budget than of the bar's, the module hands
    // the run back at its first host site, whether or not the interpreter
    // would finish (docs/aot.md §6). The request is that site.
    let options = RunOptions {
        max_instructions_per_run: 4_000,
        ..RunOptions::default()
    };
    assert!(options.max_instructions_per_bar > options.max_instructions_per_run);
    assert!(run(&program, &data, &options).errors.is_empty());
    let chart = run_chart(&module, &program, &data, &options);
    assert_eq!(
        (chart.status, chart.err_bar),
        (status::RUN_BUDGET_REROUTE, 5)
    );
}

#[test]
fn this_compiler_links_the_chart_runtime() {
    assert!(chart_runtime_linked());
}

/// The module's whole surface: nothing imported, and exactly the exports a
/// loader uses.
#[test]
fn a_linked_chart_module_imports_nothing_and_exports_its_loader_surface() {
    let program = compile_csil(
        "//@version=6\nindicator(\"Surface\")\nlabel.new(bar_index, close, str.tostring(close))\nplot(close)\n",
    );
    let module = compile_chart_wasm_program(&program).expect("compiles");
    assert_eq!(imports_of(&module.wasm), Vec::<String>::new());
    pinewasm_aot::audit_standalone(&module.wasm).expect("the import-free audit accepts it");
    assert!(!module.layout.imports_vm && !module.layout.imports_interpreter);
    assert!(module.layout.links_runtime);
    assert!(
        !module.layout.host_sites.is_empty(),
        "the label is a host site"
    );
    let mut exports = Vec::new();
    for payload in wasmparser::Parser::new(0).parse_all(&module.wasm) {
        if let wasmparser::Payload::ExportSection(reader) = payload.unwrap() {
            for export in reader {
                exports.push(export.unwrap().name.to_string());
            }
        }
    }
    exports.sort();
    assert_eq!(
        exports,
        [
            "chartAlloc",
            "chartCommand",
            "chartInit",
            "memory",
            "prepare",
            "run"
        ]
    );
    // The same program, compiled for an imported host, imports `host.vm`.
    let imported = compile_program(&program).expect("compiles");
    assert_eq!(imports_of(&imported.wasm), ["host.vm"]);
}

/// Every instruction class a chart module leaves to its host, run by the
/// linked one: text, drawings, tables, logs, alerts and requests.
#[test]
fn hosted_instructions_match_the_interpreter() {
    let options = RunOptions::default();
    for body in [
        "label.new(bar_index, high, str.tostring(close, \"#.00\") + \" @ \" + str.tostring(bar_index))\nplot(close)\n",
        "var line l = na\nif bar_index % 5 == 0\n    l := line.new(bar_index - 1, low, bar_index, high, color=color.red, width=2)\nplot(na(l) ? 0 : 1)\n",
        "var box b = box.new(0, 110, 3, 90, text=\"zone\")\nif bar_index % 7 == 0\n    box.set_right(b, bar_index)\nplot(box.get_right(b))\n",
        // Getters on an `na` id read `na` until the drawing exists, then its
        // fields, natively and in the interpreter alike.
        "var line l = na\nvar label lb = na\nvar box bx = na\nvar linefill lf = na\nif bar_index == 6\n    l := line.new(0, low, bar_index, high)\n    lb := label.new(bar_index, high, \"t\")\nplot(line.get_x1(l))\nplot(line.get_price(l, bar_index))\nplot(label.get_y(lb))\nplot(box.get_top(bx))\nplot(na(linefill.get_line1(lf)) ? 1 : 0)\nplot(line.get_y2(na))\n",
        // `delete` on a bare `na` id does nothing.
        "line.new(bar_index, low, bar_index + 1, high)\nline.delete(na)\nlabel.delete(na)\nbox.delete(na)\nlinefill.delete(na)\npolyline.delete(close > open ? na : na)\nplot(close)\n",
        "var table t = table.new(position.top_right, 2, 2)\nif barstate.islast\n    table.cell(t, 0, 0, \"close\")\n    table.cell(t, 1, 0, str.tostring(close))\nplot(close)\n",
        "if bar_index % 4 == 0\n    log.info(\"bar {0} close {1}\", bar_index, close)\nif bar_index % 9 == 0\n    log.warning(\"nine\")\nplot(close)\n",
        "if ta.crossover(close, ta.sma(close, 5))\n    alert(\"up \" + str.tostring(close), alert.freq_once_per_bar)\nalertcondition(close > open, \"Green\", \"green bar\")\nplot(close)\n",
        "s = syminfo.ticker + \":\" + timeframe.period\nplot(str.length(s))\n",
        "a = array.new_string(0)\narray.push(a, str.tostring(bar_index % 3))\narray.push(a, \"x\")\nplot(array.size(a) + (array.get(a, 0) == \"1\" ? 10 : 0))\n",
        "m = map.new<string, float>()\nmap.put(m, \"c\", close)\nmap.put(m, \"o\", open)\nplot(map.get(m, \"c\") - map.get(m, \"o\"))\n",
        "plot(request.security(syminfo.tickerid, \"D\", close))\n",
    ] {
        let source = format!("//@version=6\nindicator(\"Hosted\", overlay=true)\n{body}");
        assert_source_matches(&source, &options, &[0, 1, 37]);
    }
}

/// `line.get_price` stops a linked module as it stops the interpreter when the
/// line has bar times, and gives the price for a line with bar indices.
#[test]
fn the_price_of_a_line_with_bar_times_stops_a_linked_module() {
    for (body, stop) in [
        ("var l = line.new(0, 1.0, 10, 11.0)\nif bar_index == 5\n    l.set_xloc(time, time + 1000, xloc.bar_time)\nplot(l.get_price(bar_index))\n", Some(5)),
        ("l = line.new(time, low, time + 1000, high, xloc = xloc.bar_time)\nplot(close)\nplot(line.get_price(l, bar_index))\n", Some(0)),
        ("l = line.new(time, low, time + 1000, high, xloc = xloc.bar_time)\nl.delete()\nplot(l.get_price(bar_index))\n", None),
        ("var l = line.new(0, 1.0, 10, 11.0)\nplot(l.copy().get_price(bar_index))\n", None),
    ] {
        let source = format!("//@version=6\nindicator(\"Price\", overlay=true)\n{body}");
        let program = compile_csil(&source);
        let module = compile_chart_wasm_program(&program).expect("compiles");
        let data = synthetic_data(37);
        let options = RunOptions::default();
        let reference = run(&program, &data, &options);
        let chart = run_chart(&module, &program, &data, &options);
        let expected = if stop.is_some() {
            Agreement::Stopped
        } else {
            Agreement::Finished
        };
        assert_eq!(assert_agrees(&reference, &chart, body), expected, "{body}");
        assert_eq!(reference.errors.first().and_then(|e| e.bar_index), stop, "{body}");
    }
}

#[test]
fn array_insertion_uses_the_full_index_in_the_linked_host() {
    let options = RunOptions::default();
    assert_source_matches(
        "//@version=6\nindicator('Insert')\na = array.from(1, 2, 3)\na.insert(-(bar_index % 3) - 1, 7)\nplot(a.indexof(7))\n",
        &options,
        &[0, 1, 4],
    );
    // Each invalid index would name a valid element if truncated to 32 bits.
    for index in ["4294967296", "4294967297", "-4294967297"] {
        let source = format!(
            "//@version=6\nindicator('Wide')\na = array.from(1, 2, 3)\narray.insert(a, bar_index == 0 ? -1 : {index}, 7)\nplot(a.size())\n"
        );
        let program = compile_csil(&source);
        let module = compile_chart_wasm_program(&program).expect("linked array operations");
        let data = synthetic_data(3);
        let reference = run(&program, &data, &options);
        assert_eq!(reference.errors[0].bar_index, Some(1));
        assert!(reference.errors[0].message.contains(index));
        let chart = run_chart(&module, &program, &data, &options);
        assert_agrees(&reference, &chart, &source);
    }
}

/// One linked module, run with several run seeds: the request brings the seed
/// to the VM in the module. The literals are the first draws of each seed,
/// calculated outside of the VM.
#[test]
fn a_linked_chart_draws_from_the_run_seed() {
    let program = compile_csil(
        "//@version=6\nindicator(\"Run seed\")\nplot(math.random())\nplot(math.random(0, 1, 7))\n",
    );
    let module = compile_chart_wasm_program(&program).expect("compiles");
    assert!(imports_of(&module.wasm).is_empty());
    let data = synthetic_data(2);
    for (random_seed, draws) in [
        (None, [0.9843323055455528, 0.8873841623658728]),
        (Some(-7), [0.4223342175278125, 0.4786370309856862]),
        (Some(-7), [0.4223342175278125, 0.4786370309856862]),
        (Some(i64::MIN), [0.2817192454992108, 0.7673286331466349]),
        (
            Some(9_007_199_254_740_993),
            [0.02094845469691875, 0.7108737905568498],
        ),
    ] {
        let options = RunOptions {
            random_seed,
            ..RunOptions::default()
        };
        let chart = run_chart(&module, &program, &data, &options);
        assert_eq!(
            chart.plots,
            [
                draws.to_vec(),
                vec![0.3898297483912715, 0.01678829452815611]
            ],
            "run seed {random_seed:?}"
        );
        let reference = run(&program, &data, &options);
        assert_run_matches(&reference, &chart, 2, &format!("run seed {random_seed:?}"));
    }
}

/// The request brings the run's clock to the VM in a linked module.
#[test]
fn a_linked_chart_reads_the_run_clock() {
    let program = compile_csil(
        "//@version=6\nindicator(\"Run clock\")\nf() =>\n    var int kept = 0\n    kept := timenow\n    kept\nplot(timenow)\nplot(year(timenow, \"UTC\"))\nplot(request.security(syminfo.tickerid, \"W\", f(), lookahead = barmerge.lookahead_on))\nplot(timenow[1])\n",
    );
    let module = compile_chart_wasm_program(&program).expect("compiles");
    assert!(imports_of(&module.wasm).is_empty());
    let data = synthetic_data(9);
    let close = data.time_at(8) + 86_400_000;
    for (time_now, value) in [
        (Some(1_700_000_000_123), 1_700_000_000_123),
        (Some(-86_400_000), -86_400_000),
        (None, close),
    ] {
        let options = RunOptions {
            time_now,
            ..RunOptions::default()
        };
        let chart = run_chart(&module, &program, &data, &options);
        for plot in [0, 2] {
            assert_eq!(chart.plots[plot], [value as f64; 9], "{time_now:?}");
        }
        let reference = run(&program, &data, &options);
        assert_run_matches(&reference, &chart, 9, &format!("run clock {time_now:?}"));
    }
}

/// One linked module, run with two choices of its inputs: each run resolves the
/// timeframe and the host symbol its own inputs select.
#[test]
fn input_driven_requests_match_the_interpreter_on_each_run() {
    let program = compile_csil(
        "//@version=6\nindicator(\"Requests\")\nfirst = input.bool(true)\nsymbol = first ? \"NASDAQ:AAPL\" : \"NASDAQ:MSFT\"\ntf = first ? \"1W\" : \"1M\"\nplot(request.security(syminfo.tickerid, tf, close))\nplot(request.security(syminfo.tickerid, tf, close - open))\nplot(request.security(symbol, tf, close))\n",
    );
    let module = compile_chart_wasm_program(&program).expect("compiles");
    let mut data = synthetic_data(37);
    let lane = |sign: f64| (0..37).map(|bar| sign * f64::from(bar)).collect::<Vec<_>>();
    data.request_data
        .insert("security/NASDAQ:AAPL/1W/close".into(), lane(1.0));
    data.request_data
        .insert("security/NASDAQ:MSFT/1M/close".into(), lane(-1.0));
    for (first, sign) in [(true, 1.0), (false, -1.0), (true, 1.0)] {
        let mut options = RunOptions::default();
        options.inputs.insert(0, InputValue::Bool(first));
        let reference = run(&program, &data, &options);
        let host: Vec<Value> = lane(sign).into_iter().map(Value::Float).collect();
        assert_eq!(reference.plots[2].values, host, "first = {first}");
        let chart = run_chart(&module, &program, &data, &options);
        assert_run_matches(&reference, &chart, data.bars(), &format!("first = {first}"));
    }
}

/// One linked module, whose requests name a currency. Each run decides whether that is
/// the chart's own on the chart's own symbol.
#[test]
fn requests_in_a_currency_match_the_interpreter_on_each_run() {
    let program = compile_csil(
        "//@version=6\nindicator(\"Currency\")\nplot(request.financial(syminfo.tickerid, \"F\", \"FQ\", currency = currency.EUR))\nplot(request.financial(\"X:Y\", \"F\", \"FQ\", currency = syminfo.currency))\nplot(request.financial(\"X:Y\", \"F\", \"FQ\", currency = currency.JPY))\n",
    );
    let module = compile_chart_wasm_program(&program).expect("compiles");
    let mut data = synthetic_data(37);
    let lane = |sign: f64| (0..37).map(|bar| sign * f64::from(bar)).collect::<Vec<_>>();
    for (name, sign) in [
        ("financial/X:Y/F/FQ", 1.0),
        ("currency/EUR/financial/X:Y/F/FQ", 2.0),
        ("currency/USD/financial/X:Y/F/FQ", 3.0),
        ("currency/EUR/financial/X:Z/F/FQ", 4.0),
    ] {
        data.request_data.insert(name.into(), lane(sign));
    }
    for (symbol, currency, signs) in [
        ("X:Y", "USD", [2.0, 1.0]),
        ("X:Y", "EUR", [1.0, 1.0]),
        ("X:Z", "USD", [4.0, 3.0]),
    ] {
        data.syminfo.tickerid = symbol.into();
        (data.syminfo.prefix, data.syminfo.ticker) = ("X".into(), symbol[2..].into());
        data.syminfo.currency = currency.into();
        let options = RunOptions::default();
        let reference = run(&program, &data, &options);
        for (plot, sign) in signs.into_iter().enumerate() {
            let host: Vec<Value> = lane(sign).into_iter().map(Value::Float).collect();
            assert_eq!(reference.plots[plot].values, host, "{symbol} {currency}");
        }
        assert_eq!(reference.plots[2].values, vec![Value::Na; 37]);
        let chart = run_chart(&module, &program, &data, &options);
        assert_run_matches(&reference, &chart, data.bars(), symbol);
    }
    // A chart without a currency stops both.
    data.syminfo.currency.clear();
    let reference = run(&program, &data, &RunOptions::default());
    let chart = run_chart(&module, &program, &data, &RunOptions::default());
    let agreement = assert_agrees(&reference, &chart, "no currency");
    assert_eq!(agreement, Agreement::Stopped);
}

/// One linked module reads the volume through a source input, as its default or
/// as the choice of the host, on the chart's bars and on requested ones. A
/// choice that is no source keeps the default.
#[test]
fn a_volume_source_matches_the_interpreter_in_linked_charts() {
    use pinewasm_hir::BuiltinSeries;

    let mut data = synthetic_data(80);
    data.volume[30] = f64::NAN;
    for default in [BuiltinSeries::Volume, BuiltinSeries::Close] {
        let script = |declared: &str| {
            format!(
                "//@version=6\nindicator(\"V\")\nsrc = {declared}\nplot(src)\nplot(src[2])\nplot(ta.sma(src, 4))\nplot(request.security(syminfo.tickerid, \"1W\", src))\nplot(request.security(syminfo.tickerid, \"1W\", ta.sma(src, 2)))\n"
            )
        };
        let program = compile_csil(&script(&format!("input.source({})", default.name())));
        let module = compile_chart_wasm_program(&program).expect("linked chart compile");
        for (chosen, read) in [
            (None, default),
            (Some(BuiltinSeries::Volume), BuiltinSeries::Volume),
            (Some(BuiltinSeries::Hl2), BuiltinSeries::Hl2),
            (Some(BuiltinSeries::Time), default),
        ] {
            let mut options = RunOptions::default();
            if let Some(series) = chosen {
                options.inputs.insert(0, InputValue::Source(series));
            }
            let context = format!("{} set to {chosen:?}", default.name());
            let chart = run_chart(&module, &program, &data, &options);
            let reference = run(&program, &data, &options);
            assert_run_matches(&reference, &chart, data.bars(), &context);
            // The same script without an input.
            let plain = compile_csil(&script(read.name()));
            let plain = run(&plain, &data, &RunOptions::default());
            assert_run_matches(&plain, &chart, data.bars(), &context);
        }
    }
}

/// One linked module, whose runs work the symbol and the timeframe of its
/// requests out: the chart's own symbol, which reads the chart's bars, another
/// one, which reads the host's series, and strings that stop the run.
#[test]
fn worked_out_requests_match_the_interpreter_on_each_run() {
    let requests = |symbol: &str| {
        format!(
            "//@version=6\nindicator(\"Worked out\")\ns = input.symbol(\"NASDAQ:AAPL\")\nn = input.int(7)\ntf = timeframe.from_seconds(timeframe.in_seconds() * (n + 0 % n))\nplot(request.security({symbol}, tf, close))\nplot(request.security({symbol}, tf, ta.sma(close, 2) - open, barmerge.gaps_on))\nplot(request.security({symbol}, timeframe.isdaily ? \"M\" : tf, close[1], lookahead = barmerge.lookahead_on))\nplot(request.security({symbol}, tf, 7 % 4))\nplot(request.security({symbol}, tf, close, barmerge.gaps_on))\nplot(request.security({symbol}, tf, close / open))\n[a, b] = request.security({symbol}, tf, [high, low - close])\nplot(a)\nplot(b)\nplot(request.security(syminfo.tickerid, tf, bar_index))\nplot(request.security(syminfo.prefix + \":\" + syminfo.ticker, timeframe.period, open))\n"
        )
    };
    let mut data = synthetic_data(133);
    data.syminfo.prefix = "NASDAQ".into();
    data.syminfo.ticker = "AAPL".into();
    data.syminfo.tickerid = "NASDAQ:AAPL".into();
    let lane: Vec<f64> = (0..133).map(|bar| f64::from(bar) * 0.75).collect();
    for name in ["security/X:Y/1W/close", "security/X:Y/3D/close"] {
        data.request_data.insert(name.into(), lane.clone());
    }
    let program = compile_csil(&requests("s"));
    let module = compile_chart_wasm_program(&program).expect("compiles");
    let direct = compile_csil(&requests("syminfo.tickerid"));
    let text = |text: &str| InputValue::String(text.into());
    for (symbol, n, agreement) in [
        ("NASDAQ:AAPL", 7, Agreement::Finished),
        ("AAPL", 7, Agreement::Finished),
        ("", 3, Agreement::Finished),
        ("X:Y", 7, Agreement::Finished),
        ("X:Y", 3, Agreement::Finished),
        ("Y:Z", 3, Agreement::Finished),
        // A remainder by zero, and a month above it.
        ("NASDAQ:AAPL", 0, Agreement::Stopped),
        ("X:Y", 0, Agreement::Stopped),
    ] {
        let mut options = RunOptions::default();
        options.inputs.insert(0, text(symbol));
        options.inputs.insert(1, InputValue::Int(n));
        let reference = run(&program, &data, &options);
        let chart = run_chart(&module, &program, &data, &options);
        let context = format!("{symbol:?} {n}");
        assert_eq!(assert_agrees(&reference, &chart, &context), agreement);
        let values = |outcome: &RunOutcome| -> Vec<Vec<Value>> {
            let plots = outcome.plots.iter();
            plots.map(|plot| plot.values.clone()).collect()
        };
        if agreement == Agreement::Stopped {
            assert_eq!(
                reference.errors[0].message,
                "`request.security` timeframe cannot be worked out: an int in it overflows, or is divided by zero"
            );
        } else if symbol.contains('Y') {
            let host: Vec<Value> = match symbol {
                "X:Y" => lane.iter().copied().map(Value::Float).collect(),
                _ => vec![Value::Na; 133],
            };
            assert_eq!(values(&reference)[0], host, "{context}");
        } else {
            assert_eq!(
                values(&reference),
                values(&run(&direct, &data, &options)),
                "{context}"
            );
        }
    }
    // A timeframe below the chart's stops both only when the chart is read.
    let below = compile_csil("//@version=6\nindicator(\"Below\")\ns = input.symbol(\"\")\nplot(bar_index > 4 ? request.security(s, timeframe.isdaily ? \"60\" : \"D\", close - open) : 0)\n");
    let module = compile_chart_wasm_program(&below).expect("compiles");
    for (symbol, agreement) in [("", Agreement::Stopped), ("X:Y", Agreement::Finished)] {
        let mut options = RunOptions::default();
        options.inputs.insert(0, text(symbol));
        let reference = run(&below, &data, &options);
        let chart = run_chart(&module, &below, &data, &options);
        assert_eq!(assert_agrees(&reference, &chart, symbol), agreement);
        let bar = reference.errors.first().map(|error| error.bar_index);
        assert_eq!(bar, symbol.is_empty().then_some(Some(5)));
    }
    // So does a length out of its range that the script calculates from an input.
    let length = compile_csil("//@version=6\nindicator(\"Length\")\ns = input.symbol(\"\")\nn = input.int(10)\nplot(bar_index > 4 ? request.security(s, \"W\", ta.sma(close, n - 5)) : 0)\nplot(ta.rsi(close, 5))\n");
    let module = compile_chart_wasm_program(&length).expect("compiles");
    for (symbol, n, bar) in [
        ("", 10, None),
        ("", 7, None),
        ("", 5, Some(5)),
        ("X:Y", 5, None),
    ] {
        let mut options = RunOptions::default();
        options.inputs.insert(0, text(symbol));
        options.inputs.insert(1, InputValue::Int(n));
        let reference = run(&length, &data, &options);
        let chart = run_chart(&module, &length, &data, &options);
        assert_agrees(&reference, &chart, symbol);
        let error = reference.errors.first();
        assert_eq!(error.map(|error| error.bar_index), bar.map(Some));
    }
}

#[test]
fn table_delete_aliases_refuse_native_and_run_through_run_program() {
    let source = r#"//@version=6
indicator("Deleted table aliases")
var table t = table.new(position.top_left, 1, 1)
var table copied = t
var array<table> ids = array.new_table()
if barstate.isfirst
    array.push(ids, t)
    table.cell(t, 0, 0, "before delete")
    table.delete(t)
plot(na(t) ? 1 : 0, "Original")
plot(na(copied) ? 1 : 0, "Copied alias")
plot(na(array.get(ids, 0)) ? 1 : 0, "Array alias")
"#;
    let program = compile_csil(source);
    let refusal = compile_chart_wasm_program(&program)
        .expect_err("native slots cannot be invalidated by the hosted table delete");
    assert_eq!(
        refusal,
        AotError::UnsupportedOpcode("table.delete alias invalidation requires interpreter".into())
    );

    // `runProgram` is the cached-program interpreter entry point. A loader
    // that receives the AOT refusal can use this path for the whole script.
    let data = synthetic_data(2);
    let result = pinewasm_compiler::run_program(&program, &data, &RunOptions::default());
    assert!(
        result.runtime_errors.is_empty(),
        "interpreter errors: {:?}",
        result.runtime_errors
    );
    for plot in &result.plots {
        assert_eq!(plot.values, vec![Value::Float(1.0); 2]);
    }
    assert!(result.drawings.tables.is_empty());
}

#[test]
fn same_position_table_replacement_refuses_aot_and_preserves_aliases_in_interpreter() {
    let source = r#"//@version=6
indicator("Table position replacement")
var table first = table.new(position.top_left, 1, 1)
var table alias = first
var array<table> ids = array.new_table()
array.push(ids, first)
if barstate.isfirst
    table.cell(first, 0, 0, "old")
table replacement = table.new(position.top_left, 2, 1, force_overlay = true)
table.cell(replacement, 1, 0, "new")
plot(na(first) ? 1 : 0, "Original")
plot(na(alias) ? 1 : 0, "Copied alias")
plot(na(array.get(ids, 0)) ? 1 : 0, "Array alias")
plot(array.size(table.all), "Live tables")
"#;
    let program = compile_csil(source);
    let refusal =
        AotError::UnsupportedOpcode("table position replacement requires interpreter".into());
    assert_eq!(
        compile_chart_wasm_program(&program).unwrap_err(),
        refusal,
        "the linked native module cannot rewrite its table aliases"
    );

    let data = synthetic_data(2);
    let result = pinewasm_compiler::run_program(&program, &data, &RunOptions::default());
    assert!(
        result.runtime_errors.is_empty(),
        "interpreter errors: {:?}",
        result.runtime_errors
    );
    assert_eq!(result.drawings.tables.len(), 1);
    assert_eq!(
        result.drawings.tables[0].fields.get("columns"),
        Some(&Value::Int(2))
    );
    assert_eq!(result.drawings.tables[0].cells.len(), 1);
    assert_eq!(
        result.drawings.tables[0].cells[0].attrs.get("text"),
        Some(&Value::String("new".into()))
    );
    for plot in &result.plots[..3] {
        assert_eq!(plot.values, vec![Value::Float(1.0); 2]);
    }
    assert_eq!(result.plots[3].values, vec![Value::Float(1.0); 2]);
}

/// A linked host gives equal strings one handle, so the module compares
/// handles itself. The comparison has to agree with the interpreter's for
/// constants, inputs, strings a hosted instruction built, and `na`.
#[test]
fn string_comparisons_are_native_and_match_the_interpreter() {
    let source = "//@version=6\nindicator(\"Strings\")\n\
mode = input.string(\"fast\", options=[\"fast\", \"slow\", \"off\"])\n\
label_text = input.string(\"free text\")\n\
built = str.tostring(bar_index % 3)\n\
string missing = false ? \"\" : na\n\
maybe = bar_index % 2 == 0 ? mode : missing\n\
plot(mode == \"fast\" ? 1 : mode == \"slow\" ? 2 : 3)\n\
plot(mode != \"off\" ? 1 : 0)\n\
plot(built == \"1\" ? 1 : 0)\n\
plot(built != \"2\" ? 1 : 0)\n\
plot(na(string(built[1])) ? 1 : 0)\n\
plot(string(mode) == \"fast\" ? 1 : 0)\n\
plot(built + \"x\" == \"0x\" ? 1 : 0)\n\
plot(label_text == \"free text\" ? 1 : 0)\n\
plot(label_text == mode ? 1 : 0)\n\
plot(maybe == \"fast\" ? 1 : 0)\n\
plot(maybe != \"fast\" ? 1 : 0)\n\
plot(missing == missing ? 1 : 0)\n\
string empty = na\n\
plot(empty == \"\" ? 1 : 0)\n\
plot(empty == missing ? 1 : 0)\n\
plot(str.upper(mode) == \"FAST\" ? 1 : 0)\n";
    let program = compile_csil(source);
    let module = compile_chart_wasm_program(&program).expect("compiles");
    // No comparison and no input read is a host site: only the instructions
    // that build a string are.
    let code = &program.main().code;
    for site in &module.layout.host_sites {
        let instruction = format!("{:?}", code[site.pc as usize]);
        assert!(
            !instruction.starts_with("CmpEq")
                && !instruction.starts_with("CmpNe")
                && !instruction.starts_with("ReadInput"),
            "{instruction} is a host site"
        );
    }
    let mode = program
        .inputs
        .iter()
        .find(|decl| decl.title.as_deref() == Some("mode"))
        .or_else(|| program.inputs.first())
        .expect("mode input")
        .id;
    let text = program.inputs[1].id;
    for (mode_value, text_value) in [
        (None, None),
        (Some("slow"), None),
        (Some("off"), Some("off")),
        (Some("fast"), Some("fast")),
        (Some("fast"), Some("1")),
    ] {
        let mut options = RunOptions::default();
        if let Some(value) = mode_value {
            options
                .inputs
                .insert(mode, InputValue::String(value.to_string()));
        }
        if let Some(value) = text_value {
            options
                .inputs
                .insert(text, InputValue::String(value.to_string()));
        }
        let data = synthetic_data(13);
        let reference = run(&program, &data, &options);
        let chart = run_chart(&module, &program, &data, &options);
        assert_run_matches(
            &reference,
            &chart,
            13,
            &format!("mode={mode_value:?} text={text_value:?}"),
        );
    }
}

/// A program whose constant pool repeats a text cannot have its handles
/// compared, so its string comparisons stay with the host. The compiler's
/// own pool never repeats one; a hand-built program can.
#[test]
fn a_repeated_string_constant_keeps_comparisons_on_the_host() {
    let mut program = compile_csil(
        "//@version=6\nindicator(\"Pool\")\na = bar_index % 2 == 0 ? \"x\" : \"y\"\nplot(a == \"x\" ? 1 : 0)\n",
    );
    let repeated = program.constants[0].clone();
    program.constants.push(repeated);
    let module = compile_chart_wasm_program(&program).expect("compiles");
    let code = &program.main().code;
    assert!(
        module
            .layout
            .host_sites
            .iter()
            .any(|site| format!("{:?}", code[site.pc as usize]).starts_with("CmpEq")),
        "the comparison is a host site"
    );
    let data = synthetic_data(9);
    let options = RunOptions::default();
    let reference = run(&program, &data, &options);
    let chart = run_chart(&module, &program, &data, &options);
    assert_run_matches(&reference, &chart, 9, "repeated constant");
}

/// A module with no host site records its `alertcondition`s in its own alert
/// lane and runs none of them on its host. The alert command returns that
/// lane, so a loader reads alerts one way whichever kind of module it
/// loaded.
#[test]
fn a_module_without_host_sites_returns_its_own_alerts() {
    let source = "//@version=6\nindicator(\"Lane\")\nalertcondition(close > open, \"Up\", \"closed up\")\nalertcondition(close < open, \"Down\")\nplot(close)\n";
    let program = compile_csil(source);
    let module = compile_chart_wasm_program(&program).expect("compiles");
    assert!(module.layout.host_sites.is_empty(), "no host site");
    assert_eq!(module.layout.alert_sites, 2, "both write the native lane");
    let data = synthetic_data(40);
    let options = RunOptions::default();
    let reference = run(&program, &data, &options);
    assert!(
        reference.alerts.len() > 10,
        "the feed fires both conditions: {}",
        reference.alerts.len()
    );
    assert!(reference
        .alerts
        .iter()
        .any(|alert| alert.message.is_empty()));
    let chart = run_chart(&module, &program, &data, &options);
    assert_run_matches(&reference, &chart, 40, "native alert lane");
}

/// What a packed native color cell cannot hold: a fractional transparency,
/// and which color input a value came from. `compile_program` refuses these
/// programs; a linked host keeps the full colors.
#[test]
fn full_colors_match_the_interpreter() {
    for (body, refusal) in [
        ("c = #12345680\nplot(close, color=c)\nplot(color.t(c))\n", "fractional color transparency"),
        ("c = color.rgb(18, 52, 86, 47.6)\nplot(close, color=c)\nplot(color.t(c))\n", "fractional color transparency"),
        ("c = color.new(#123456, input.float(47.6))\nplot(close, color=c)\nplot(color.t(c))\n", "unproven color transparency"),
        ("c = color.from_gradient(close, 99, 103, color.new(#123456, 20), color.new(#fedcba, 55))\nplot(close, color=c)\nplot(color.r(c))\nplot(color.t(c))\nbgcolor(c)\n", "unproven color transparency"),
        ("up = input.color(#00ff00, \"Up\")\ndown = input.color(color.new(#ff0000, 30), \"Down\")\nc = close > open ? up : down\nplot(close, color=c)\nplot(color.g(c) + color.t(c))\nplot(c == up ? 1 : 0)\nbarcolor(color.new(c, 80))\n", "color input provenance"),
        ("a = input.color(#112233)\nb = input.color(#112233)\nplot(close, color=bar_index % 2 == 0 ? a : b)\nplot(a == b ? 1 : 0)\n", "color input provenance"),
        ("p1 = plot(high)\np2 = plot(low)\nfill(p1, p2, color=color.new(input.color(#3366ff), 85.5))\n", "unproven color transparency"),
    ] {
        let source = format!("//@version=6\nindicator(\"Colors\", overlay=true)\n{body}");
        let program = compile_csil(&source);
        assert_eq!(
            compile_program(&program).unwrap_err(),
            AotError::UnsupportedOpcode(refusal.into()),
            "{body}"
        );
        assert_source_matches(&source, &RunOptions::default(), &[0, 1, 33]);
    }
}

/// A color input's override reaches the module through the cell its linked
/// host writes, with the input's identity.
#[test]
fn color_input_overrides_match_the_interpreter() {
    let source = "//@version=6\nindicator(\"Color input\")\nc = input.color(#123456)\nplot(close, color=c)\nplot(color.r(c) + color.t(c))\n";
    let program = compile_csil(source);
    let module = compile_chart_wasm_program(&program).expect("compiles");
    for transparency in [0.0, 30.0, 47.6] {
        let mut options = RunOptions::default();
        options.inputs.insert(
            program.inputs[0].id,
            InputValue::Color {
                r: 200,
                g: 100,
                b: 50,
                t: transparency,
            },
        );
        let data = synthetic_data(11);
        let reference = run(&program, &data, &options);
        let chart = run_chart(&module, &program, &data, &options);
        assert_run_matches(
            &reference,
            &chart,
            11,
            &format!("transparency {transparency}"),
        );
    }
}

/// A linked host supplies a handle even when only channel reads use the
/// color. A packed operation on the handle would read its index as RGB.
#[test]
fn channel_only_color_inputs_keep_linked_host_handles() {
    let source = "//@version=6\nindicator(\"Channels\")\nc = input.color(#123456)\nplot(color.r(c) + color.t(c))\n";
    let program = compile_csil(source);
    compile_program(&program).expect("the imported host can pack unobserved color origins");
    let module = compile_chart_wasm_program(&program).expect("compiles");
    for t in [0.0, 30.0, 47.6] {
        let mut options = RunOptions::default();
        options.inputs.insert(
            program.inputs[0].id,
            InputValue::Color {
                r: 200,
                g: 100,
                b: 50,
                t,
            },
        );
        let data = synthetic_data(11);
        let reference = run(&program, &data, &options);
        let chart = run_chart(&module, &program, &data, &options);
        assert_run_matches(&reference, &chart, 11, &format!("transparency {t}"));
    }
}

/// A fixed presentation value computed by the script (a line width from an
/// input) is read by the linked host from a slot the program itself never
/// reads back. A linked module writes the per-bar cells only of slots
/// something reads, so a style's slot must stay among them.
#[test]
fn display_styles_resolved_from_slots_match_the_interpreter() {
    let mut from_slots = 0;
    for body in [
        "n = input.int(7)\nplot(close, linewidth=int(math.pow(n, 2)))\n",
        "n = input.int(2)\nx = close * 2.0\ny = x + 1.0\nplot(y, linewidth=int(math.pow(n, 2)))\nplot(x[1], linewidth=int(math.max(n, 3)))\n",
        "n = input.int(3)\nvar float held = na\nheld := nz(held) + close\nplot(held, linewidth=int(math.pow(n, 2)))\nif bar_index % 3 == 0\n    label.new(bar_index, high, str.tostring(held))\n",
        "n = input.int(2)\nw = n + 1\nplot(close, linewidth=w)\n",
    ] {
        let source = format!("//@version=6\nindicator(\"Styles\")\n{body}");
        for bars in [0, 1, 2, 29] {
            assert_source_matches(&source, &RunOptions::default(), &[bars]);
        }
        let program = compile_csil(&source);
        from_slots += usize::from(
            program
                .plots
                .iter()
                .any(|plot| !plot.style.runtime_scalars.is_empty()),
        );
    }
    assert!(
        from_slots >= 3,
        "the fixtures must resolve styles from slots, {from_slots} do"
    );
}

/// A color call of a program with full colors is a host site, and the module
/// calls its host there only for an operand or a result a packed cell
/// cannot hold. Each body below mixes the two bar by bar: whole and
/// fractional transparencies, both zeros, `na`, values outside 0..=100,
/// integer and float operands, color inputs and constants.
#[test]
fn color_calls_match_the_interpreter_packed_or_full_bar_by_bar() {
    // The input keeps every one of these programs out of the packed tier.
    let prelude = "tint = input.color(color.new(#3366ff, 30), \"Tint\")\n";
    for body in [
        // color.new: a float transparency of every kind.
        "t = bar_index % 6 == 0 ? 47.6 : bar_index % 6 == 1 ? 0.0 : bar_index % 6 == 2 ? 100.0 : bar_index % 6 == 3 ? 150.0 : bar_index % 6 == 4 ? -5.0 : 20.0\nc = color.new(color.red, t)\nplot(close, color=c)\nplot(color.t(c))\nplot(color.r(c) + color.g(c) + color.b(c))\n",
        "zero = bar_index % 2 == 0 ? 0.0 : 0.0 * -1.0\nc = color.new(#102030, zero)\nplot(close, color=c)\nplot(color.t(c))\n",
        "float t = bar_index % 3 == 0 ? na : bar_index % 3 == 1 ? 12.0 : 12.5\nc = color.new(color.blue, t)\nplot(close, color=c)\nplot(na(c) ? -1 : color.t(c))\n",
        // color.new: an integer transparency of any size, and na.
        "int t = bar_index % 5 == 0 ? na : bar_index * 37 - 60\nc = color.new(color.green, t)\nplot(close, color=c)\nplot(na(c) ? -1 : color.t(c))\n",
        // color.new: the color is packed, the input's handle, or na.
        "base = bar_index % 3 == 0 ? tint : bar_index % 3 == 1 ? color.new(color.orange, 40) : color(na)\nc = color.new(base, bar_index % 2 == 0 ? 10 : 55.5)\nplot(close, color=c)\nplot(na(c) ? -1 : color.r(c) + color.t(c))\n",
        // Channel reads of a packed color, a handle, a fractional color, na.
        "c = bar_index % 4 == 0 ? tint : bar_index % 4 == 1 ? color.rgb(1, 2, 3, 4) : bar_index % 4 == 2 ? color.new(color.red, 33.3) : color(na)\nplot(na(c) ? -1 : color.r(c))\nplot(na(c) ? -1 : color.g(c))\nplot(na(c) ? -1 : color.b(c))\nplot(na(c) ? -1 : color.t(c))\nplot(close, color=c)\n",
        // color.rgb: float channels (fractions, out of range, na), every
        // kind of transparency.
        "r = close * 3.7 - 200\ng = bar_index % 4 == 0 ? na : open * 1.3\nt = bar_index % 5 == 0 ? 62.5 : bar_index % 5 == 1 ? 130.0 : bar_index % 5 == 2 ? -0.5 : 25.0\nc = color.rgb(r, g, 128.5, t)\nplot(close, color=c)\nplot(na(c) ? -1 : color.r(c) * 65536 + color.g(c) * 256 + color.b(c))\nplot(na(c) ? -1 : color.t(c))\n",
        "c = color.rgb(bar_index * 9, 300 - bar_index * 11, bar_index, bar_index * 7 - 20)\nplot(close, color=c)\nplot(color.t(c) + color.b(c))\nbgcolor(color.new(c, 90))\n",
        // A chain: channels of one color feed the next, as a script's own
        // gradient does.
        "a = color.new(color.teal, 0)\nb = bar_index % 7 == 0 ? tint : color.new(color.maroon, 0)\nk = (bar_index % 10) / 10.0\nmix = color.rgb(color.r(a) + (color.r(b) - color.r(a)) * k, color.g(a) + (color.g(b) - color.g(a)) * k, color.b(a) + (color.b(b) - color.b(a)) * k, bar_index % 3 == 0 ? 15 : 15.5)\nplot(close, color=mix)\nbarcolor(color.new(mix, 70))\n",
    ] {
        let source = format!("//@version=6\nindicator(\"Color calls\", overlay=true)\n{prelude}{body}");
        let program = compile_csil(&source);
        assert!(
            compile_program(&program).is_err(),
            "{body}: the fixture must need full colors"
        );
        let module = assert_source_matches(&source, &RunOptions::default(), &[0, 1, 2, 43]);
        let code = &program.main().code;
        assert!(
            module
                .layout
                .host_sites
                .iter()
                .any(|site| format!("{:?}", code[site.pc as usize]).contains("Color")),
            "{body}: a color call is a host site"
        );
    }
}

/// The packed lowering runs in the module: a host site first checks that the
/// run's instruction budget covers the bar's (the host could charge up to
/// that), and hands the run back when it does not. A color call on packed
/// operands makes no such check, because it makes no such call.
#[test]
fn a_color_call_on_packed_operands_does_not_call_the_host() {
    let source = |transparency: &str| {
        format!(
            "//@version=6\nindicator(\"Stay\")\ntint = input.color(#3366ff)\nt = {transparency}\nc = color.new(color.red, t)\nmix = color.rgb(color.r(c), color.g(c) + 1, color.b(c) + 2, t)\nplot(close, color = bar_index % 4 == 0 ? tint : mix)\nplot(color.t(mix) + color.b(mix))\n"
        )
    };
    let data = synthetic_data(9);
    // Enough for the whole run, and less than one bar may spend.
    let options = RunOptions {
        max_instructions_per_run: 4_000,
        ..RunOptions::default()
    };
    assert!(options.max_instructions_per_bar > options.max_instructions_per_run);

    // Whole transparencies on every bar: no call, so no hand-back.
    let whole = source("bar_index % 2 == 0 ? 20.0 : 35.0");
    let program = compile_csil(&whole);
    let module = compile_chart_wasm_program(&program).expect("compiles");
    let code = &program.main().code;
    let color_sites = module
        .layout
        .host_sites
        .iter()
        .filter(|site| format!("{:?}", code[site.pc as usize]).contains("Color"))
        .count();
    assert_eq!(
        (color_sites, module.layout.host_sites.len()),
        (7, 7),
        "color.new, color.rgb and five channel reads are the host sites"
    );
    let reference = run(&program, &data, &options);
    let chart = run_chart(&module, &program, &data, &options);
    assert_run_matches(&reference, &chart, 9, "whole transparencies");

    // A fractional one on bar 5: that bar's `color.new` is the host's.
    let fractional = source("bar_index == 5 ? 47.5 : 20.0");
    let program = compile_csil(&fractional);
    let module = compile_chart_wasm_program(&program).expect("compiles");
    let mut chart = Chart::new(&module);
    assert_eq!(chart.prepare(9), status::OK);
    chart.load(&module, &program, &data, &options, 9);
    chart.init(&request(&data, &options, 9)).expect("chartInit");
    assert_eq!(chart.run(), status::RUN_BUDGET_REROUTE);
    assert_eq!(u32_at(chart.memory(), header::OFF_ERR_BAR), 5);
    // With the budget out of the way the same run is the interpreter's.
    assert_source_matches(&fractional, &RunOptions::default(), &[9]);
}

/// A body over a thousand instructions runs as several functions
/// (`body/split.rs`), and a color call keeps both of its lowerings in
/// whichever piece it lands in.
#[test]
fn color_calls_in_a_split_body_match_the_interpreter() {
    let mut source = String::from(
        "//@version=6\nindicator(\"Split\", overlay=true)\ntint = input.color(#3366ff)\nvar float acc = 0.0\ncolor last = na\n",
    );
    for i in 0..90 {
        // Whole on most bars, fractional on some, per block.
        source.push_str(&format!(
            "if bar_index % {} == {}\n    c{i} = color.new(color.rgb({}, {}, {}), bar_index % 4 == 0 ? {}.5 : {})\n    acc += color.r(c{i}) + color.t(c{i})\n    last := c{i}\n",
            i % 5 + 2,
            i % 2,
            i * 2 % 256,
            255 - i,
            i * 7 % 256,
            i % 90,
            i % 100,
        ));
    }
    source.push_str("plot(acc, color = bar_index % 3 == 0 ? tint : last)\nbgcolor(color.new(nz(last, tint), 85))\n");
    let program = compile_csil(&source);
    assert!(
        program.main().code.len() > 1_000,
        "{} instructions do not split",
        program.main().code.len()
    );
    assert!(compile_program(&program).is_err(), "needs full colors");
    assert_source_matches(&source, &RunOptions::default(), &[0, 1, 41]);
}

/// A linked module writes a slot's per-bar cell only when something reads it
/// back. These are the readers besides a plain history read: an average and
/// a change sized by an input, a `varip` slot, and the collector, whose
/// roots are the `var` slots and the references read from an earlier bar.
#[test]
fn every_reader_of_a_slot_lane_keeps_it() {
    // An input-sized average and change over a slot nothing else reads back.
    let sized = "//@version=6\nindicator(\"Sized\")\nn = input.int(5, \"N\", minval=1, maxval=40)\nx = close * 2.0 + open\ny = x - low\nplot(ta.sma(x, n))\nplot(ta.change(y, n))\nplot(ta.sma(close, n) + ta.change(close, n))\n";
    let program = compile_csil(sized);
    assert!(!program.ta_input_bindings.is_empty(), "the length is bound");
    let module = compile_chart_wasm_program(&program).expect("compiles");
    for length in [1, 3, 5, 17] {
        let mut options = RunOptions::default();
        options
            .inputs
            .insert(program.inputs[0].id, InputValue::Int(length));
        let data = synthetic_data(46);
        let reference = run(&program, &data, &options);
        let chart = run_chart(&module, &program, &data, &options);
        assert_run_matches(&reference, &chart, 46, &format!("length {length}"));
    }

    // `varip` carries its value forward like `var` over history.
    assert_source_matches(
        "//@version=6\nindicator(\"Varip\")\nvarip float seen = 0.0\nseen := seen + close\nvarip int ticks = 0\nticks += 1\nplot(seen)\nplot(ticks)\nplot(seen[1])\n",
        &RunOptions::default(),
        &[0, 1, 2, 31],
    );

    // The collector. The run charges 840 elements, far more than its limit
    // allows at once, so it finishes only if the garbage of every bar is
    // collected, and it is right only if the `var` arrays its lanes still
    // name are not: `var` arrays, and objects and temporaries made on
    // every bar.
    assert_source_matches(
        "//@version=6\nindicator(\"Collector\", overlay=true)\ntype Settings\n    float source\n    int neighbors\ntype Features\n    array<float> f1\n    array<float> f2\nsize_of(float x) =>\n    array.size(array.from(x))\nvar f1 = array.new_float()\nvar f2 = array.new_float()\nsettings = Settings.new(close, 8)\narray.push(f1, close)\narray.push(f2, open)\nfeatures = Features.new(f1, f2)\nlast = array.get(features.f1, array.size(features.f1) - 1)\nplot(settings.source + last + size_of(high))\n",
        &RunOptions {
            max_collection_elements: 320,
            ..RunOptions::default()
        },
        &[120],
    );

    // With a host site: a label on every bar, which the linked host collects
    // when the module asks. Wherever the interpreter finishes, the module
    // must, with the same result; and it must at a limit that needs a
    // collection, since sixty bars charge more than 200 elements.
    let labels = "//@version=6\nindicator(\"Labels\", overlay=true, max_labels_count=5)\ntype Settings\n    float source\n    int neighbors\nvar f1 = array.new_float()\nsettings = Settings.new(close, 8)\narray.push(f1, close)\nlabel.new(bar_index, settings.source, \"x\")\nplot(array.sum(f1))\n";
    let program = compile_csil(labels);
    let module = compile_chart_wasm_program(&program).expect("compiles");
    assert!(
        !module.layout.host_sites.is_empty(),
        "the label is a host site"
    );
    let data = synthetic_data(60);
    let mut finished = Vec::new();
    for limit in [160, 180, 200, 230, 260, 1_000_000] {
        let options = RunOptions {
            max_collection_elements: limit,
            ..RunOptions::default()
        };
        let reference = run(&program, &data, &options);
        if !reference.errors.is_empty() {
            continue;
        }
        let chart = run_chart(&module, &program, &data, &options);
        assert_run_matches(&reference, &chart, 60, &format!("labels, limit {limit}"));
        finished.push(limit);
    }
    assert!(
        finished.iter().any(|&limit| limit <= 260),
        "no tight limit finishes: {finished:?}"
    );
}

/// The layout says how many host sites are inside a loop, which bounds what
/// a module's host calls can cost: the rest run at most once a bar.
#[test]
fn the_layout_counts_the_host_sites_inside_loops() {
    let sites = |body: &str| {
        let source = format!("//@version=6\nindicator(\"Loops\", overlay=true)\n{body}");
        let program = compile_csil(&source);
        let linked = compile_chart_wasm_program(&program).expect("compiles");
        let imported = compile_program(&program).expect("compiles");
        assert_eq!(
            (
                linked.layout.host_sites.len(),
                linked.layout.host_sites_in_loops
            ),
            (
                imported.layout.host_sites.len(),
                imported.layout.host_sites_in_loops
            ),
            "{body}: both tiers plan the same sites"
        );
        assert_source_matches(&source, &RunOptions::default(), &[0, 1, 23]);
        (
            linked.layout.host_sites.len() as u32,
            linked.layout.host_sites_in_loops,
        )
    };
    // The loop is all arithmetic; the label is made once a bar.
    let (all, looped) = sites(
        "float total = 0.0\nfor i = 0 to 20\n    total += math.sin(i * close)\nif bar_index % 5 == 0\n    label.new(bar_index, high, str.tostring(total))\nplot(total)\n",
    );
    assert!(all > 0, "the label and its text are host sites");
    assert_eq!(looped, 0);
    // The text is built inside the loop.
    let (all, looped) = sites(
        "string text = \"\"\nfor i = 0 to 3\n    text := text + str.tostring(i)\nif bar_index % 5 == 0\n    label.new(bar_index, high, text)\nplot(close)\n",
    );
    assert!(looped > 0 && looped < all, "{looped} of {all}");
    // No host site at all.
    assert_eq!(sites("plot(ta.sma(close, 5))\n"), (0, 0));
}

/// A program whose colors do fit a packed cell keeps them native: no color
/// instruction becomes a host site because the host is linked.
#[test]
fn packable_colors_stay_native() {
    let source = "//@version=6\nindicator(\"Packed\")\nc = close > open ? color.new(color.green, 20) : color.rgb(255, 0, 0, 40)\nplot(close, color=c)\nplot(color.t(c))\nbgcolor(color.from_gradient(close, 99, 103, #000000, #ffffff))\n";
    let module = assert_source_matches(source, &RunOptions::default(), &[0, 1, 33]);
    assert!(
        module.layout.host_sites.is_empty(),
        "{:?}",
        module.layout.host_sites
    );
}

#[test]
fn linked_format_append_keeps_utf8_text_and_skips_masked_or_joined_formats() {
    let source = r#"//@version=6
indicator("Format and append")
tag = input.string("Ω✨")
message = tag + " " + str.tostring(close[1]) + " " + str.tostring(bar_index)
label.new(bar_index, high, message)
alert(message)
plot(str.length(message))
"#;
    let mut options = RunOptions::default();
    options.inputs.insert(0, InputValue::String("β📈".into()));
    let linked = assert_source_matches(source, &options, &[0, 1, 4]);
    let prog = compile_csil(source);
    let count = linked
        .layout
        .host_sites
        .iter()
        .filter(|site| {
            matches!(
                prog.main().code[site.pc as usize],
                pinewasm_csil::CsilInstr::CallPure {
                    func: pinewasm_hir::PureFunc::StrTostring,
                    argc: 1
                }
            ) && site.args.len() == 2
        })
        .count();
    assert_eq!(count, 2);
    // Neither a format argument nor an alternate path into the concat
    // belongs to the unary same-block case.
    for body in [
        r##"s = "v" + str.tostring(close, "#.00")"##,
        r#"s = "v" + (bar_index == 0 ? "start" : str.tostring(close))"#,
    ] {
        let src = format!("//@version=6\nindicator(\"Other\")\n{body}\nplot(str.length(s))\n");
        let p = compile_csil(&src);
        let m = assert_source_matches(&src, &RunOptions::default(), &[3]);
        assert!(m.layout.host_sites.iter().all(|site| {
            !matches!(
                p.main().code[site.pc as usize],
                pinewasm_csil::CsilInstr::CallPure {
                    func: pinewasm_hir::PureFunc::StrTostring,
                    argc: 1
                }
            ) || site.args.len() == 1
        }));
    }
}

#[test]
fn linked_format_append_keeps_the_following_orders_and_fill_alerts_in_step() {
    let source = r#"//@version=6
strategy("Fill messages", initial_capital=10000)
if bar_index % 8 == 0
    strategy.entry("A", strategy.long, qty=1, alert_message="open " + str.tostring(close))
if bar_index % 8 == 4
    strategy.close("A", alert_message="close " + str.tostring(bar_index))
plot(strategy.equity)
plot(strategy.position_size)
"#;
    let program = compile_csil(source);
    let options = RunOptions::default();
    let reference = run(&program, &synthetic_data(32), &options);
    assert_eq!(reference.strategy.unwrap().closed_trades, 4);
    assert_eq!(reference.alerts.len(), 8);
    let linked = assert_source_matches(source, &options, &[1, 6, 32]);
    let imported = compile_program(&program).expect("imported");
    assert!(linked.layout.host_broker);
    assert_eq!(
        linked.layout.host_sites.len() + 2,
        imported.layout.host_sites.len()
    );
}

#[test]
fn linked_format_append_preserves_each_charge_and_error_pc() {
    let source = r#"//@version=6
indicator("Exact budget")
s = "a" + str.tostring(close)
plot(str.length(s))
"#;
    let p = compile_csil(source);
    let m = compile_chart_wasm_program(&p).expect("linked");
    let plain = compile_program(&p).expect("imported");
    assert_eq!(m.layout.host_sites.len() + 1, plain.layout.host_sites.len());
    let data = synthetic_data(1);
    let seen = sweep_string_budget(&m, &p, &data, &RunOptions::default(), 100, source);
    let pc = m
        .layout
        .host_sites
        .iter()
        .find(|s| {
            matches!(
                p.main().code[s.pc as usize],
                pinewasm_csil::CsilInstr::CallPure {
                    func: pinewasm_hir::PureFunc::StrTostring,
                    argc: 1
                }
            )
        })
        .unwrap()
        .pc;
    assert!(
        seen.stop_pcs.contains(&pc) && seen.stop_pcs.contains(&(pc + 1)),
        "{seen:?}"
    );
    let limits = |n| RunOptions {
        max_instructions_per_bar: n,
        max_instructions_per_run: n,
        ..RunOptions::default()
    };
    let enough = least_limit(&p, &data, limits);
    let seen = sweep(&m, &p, &data, (0..=enough + 1).map(limits), source);
    assert_eq!(seen.finished, 2, "{seen:?}");
}

/// A strategy's broker is the interpreter's, inside the module: orders,
/// position reads, fills, equity, the report and the fill alerts.
#[test]
fn strategies_match_the_interpreter() {
    for body in [
        "fast = ta.sma(close, 3)\nslow = ta.sma(close, 8)\nif ta.crossover(fast, slow)\n    strategy.entry(\"L\", strategy.long)\nif ta.crossunder(fast, slow)\n    strategy.close(\"L\")\nplot(strategy.position_size)\nplot(strategy.equity)\n",
        "if bar_index % 10 == 2\n    strategy.entry(\"S\", strategy.short, qty=2, alert_message=\"short \" + str.tostring(close))\nif bar_index % 10 == 7\n    strategy.exit(\"X\", \"S\", profit=50, loss=50)\nplot(strategy.netprofit)\nplot(strategy.closedtrades)\n",
        "if bar_index == 5\n    strategy.order(\"A\", strategy.long, limit=close * 0.99)\nif bar_index == 20\n    strategy.close_all(comment=\"done\")\nplot(strategy.opentrades)\n",
        "strategy.cancel_all()\nif strategy.position_size == 0\n    strategy.entry(\"L\", strategy.long, limit=low)\nelse\n    strategy.close_all()\nplot(strategy.closedtrades)\n",
        "if strategy.position_size == 0\n    strategy.entry(\"L\", strategy.long, stop=102.5, limit=100.5)\nstrategy.exit(\"X\", \"L\", trail_points=10, trail_offset=60)\nplot(strategy.closedtrades)\nplot(strategy.netprofit)\n",
        "if bar_index % 16 == 2\n    strategy.entry(\"L\", strategy.long)\nif bar_index % 16 == 10\n    strategy.entry(\"S\", strategy.short)\nstrategy.exit(\"X\", \"L\", profit=60, loss=60)\nstrategy.exit(\"X\", \"S\", profit=60, loss=60)\nplot(strategy.closedtrades)\nplot(strategy.netprofit)\n",
    ] {
        let source = format!(
            "//@version=6\nstrategy(\"Broker\", overlay=true, initial_capital=10000, commission_type=strategy.commission.percent, commission_value=0.1)\n{body}"
        );
        let module = assert_source_matches(&source, &RunOptions::default(), &[0, 1, 64]);
        assert!(module.layout.host_broker, "the linked host runs the broker");
    }
}

/// Built-in variables as field defaults, read by constructions in a branch and a loop.
#[test]
fn built_in_field_defaults_match_the_interpreter_in_linked_charts() {
    let numbers = "float x = na\nif bar_index % 3 == 1\n    x := T.new().v\nplot(x)\nfloat total = 0\nfor i = 0 to 2\n    total += T.new().v\nplot(total)\n";
    let boxes = "if bar_index % 3 == 1\n    box.new(bar_index, high, bar_index + 1, low)\nplot(T.new().v.size())\n";
    let orders = format!("if bar_index == 2\n    strategy.entry(\"L\", strategy.long)\n{numbers}");
    for (kind, default, constructions) in [
        ("indicator", "float v = ta.obv", numbers),
        ("indicator", "float v = ta.tr", numbers),
        ("strategy", "float v = strategy.equity", orders.as_str()),
        ("indicator", "array<box> v = box.all", boxes),
    ] {
        let source =
            format!("//@version=6\n{kind}(\"Defaults\")\ntype T\n    {default}\n{constructions}");
        assert_source_matches(&source, &RunOptions::default(), &[0, 1, 64]);
    }
}

/// Orders fill at the host's actual prices inside a linked chart module, and
/// malformed ones send the run to the interpreter.
#[test]
fn standard_prices_fill_orders_like_the_interpreter() {
    let mut data = synthetic_data(64);
    // Other prices than the chart's: every order fills somewhere else.
    let moved = |lane: &[f64]| lane.iter().map(|price| price * 1.5 - 40.0).collect();
    data.standard_ohlc = Some(pinewasm_vm::StandardOhlc {
        open: moved(&data.open),
        high: moved(&data.high),
        low: moved(&data.low),
        close: moved(&data.close),
    });
    let options = RunOptions::default();
    for settings in ["", ", process_orders_on_close=true"] {
        let source = |fills: &str| {
            format!(
                "//@version=6\nstrategy(\"Standard\", initial_capital=10000, fill_orders_on_standard_ohlc={fills}{settings})\nif bar_index % 10 == 2\n    strategy.entry(\"S\", strategy.short, qty=2)\nif bar_index % 10 == 5\n    strategy.entry(\"L\", strategy.long, limit=112)\nstrategy.exit(\"X\", \"S\", profit=50, loss=50)\nif bar_index % 10 == 9\n    strategy.close(\"L\", immediately=true)\nplot(close)\nplot(strategy.equity)\n"
            )
        };
        let program = compile_csil(&source("true"));
        let module = compile_chart_wasm_program(&program).expect("compiles");
        let reference = run(&program, &data, &options);
        let chart = run_chart(&module, &program, &data, &options);
        assert_run_matches(&reference, &chart, 64, settings);
        let own = run(&compile_csil(&source("false")), &data, &options);
        assert_ne!(reference.strategy, own.strategy, "{settings}");
    }

    // An indicator places no orders, so the prices change nothing.
    let indicator = "//@version=6\nindicator(\"Own\")\nplot(close)\n";
    let program = compile_csil(indicator);
    let module = compile_chart_wasm_program(&program).expect("compiles");
    let chart = run_chart(&module, &program, &data, &options);
    let own = MarketData {
        standard_ohlc: None,
        ..data.clone()
    };
    assert_run_matches(&run(&program, &own, &options), &chart, 64, "indicator");

    // Malformed ones are refused, as by the interpreter.
    data.standard_ohlc.as_mut().unwrap().high[7] = f64::INFINITY;
    let strategy =
        "//@version=6\nstrategy(\"Fit\")\nif bar_index == 2\n    strategy.entry(\"L\", strategy.long)\nplot(close)\n";
    for source in [indicator, strategy] {
        let program = compile_csil(source);
        let module = compile_chart_wasm_program(&program).expect("compiles");
        let expected = &run(&program, &data, &options).errors[0].message;
        let mut refused = Chart::new(&module);
        assert_eq!(refused.prepare(64), status::OK);
        assert_eq!(
            &refused.init(&request(&data, &options, 64)).unwrap_err(),
            expected
        );
    }
}

/// A close of a whole lot leaves nothing open in a linked chart module.
#[test]
fn whole_lots_close_like_the_interpreters() {
    let program = compile_csil(whole_lot::SOURCE);
    let module = compile_chart_wasm_program(&program).expect("compiles");
    let mut data = synthetic_data(whole_lot::BARS);
    data.syminfo.mincontract = whole_lot::MINCONTRACT;
    let options = RunOptions::default();
    let reference = run(&program, &data, &options);
    whole_lot::assert_closed(&reference);
    let chart = run_chart(&module, &program, &data, &options);
    assert_run_matches(&reference, &chart, whole_lot::BARS, "whole lots");
}

#[test]
fn submatrix_endpoints_are_checked_before_narrowing_on_a_linked_chart() {
    for bounds in ["0, 0, 0, 1", "0, 1, 0, 4294967297", "0, 4294967297, 0, 1"] {
        let source = format!(
            "indicator(\"Range\")\nm = matrix.new_float(2, 2, 7.0)\ns = m.submatrix({bounds})\nplot(s.rows())\n"
        );
        let program = compile_csil(&source);
        let module = compile_chart_wasm_program(&program).expect("linked chart");
        let data = synthetic_data(2);
        let options = RunOptions::default();
        let reference = run(&program, &data, &options);
        let chart = run_chart(&module, &program, &data, &options);
        assert_eq!(
            assert_agrees(&reference, &chart, bounds),
            Agreement::Stopped
        );
    }
}

/// An exit a distance in ticks away fills on an exact touch in a linked chart
/// module.
#[test]
fn tick_distances_fill_on_an_exact_touch_like_the_interpreters() {
    for case in &tick_levels::CASES {
        let program = compile_csil(&case.source());
        let module = compile_chart_wasm_program(&program).expect("compiles");
        let data = case.data(&synthetic_data(case.bars.len()));
        let options = RunOptions::default();
        let reference = run(&program, &data, &options);
        case.assert_filled(&reference);
        let chart = run_chart(&module, &program, &data, &options);
        assert_run_matches(&reference, &chart, case.bars.len(), "tick levels");
    }
}

/// A script's own error stops the run on the bar it happens, with the
/// interpreter's structured error and the bars before it intact.
#[test]
fn a_runtime_error_is_the_interpreters() {
    let source = "//@version=6\nindicator(\"Error\")\nif bar_index == 6\n    runtime.error(\"stop at \" + str.tostring(bar_index))\nplot(close)\n";
    let program = compile_csil(source);
    let module = compile_chart_wasm_program(&program).expect("compiles");
    let data = synthetic_data(12);
    let options = RunOptions::default();
    let reference = run(&program, &data, &options);
    assert_eq!(reference.errors.len(), 1);
    let chart = run_chart(&module, &program, &data, &options);
    assert_eq!(chart.status, 5, "a host error");
    assert_eq!(chart.err_bar, 6);
    assert_eq!(chart.error, wire!(&reference.errors[0]));
    for bar in 0..6 {
        let Value::Float(expected) = reference.plots[0].values[bar] else {
            panic!("bar {bar}");
        };
        assert_eq!(
            chart.plots[0][bar].to_bits(),
            expected.to_bits(),
            "bar {bar}"
        );
    }
}

/// `table.cell` on a bare `na`, and a bare `na` point for a setter of a live
/// drawing or for a constructor, stop both engines at the same instruction.
#[test]
fn a_bare_na_table_or_point_stops_like_the_interpreter() {
    for call in [
        "table.cell(na, 0, 0, \"x\")",
        "label.set_point(label.new(bar_index, close), na)",
        "line.new(first_point=na, second_point=na)",
        "label.new(point=na)",
        "box.new(chart.point.now(1.0), na)",
    ] {
        let source = format!(
            "//@version=6\nindicator(\"Missing\")\nif bar_index == 5\n    {call}\nplot(close)\n"
        );
        let program = compile_csil(&source);
        let module = compile_chart_wasm_program(&program).expect("compiles");
        let data = synthetic_data(12);
        let options = RunOptions::default();
        let reference = run(&program, &data, &options);
        assert_eq!(reference.bars_executed, 5, "{call}");
        let chart = run_chart(&module, &program, &data, &options);
        assert_eq!(
            assert_agrees(&reference, &chart, call),
            Agreement::Stopped,
            "{call}"
        );
    }
}

/// A setter on an `na` drawing does nothing and a copy of one is `na`, before
/// and after bar 6 creates the drawings.
#[test]
fn setters_and_copies_of_na_drawings_match_the_interpreter() {
    let create = "var line l = na\nvar label b = na\nvar box x = na\nvar linefill f = na\ntable t = na\nvar table u = table.new(position.top_left, 1, 1)\n\
                  if bar_index == 6\n    l := line.new(0, low, bar_index, high)\n    b := label.new(0, high, \"t\")\n    \
                  x := box.new(0, high, 1, low)\n    f := linefill.new(l, line.new(0, low, 1, low), color.red)\n";
    for setters in [
        "l.set_x2(bar_index + 5)\nl.set_y2(close)\nl.set_color(close > open ? color.green : color.red)\nl.set_width(2)\n\
         l.set_style(line.style_dashed)\nplot(l.get_x2())\nplot(l.get_y2())\n",
        "b.set_text(\"bar \" + str.tostring(bar_index))\nb.set_text_formatting(text.format_bold + text.format_italic)\n\
         b.set_size(size.large)\nb.set_xy(bar_index + 1, ta.cum(close))\nplot(b.get_x())\nplot(b.get_y())\n\
         plot(str.length(b.get_text()))\n",
        "x.set_top(high + 1)\nx.set_rightbottom(bar_index, low)\nx.set_text_size(12)\n\
         x.set_xloc(1, bar_index * 2, xloc.bar_index)\nplot(x.get_top())\nplot(x.get_right())\nplot(x.get_bottom())\n",
        "f.set_color(close > open ? color.green : color.red)\nlinefill.get_line1(f).set_x1(bar_index)\n\
         t.set_bgcolor(color.new(color.blue, bar_index % 90))\nt.set_frame_width(bar_index % 3)\nu.set_border_width(bar_index % 3)\nplot(l.get_x1())\n",
        "chart.point p = bar_index == 2 ? na : chart.point.from_index(bar_index, close)\nl.set_first_point(p)\n\
         b.set_point(p)\nx.set_top_left_point(p)\nx.set_bottom_right_point(p)\nplot(l.get_y1())\nplot(b.get_x())\n",
        "c = b.copy()\nc.set_y(1.0)\nlabel.copy(b)\nplot(na(c) ? 1 : 0)\nplot(array.size(label.all))\nplot(b.get_y())\n\
         l.copy().set_x1(3)\nplot(array.size(line.all))\n",
        "if bar_index == 8\n    l.delete()\nl.set_xy1(bar_index, close)\nc = l.copy()\nplot(na(c) ? 1 : 0)\nplot(l.get_x1())\n",
        "m = map.new<string, line>()\nm.put(\"l\", l)\nm.get(\"l\").set_xy2(bar_index, close)\nm.get(\"x\").set_x1(1)\n\
         g = matrix.new<box>(1, 1)\ng.get(0, 0).set_left(1)\na = array.from(l, na)\na.get(1).set_x1(4)\nl[1].set_x1(bar_index)\n\
         plot(l.get_x1())\nplot(l.get_x2())\n",
    ] {
        let source = format!("//@version=6\nindicator(\"Set\", overlay=true)\n{create}{setters}");
        assert_source_matches(&source, &RunOptions::default(), &[0, 1, 6, 12]);
    }
    // A script without a constructor never has a drawing.
    for body in [
        "line l = na\nl.set_x2(bar_index)\nl.set_xy1(bar_index, close)\nc = l.copy()\nplot(na(c) ? close : 0)\n",
        "type Holder\n    label b\nh = Holder.new()\nh.b.set_text(\"x\")\nlabel.copy(h.b)\nplot(close)\n",
        "table.set_bgcolor(na, color.red)\nlabel.set_point(na, na)\nplot(close)\n",
        "table t = na\nt.cell_set_text(0, 9, \"x\")\ntable.clear(na, 0, 0)\nt.merge_cells(0, 0, 9, 9)\nplot(close)\n",
    ] {
        let source = format!("//@version=6\nindicator(\"Set\", overlay=true)\n{body}");
        assert_source_matches(&source, &RunOptions::default(), &[0, 1, 5]);
    }
}

/// An evicted label and a deleted box or line are `na`, and setters leave them
/// alone. Their copies are live drawings with the same fields, also after the
/// heap was collected.
#[test]
fn setters_and_copies_of_retired_drawings_match_the_interpreter() {
    for body in [
        "old = label.new(0, 5.0)\nlabel.new(1, 6.0)\nold.set_y(9.0)\nc = old.copy()\nplot(na(old) and not na(c) and c.get_y() == 5.0 and na(old.get_y()) ? 1 : 0)\n",
        "old = box.new(0, 5.0, 1, 4.0)\nold.delete()\nold.set_top(9.0)\nold.set_lefttop(1, 9.0)\nc = box.copy(old)\nplot(na(old) and c.get_top() == 5.0 and array.size(box.all) == bar_index + 1 ? 1 : 0)\n",
        "var old = line.new(0, 1.0, 1, 2.0)\nvar saved = array.from(old)\nif barstate.isfirst\n    old.delete()\n\
         for i = 0 to 20000\n    array.new_float(8, close)\nc = saved.get(0).copy()\nsize = array.size(line.all)\n\
         y = c.get_y2()\nc.delete()\nplot(na(old) and y == 2.0 and size == 1 ? 1 : 0)\n",
    ] {
        let source =
            format!("//@version=6\nindicator(\"Retired\", overlay=true, max_labels_count=1)\n{body}");
        assert_source_matches(&source, &RunOptions::default(), &[1, 4]);
        let outcome = run(
            &compile_csil(&source),
            &synthetic_data(4),
            &RunOptions::default(),
        );
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        assert_eq!(
            outcome.plots[0].values,
            vec![Value::Float(1.0); 4],
            "{body}"
        );
    }
}

/// A map keeps a module's whole heap on its host. The host collects what each
/// bar leaves behind as the interpreter does, so 2,170,000 arrays and objects
/// that live for one bar reach none of the default limits.
#[test]
fn a_heap_that_is_all_the_hosts_never_fills_with_garbage() {
    let source = "//@version=6\nindicator(\"Garbage\")\ntype P\n    float a\n    float b\n\
                  var m = map.new<string, float>()\nm.put(\"n\", close)\nfloat s = 0\n\
                  if bar_index < 31\n    for i = 1 to 23334\n        a = array.from(close)\n\
                  \x20       b = array.new<float>()\n        p = P.new(close, open)\n        s += a.size() + b.size() + p.a\n\
                  plot(s + m.size())\n";
    let module = assert_source_matches(source, &RunOptions::default(), &[32]);
    assert!(!module.layout.native_heap, "the heap is the host's");
}

/// A host heap keeps the objects the interpreter keeps, also those in history
/// cells: at every budget both engines reach the limit in the same bar or not
/// at all.
#[test]
fn a_heap_that_is_all_the_hosts_reaches_a_budget_with_the_interpreters() {
    let source = "//@version=6\nindicator(\"Budget\")\nvar m = map.new<string, float>()\nm.put(\"n\", close)\n\
                  a = array.new_float(bar_index % 5 + 3, close)\nb = a[2]\n\
                  g = array.new_float(bar_index % 11 == 0 ? 40 : 2, open)\n\
                  plot(m.size() + (na(b) ? 0 : b.size()) + g.size())\n";
    let program = compile_csil(source);
    let module = compile_chart_wasm_program(&program).expect("compiles");
    assert!(!module.layout.native_heap, "the heap is the host's");
    let loaded = Loaded::new(&module);
    let data = synthetic_data(120);
    let (mut finished, mut stopped) = (0, 0);
    for limit in 1..=160 {
        let options = RunOptions {
            max_collection_elements: limit,
            ..RunOptions::default()
        };
        let reference = run(&program, &data, &options);
        let chart = run_loaded(&loaded, &module, &program, &data, &options);
        match assert_agrees(&reference, &chart, &format!("element limit {limit}")) {
            Agreement::Finished => finished += 1,
            Agreement::Stopped | Agreement::HandedBack => {
                assert_eq!(
                    (Some(chart.err_bar), Some(chart.err_pc)),
                    (
                        reference.errors[0].bar_index,
                        reference.errors[0].instruction_offset
                    ),
                    "element limit {limit}"
                );
                stopped += 1;
            }
        }
    }
    assert!(finished > 20 && stopped > 20, "{finished} {stopped}");
}

/// How the runs of one sweep stood to the interpreter's, and where the
/// module stopped itself.
#[derive(Debug, Default)]
struct Sweep {
    finished: usize,
    stopped: usize,
    handed_back: usize,
    /// The instructions the module stopped at with the interpreter's error,
    /// by name.
    stops: std::collections::BTreeSet<String>,
    /// Those instructions' offsets.
    stop_pcs: std::collections::BTreeSet<u32>,
    /// The kinds of error it stopped with, by name.
    errors: std::collections::BTreeSet<String>,
    /// The kinds of the interpreter's errors in the runs handed back.
    handed_back_errors: std::collections::BTreeSet<String>,
    /// Why the host handed a run back, when it said.
    reasons: std::collections::BTreeSet<String>,
}

/// Why a linked host hands back an instruction budget stop of the module's
/// own code, and one of a hosted instruction
/// (`pinewasm_vm::aot_host`).
const OWN_BUDGET_STOP: &str =
    "an instruction budget stop in the module's own code is the interpreter's to report";
const HOSTED_BUDGET_STOP: &str =
    "an instruction budget stop takes its source location from the interpreter's reference run";

/// An instruction's name: its variant, without its operands.
fn instruction_name(instruction: &pinewasm_csil::CsilInstr) -> String {
    format!("{instruction:?}")
        .chars()
        .take_while(char::is_ascii_alphanumeric)
        .collect()
}

/// Run `module` under each of `cases` and require every run to stand to the
/// interpreter's in one of the three ways [`agreement`] allows.
fn sweep(
    module: &AotModule,
    program: &CsilProgram,
    data: &MarketData,
    cases: impl IntoIterator<Item = RunOptions>,
    context: &str,
) -> Sweep {
    let loaded = Loaded::new(module);
    let code = &program.main().code;
    let mut seen = Sweep::default();
    for options in cases {
        let reference = run(program, data, &options);
        let chart = run_loaded(&loaded, module, program, data, &options);
        let limits = format!(
            "{context}: string budget {}, {} instructions a bar, {} a run",
            options.max_string_bytes_per_run,
            options.max_instructions_per_bar,
            options.max_instructions_per_run
        );
        match assert_agrees(&reference, &chart, &limits) {
            Agreement::Finished => seen.finished += 1,
            Agreement::Stopped => {
                seen.stopped += 1;
                seen.stops
                    .insert(instruction_name(&code[chart.err_pc as usize]));
                seen.stop_pcs.insert(chart.err_pc);
                seen.errors
                    .insert(format!("{:?}", reference.errors[0].kind));
            }
            Agreement::HandedBack => {
                seen.handed_back += 1;
                seen.handed_back_errors
                    .insert(format!("{:?}", reference.errors[0].kind));
                if let Some(reason) = chart.mismatch.as_str() {
                    seen.reasons.insert(reason.to_string());
                }
            }
        }
    }
    seen
}

/// The least limit the interpreter finishes `program` under, where
/// `limited` gives the options of a limit and a run that finishes under one
/// limit finishes under every larger one.
fn least_limit(
    program: &CsilProgram,
    data: &MarketData,
    limited: impl Fn(u64) -> RunOptions,
) -> u64 {
    let finishes = |limit: u64| run(program, data, &limited(limit)).errors.is_empty();
    let mut high = 1u64;
    while !finishes(high) {
        assert!(high < 1 << 40, "the run finishes under no limit");
        high *= 2;
    }
    let mut low = 0u64;
    while low < high {
        let middle = low + (high - low) / 2;
        if finishes(middle) {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    low
}

/// The string bytes the interpreter reserves over a whole run: the smallest
/// budget it finishes under.
fn string_bytes_reserved(program: &CsilProgram, data: &MarketData, options: &RunOptions) -> usize {
    least_limit(program, data, |budget| RunOptions {
        max_string_bytes_per_run: budget as usize,
        ..options.clone()
    }) as usize
}

/// Sweep the string budget of `program` from nothing to one byte more than
/// the run reserves: every budget when the run reserves at most `dense`
/// bytes, and otherwise a quarter of `dense` budgets at either end and half
/// of it spread between. The interpreter finishes under the last two and
/// stops under every other.
fn sweep_string_budget(
    module: &AotModule,
    program: &CsilProgram,
    data: &MarketData,
    options: &RunOptions,
    dense: usize,
    context: &str,
) -> Sweep {
    let reserved = string_bytes_reserved(program, data, options);
    assert!(reserved > 0, "{context}: the run reserves no string bytes");
    let limited = |budget: usize| RunOptions {
        max_string_bytes_per_run: budget,
        ..options.clone()
    };
    let mut budgets: Vec<usize> = if reserved <= dense {
        (0..=reserved + 1).collect()
    } else {
        // A spread can miss an instruction that reserves a few bytes, so it
        // is joined by the first budget that stops the interpreter at each
        // kind of instruction.
        let mut kinds = std::collections::BTreeSet::new();
        let first_of_each_kind: Vec<usize> = (0..reserved)
            .filter(|&budget| {
                let stopped = run(program, data, &limited(budget)).errors[0]
                    .instruction_offset
                    .expect("the instruction that stopped the run");
                kinds.insert(instruction_name(&program.main().code[stopped as usize]))
            })
            .collect();
        (0..dense / 4)
            .chain((0..reserved).step_by(reserved / (dense / 2)))
            .chain(reserved - dense / 4..=reserved + 1)
            .chain(first_of_each_kind)
            .collect()
    };
    budgets.sort_unstable();
    budgets.dedup();
    let stops = budgets.iter().filter(|&&budget| budget < reserved).count();
    let seen = sweep(
        module,
        program,
        data,
        budgets.iter().map(|&budget| limited(budget)),
        context,
    );
    assert_eq!(seen.finished, 2, "{context}: {seen:?}");
    assert_eq!(
        seen.stopped + seen.handed_back,
        stops,
        "{context}: {seen:?}"
    );
    seen
}

/// The interpreter reserves string bytes at instructions a linked module
/// runs itself: where it pushes a string constant, where an
/// `alertcondition` fires, and where it copies an object's string fields.
/// The module keeps the budget with its host, so it stops under every
/// budget the interpreter stops under, on the same bar, at the same
/// instruction, with the interpreter's error, and finishes under the rest.
/// None of these runs is handed back.
#[test]
fn the_string_budget_stops_a_linked_module_where_it_stops_the_interpreter() {
    let split_body = {
        let mut source = String::from(
            "//@version=6\nindicator(\"Split\", overlay=true)\ntype Tag\n    string name\n    float value\nvar float acc = 0.0\nstring last = na\nif bar_index % 3 == 0\n    label.new(bar_index, high, \"bar \" + str.tostring(bar_index))\n",
        );
        for i in 0..150 {
            source.push_str(&format!(
                "if bar_index % {} == {}\n    last := \"v{i}\"\n    acc += last == \"v{}\" ? {i} : 1\n",
                i % 4 + 2,
                i % 2,
                i / 2,
            ));
        }
        source.push_str("copied = Tag.copy(Tag.new(last, acc))\nplot(copied.value)\n");
        source
    };
    // (what the case holds, its source, its bars, the instructions the
    // sweep must see the module stop at, and whether it has host sites)
    let cases: [(&str, &str, usize, &[&str], bool); 10] = [
        (
            "constants compared in a loop",
            "//@version=6\nindicator(\"Constants\")\nmode = input.string(\"slow\", options=[\"fast\", \"slow\"])\nfloat total = 0.0\nfor i = 0 to 3\n    total += mode == \"fast\" ? i * close : mode == \"slow\" ? i : 0\nside = bar_index % 2 == 0 ? \"even\" : \"odd\"\nplot(total + (side == \"even\" ? 1 : 0))\n",
            24,
            &["PushStr"],
            false,
        ),
        (
            "alert conditions with a literal, an omitted and a stored message",
            "//@version=6\nindicator(\"Alerts\")\nvar string note = \"a stored text\"\nalertcondition(close > open, \"Up\", \"closed up\")\nalertcondition(close < open, \"Down\")\nalertcondition(close > open[1], \"Mixed\", note)\nplot(close)\n",
            16,
            &["PushStr", "AlertCondition"],
            false,
        ),
        (
            "an alert condition whose message is na",
            "//@version=6\nindicator(\"Na\")\nstring missing = false ? \"\" : na\nalertcondition(close > open, \"Up\", missing)\nplot(close)\n",
            12,
            &["PushStr", "AlertCondition"],
            false,
        ),
        (
            "text built on the host",
            "//@version=6\nindicator(\"Text\", overlay=true)\ntext = \"bar \" + str.tostring(bar_index) + (close > open ? \" up\" : \" down\")\nif bar_index % 3 == 0\n    label.new(bar_index, high, text)\nif bar_index % 4 == 0\n    log.info(\"close {0}\", close)\nif bar_index % 5 == 0\n    alert(str.format(\"{0} at {1}\", \"bar\", bar_index), alert.freq_all)\nplot(str.length(text))\n",
            8,
            &["PushStr", "StrConcat", "CallPure", "Log", "Alert"],
            true,
        ),
        (
            "collections of strings",
            "//@version=6\nindicator(\"Collections\")\nnames = array.new_string(0)\narray.push(names, \"a\" + str.tostring(bar_index % 3))\narray.push(names, \"tail\")\njoined = array.join(names, \",\")\nm = map.new<string, float>()\nmap.put(m, joined, close)\nplot(map.size(m) + str.length(joined) + array.size(str.split(joined, \",\")))\n",
            8,
            &["PushStr", "StrConcat", "CallCollection"],
            true,
        ),
        (
            "objects with string fields, copied on the native heap",
            "//@version=6\nindicator(\"Objects\")\ntype Tag\n    string name\n    float value\n    string note\nt = Tag.new(bar_index % 2 == 0 ? \"even\" : \"odd\", close, bar_index % 3 == 0 ? na : \"n\")\nu = Tag.copy(t)\nplot(u.value)\nplot(u.name == \"even\" ? 1 : 0)\n",
            12,
            &["PushStr", "CopyObject"],
            false,
        ),
        (
            "a strategy's order names and comments",
            "//@version=6\nstrategy(\"Orders\", overlay=true)\nif bar_index % 5 == 1\n    strategy.entry(\"Long \" + str.tostring(bar_index % 2), strategy.long, comment=\"in\")\nif bar_index % 5 == 4\n    strategy.close_all(comment=\"out\")\nplot(strategy.position_size)\n",
            14,
            &["PushStr", "StrConcat", "Order"],
            true,
        ),
        (
            "a program carried into float code",
            "//@version=6\nindicator(\"Carried\")\nn = input.int(7, \"N\")\nvar int acc = 0\nacc := acc + n / 2\nside = bar_index % 2 == 0 ? \"a\" : \"b\"\ns = str.tostring(volume) + \"x\"\nalertcondition(side == \"a\", \"A\", \"side a\")\nplot(acc + str.length(s))\n",
            10,
            &["PushStr", "StrConcat", "AlertCondition"],
            true,
        ),
        (
            "a body split into several functions",
            &split_body,
            7,
            &["PushStr", "CallPure", "CopyObject"],
            true,
        ),
        (
            "an object kept across bars whose string field the host built",
            "//@version=6\nindicator(\"Kept\")\ntype Tag\n    string name\n    float value\nvar Tag kept = Tag.new(\"first\", 0.0)\nif bar_index % 2 == 0\n    kept := Tag.new(str.tostring(bar_index % 3), close)\nu = Tag.copy(kept)\nplot(u.value + str.length(u.name))\n",
            10,
            &["PushStr", "CallPure", "CopyObject"],
            true,
        ),
    ];
    for (what, source, bars, stops, hosted) in cases {
        let program = compile_csil(source);
        let split = program.main().code.len() > 1_000;
        let module =
            compile_chart_wasm_program(&program).unwrap_or_else(|error| panic!("{what}: {error}"));
        assert_eq!(
            !module.layout.host_sites.is_empty(),
            hosted,
            "{what}: host sites {:?}",
            module.layout.host_sites
        );
        let data = synthetic_data(bars);
        // A run of the split body costs some thirty times a run of any
        // other, so its sweep tries fewer budgets.
        let dense = if split { 128 } else { 2_048 };
        let seen = sweep_string_budget(
            &module,
            &program,
            &data,
            &RunOptions::default(),
            dense,
            what,
        );
        assert_eq!(seen.handed_back, 0, "{what}: {seen:?}");
        for stop in stops {
            assert!(
                seen.stops.contains(*stop),
                "{what}: no run stopped at a {stop}: {:?}",
                seen.stops
            );
        }
        // An alert condition reserves its message's bytes where it fires:
        // every one of them is where some budget ends.
        for (pc, instruction) in program.main().code.iter().enumerate() {
            let native = !module
                .layout
                .host_sites
                .iter()
                .any(|site| site.pc as usize == pc);
            if native && matches!(instruction, pinewasm_csil::CsilInstr::AlertCondition) {
                assert!(
                    seen.stop_pcs.contains(&(pc as u32)),
                    "{what}: no run stopped at the alert condition at {pc}"
                );
            }
        }
    }

    // What the cases above rest on: the object cases copy on the native
    // heap, the carried case needs the carry, and the split case is split.
    for case in [5, 8, 9] {
        let program = compile_csil(cases[case].1);
        assert!(
            compile_chart_wasm_program(&program)
                .expect("compiles")
                .layout
                .native_heap,
            "{}",
            cases[case].0
        );
    }
    assert!(pinewasm_aot::analysis::analyze(&compile_csil(cases[7].1)).is_err());
    assert!(compile_csil(&split_body).main().code.len() > 1_000);
}

/// A string input the request overrides with a text the program does not
/// hold gets a handle of its own from the linked host. The budget is the
/// same whatever the input holds, since reading an input reserves nothing.
#[test]
fn the_string_budget_is_kept_under_string_input_overrides() {
    let source = "//@version=6\nindicator(\"Inputs\")\nmode = input.string(\"slow\", options=[\"fast\", \"slow\"])\nname = input.string(\"plain\")\nalertcondition(close > open, \"Up\", \"up\")\nplot(mode == \"fast\" ? 1 : name == \"plain\" ? 2 : 3)\n";
    let program = compile_csil(source);
    let module = compile_chart_wasm_program(&program).expect("compiles");
    assert!(module.layout.host_sites.is_empty());
    let data = synthetic_data(9);
    let mut reserved = Vec::new();
    for name in [None, Some("a text the constant pool does not hold")] {
        let mut options = RunOptions::default();
        if let Some(name) = name {
            options
                .inputs
                .insert(program.inputs[1].id, InputValue::String(name.to_string()));
        }
        let seen = sweep_string_budget(&module, &program, &data, &options, 2_048, source);
        assert_eq!(seen.handed_back, 0, "{seen:?}");
        reserved.push(string_bytes_reserved(&program, &data, &options));
    }
    assert_eq!(reserved[0], reserved[1]);
}

/// Every linked fixture under three string budgets: a module finishes
/// where the interpreter finishes and stops where it stops, except the fixture
/// that is declined before emission because its repeated table constructor
/// needs alias invalidation in module memory.
#[test]
fn every_public_fixture_keeps_the_string_budget() {
    let mut files = Vec::new();
    collect_pine_files(Path::new("../../tests/compile-pass"), &mut files);
    files.sort();
    let data = synthetic_data(48);
    let (mut finished, mut stopped, mut rerouted, mut refused) =
        (0usize, 0usize, Vec::new(), Vec::new());
    for path in &files {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let source = std::fs::read_to_string(path).expect("fixture");
        let result = compile(&source, CompileOptions::default());
        let Some(program) = result.program else {
            continue;
        };
        if result
            .diagnostics
            .iter()
            .any(pinewasm_span::Diagnostic::is_error)
        {
            continue;
        }
        let module = match compile_chart_wasm_program(&program) {
            Ok(module) => module,
            Err(error) => {
                refused.push(format!("{name}: {error}"));
                continue;
            }
        };
        let loaded = Loaded::new(&module);
        for budget in [0, 96, 4_096] {
            let options = RunOptions {
                max_string_bytes_per_run: budget,
                ..RunOptions::default()
            };
            let reference = run(&program, &data, &options);
            let chart = run_loaded(&loaded, &module, &program, &data, &options);
            if chart.status == status::ABI_MISMATCH && !chart.mismatch.is_null() {
                if !rerouted.contains(&name) {
                    rerouted.push(name.clone());
                }
                continue;
            }
            match assert_agrees(
                &reference,
                &chart,
                &format!("{name}, string budget {budget}"),
            ) {
                Agreement::Finished => finished += 1,
                Agreement::Stopped => stopped += 1,
                Agreement::HandedBack => panic!("{name}, string budget {budget}: handed back"),
            }
        }
    }
    eprintln!(
        "[chart string budgets] finished={finished} stopped={stopped} rerouted={rerouted:?} refused={refused:?}"
    );
    assert!(rerouted.is_empty());
    assert_eq!(
        refused,
        ["drawings.pine: unsupported opcode for AOT: table position replacement requires interpreter"]
    );
    assert!(
        finished >= 100 && stopped >= 15,
        "finished {finished}, stopped {stopped}"
    );
}

/// A bar that spends its instructions and a run that spends its string
/// bytes stop the interpreter at whichever instruction comes first. A module
/// stops with it on the string budget, with its error, and hands an
/// instruction budget stop of its own code back, whichever of its two code
/// paths the bar is on: the one that charges a window of instructions at
/// once, or the one it falls back to when the bar's budget does not cover
/// the window. The programs carry no unoptimized form, so a hosted
/// instruction that spends the bar's budget stops with the interpreter's
/// error too.
#[test]
fn the_string_and_instruction_budgets_stop_in_the_interpreters_order() {
    fn per_bar(limit: u64) -> RunOptions {
        RunOptions {
            max_instructions_per_bar: limit,
            ..RunOptions::default()
        }
    }
    fn per_run(limit: u64) -> RunOptions {
        RunOptions {
            max_instructions_per_run: limit,
            ..RunOptions::default()
        }
    }
    /// The options of an instruction budget.
    type Budget = fn(u64) -> RunOptions;
    for (source, hosted) in [
        (
            "//@version=6\nindicator(\"Both\")\nmode = input.string(\"slow\", options=[\"fast\", \"slow\"])\nfloat total = 0.0\nfor i = 0 to 5\n    total += mode == \"fast\" ? i * close : mode == \"slow\" ? i : 0\nalertcondition(total > 2, \"High\", \"total is high\")\nplot(total)\n",
            false,
        ),
        (
            "//@version=6\nindicator(\"Both, hosted\", overlay=true)\ntext = \"bar \" + str.tostring(bar_index) + (close > open ? \" up\" : \" down\")\nif bar_index % 2 == 0\n    label.new(bar_index, high, text)\nplot(str.length(text))\n",
            true,
        ),
    ] {
        let mut program = compile_csil(source);
        program.functions[0].budget_reference = None;
        let module = compile_chart_wasm_program(&program).expect("compiles");
        assert_eq!(!module.layout.host_sites.is_empty(), hosted, "{source}");
        let data = synthetic_data(5);
        let strings = string_bytes_reserved(&program, &data, &RunOptions::default());
        // A module with host sites hands a run back at the first of them
        // once less is left of the run's budget than of the bar's, whether
        // or not the interpreter would finish (§6), so only the module
        // without one meets the run's budget here.
        let budgets: &[Budget] = if hosted {
            &[per_bar]
        } else {
            &[per_bar, per_run]
        };
        for &budget in budgets {
            let instructions = least_limit(&program, &data, budget);
            assert!(strings > 0 && instructions > 0, "{source}");
            // Some forty of each budget, from none to one more than enough.
            let spread = |enough: u64| {
                (0..=enough + 1)
                    .step_by((enough as usize / 40).max(1))
                    .chain([enough, enough + 1])
            };
            let cases = spread(instructions).flat_map(|limit| {
                spread(strings as u64).map(move |bytes| RunOptions {
                    max_string_bytes_per_run: bytes as usize,
                    ..budget(limit)
                })
            });
            let seen = sweep(&module, &program, &data, cases, source);
            assert!(
                seen.finished >= 4 && seen.stopped > 100 && seen.handed_back > 100,
                "{seen:?}\n{source}"
            );
            // Every string budget stop is the module's own.
            assert!(seen.errors.contains("StringLimitExceeded"), "{seen:?}");
            assert!(
                seen.handed_back_errors
                    .iter()
                    .all(|kind| kind.ends_with("InstructionLimitExceeded")),
                "{seen:?}\n{source}"
            );
            assert_eq!(
                seen.reasons.iter().map(String::as_str).collect::<Vec<_>>(),
                [OWN_BUDGET_STOP],
                "{source}"
            );
            // And so is the stop of a hosted instruction that spent the
            // bar's budget.
            assert_eq!(
                seen.errors.contains("InstructionLimitExceeded"),
                hosted,
                "{seen:?}\n{source}"
            );
        }
    }
}

/// An instruction budget stop is the interpreter's to report, for two
/// reasons. The interpreter does not always report it at the stopped
/// instruction: when the program carries its unoptimized form, the
/// interpreter runs that form too and, if it stops on the same bar with the
/// same results, reports where that run stopped. And the error depends on
/// the order of an instruction's own checks. So a module hands back every
/// such stop its own code makes. A hosted instruction that spends the bar's
/// budget is the interpreter's own code: its error stands, unless the
/// program carries that form, and then it is handed back too.
#[test]
fn an_instruction_budget_stop_is_handed_back_or_the_interpreters() {
    fn per_bar(limit: u64) -> RunOptions {
        RunOptions {
            max_instructions_per_bar: limit,
            ..RunOptions::default()
        }
    }
    fn per_run(limit: u64) -> RunOptions {
        RunOptions {
            max_instructions_per_run: limit,
            ..RunOptions::default()
        }
    }
    /// The options of one budget, and which budget that is.
    type Budget = (&'static str, fn(u64) -> RunOptions);
    for (source, bars, hosted) in [
        (
            "//@version=6\nindicator(\"Budget\")\nfloat total = 0.0\nfor i = 0 to bar_index * 3\n    total += i\nplot(total)\n",
            12,
            false,
        ),
        (
            "//@version=6\nindicator(\"Hosted budget\", overlay=true)\nstring text = \"\"\nfor i = 0 to bar_index\n    text := text + str.tostring(i)\nif bar_index % 4 == 0\n    label.new(bar_index, high, text)\nplot(str.length(text))\n",
            10,
            true,
        ),
    ] {
        let program = compile_csil(source);
        assert!(
            program.main().budget_reference.is_some(),
            "the fixture must carry its unoptimized form:\n{source}"
        );
        let data = synthetic_data(bars);
        let budgets = (0..120)
            .chain((120..9_000).step_by(37))
            .chain([100_000, 10_000_000]);

        // A module with host sites hands a run back at the first of them
        // once less is left of the run's budget than of the bar's, whether
        // or not the interpreter would finish (§6). Only the module without
        // one is swept over the run's budget.
        let kinds: &[Budget] = if hosted {
            &[("a bar", per_bar)]
        } else {
            &[("a bar", per_bar), ("a run", per_run)]
        };

        // As compiled: every stop is handed back. A hosted instruction's
        // gives the second reason.
        let module = compile_chart_wasm_program(&program).expect("compiles");
        assert_eq!(!module.layout.host_sites.is_empty(), hosted, "{source}");
        for &(kind, options) in kinds {
            let seen = sweep(&module, &program, &data, budgets.clone().map(options), source);
            assert!(
                seen.finished > 0 && seen.handed_back > 20 && seen.stopped == 0,
                "{kind}: {seen:?}\n{source}"
            );
            let reasons: Vec<&str> = seen.reasons.iter().map(String::as_str).collect();
            if hosted {
                assert_eq!(reasons, [OWN_BUDGET_STOP, HOSTED_BUDGET_STOP], "{kind}");
            } else {
                assert_eq!(reasons, [OWN_BUDGET_STOP], "{kind}");
            }
        }

        // Without the unoptimized form a hosted instruction's stop stands,
        // with the interpreter's error, and the module's own are still
        // handed back.
        let mut plain = program.clone();
        plain.functions[0].budget_reference = None;
        let module = compile_chart_wasm_program(&plain).expect("compiles");
        for &(kind, options) in kinds {
            let seen = sweep(&module, &plain, &data, budgets.clone().map(options), source);
            assert!(
                seen.finished > 0 && seen.handed_back > 20,
                "{kind}: {seen:?}\n{source}"
            );
            assert_eq!(
                seen.reasons.iter().map(String::as_str).collect::<Vec<_>>(),
                [OWN_BUDGET_STOP],
                "{kind}"
            );
            if hosted {
                assert!(seen.stopped > 20, "{kind}: {seen:?}\n{source}");
                let code = &plain.main().code;
                for &pc in &seen.stop_pcs {
                    assert!(
                        module.layout.host_sites.iter().any(|site| site.pc == pc),
                        "{kind}: the module stopped at {:?}, which is no host site",
                        code[pc as usize]
                    );
                }
            } else {
                assert_eq!(seen.stopped, 0, "{kind}: {seen:?}\n{source}");
            }
        }
    }

    // Find a budget that exercises source remapping in each fixture.
    // Instruction costs change as the compiler evolves, so a fixed budget
    // need not keep stopping where the interpreter run reports another span.
    let drawings_source =
        std::fs::read_to_string(Path::new("../../tests/compile-pass/drawings.pine"))
            .expect("drawings fixture");
    let drawings = compile_csil(&drawings_source);
    assert_eq!(
        compile_chart_wasm_program(&drawings).unwrap_err(),
        AotError::UnsupportedOpcode("table position replacement requires interpreter".into())
    );

    let fixture = "loops.pine";
    let source = std::fs::read_to_string(Path::new("../../tests/compile-pass").join(fixture))
        .expect("fixture");
    let program = compile_csil(&source);
    let module = compile_chart_wasm_program(&program).expect("compiles");
    let data = synthetic_data(48);
    let (options, reference) = (1..=1_000)
        .find_map(|limit| {
            let options = per_bar(limit);
            let reference = run(&program, &data, &options);
            let error = reference.errors.first()?;
            if error.kind != pinewasm_vm::RuntimeErrorKind::InstructionLimitExceeded {
                return None;
            }
            let reported = error.span?;
            let stopped = program.main().source_map[error.instruction_offset? as usize];
            ((stopped.start, stopped.end) != (reported.start, reported.end))
                .then_some((options, reference))
        })
        .unwrap_or_else(|| panic!("{fixture}: no budget exercises source remapping"));
    let chart = run_chart(&module, &program, &data, &options);
    assert_agrees(&reference, &chart, fixture);
    assert_eq!(chart.status, status::ABI_MISMATCH, "{fixture}");
    assert!(
        chart.mismatch == json!(OWN_BUDGET_STOP) || chart.mismatch == json!(HOSTED_BUDGET_STOP),
        "{fixture}: {}",
        chart.mismatch
    );
    assert_eq!(chart.error, Json::Null, "{fixture}");
}

/// The interpreter looks at the object a copy is given before it charges
/// for the copy's fields, and the module's code charges first. When the
/// object is `na` and the bar's budget covers the copy but not its fields,
/// the interpreter reports the missing object where the module's code runs
/// out of budget. That stop is handed back like every instruction budget
/// stop of the module's own code, so the interpreter's error is the one
/// reported, under every budget.
#[test]
fn a_copy_of_a_missing_object_is_the_interpreters_to_report_under_any_budget() {
    let source = "//@version=6\nindicator(\"Copy\")\ntype Tag\n    float a\n    float b\n    float c\n    float d\nTag t = bar_index % 2 == 1 ? Tag.new(close, open, high, low) : na\nu = Tag.copy(t)\nplot(u.a)\n";
    let mut program = compile_csil(source);
    program.functions[0].budget_reference = None;
    let module = compile_chart_wasm_program(&program).expect("compiles");
    assert!(
        module.layout.native_heap && module.layout.host_sites.is_empty(),
        "the copy must be the module's own"
    );
    let data = synthetic_data(6);
    let seen = sweep(
        &module,
        &program,
        &data,
        (0..60).map(|limit| RunOptions {
            max_instructions_per_bar: limit,
            ..RunOptions::default()
        }),
        source,
    );
    // The first bar's object is missing, so no budget finishes, and every
    // run is the interpreter's to report.
    assert_eq!((seen.finished, seen.stopped), (0, 0), "{seen:?}");
    assert_eq!(
        seen.handed_back_errors
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["InstructionLimitExceeded", "NaFieldAccess"],
        "{seen:?}"
    );
}

/// A `ta.*` call reads a parameter that is calculated from an input, or that
/// changes, in the module's own code. A second run with another selected value
/// uses that one.
#[test]
fn runtime_ta_parameters_match_the_interpreter() {
    let calls = [
        ("[a, b, c] = ta.bb(close, 5, x / 2)", "a + b * 2 + c * 3"),
        ("a = ta.bbw(close, 5, x / 2)", "a"),
        ("[a, b, c] = ta.kc(close, 5, x / 2)", "a + b * 2 + c * 3"),
        ("a = ta.kcw(close, 5, x / 2, false)", "a"),
        ("[a, b] = ta.supertrend(x / 2, 4)", "a + b"),
        (
            "[a, b] = ta.supertrend(bar_index % 3 == 0 ? x : x / 3, 4)",
            "a + b",
        ),
        ("a = ta.alma(close, 6, x / 4, x * 2)", "a"),
        ("a = ta.sar(x / 100, x / 90, x / 10)", "a"),
        (
            "a = ta.percentile_linear_interpolation(close, 7, x * 20)",
            "a",
        ),
        ("a = ta.percentile_nearest_rank(close, 7, x * 20)", "a"),
        ("a = ta.linreg(close, 5, math.round(x))", "a"),
    ];
    for (call, value) in calls {
        let source = format!(
            "//@version=6\nindicator(\"P\")\nx = input.float(2.0)\n{call}\nplot({value})\n"
        );
        let program = compile_csil(&source);
        assert_ne!(program.ta_states[0].runtime_params, 0, "{call}");
        let module = compile_chart_wasm_program(&program).expect("compiles");
        assert!(module.layout.host_sites.is_empty(), "{call}");
        for selected in [None, Some(0.5), Some(3.25), Some(2.0)] {
            let options = RunOptions {
                inputs: selected
                    .map(|value| (0, pinewasm_hir::InputValue::Float(value)))
                    .into_iter()
                    .collect(),
                ..RunOptions::default()
            };
            for bars in [1, 3, 90] {
                let data = synthetic_data(bars);
                let reference = run(&program, &data, &options);
                let chart = run_chart(&module, &program, &data, &options);
                assert_eq!(
                    assert_agrees(&reference, &chart, &source),
                    Agreement::Finished,
                    "{call} {selected:?}"
                );
            }
        }
    }
}

/// The same for a length that sizes no window. One module serves every
/// selection, and hands an illegal one back at the call.
#[test]
fn runtime_ta_lengths_match_the_interpreter() {
    let calls = [
        ("a = ta.rma(close, n / 2)", "a"),
        ("a = ta.rsi(close, n / 2)", "a"),
        ("a = ta.atr(n / 2)", "a"),
        ("a = ta.tsi(close, n / 2, n / 3)", "a"),
        ("a = ta.kcw(close, n / 2, 2)", "a"),
        (
            "[a, b, c] = ta.macd(close, n / 3, n / 2, timeframe.multiplier + 2)",
            "a + b * 2 + c * 3",
        ),
        ("[a, b, c] = ta.kc(close, n / 2, 2)", "a + b * 2 + c * 3"),
        ("[a, b, c] = ta.dmi(n / 2, n / 3)", "a + b * 2 + c * 3"),
        ("[a, b] = ta.supertrend(2, n / 2)", "a + b"),
    ];
    for (call, value) in calls {
        let source =
            format!("//@version=6\nindicator(\"P\")\nn = input.int(7)\n{call}\nplot({value})\n");
        let program = compile_csil(&source);
        assert_ne!(program.ta_states[0].runtime_params, 0, "{call}");
        let module = compile_chart_wasm_program(&program).expect("compiles");
        // The VM gives the module only the multiplier of the chart's timeframe.
        for site in &module.layout.host_sites {
            let read = &program.main().code[site.pc as usize];
            assert!(
                matches!(
                    read,
                    pinewasm_csil::CsilInstr::ReadBuiltin {
                        source: pinewasm_hir::BuiltinSeries::TimeframeMultiplier,
                        ..
                    }
                ),
                "{call}: {read:?}"
            );
        }
        for (selected, agreement) in [
            (7, Agreement::Finished),
            (12, Agreement::Finished),
            (40, Agreement::Finished),
            (0, Agreement::HandedBack),
            (600_002, Agreement::HandedBack),
        ] {
            let options = RunOptions {
                inputs: [(0, pinewasm_hir::InputValue::Int(selected))].into(),
                ..RunOptions::default()
            };
            let data = synthetic_data(90);
            let reference = run(&program, &data, &options);
            let chart = run_chart(&module, &program, &data, &options);
            assert_eq!(
                assert_agrees(&reference, &chart, &source),
                agreement,
                "{call} {selected}"
            );
        }
    }
}

/// `ta.wma`, `ta.mom` and `ta.roc` read a calculated length in a window that
/// the module holds, in the script and in a request.
#[test]
fn calculated_window_lengths_match_the_interpreter() {
    let hull =
        "ta.wma(2 * ta.wma(close, n / 2) - ta.wma(close, n), math.round(math.sqrt(n)))".to_owned();
    for call in [
        "ta.wma(close, n / 2)".to_owned(),
        "ta.mom(close, n / 2)".to_owned(),
        "ta.roc(close, n / 2)".to_owned(),
        format!("request.security(syminfo.tickerid, \"W\", {hull})"),
        hull,
    ] {
        let source = format!("//@version=6\nindicator(\"P\")\nn = input.int(7)\nplot({call})\n");
        let program = compile_csil(&source);
        let module = compile_chart_wasm_program(&program).expect("compiles");
        let request = call.starts_with("request");
        assert!(request || module.layout.host_sites.is_empty(), "{call}");
        for (selected, agreement) in [
            (7, Agreement::Finished),
            (12, Agreement::Finished),
            (40, Agreement::Finished),
            (0, Agreement::HandedBack),
            (600_002, Agreement::HandedBack),
        ] {
            let options = RunOptions {
                inputs: [(0, pinewasm_hir::InputValue::Int(selected))].into(),
                ..RunOptions::default()
            };
            let data = synthetic_data(90);
            let reference = run(&program, &data, &options);
            let chart = run_chart(&module, &program, &data, &options);
            let found = assert_agrees(&reference, &chart, &source);
            // The host runs the request, so it reports the stop itself.
            if agreement == Agreement::Finished || !request {
                assert_eq!(found, agreement, "{call} {selected}");
            } else {
                assert_ne!(found, Agreement::Finished, "{call} {selected}");
            }
        }
    }
}

/// A call reads a flag that comes from an input or from the bar, and an offset
/// of either sign, in the module's own code.
#[test]
fn flags_and_negative_offsets_follow_each_run() {
    for (call, value) in [
        ("a = ta.stdev(close, 5, b)", "a"),
        ("a = ta.variance(close, 5, close > open)", "a"),
        ("a = ta.variance(close, 5, b and close > open)", "a"),
        (
            "[a, c, d] = ta.kc(close, 5, n * 0.5, b)",
            "a + c * 2 + d * 3",
        ),
        ("a = ta.kcw(close, 5, 2, b)", "a"),
        ("a = ta.alma(close, 6, 0.55, 2, b)", "a"),
        ("a = ta.tr(b)", "a"),
        ("a = ta.linreg(close, 5, n)", "a"),
        ("a = ta.linreg(close, 5, n * 2 - 1)", "a"),
        ("a = ta.linreg(close, 5, b ? n : -n)", "a"),
    ] {
        let source = format!(
            "//@version=6\nindicator(\"P\")\nb = input.bool(true)\nn = input.int(1)\n{call}\nplot({value})\n"
        );
        let program = compile_csil(&source);
        let module = compile_chart_wasm_program(&program).expect("compiles");
        assert!(module.layout.host_sites.is_empty(), "{call}");
        for (flag, offset) in [(true, 1), (false, -1), (true, -7), (false, 3), (true, 1)] {
            let options = RunOptions {
                inputs: [
                    (0, pinewasm_hir::InputValue::Bool(flag)),
                    (1, pinewasm_hir::InputValue::Int(offset)),
                ]
                .into(),
                ..RunOptions::default()
            };
            for bars in [1, 3, 90] {
                let data = synthetic_data(bars);
                let reference = run(&program, &data, &options);
                let chart = run_chart(&module, &program, &data, &options);
                assert_eq!(
                    assert_agrees(&reference, &chart, &source),
                    Agreement::Finished,
                    "{call} {flag} {offset}"
                );
            }
        }
    }
}

/// A parameter out of range stops the interpreter at its call. The module
/// hands that run back, and also one whose `ta.supertrend` factor is `na`,
/// which the interpreter finishes.
#[test]
fn a_ta_parameter_the_module_cannot_use_is_handed_back() {
    let data = synthetic_data(40);
    for (call, bad) in [
        ("ta.alma(close, 6, 0.85, x - 1)", 1.0),
        ("ta.sar(x - 1, 0.02, 0.2)", 0.5),
        ("ta.percentile_nearest_rank(close, 7, x * 20)", 5.5),
        ("ta.linreg(close, 5, math.round(x) * -40000)", 3.0),
    ] {
        let source = format!(
            "//@version=6\nindicator(\"P\")\nx = input.float(2.0)\nplot(bar_index < 20 ? close : {call})\n"
        );
        let program = compile_csil(&source);
        let module = compile_chart_wasm_program(&program).expect("compiles");
        let options = RunOptions {
            inputs: [(0, pinewasm_hir::InputValue::Float(bad))].into(),
            ..RunOptions::default()
        };
        let reference = run(&program, &data, &options);
        assert_eq!(
            reference.errors[0].kind,
            pinewasm_vm::RuntimeErrorKind::InvalidTaLength,
            "{call}"
        );
        let chart = run_chart(&module, &program, &data, &options);
        assert_eq!(chart.status, status::ABI_MISMATCH, "{call}");
        assert_eq!(
            Some(chart.err_pc),
            reference.errors[0].instruction_offset,
            "{call}"
        );
        assert_eq!(
            assert_agrees(&reference, &chart, &source),
            Agreement::HandedBack
        );
    }
    let source = "//@version=6\nindicator(\"P\")\n[a, b] = ta.supertrend(bar_index == 20 ? na : 1.5, 4)\nplot(a)\nplot(b)\n";
    let program = compile_csil(source);
    let module = compile_chart_wasm_program(&program).expect("compiles");
    let reference = run(&program, &data, &RunOptions::default());
    assert!(reference.errors.is_empty(), "{:?}", reference.errors);
    let chart = run_chart(&module, &program, &data, &RunOptions::default());
    assert_eq!((chart.status, chart.err_bar), (status::ABI_MISMATCH, 20));
}

/// A median, a mode or a pivot runs in a linked chart only in a request, which
/// the module's host works out. A missing length or width gives the
/// interpreter's values there.
#[test]
fn requested_windows_without_a_length_match_in_linked_charts() {
    for call in [
        "ta.median(close, n)",
        "ta.mode(close, n)",
        "ta.pivothigh(n, n)",
        "ta.pivotlow(close, 1, n)",
    ] {
        for timeframe in ["timeframe.period", "\"1W\""] {
            for length in ["bar_index % 4 + 1", "(bar_index % 7 + 3) / 2"] {
                let source = format!(
                    "//@version=6\nindicator(\"L\")\n\
                     int n = bar_index < 3 or bar_index % 7 == 5 ? na : {length}\n\
                     plot(request.security(syminfo.tickerid, {timeframe}, {call}))\n"
                );
                assert_source_matches(&source, &RunOptions::default(), &[4, 300]);
            }
        }
    }
}

/// A history offset computed at run time that no history buffer holds stops
/// the run in the module's own code. The linked host builds the
/// interpreter's error for it, which names the offset and the limit. A
/// larger buffer holds any other offset, so the run is handed back to the
/// interpreter, which starts again with one and finishes.
#[test]
fn a_history_stop_is_the_interpreters() {
    let fixture = std::fs::read_to_string("../../tests/compile-pass/dynamic_history_offset.pine")
        .expect("fixture");
    for (source, bars, message, carried) in [
        // The bars of the module hold every value of `close`.
        (fixture.as_str(), 600, None, false),
        // A series of the script's own, read past the buffer the script declares.
        (
            "//@version=6\nindicator(\"Own series\", max_bars_back=20)\nspread = high - low\nplot(spread[bar_index % 30])\n",
            64,
            None,
            false,
        ),
        (
            "//@version=6\nindicator(\"Own series\", max_bars_back=20)\nspread = high - low\nplot(spread[bar_index < 30 ? 2 : 5001])\n",
            64,
            Some("history offset 5001 exceeds the max_bars_back limit of 5000"),
            false,
        ),
        // An offset the module carries as a float (a kept quotient): 3.5
        // bars times three thousand.
        (
            "//@version=6\nindicator(\"Carried\", max_bars_back=20)\nn = input.int(7)\noff = n / 2 * (bar_index < 30 ? 2 : 3000)\nplot(close[off])\n",
            40,
            Some("history offset 10500 exceeds the max_bars_back limit of 10000"),
            true,
        ),
    ] {
        let own = source.contains("spread");
        let program = compile_csil(source);
        assert_eq!(
            pinewasm_aot::analysis::analyze(&program).is_err(),
            carried,
            "{source}"
        );
        let module = compile_chart_wasm_program(&program).expect("compiles");
        assert!(module.layout.host_sites.is_empty(), "{source}");
        let data = synthetic_data(bars);
        let options = RunOptions::default();
        let reference = run(&program, &data, &options);
        let chart = run_chart(&module, &program, &data, &options);
        if let Some(message) = message {
            assert_eq!(
                reference.errors[0].kind,
                pinewasm_vm::RuntimeErrorKind::HistoryBufferLimitExceeded
            );
            assert_eq!(reference.errors[0].message, message);
            assert_eq!(
                assert_agrees(&reference, &chart, source),
                Agreement::Stopped
            );
        } else {
            assert!(reference.errors.is_empty(), "{:?}", reference.errors);
            if own {
                assert_eq!((chart.status, chart.err_bar), (status::ABI_MISMATCH, 21));
                let reason = chart.mismatch.as_str().unwrap_or_default();
                assert!(reason.contains("past a history buffer"), "{reason}");
            } else {
                assert_eq!(
                    assert_agrees(&reference, &chart, source),
                    Agreement::Finished
                );
            }
        }
        // Short of the limit the same module finishes.
        let data = synthetic_data(20);
        let reference = run(&program, &data, &options);
        let chart = run_chart(&module, &program, &data, &options);
        assert_eq!(
            assert_agrees(&reference, &chart, source),
            Agreement::Finished
        );
    }
}

/// A request program that needs a larger history buffer starts again in the
/// interpreter, and what it gave up counts toward the run alone. A module
/// has one counter for what its host uses, so it hands the run back.
#[test]
fn a_request_past_its_history_buffer_is_handed_back() {
    let source = "//@version=6\nindicator(\"Request\")\nf() =>\n    x = close * 2\n    x[bar_index]\nplot(request.security(syminfo.tickerid, timeframe.period, f()))\n";
    let program = compile_csil(source);
    assert_eq!(program.request_programs.len(), 1);
    let module = compile_chart_wasm_program(&program).expect("compiles");
    let options = RunOptions::default();
    let data = synthetic_data(600);
    let reference = run(&program, &data, &options);
    assert!(reference.errors.is_empty(), "{:?}", reference.errors);
    let chart = run_chart(&module, &program, &data, &options);
    assert_eq!((chart.status, chart.err_bar), (status::ABI_MISMATCH, 0));
    let reason = chart.mismatch.as_str().unwrap_or_default();
    assert!(reason.contains("past a history buffer"), "{reason}");
    // Within the buffer the module finishes.
    let data = synthetic_data(400);
    let reference = run(&program, &data, &options);
    let chart = run_chart(&module, &program, &data, &options);
    assert_eq!(
        assert_agrees(&reference, &chart, source),
        Agreement::Finished
    );
}

/// The series that keep 10,000 bars answer up to there in the module's own
/// code, and the others stop at 5,000, each with the interpreter's error.
#[test]
fn deep_history_limits_are_the_interpreters() {
    let options = RunOptions::default();
    let bars = 10_020;
    let data = synthetic_data(bars);
    let loaded_run = |source: &str| {
        let program = compile_csil(source);
        let module = compile_chart_wasm_program(&program).expect("compiles");
        assert!(module.layout.host_sites.is_empty(), "{source}");
        let reference = run(&program, &data, &options);
        let chart = run_chart(&module, &program, &data, &options);
        let agreement = assert_agrees(&reference, &chart, source);
        // With fewer bars than the offset every read is `na`, in both.
        let few = synthetic_data(64);
        let short = run(&program, &few, &options);
        assert_eq!(
            assert_agrees(
                &short,
                &run_chart(&module, &program, &few, &options),
                source
            ),
            if short.errors.is_empty() {
                Agreement::Finished
            } else {
                Agreement::Stopped
            }
        );
        (agreement, reference.errors)
    };
    let literals = [4_999, 5_000, 5_001, 9_999, 10_000]
        .map(|offset| format!("plot(close[{offset}])\nplot(time[{offset}])\n"))
        .concat();
    let (agreement, _) = loaded_run(&format!("//@version=6\nindicator(\"Deep\")\n{literals}"));
    assert_eq!(agreement, Agreement::Finished);

    for offset in [4_999, 5_000, 5_001, 9_999, 10_000, 10_001] {
        for (target, limit) in [("close", 10_000), ("volume", 5_000), ("doubled", 5_000)] {
            let source = format!(
                "//@version=6\nindicator(\"Deep\", max_bars_back=5000)\ndoubled = close * 2\nplot({target}[bar_index < 10005 ? 2 : {offset}])\n"
            );
            let (agreement, errors) = loaded_run(&source);
            if offset > limit {
                assert_eq!(agreement, Agreement::Stopped, "{source}");
                assert_eq!(
                    errors[0].message,
                    format!("history offset {offset} exceeds the max_bars_back limit of {limit}")
                );
            } else {
                assert_eq!(agreement, Agreement::Finished, "{source}");
            }
        }
    }
}

/// A carried offset is a float, and the interpreter reads a float offset
/// below 2^64 as that many bars. One of 2^63 or more does not fit the cell
/// the module reads its offsets from. No series keeps that many, so
/// the interpreter stops there, and the module hands the run back for it. A
/// larger or missing one reads as `na` in both.
#[test]
fn a_carried_history_offset_the_cell_cannot_hold_is_handed_back() {
    let source = |factor: &str| {
        format!(
            "//@version=6\nindicator(\"Far\", max_bars_back=20)\nn = input.int(7)\noff = n / 2 * {factor}\nplot(close[off])\nplot(off)\n"
        )
    };
    let data = synthetic_data(8);
    let options = RunOptions::default();
    // 3.5 times 4e18 is 1.4e19: between 2^63 and 2^64, and exact in f64.
    let far = source("4000000000000000000");
    let program = compile_csil(&far);
    assert!(
        pinewasm_aot::analysis::analyze(&program).is_err(),
        "carried"
    );
    let module = compile_chart_wasm_program(&program).expect("compiles");
    let reference = run(&program, &data, &options);
    assert_eq!(
        reference.errors[0].message,
        "history offset 14000000000000000000 exceeds the max_bars_back limit of 10000"
    );
    let chart = run_chart(&module, &program, &data, &options);
    assert_eq!(chart.status, status::ABI_MISMATCH);
    assert_eq!(chart.err_bar, 0);
    assert_eq!(Some(chart.err_pc), reference.errors[0].instruction_offset);
    assert_eq!(
        assert_agrees(&reference, &chart, &far),
        Agreement::HandedBack
    );

    // An offset of 2^64 or more is no offset to the interpreter either, and
    // neither is a negative one: both read `na`. Zero reads the bar itself.
    // All three finish, alike.
    for factor in ["8000000000000000000", "(0 - 2)", "0"] {
        let near = source(factor);
        let program = compile_csil(&near);
        let module = compile_chart_wasm_program(&program).expect("compiles");
        let reference = run(&program, &data, &options);
        let chart = run_chart(&module, &program, &data, &options);
        assert_eq!(
            assert_agrees(&reference, &chart, &near),
            Agreement::Finished,
            "{near}"
        );
    }
}

/// An offset between -1 and 0 rounds down to -1 and reads `na`, as in the
/// interpreter.
#[test]
fn a_carried_history_offset_rounds_down() {
    let source = "//@version=6\nindicator(\"Down\")\ndoubled = close * 2\nback = (bar_index % 5 - 2) / 2\nplot(na(close[back]) ? 1 : 0)\nplot(doubled[back])\nplot(open[back])\nplot(high[back])\nplot(low[back])\nplot(time[back])\n";
    let program = compile_csil(source);
    assert!(
        pinewasm_aot::analysis::analyze(&program).is_err(),
        "carried"
    );
    let module = compile_chart_wasm_program(&program).expect("compiles");
    let data = synthetic_data(20);
    let options = RunOptions::default();
    let reference = run(&program, &data, &options);
    let missing: Vec<_> = (0..20)
        .map(|bar| Value::Float(if bar % 5 < 2 { 1.0 } else { 0.0 }))
        .collect();
    assert_eq!(reference.plots[0].values, missing);
    let chart = run_chart(&module, &program, &data, &options);
    assert_eq!(
        assert_agrees(&reference, &chart, source),
        Agreement::Finished
    );
}

/// The largest string budget a linked module can be given is the largest
/// number its host counts bytes in, and that one is no budget: the
/// interpreter's sum saturates there. The module is told it has the largest
/// number left, and runs as under any budget it does not spend.
#[test]
fn the_largest_string_budget_is_no_budget() {
    let source = "//@version=6\nindicator(\"Unlimited\")\nside = bar_index % 2 == 0 ? \"even\" : \"odd\"\nalertcondition(close > open, \"Up\", \"closed up\")\nplot(side == \"even\" ? 1 : 0)\n";
    let program = compile_csil(source);
    let module = compile_chart_wasm_program(&program).expect("compiles");
    let data = synthetic_data(24);
    let seen = sweep(
        &module,
        &program,
        &data,
        [u32::MAX as usize, u32::MAX as usize - 1].map(|budget| RunOptions {
            max_string_bytes_per_run: budget,
            ..RunOptions::default()
        }),
        source,
    );
    assert_eq!(seen.finished, 2, "{seen:?}");
}

#[test]
fn request_string_limits_apply_before_the_host_lookup() {
    let program = compile_csil("//@version=6\nindicator(\"Strings\")\ns = input.string(\"X\")\nplot(bar_index == 1 ? request.security(s + s, \"D\", close) : 0.0)\n");
    let data = synthetic_data(3);
    let mut options = RunOptions::default();
    options
        .inputs
        .insert(0, InputValue::String("x".repeat(20481)));
    let vm = run(&program, &data, &options);
    let error = vm.errors.first().expect("overlong symbol");
    assert_eq!(
        error.kind,
        pinewasm_vm::RuntimeErrorKind::StringLimitExceeded
    );
    assert_eq!(error.bar_index, Some(1));
    let module = compile_chart_wasm_program(&program).expect("compiles");
    let chart = run_chart(&module, &program, &data, &options);
    assert_eq!(chart.status, 5);
    assert_eq!(chart.error, wire!(error));
}

#[test]
fn linked_string_length_limits_follow_the_executed_branch() {
    for expression in [
        r#"str.repeat("é", 40961)"#,
        r#"str.repeat("x", 40960) + "x""#,
        r#"array.join(array.new_string(40961, "水"), "")"#,
        r#""{0}{0}", str.repeat("🌲", 20481)"#,
    ] {
        let source = format!("//@version=6\nindicator(\"Strings\")\nif bar_index == 1\n    log.info({expression})\nplot(close)\n");
        let program = compile_csil(&source);
        let module = compile_chart_wasm_program(&program).expect("compiles");
        let data = synthetic_data(3);
        let options = RunOptions::default();
        let vm = run(&program, &data, &options);
        let error = vm.errors.first().expect("overlong string");
        assert_eq!(
            error.kind,
            pinewasm_vm::RuntimeErrorKind::StringLimitExceeded
        );
        assert_eq!(error.bar_index, Some(1));
        let chart = run_chart(&module, &program, &data, &options);
        assert_eq!(chart.status, 5, "{expression}");
        assert_eq!(chart.error, wire!(error));
    }
}

#[test]
fn a_literal_past_the_limit_must_not_silently_succeed_natively() {
    let source = format!(
        "//@version=6\nindicator(\"Strings\")\ns=\"{}\"\nplot(str.length(s))\n",
        "x".repeat(40961)
    );
    let program = compile_csil(&source);
    let data = synthetic_data(2);
    let options = RunOptions::default();
    let vm = run(&program, &data, &options);
    let error = vm.errors.first().expect("overlong literal");
    assert_eq!(
        error.kind,
        pinewasm_vm::RuntimeErrorKind::StringLimitExceeded
    );
    assert!(matches!(
        compile_chart_wasm_program(&program),
        Err(pinewasm_aot::AotError::UnsupportedOpcode(message)) if message.contains("string literal")
    ));
    let wrapper = pinewasm_aot::compile_program_to_wasm(&program).unwrap();
    assert!(wrapper
        .layout
        .native_blocker
        .as_ref()
        .is_some_and(|reason| reason.contains("string literal")));
    let conditional = format!("//@version=6\nindicator(\"Strings\")\nif bar_index == 2\n    log.info(\"{}\")\nplot(close)\n", "x".repeat(40961));
    let program = compile_csil(&conditional);
    let short = run(&program, &data, &options);
    assert!(short.errors.is_empty());
    assert_eq!(short.bars_executed, 2);
    let longer = run(&program, &synthetic_data(3), &options);
    assert_eq!(longer.errors[0].bar_index, Some(2));
    assert_eq!(
        longer.errors[0].kind,
        pinewasm_vm::RuntimeErrorKind::StringLimitExceeded
    );
}

/// Even a run without hosted instructions charges each native string push.
#[test]
fn a_native_string_constant_respects_the_interpreters_budget() {
    let program = compile_csil(
        "//@version=6\nindicator(\"String budget\")\ns = input.string(\"alpha\")\nplot(s == \"beta\" ? close : open)\n",
    );
    let module = compile_chart_wasm_program(&program).expect("compiles");
    assert!(module.layout.host_sites.is_empty());
    let data = synthetic_data(2);
    let options = RunOptions {
        max_string_bytes_per_run: 0,
        ..RunOptions::default()
    };
    let reference = run(&program, &data, &options);
    let error = reference.errors.first().expect("the interpreter stops");
    assert_eq!(
        error.kind,
        pinewasm_vm::RuntimeErrorKind::StringLimitExceeded
    );
    let chart = run_chart(&module, &program, &data, &options);
    assert_eq!(
        chart.status, 5,
        "the linked module stops with its host error"
    );
    assert_eq!(chart.error, wire!(error));
}

/// The module's memory layout is fixed by one `prepare`, and its linked
/// host allocates above it, so the entry points hold a loader to the order:
/// `prepare` once, then `chartInit` once, then `run` once.
#[test]
fn the_entry_points_enforce_the_loaders_order() {
    let program = compile_csil(
        "//@version=6\nindicator(\"Order\")\ns = input.string(\"a\")\nplot(s == \"a\" ? close : open, color = close > open ? color.green : color.red)\n",
    );
    let module = compile_chart_wasm_program(&program).expect("compiles");
    assert!(
        module.layout.host_sites.is_empty(),
        "this module runs no instruction on its host"
    );
    let data = synthetic_data(8);
    let options = RunOptions::default();

    // Nothing but `prepare` does anything before `prepare`.
    let mut early = Chart::new(&module);
    assert_eq!(early.alloc(64), 0, "chartAlloc before prepare");
    assert_eq!(early.command_raw(command::DRAIN_LOGS, 0, 0, 0), 0);
    assert_eq!(early.run(), status::ABI_MISMATCH, "run before prepare");

    // `run` without `chartInit` does not run: the module would read string
    // input cells no host wrote.
    let mut uninitialized = Chart::new(&module);
    assert_eq!(uninitialized.prepare(8), status::OK);
    uninitialized.load(&module, &program, &data, &options, 8);
    assert_eq!(uninitialized.run(), status::ABI_MISMATCH);
    assert_eq!(
        u32_at(uninitialized.memory(), header::OFF_ERR_CODE) as i32,
        status::ABI_MISMATCH
    );

    let mut chart = Chart::new(&module);
    assert_eq!(chart.prepare(8), status::OK);
    assert_eq!(chart.prepare(8), status::ABI_MISMATCH, "a second prepare");
    assert_eq!(chart.prepare(9), status::ABI_MISMATCH, "a larger prepare");
    chart.load(&module, &program, &data, &options, 8);
    chart
        .init(&request(&data, &options, 8))
        .expect("first chartInit");
    assert_eq!(
        chart.init(&request(&data, &options, 8)).unwrap_err(),
        "a chart instance runs once"
    );
    assert_eq!(chart.run(), status::OK);
    assert_eq!(chart.run(), status::ABI_MISMATCH, "a second run");
    // The refused run changed nothing the loader reads the first run by.
    assert_eq!(
        u32_at(chart.memory(), header::OFF_ERR_CODE) as i32,
        status::OK
    );
    let lane = chart
        .command(command::COLOR_SERIES, 0, 0, 0)
        .expect("the first run's color lane");
    assert_eq!(lane["index"].as_array().map(Vec::len), Some(8));
}

/// `chartInit` reads its request from an address and a length the loader
/// names. Neither may reach outside the module's memory, and the scratch
/// cells are where `prepare` put them, not where a later header says.
#[test]
fn chart_init_declines_what_lies_outside_the_modules_memory() {
    let program = compile_csil(
        "//@version=6\nindicator(\"Bounds\")\nlabel.new(bar_index, close, str.tostring(close))\nplot(close)\n",
    );
    let module = compile_chart_wasm_program(&program).expect("compiles");
    let data = synthetic_data(8);
    let options = RunOptions::default();
    let outside = "a chart request lies outside the module's memory";

    for (at, len) in [(0_i32, 16_i32), (-16, 64), (i32::MAX, 1), (4096, -1)] {
        let mut chart = Chart::new(&module);
        assert_eq!(chart.prepare(8), status::OK);
        let status = chart
            .instance
            .get_typed_func::<(i32, i32), i32>(&chart.store, "chartInit")
            .unwrap()
            .call(&mut chart.store, (at, len))
            .expect("chartInit does not trap");
        assert_eq!(status, status::ABI_MISMATCH, "request at {at}, {len} bytes");
        assert_eq!(
            chart.command(command::INIT_ERROR, 0, 0, 0),
            Ok(Json::String(outside.into())),
            "request at {at}, {len} bytes"
        );
        assert_eq!(chart.run(), status::ABI_MISMATCH);
    }

    // A header rewritten after `prepare` cannot move the scratch cells the
    // host writes through.
    for base in [0_u32, 0xFFFF_FFF8, 12] {
        let mut chart = Chart::new(&module);
        assert_eq!(chart.prepare(8), status::OK);
        chart.load(&module, &program, &data, &options, 8);
        let at = header::OFF_SCRATCH_BASE as usize;
        chart.memory.data_mut(&mut chart.store)[at..at + 4].copy_from_slice(&base.to_le_bytes());
        assert_eq!(
            chart.init(&request(&data, &options, 8)).unwrap_err(),
            "the chart request differs from the prepared layout",
            "scratch base {base:#x}"
        );
    }
}

/// A program the typed pass lowers only after the fraction carry rewrote it
/// still runs its host sites on the program as written, which is the one the
/// linked host holds.
#[test]
fn a_carried_program_serves_its_host_sites_from_the_program_as_written() {
    for body in [
        "half = bar_index / 2 + 1\nif bar_index % 5 == 0\n    log.info(str.tostring(close))\nplot(half)\n",
        "var int acc = 0\nacc := acc + n / 2\ns = str.tostring(volume) + \"x\"\nplot(acc + str.length(s))\n",
        "k = n / 2 + 1\nvar label l = na\nif barstate.islast\n    l := label.new(bar_index, high, \"last\")\nplot(k)\n",
        "x = bar_index * 3\nk = x / 2 + x\nif bar_index % 5 == 0\n    log.info(str.tostring(x) + str.tostring(n))\nplot(k)\n",
    ] {
        let source = format!(
            "//@version=6\nindicator(\"kept quotient\")\nn = input.int(7, \"N\")\n{body}"
        );
        let program = compile_csil(&source);
        assert!(
            pinewasm_aot::analysis::analyze(&program).is_err(),
            "{body}: the fixture must need the carry"
        );
        let module = assert_source_matches(&source, &RunOptions::default(), &[0, 1, 24]);
        assert!(!module.layout.host_sites.is_empty(), "{body}: a host site");
        for site in &module.layout.host_sites {
            assert!(
                (site.pc as usize) < program.main().code.len(),
                "{body}: site pc {} is outside the program as written",
                site.pc
            );
        }
    }
}

/// `chartInit` declines a request that does not fit the prepared module,
/// with a reason, and the run then reroutes.
#[test]
fn chart_init_declines_a_request_that_does_not_fit() {
    let program =
        compile_csil("//@version=6\nstrategy(\"Fit\")\nif bar_index == 2\n    strategy.entry(\"L\", strategy.long)\nplot(close)\n");
    let module = compile_chart_wasm_program(&program).expect("compiles");
    let data = synthetic_data(8);
    let options = RunOptions::default();

    let mut wrong_bars = Chart::new(&module);
    assert_eq!(wrong_bars.prepare(8), status::OK);
    assert_eq!(
        wrong_bars.init(&request(&data, &options, 7)).unwrap_err(),
        "the chart request differs from the prepared layout"
    );
    assert_eq!(wrong_bars.run(), status::ABI_MISMATCH);

    let mut malformed = Chart::new(&module);
    assert_eq!(malformed.prepare(8), status::OK);
    assert!(malformed.init(&json!({ "bars": 8 })).is_err());

    // A strategy setting the native bar loop cannot follow is the host's to
    // refuse, before the run.
    let mut recalculating = RunOptions::default();
    recalculating.strategy.calc_on_order_fills = Some(true);
    let mut refused = Chart::new(&module);
    assert_eq!(refused.prepare(8), status::OK);
    assert_eq!(
        refused
            .init(&request(&data, &recalculating, 8))
            .unwrap_err(),
        "calc_on_order_fills recalculates the script after fills"
    );
}

/// Data the interpreter refuses, each made from a valid hourly feed.
fn malformed_feeds(bars: usize) -> Vec<(&'static str, MarketData)> {
    let hourly = hourly_data(bars);
    let changed = |change: &dyn Fn(&mut MarketData)| {
        let mut data = hourly.clone();
        change(&mut data);
        data
    };
    vec![
        (
            "a misspelled time zone",
            changed(&|data| data.syminfo.timezone = "America/New_Yrk".into()),
        ),
        ("a short high lane", changed(&|data| data.high.truncate(3))),
        ("a short time lane", changed(&|data| data.time.truncate(3))),
        (
            "times that go back",
            changed(&|data| data.time[4] = data.time[2]),
        ),
        (
            "session hours that are no session",
            changed(&|data| data.syminfo.session_hours = "half past nine".into()),
        ),
        (
            "regular hours outside the session",
            changed(&|data| {
                data.syminfo.session_hours = "0930-1600".into();
                data.syminfo.regular_session_hours = "0800-1600".into();
            }),
        ),
        ("no tick size", changed(&|data| data.mintick = 0.0)),
        (
            "close times past the next open",
            changed(&|data| {
                data.time_close = data.time.iter().map(|open| open + 7_200_000).collect();
            }),
        ),
        (
            "requested bars with a short lane",
            changed(&|data| {
                let mut week = pinewasm_vm::RequestTimeframeBars {
                    time: vec![data.time[0]],
                    time_close: vec![data.time[0] + 604_800_000],
                    open: vec![1.0],
                    high: vec![1.0],
                    low: vec![1.0],
                    close: vec![1.0],
                    volume: vec![1.0],
                };
                week.high.clear();
                data.request_bars.insert("1W".into(), week);
            }),
        ),
    ]
}

/// Hourly bars from 14:30 UTC on 2 January 2024, on the New York exchange.
fn hourly_data(bars: usize) -> MarketData {
    let mut data = synthetic_data(bars);
    data.timeframe = "60".into();
    data.syminfo.timezone = "America/New_York".into();
    data.syminfo.session_hours = "24x7".into();
    data.time = (0..bars as i64)
        .map(|bar| 1_704_205_800_000 + bar * 3_600_000)
        .collect();
    data
}

/// `chartInit` checks the market data of every program as the interpreter
/// does, and gives the interpreter's message as its reason. An indicator
/// that ran over such data returned the hours of UTC for a misspelled zone
/// and zeros for the bars a lane lacks.
#[test]
fn chart_init_refuses_the_market_data_the_interpreter_refuses() {
    const BARS: usize = 6;
    let options = RunOptions::default();
    for (body, no_host_site) in [
        ("indicator(\"Hour\")\nplot(hour)\n", false),
        ("indicator(\"Mean\")\nplot(ta.sma(high, 2))\n", true),
        (
            "indicator(\"Week\")\nplot(request.security(syminfo.tickerid, \"1W\", high))\n",
            false,
        ),
        (
            "indicator(\"Text\")\nif barstate.islast\n    label.new(bar_index, high, str.tostring(high))\nplot(high)\n",
            false,
        ),
        (
            "strategy(\"Orders\")\nif bar_index == 2\n    strategy.entry(\"L\", strategy.long)\nplot(high)\n",
            false,
        ),
    ] {
        let program = compile_csil(&format!("//@version=6\n{body}"));
        let module = compile_chart_wasm_program(&program).expect("compiles");
        if no_host_site {
            assert!(module.layout.host_sites.is_empty(), "{body}");
        }
        let loaded = Loaded::new(&module);
        for (what, data) in malformed_feeds(BARS) {
            let context = format!("{what}: {body}");
            let reference = run(&program, &data, &options);
            assert_eq!(reference.errors.len(), 1, "{context}");
            assert_eq!(
                reference.errors[0].kind,
                pinewasm_vm::RuntimeErrorKind::MalformedMarketData,
                "{context}"
            );
            let mut chart = Chart::instantiate(&loaded);
            assert_eq!(chart.prepare(BARS), status::OK, "{context}");
            assert_eq!(
                chart.init(&request(&data, &options, BARS)),
                Err(reference.errors[0].message.clone()),
                "{context}"
            );
            assert_eq!(chart.run(), status::ABI_MISMATCH, "{context}");
        }
        let data = hourly_data(BARS);
        let reference = run(&program, &data, &options);
        assert!(reference.errors.is_empty(), "{body}: {:?}", reference.errors);
        let chart = run_chart(&module, &program, &data, &options);
        assert_run_matches(&reference, &chart, BARS, body);
        if body.contains("hour") {
            // 14:30 UTC is 9:30 in New York in January.
            assert_eq!(chart.plots[0], [9.0, 10.0, 11.0, 12.0, 13.0, 14.0]);
        }
    }
}

/// The interpreter checks the whole feed, also the part after `maxBars`, and
/// so does `chartInit`.
#[test]
fn chart_init_checks_the_bars_after_a_cap() {
    let program = compile_csil("//@version=6\nindicator(\"Cap\")\nplot(close)\n");
    let module = compile_chart_wasm_program(&program).expect("compiles");
    let options = RunOptions {
        max_bars: Some(3),
        ..RunOptions::default()
    };
    let mut data = hourly_data(6);
    data.time[5] = data.time[4];
    let reference = run(&program, &data, &options);
    let mut chart = Chart::new(&module);
    assert_eq!(chart.prepare(3), status::OK);
    assert_eq!(
        chart.init(&request(&data, &options, 3)),
        Err(reference.errors[0].message.clone())
    );
}

/// JSON has no NaN or infinity. `chart_request_json` writes such a number as
/// `null`, so `chartInit` declines it while it reads the request, with the
/// reader's message in place of the interpreter's.
#[test]
fn chart_init_declines_numbers_that_json_cannot_hold() {
    type Place = fn(&mut MarketData, f64);
    const BARS: usize = 6;
    let program = compile_csil("//@version=6\nindicator(\"Hour\")\nplot(hour)\n");
    let module = compile_chart_wasm_program(&program).expect("compiles");
    let loaded = Loaded::new(&module);
    let options = RunOptions::default();
    let places: [(&str, Place); 4] = [
        ("mintick", |data, number| data.mintick = number),
        ("pointvalue", |data, number| {
            data.syminfo.pointvalue = number;
        }),
        ("mincontract", |data, number| {
            data.syminfo.mincontract = number;
        }),
        ("requestBars", |data, number| {
            let open = data.time[0];
            let week = pinewasm_vm::RequestTimeframeBars {
                time: vec![open],
                time_close: vec![open + 604_800_000],
                open: vec![1.0],
                high: vec![number],
                low: vec![1.0],
                close: vec![1.0],
                volume: vec![1.0],
            };
            data.request_bars.insert("1W".into(), week);
        }),
    ];
    for (name, set) in places {
        for number in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut data = hourly_data(BARS);
            set(&mut data, number);
            let context = format!("{name} {number}");
            let reference = run(&program, &data, &options);
            assert_eq!(
                reference.errors[0].kind,
                pinewasm_vm::RuntimeErrorKind::MalformedMarketData,
                "{context}"
            );
            let mut chart = Chart::instantiate(&loaded);
            assert_eq!(chart.prepare(BARS), status::OK, "{context}");
            let why = chart.init(&request(&data, &options, BARS)).unwrap_err();
            assert!(why.starts_with("invalid type: null"), "{context}: {why}");
            assert_eq!(chart.run(), status::ABI_MISMATCH, "{context}");
        }
    }
}

/// The runtime's header constants are the compiler's.
#[test]
fn the_runtime_reads_the_header_the_compiler_writes() {
    let chart = include_str!("../runtime/src/chart.rs");
    for (name, value) in [
        ("OFF_ABI_VERSION", header::OFF_ABI_VERSION),
        ("OFF_BARS", header::OFF_BARS),
        ("OFF_SLOTS_BASE", header::OFF_SLOTS_BASE),
        ("OFF_ERR_CODE", header::OFF_ERR_CODE),
        ("OFF_ERR_BAR", header::OFF_ERR_BAR),
        ("OFF_COLORS_BASE", header::OFF_COLORS_BASE),
        ("OFF_SCRATCH_BASE", header::OFF_SCRATCH_BASE),
        ("OFF_ALERTS_BASE", header::OFF_ALERTS_BASE),
        ("OFF_ALERT_COUNT", header::OFF_ALERT_COUNT),
        ("INPUT_TABLE_BASE", header::SIZE),
    ] {
        assert!(
            chart.contains(&format!("const {name}: u32 = {value:#04X};"))
                || chart.contains(&format!("const {name}: u32 = {value:#04x};")),
            "{name} = {value:#x}"
        );
    }
    assert!(chart.contains(&format!(
        "const ABI_VERSION: u32 = {};",
        header::ABI_VERSION
    )));
    assert!(chart.contains(&format!(
        "const STATUS_ABI_MISMATCH: i32 = {};",
        status::ABI_MISMATCH
    )));
    assert!(chart.contains(&format!(
        "const ALERT_ENTRY: u32 = {};",
        header::ALERT_ENTRY
    )));
}

fn collect_pine_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("readable fixture directory") {
        let path = entry.expect("directory entry").path();
        if path.is_dir() {
            if path
                .file_name()
                .is_some_and(|name| name == "generated_failures")
            {
                continue;
            }
            collect_pine_files(&path, out);
        } else if path
            .extension()
            .is_some_and(|extension| extension == "pine")
        {
            out.push(path);
        }
    }
}

/// Every eligible fixture compiles as a linked chart module that imports
/// nothing, and its run equals the interpreter's. `drawings.pine` is declined
/// before emission because its non-var table constructor repeats across bars;
/// the linked module cannot rewrite the aliases that position replacement
/// invalidates. The counts pin that capability boundary.
#[test]
fn every_public_fixture_matches_the_interpreter() {
    let mut files = Vec::new();
    collect_pine_files(Path::new("../../tests/compile-pass"), &mut files);
    files.sort();
    let (mut linked, mut refused, mut rerouted) = (0usize, Vec::new(), Vec::new());
    // Runs compared with the interpreter, and runs skipped because the
    // interpreter itself fails on this feed.
    let (mut compared, mut failing) = (0usize, 0usize);
    for path in &files {
        let source = std::fs::read_to_string(path).expect("fixture");
        let result = compile(&source, CompileOptions::default());
        let Some(program) = result.program else {
            continue;
        };
        if result
            .diagnostics
            .iter()
            .any(pinewasm_span::Diagnostic::is_error)
        {
            continue;
        }
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let module = match compile_chart_wasm_program(&program) {
            Ok(module) => module,
            Err(error) => {
                refused.push(format!("{name}: {error}"));
                continue;
            }
        };
        linked += 1;
        assert_eq!(imports_of(&module.wasm), Vec::<String>::new(), "{name}");
        for bars in [0, 1, 48] {
            let data = synthetic_data(bars);
            let options = RunOptions::default();
            let reference = run(&program, &data, &options);
            if !reference.errors.is_empty() {
                // The fixture fails on this feed; a failing run is covered
                // by its own cases above.
                failing += 1;
                continue;
            }
            let chart = run_chart(&module, &program, &data, &options);
            if chart.status == status::ABI_MISMATCH && !chart.mismatch.is_null() {
                if !rerouted.contains(&name) {
                    eprintln!("[chart summary] {name} reroutes: {}", chart.mismatch);
                    rerouted.push(name.clone());
                }
                continue;
            }
            assert_run_matches(&reference, &chart, bars, &format!("{name}, {bars} bars"));
            compared += 1;
        }
    }
    eprintln!(
        "[chart summary] linked={linked} refused={} rerouted={} compared={compared} failing={failing}",
        refused.len(),
        rerouted.len()
    );
    for line in &refused {
        eprintln!("[chart summary]   refused {line}");
    }
    assert_eq!(
        (linked, refused, rerouted, compared, failing),
        (
            51,
            vec!["drawings.pine: unsupported opcode for AOT: table position replacement requires interpreter".to_string()],
            Vec::new(),
            153,
            0,
        ),
        "the linked chart fixture counts changed; review the boundary and update this assertion"
    );
}

#[test]
fn linked_chart_memory_has_a_finite_graphics_allowance() {
    let program = compile_csil("//@version=6\nindicator(\"Memory cap\")\nplot(close)\n");
    let artifact = compile_chart_wasm_program(&program).unwrap();
    let mut memories = Vec::new();
    for payload in wasmparser::Parser::new(0).parse_all(&artifact.wasm) {
        if let wasmparser::Payload::MemorySection(section) = payload.unwrap() {
            memories.extend(section.into_iter().map(|memory| memory.unwrap()));
        }
    }
    assert_eq!(memories.len(), 1);
    assert_eq!(memories[0].maximum, Some(16_384));
    assert!(!memories[0].memory64 && !memories[0].shared);
}

#[test]
fn indexed_ordered_scan_is_native_aot_and_matches_vm_for_sources_and_neighbors() {
    let source = include_str!("../../../tests/regression/indexed_distance_scan.pine");
    let program = compile_csil(source);
    assert_eq!(
        program.header.runtime_abi_version,
        pinewasm_csil::INDEXED_SCAN_ABI_VERSION
    );
    let module =
        compile_chart_wasm_program(&program).expect("the guarded scan compiles to native AOT");
    assert_eq!(imports_of(&module.wasm), Vec::<String>::new());
    assert_eq!(
        module.layout.execution_mode,
        pinewasm_aot::ExecutionMode::Native
    );
    for k in [1, 2, 8] {
        for f in [2, 5] {
            for high in [false, true] {
                let mut options = RunOptions::default();
                options.inputs.insert(0, InputValue::Int(k));
                options.inputs.insert(1, InputValue::Int(f));
                if high {
                    options
                        .inputs
                        .insert(4, InputValue::Source(pinewasm_hir::BuiltinSeries::High));
                }
                let data = synthetic_data(129);
                let reference = run(&program, &data, &options);
                let chart = run_chart(&module, &program, &data, &options);
                assert_run_matches(&reference, &chart, 129, "indexed scan");
            }
        }
    }
}

#[test]
fn indexed_ordered_scan_budget_stop_is_the_vms_or_requests_exact_replay() {
    let source = include_str!("../../../tests/regression/indexed_distance_scan.pine");
    let program = compile_csil(source);
    let module = compile_chart_wasm_program(&program).expect("compiles");
    let data = synthetic_data(129);
    for (bar_budget, run_budget) in [(2_000, 1_000_000_000), (64_000_000, 100_000)] {
        let options = RunOptions {
            max_instructions_per_bar: bar_budget,
            max_instructions_per_run: run_budget,
            ..RunOptions::default()
        };
        let reference = run(&program, &data, &options);
        let error = reference.errors.first().expect("tight budget must stop");
        assert!(matches!(
            error.kind,
            pinewasm_vm::RuntimeErrorKind::InstructionLimitExceeded
                | pinewasm_vm::RuntimeErrorKind::RunInstructionLimitExceeded
        ));
        let chart = run_chart(&module, &program, &data, &options);
        assert_agrees(&reference, &chart, "indexed scan budget stop");
    }
}

#[test]
fn indexed_scan_guard_keeps_fractional_int_operands_on_the_literal_path() {
    let source = include_str!("../../../tests/regression/indexed_distance_scan.pine");
    for source in [
        source.replace("start = input.int(0, \"Start\")", "start = 1 / 2"),
        source.replace("k = input.int(8, \"Neighbors\")", "k = 7 / 2"),
        source.replace("f = input.int(5, \"Features\")", "f = 7 / 2"),
    ] {
        let program = compile_csil(&source);
        match compile_chart_wasm_program(&program) {
            Ok(_) => {
                assert_source_matches(&source, &RunOptions::default(), &[129]);
            }
            // The numeric backend deliberately refuses fractional integer
            // flow into an opaque operation. The universal route must use
            // the VM, whose literal fallback is checked by the compiler test.
            Err(AotError::UnsupportedOpcode(reason)) => assert_eq!(reason, "PineIntDiv"),
            Err(error) => panic!("unexpected fractional-guard failure: {error}"),
        }
    }
}

#[test]
fn linked_gradient_fills_preserve_numeric_boundaries_and_colors() {
    for bounds in [
        "60.0, 0.0",
        "close + 0.125, open - 0.375",
        "bar_index == 0 ? na : close, -0.0",
    ] {
        let source = format!("//@version=6\nindicator(\"Gradient\")\ntint=input.color(color.blue)\na=plot(close)\nb=plot(open)\nfill(a,b,{bounds},color.new(tint,12.5),color.new(color.gray,77.5))\n");
        assert_source_matches(&source, &RunOptions::default(), &[0, 1, 17]);
    }
}

#[test]
fn indexed_scan_rebuilds_keep_the_linked_host_memory_reservation_bounded() {
    let source = include_str!("../../../tests/regression/indexed_distance_scan.pine")
        .replace("featureArrays = FeatureArrays.new", "if bar_index > 64\n    array.set(values_1, 1, 0.2 + 0.1 * math.sin(bar_index))\nfeatureArrays = FeatureArrays.new") + "\nlog.info(\"tick\")\n";
    let program = compile_csil(&source);
    let module = compile_chart_wasm_program(&program).unwrap();
    assert_eq!(module.layout.distance_scan_kernels, 1);
    assert!(imports_of(&module.wasm).is_empty());
    let options = RunOptions {
        max_vm_bytes_per_run: 2_000_000,
        max_instructions_per_run: 10_000_000_000,
        ..Default::default()
    };
    let data = synthetic_data(1025);
    let reference = run(&program, &data, &options);
    assert!(reference.errors.is_empty(), "{:?}", reference.errors);
    let chart = run_chart(&module, &program, &data, &options);
    assert_run_matches(&reference, &chart, 1025, "bounded linked index rebuilds");
}

// These are local runtime regression tests.
// Each regression input is an inline source pinned by its hash, so a changed
// input fails the test.
// The four-bar expected vectors are hand-calculated from the semantics of
// history access and expression-site timing.
// The enclosing linked chart suite runs under the pinewasm_chart_runtime cfg;
// a native refusal or reroute must fail these tests.
mod computed_history_regressions {
    use super::*;
    use sha2::{Digest, Sha256};

    struct HistoryCase {
        id: &'static str,
        source: &'static str,
        sha256: &'static str,
        expected: &'static [&'static [Option<f64>]],
    }

    fn market() -> MarketData {
        MarketData {
            time: vec![
                1_700_000_000_000,
                1_700_000_060_000,
                1_700_000_120_000,
                1_700_000_180_000,
            ],
            open: vec![1.0, 2.0, 1.0, 2.0],
            high: vec![3.0; 4],
            low: vec![0.0; 4],
            close: vec![2.0, 1.0, 2.0, 1.0],
            volume: vec![1.0; 4],
            mintick: 0.01,
            ..MarketData::default()
        }
    }

    fn source(body: &str) -> String {
        format!("//@version=6\nindicator(\"Computed history safeguard\")\n{body}\n")
    }

    fn native(source: &str, sha256: &str) -> (CsilProgram, AotModule) {
        assert_eq!(
            Sha256::digest(source.as_bytes())
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>(),
            sha256,
            "source bytes changed"
        );
        let program = compile_csil(source);
        let module = compile_chart_wasm_program(&program)
            .expect("computed history must compile to a linked chart module");
        assert_eq!(
            module.layout.execution_mode,
            pinewasm_aot::ExecutionMode::Native,
            "computed history must execute the native bar loop"
        );
        assert!(
            imports_of(&module.wasm).is_empty(),
            "the linked module needs no external host"
        );
        (program, module)
    }

    fn assert_values(actual: &[f64], expected: &[Option<f64>], context: &str) {
        assert_eq!(actual.len(), expected.len(), "{context}: lane length");
        for (bar, (actual, expected)) in actual.iter().zip(expected).enumerate() {
            match expected {
                None => assert!(
                    actual.is_nan(),
                    "{context} bar {bar}: {actual} must be missing"
                ),
                Some(expected) => assert_eq!(
                    actual.to_bits(),
                    expected.to_bits(),
                    "{context} bar {bar}: {actual} != {expected}"
                ),
            }
        }
    }

    fn assert_finished(
        program: &CsilProgram,
        module: &AotModule,
        options: &RunOptions,
        expected: &[&[Option<f64>]],
        context: &str,
    ) {
        let data = market();
        let reference = run(program, &data, options);
        assert_eq!(
            reference.bars_executed, 4,
            "{context}: interpreter bar count"
        );
        let chart = run_chart(module, program, &data, options);
        assert_run_matches(&reference, &chart, 4, context);
        assert_eq!(chart.mismatch, Json::Null, "{context}: no fallback reason");
        assert_eq!(chart.plots.len(), expected.len(), "{context}: plot count");
        // Differential equality includes all plot/color/style/other outputs.
        // Check both routes against separate hand-calculated vectors as well,
        // so agreement on a shared incorrect history implementation cannot pass.
        for (slot, values) in expected.iter().enumerate() {
            let reference_values: Vec<f64> = reference.plots[slot]
                .values
                .iter()
                .map(|value| match value {
                    Value::Na => f64::NAN,
                    Value::Float(value) => *value,
                    other => panic!("{context}: unexpected numeric plot value {other:?}"),
                })
                .collect();
            assert_values(
                &reference_values,
                values,
                &format!("{context}, interpreter plot {slot}"),
            );
            assert_values(
                &chart.plots[slot],
                values,
                &format!("{context}, native plot {slot}"),
            );
        }
    }

    fn assert_default(case: &HistoryCase) {
        let (program, module) = native(case.source, case.sha256);
        assert_finished(
            &program,
            &module,
            &RunOptions::default(),
            case.expected,
            case.id,
        );
    }

    const NUMERIC_TARGETS: &[HistoryCase] = &[
        HistoryCase {
            id: "persistent-compound-history/var_float_compound_history",
            source: r#"//@version=6
indicator("Persistent compound history discriminator")
var float k = 1.0
k := 2.0
plot((k * 2)[1])
"#,
            sha256: "5e225d5f0d8e0d49bf1d6077f4c86bd1400ea09dadff0fe353c1f987e477be3f",
            expected: &[&[None, Some(4.0), Some(4.0), Some(4.0)]],
        },
        HistoryCase {
            id: "persistent-compound-history/varip_float_compound_history",
            source: r#"//@version=6
indicator("Persistent compound history discriminator")
varip float k = 1.0
k := 2.0
plot((k * 2)[1])
"#,
            sha256: "738efbe98f79241089141c06ee9e674c40bfe6e461a26e63d7fca9cbe9a51fe1",
            expected: &[&[None, Some(4.0), Some(4.0), Some(4.0)]],
        },
        HistoryCase {
            id: "persistent-compound-history/var_float_direct_history",
            source: r#"//@version=6
indicator("Persistent compound history discriminator")
var float k = 1.0
k := 2.0
plot(k[1])
"#,
            sha256: "6fbed7d3e37cda5821aaaf521ec67d4368d48d6eff077f3b022970cd3370a0d8",
            expected: &[&[None, Some(2.0), Some(2.0), Some(2.0)]],
        },
        HistoryCase {
            id: "persistent-compound-history/ordinary_float_compound_history",
            source: r#"//@version=6
indicator("Persistent compound history discriminator")
float k = 1.0
k := 2.0
plot((k * 2)[1])
"#,
            sha256: "df7dc0d974e9a68b09ffe90b4fa87b3f1445d534bb7fe15ca6e3d87f76cb75c1",
            expected: &[&[None, Some(4.0), Some(4.0), Some(4.0)]],
        },
        HistoryCase {
            id: "persistent-compound-history/constant_compound_history",
            source: r#"//@version=6
indicator("Persistent compound history discriminator")
plot((1.0 * 2)[1])
"#,
            sha256: "f3b2f3477b324207d8f15b51eae71304f59e1765f6ec355231347eeca5e7ea6f",
            expected: &[&[None, Some(2.0), Some(2.0), Some(2.0)]],
        },
        HistoryCase {
            id: "persistent-compound-history/var_float_compound_input_offset",
            source: r#"//@version=6
indicator("Persistent compound history discriminator")
int lag = input.int(1)
var float k = 1.0
k := 2.0
plot((k * 2)[lag])
"#,
            sha256: "d44d833de9aae21d3780cb70be04c257d1c951b424e563e5ecd1f0844fe83926",
            expected: &[&[None, Some(4.0), Some(4.0), Some(4.0)]],
        },
        HistoryCase {
            id: "compound-history-boundary/const_identifier_history",
            source: r#"//@version=6
indicator("Compound history syntax boundary")
const float k = 1.0
plot(k[1])
"#,
            sha256: "618fbe44df2c826c946fcbb8f6780f534e8e22ba9cd9577e6a0a6fe1f631c879",
            expected: &[&[None, Some(1.0), Some(1.0), Some(1.0)]],
        },
        HistoryCase {
            id: "compound-history-boundary/input_scalar_compound_history",
            source: r#"//@version=6
indicator("Compound history syntax boundary")
float k = input.float(1.0)
plot((k * 2)[1])
"#,
            sha256: "6f45737cfa51349f1e29fb53fc8683e1b3ffcd67c4aa8723b95050c9dfabe18a",
            expected: &[&[None, Some(2.0), Some(2.0), Some(2.0)]],
        },
        HistoryCase {
            id: "compound-history-boundary/genuine_simple_compound_history",
            source: r#"//@version=6
indicator("Compound history syntax boundary")
plot((syminfo.mintick * 2)[1])
"#,
            sha256: "6bf7ba6f77ca064c0f077b2d61b2df21f9b8e4106850bc614953bdc370af7ecc",
            expected: &[&[None, Some(0.02), Some(0.02), Some(0.02)]],
        },
        HistoryCase {
            id: "compound-history-targets/negative_numeric_unary_history",
            source: r#"//@version=6
indicator("History target shape boundary")
plot((-2.0)[1])
"#,
            sha256: "36662a87d6fd522efc0356081a3e45d9a90393ff3d0af7453df2df461be5635c",
            expected: &[&[None, Some(-2.0), Some(-2.0), Some(-2.0)]],
        },
        HistoryCase {
            id: "compound-history-targets/pure_float_call_history",
            source: r#"//@version=6
indicator("History target shape boundary")
plot(float(2)[1])
"#,
            sha256: "eadb769abeab7a143de38f529c90074ee543ad428aafcf43fa602f53fbc6032d",
            expected: &[&[None, Some(2.0), Some(2.0), Some(2.0)]],
        },
        HistoryCase {
            id: "compound-history-targets/bare_genuine_simple_history",
            source: r#"//@version=6
indicator("History target shape boundary")
plot(syminfo.mintick[1])
"#,
            sha256: "1d6a0c45552d039a9bd9a5d2f52b7e157d3791b12d35930ff565610ebe4400c2",
            expected: &[&[None, Some(0.01), Some(0.01), Some(0.01)]],
        },
    ];

    const LEADING_BOOL_AND_COLOR: &[HistoryCase] = &[
        HistoryCase {
            id: "compound-history-boundary/constant_bool_compound_history",
            source: r#"//@version=6
indicator("Compound history syntax boundary")
plot((true and true)[1] ? 1 : 0)
"#,
            sha256: "837736cc1df919230e6f9653843571ba5c4f88e26fe59bd6b335df44cad67511",
            expected: &[&[Some(0.0), Some(1.0), Some(1.0), Some(1.0)]],
        },
        HistoryCase {
            id: "compound-history-targets/computed_const_color_history",
            source: r#"//@version=6
indicator("History target shape boundary")
color c = color.new(color.red, 0)[1]
plot(c == color.red ? 1 : 0)
"#,
            sha256: "dea20f2ed24d55fbeb3a3070aa0e7091605c2b4435980d2896089fecc6c7770f",
            expected: &[&[Some(0.0), Some(1.0), Some(1.0), Some(1.0)]],
        },
    ];

    #[test]
    fn computed_const_input_simple_and_persistent_targets_execute_natively() {
        // Includes the var and varip cases, static and Input
        // offsets, ordinary writes, Const bindings and genuine Simple context.
        for case in NUMERIC_TARGETS {
            assert_default(case);
        }
    }

    #[test]
    fn computed_bool_and_color_history_keep_their_leading_values_natively() {
        for case in LEADING_BOOL_AND_COLOR {
            assert_default(case);
        }
        let text = source(
            "flag = input.bool(true)\nlag = input.int(1)\nplot((flag and true)[lag] ? 1 : 0)",
        );
        let (program, module) = native(
            &text,
            "3260be484b0a138712b590bcbe1716a078d9a1c57476246bb8290f0db371245b",
        );
        assert_eq!(
            program
                .inputs
                .iter()
                .map(|input| input.id)
                .collect::<Vec<_>>(),
            vec![0, 1]
        );
        for (flag, lag, expected) in [
            (true, 0, [Some(1.0); 4]),
            (true, 1, [Some(0.0), Some(1.0), Some(1.0), Some(1.0)]),
            (true, 2, [Some(0.0), Some(0.0), Some(1.0), Some(1.0)]),
            (false, 1, [Some(0.0); 4]),
        ] {
            let mut options = RunOptions::default();
            options.inputs.insert(0, InputValue::Bool(flag));
            options.inputs.insert(1, InputValue::Int(lag));
            assert_finished(
                &program,
                &module,
                &options,
                &[&expected],
                "Bool history overrides",
            );
        }
    }

    #[test]
    fn folded_readvar_history_snapshots_the_site_before_later_writes_natively() {
        // The computed site (+k)[lag] snapshots k before the later write, so it
        // must keep 2; a direct k history reads 3.
        for (target, static_sha, dynamic_sha) in [
            (
                "+k",
                "b96b4c6bcd1674d4ed8f5ad9d5ea3693612d94885a123d5ac1b921d752b359a6",
                "05a2ee662f71973ce6d1e519a2ae34fa2a1b9c4299ac1e46bdfc4a01bece8f86",
            ),
            (
                "float(k)",
                "9cd83d00affe2dd25f4dcb33da8f719c6bb776ad0be21909860fd3f6e264408d",
                "28dc122bfa9a2f2a562efff0b59bf3b1267bb7427b475eb24edda198cfe3eedd",
            ),
            (
                "identity(k)",
                "67b45396f8529a2e0f779ee4d430a8150c092c692e3a432c0a8d38c6b61baf6e",
                "8a6fe23e05e5180316e625d7927b6ddf458ffdea610c28145d53fcb549fefdfe",
            ),
        ] {
            for (offset, sha256) in [("1", static_sha), ("lag", dynamic_sha)] {
                let text = source(&format!(
                    "identity(float value) => value\n\
                     float k = 2.0\n\
                     int lag = input.int(1)\n\
                     held = ({target})[{offset}]\n\
                     k := 3.0\n\
                     plot(held)\n\
                     plot(k[{offset}])"
                ));
                let (program, module) = native(&text, sha256);
                assert_finished(
                    &program,
                    &module,
                    &RunOptions::default(),
                    &[
                        &[None, Some(2.0), Some(2.0), Some(2.0)],
                        &[None, Some(3.0), Some(3.0), Some(3.0)],
                    ],
                    "computed read site versus final variable slot",
                );
                if offset == "lag" {
                    let mut options = RunOptions::default();
                    options.inputs.insert(0, InputValue::Int(0));
                    assert_finished(
                        &program,
                        &module,
                        &options,
                        &[&[Some(2.0); 4], &[Some(3.0); 4]],
                        "zero offset snapshots the site",
                    );
                }
            }
        }
    }

    #[test]
    fn computed_history_value_and_offset_overrides_bind_per_native_run() {
        let text = source(
            "simple float value = input.float(1.0, \"Value\")\n\
                           int lag = input.int(1, \"Lag\")\n\
                           plot((value * 2)[lag])",
        );
        let (program, module) = native(
            &text,
            "ad0ffea1986fb35c6014ea0e7dec914604012cb7359906acc39fe7543cf33072",
        );
        assert_eq!(
            program
                .inputs
                .iter()
                .map(|input| input.id)
                .collect::<Vec<_>>(),
            vec![0, 1]
        );
        for (lag, expected) in [
            (0, [Some(7.0); 4]),
            (1, [None, Some(7.0), Some(7.0), Some(7.0)]),
            (2, [None, None, Some(7.0), Some(7.0)]),
            (-1, [None; 4]),
        ] {
            let mut options = RunOptions::default();
            options.inputs.insert(0, InputValue::Float(3.5));
            options.inputs.insert(1, InputValue::Int(lag));
            assert_finished(
                &program,
                &module,
                &options,
                &[&expected],
                "value and lag overrides",
            );
        }
        assert_finished(
            &program,
            &module,
            &RunOptions::default(),
            &[&[None, Some(2.0), Some(2.0), Some(2.0)]],
            "defaults after overrides",
        );
    }

    #[test]
    fn computed_history_materializes_effects_once_in_source_order_natively() {
        let cases = [
            HistoryCase {
                id: "once-target-1",
                source: r#"//@version=6
indicator("Computed history safeguard")
var calls = array.new_int()
tap() =>
    array.push(calls, 1)
    2.0
lag = input.int(1)
plot(tap()[1])
plot(array.size(calls))
"#,
                sha256: "7d09d787c97cefd648a642c0938f544c0b58cd394a59171392b6e1a7acf27637",
                expected: &[
                    &[None, Some(2.0), Some(2.0), Some(2.0)],
                    &[Some(1.0), Some(2.0), Some(3.0), Some(4.0)],
                ],
            },
            HistoryCase {
                id: "once-target-lag",
                source: r#"//@version=6
indicator("Computed history safeguard")
var calls = array.new_int()
tap() =>
    array.push(calls, 1)
    2.0
lag = input.int(1)
plot(tap()[lag])
plot(array.size(calls))
"#,
                sha256: "76f3091de94a8f0736d0922cd489fd6ff62dab9deeb37b17e04b707d60a1f4d5",
                expected: &[
                    &[None, Some(2.0), Some(2.0), Some(2.0)],
                    &[Some(1.0), Some(2.0), Some(3.0), Some(4.0)],
                ],
            },
            HistoryCase {
                id: "once-offset",
                source: r#"//@version=6
indicator("Computed history safeguard")
var calls = array.new_int()
lag() =>
    array.push(calls, 1)
    1
plot((1 + 2)[lag()])
plot(array.size(calls))
"#,
                sha256: "573efc99534ed0f89866bfd4ceebb3e97a070310d98e9921a4a544c4b6bee230",
                expected: &[
                    &[None, Some(3.0), Some(3.0), Some(3.0)],
                    &[Some(1.0), Some(2.0), Some(3.0), Some(4.0)],
                ],
            },
            HistoryCase {
                id: "inline-target-offset-pop-order",
                source: r#"//@version=6
indicator("Computed history safeguard")
values = array.from(1.0, 2.0)
plot((array.pop(values) + 0.0)[int(array.pop(values))])
plot(array.size(values))
"#,
                sha256: "5eb476c96c0f9238de3e1cdd424923359c707b192a56af9283551bc7dd06c537",
                expected: &[
                    &[None, Some(2.0), Some(2.0), Some(2.0)],
                    &[Some(0.0), Some(0.0), Some(0.0), Some(0.0)],
                ],
            },
        ];
        // Counters prove each target/offset call executes once per bar. The
        // pop case proves target 2 is removed before offset 1, leaving no values.
        for case in &cases {
            assert_default(case);
        }
    }

    #[test]
    fn computed_history_carries_the_last_commit_in_native_execution() {
        let cases = [
            HistoryCase {
                id: "weak-branch-gaps-1",
                source: r#"//@version=6
indicator("Computed history safeguard")
lag = input.int(1)
float a = 0.0
float b = 0.0
if bar_index % 2 == 0
    a := (1 + 2)[1]
    b := (1 + 2)[2]
plot(a)
plot(b)
"#,
                sha256: "78dc3471a91e6abc7e933863505587c2a310b8707b6b1a5804394496cb5e3d45",
                expected: &[
                    &[None, Some(0.0), Some(3.0), Some(0.0)],
                    &[None, Some(0.0), Some(3.0), Some(0.0)],
                ],
            },
            HistoryCase {
                id: "weak-branch-gaps-lag",
                source: r#"//@version=6
indicator("Computed history safeguard")
lag = input.int(1)
float a = 0.0
float b = 0.0
if bar_index % 2 == 0
    a := (1 + 2)[lag]
    b := (1 + 2)[lag + 1]
plot(a)
plot(b)
"#,
                sha256: "ffed818c37547bdfe1daac799900020e65b9c9797743e2cad79ea22a90af0389",
                expected: &[
                    &[None, Some(0.0), Some(3.0), Some(0.0)],
                    &[None, Some(0.0), Some(3.0), Some(0.0)],
                ],
            },
        ];
        for case in &cases {
            let result = compile(case.source, CompileOptions::default());
            assert_eq!(
                result
                    .diagnostics
                    .iter()
                    .filter(|d| d.code.as_deref() == Some("W0004"))
                    .count(),
                2,
                "a skipped materialization site must keep its scheduling warning"
            );
            assert_default(case);
        }
    }

    #[test]
    fn computed_history_var_initializer_materializes_only_once_natively() {
        let case = HistoryCase {
            id: "var-initializer-one-execution",
            source: r#"//@version=6
indicator("Computed history safeguard")
var value = (1 + 2)[1]
plot(value)
"#,
            sha256: "f8dc36e250f8af6675eb1c68ad20c05f74b5fa978810aac2c5ecc59aea2380e5",
            expected: &[&[None, None, None, None]],
        };
        let result = compile(case.source, CompileOptions::default());
        assert_eq!(
            result
                .diagnostics
                .iter()
                .filter(|d| d.code.as_deref() == Some("W0004"))
                .count(),
            1,
            "the one-time initializer keeps its scheduling warning"
        );
        assert_default(&case);
    }

    #[test]
    fn computed_history_enforces_max_bars_back_in_the_native_module() {
        let text = "//@version=6\nindicator(\"Weak dynamic history ceiling\", max_bars_back=1)\nlag = input.int(1)\nplot((1 + 2)[lag])\n";
        let (program, module) = native(
            text,
            "3b0470c8d06fc430c081ac88a5baf37ca9c2566402f7147d4773c0a3fa1dd75c",
        );
        assert_finished(
            &program,
            &module,
            &RunOptions::default(),
            &[&[None, Some(3.0), Some(3.0), Some(3.0)]],
            "within max_bars_back",
        );
        let mut options = RunOptions::default();
        options.inputs.insert(0, InputValue::Int(0));
        assert_finished(
            &program,
            &module,
            &options,
            &[&[Some(3.0); 4]],
            "zero offset within limit",
        );
        // A larger buffer holds this one, and only the interpreter can grow it.
        options.inputs.insert(0, InputValue::Int(2));
        let data = market();
        let reference = run(&program, &data, &options);
        assert!(reference.errors.is_empty(), "{:?}", reference.errors);
        let chart = run_chart(&module, &program, &data, &options);
        assert_eq!((chart.status, chart.err_bar), (status::ABI_MISMATCH, 0));
        options.inputs.insert(0, InputValue::Int(5001));
        let reference = run(&program, &data, &options);
        assert_eq!(reference.bars_executed, 0);
        assert_eq!(reference.errors.len(), 1);
        assert_eq!(
            reference.errors[0].kind,
            pinewasm_vm::RuntimeErrorKind::HistoryBufferLimitExceeded
        );
        assert_eq!(reference.errors[0].bar_index, Some(0));
        let chart = run_chart(&module, &program, &data, &options);
        assert_eq!(
            assert_agrees(&reference, &chart, "computed history max_bars_back"),
            Agreement::Stopped,
            "the native module must stop itself; handing back is not validation"
        );
        assert_eq!(chart.mismatch, Json::Null);
    }
}

// Collection history cases, a companion to the scalar and history tests above.
// These programs also appear in the compiler regression suite, which checks
// that they compile; the four-bar array sizes are listed below.
#[test]
fn drawing_array_history_keeps_expression_site_snapshots_in_the_native_module() {
    use sha2::{Digest, Sha256};

    let data = MarketData {
        time: vec![
            1_700_000_000_000,
            1_700_000_060_000,
            1_700_000_120_000,
            1_700_000_180_000,
        ],
        open: vec![1.0, 2.0, 1.0, 2.0],
        high: vec![3.0; 4],
        low: vec![0.0; 4],
        close: vec![2.0, 1.0, 2.0, 1.0],
        volume: vec![1.0; 4],
        mintick: 0.01,
        ..MarketData::default()
    };
    // A literal offset runs once. Each dynamic source runs with the three
    // separate overrides, all against the same compiled native chart module.
    let cases = [
        (
            r#"//@version=6
indicator("Computed history safeguard")
collect() => line.all
lag = input.int(1)
line.new(bar_index, open, bar_index, close)
values = line.all[0]
plot(bar_index >= 0 ? array.size(values) : -1)
plot(array.size(line.all))
"#,
            "7a87ea22dda5a1dae56931cb34b1cf05e3dd6c166f609b568db88b87a5bcaae0",
            Some(0),
        ),
        (
            r#"//@version=6
indicator("Computed history safeguard")
collect() => line.all
lag = input.int(1)
line.new(bar_index, open, bar_index, close)
values = line.all[1]
plot(bar_index >= 1 ? array.size(values) : -1)
plot(array.size(line.all))
"#,
            "069d27d08e73552c28df8fc1f1bf6f29ed06468162b3ab4f7134f441db62cda9",
            Some(1),
        ),
        (
            r#"//@version=6
indicator("Computed history safeguard")
collect() => line.all
lag = input.int(1)
line.new(bar_index, open, bar_index, close)
values = line.all[lag]
plot(bar_index >= lag ? array.size(values) : -1)
plot(array.size(line.all))
"#,
            "3bf12b8367fbfe6a44f3b1995dce779a3c6df5bebb07996b640807b5fd733b53",
            None,
        ),
        (
            r#"//@version=6
indicator("Computed history safeguard")
collect() => line.all
lag = input.int(1)
line.new(bar_index, open, bar_index, close)
values = collect()[0]
plot(bar_index >= 0 ? array.size(values) : -1)
plot(array.size(line.all))
"#,
            "780566cdecfd5f82394d931053cbec2197259152f973cb07aaf074896b38438c",
            Some(0),
        ),
        (
            r#"//@version=6
indicator("Computed history safeguard")
collect() => line.all
lag = input.int(1)
line.new(bar_index, open, bar_index, close)
values = collect()[1]
plot(bar_index >= 1 ? array.size(values) : -1)
plot(array.size(line.all))
"#,
            "93a50044a021582daa22138fa99c7b50445ba52c520fa90c21a11ebe6b7697dc",
            Some(1),
        ),
        (
            r#"//@version=6
indicator("Computed history safeguard")
collect() => line.all
lag = input.int(1)
line.new(bar_index, open, bar_index, close)
values = collect()[lag]
plot(bar_index >= lag ? array.size(values) : -1)
plot(array.size(line.all))
"#,
            "372971def221ac68fe8371360f0168499366743ac7e982bfdbc4b59558d81e7e",
            None,
        ),
    ];
    for (source, sha256, literal_offset) in cases {
        assert_eq!(
            Sha256::digest(source.as_bytes())
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>(),
            sha256,
            "collection history source bytes changed"
        );
        let program = compile_csil(source);
        let module = compile_chart_wasm_program(&program)
            .expect("collection history must compile to a linked chart module");
        assert_eq!(
            module.layout.execution_mode,
            pinewasm_aot::ExecutionMode::Native,
            "drawing-array history needs actual native execution"
        );
        assert!(imports_of(&module.wasm).is_empty());
        assert_eq!(program.inputs.len(), 1);
        assert_eq!(program.inputs[0].id, 0);
        for (lag, historical) in [
            (0, [1.0, 2.0, 3.0, 4.0]),
            (1, [-1.0, 1.0, 2.0, 3.0]),
            (2, [-1.0, -1.0, 1.0, 2.0]),
        ] {
            if literal_offset.is_some_and(|offset| offset != lag) {
                continue;
            }
            let mut options = RunOptions::default();
            if literal_offset.is_none() {
                options.inputs.insert(0, InputValue::Int(lag));
            }
            let reference = run(&program, &data, &options);
            assert_eq!(reference.bars_executed, 4);
            let chart = run_chart(&module, &program, &data, &options);
            let context = format!("drawing-array snapshot {sha256}, lag {lag}");
            assert_run_matches(&reference, &chart, 4, &context);
            assert_eq!(chart.mismatch, Json::Null, "no fallback credit: {context}");
            assert_eq!(chart.plots.len(), 2, "{context}");
            for (slot, expected) in [historical, [1.0, 2.0, 3.0, 4.0]].iter().enumerate() {
                assert_eq!(chart.plots[slot].len(), 4, "{context}");
                for (bar, expected) in expected.iter().enumerate() {
                    let reference_value = &reference.plots[slot].values[bar];
                    assert!(matches!(reference_value, Value::Float(actual) if actual.to_bits() == f64::to_bits(*expected)),
                        "{context}, interpreter plot {slot} bar {bar}: {reference_value:?} != {expected}");
                    assert_eq!(
                        chart.plots[slot][bar].to_bits(),
                        f64::to_bits(*expected),
                        "{context}, native plot {slot} bar {bar}"
                    );
                }
            }
        }
    }
}

// Separate missing-reference check: the guarded collection programs above
// materialize on every bar and guard only the consumer. This companion makes
// na(array) behavior explicit instead of assuming it from bar-index warmup.
#[test]
fn drawing_array_history_exposes_missing_references_to_na_in_native_execution() {
    use sha2::{Digest, Sha256};

    let source = r#"//@version=6
indicator("Computed history safeguard")
lag = input.int(1)
line.new(bar_index, open, bar_index, close)
values = line.all[lag]
plot(na(values) ? -1 : array.size(values))
plot(na(values) ? 1 : 0)
plot(array.size(line.all))
"#;
    assert_eq!(
        Sha256::digest(source.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>(),
        "22cbc2ae912124a91be947a487924328f2952c678014510618067c03b667c541"
    );
    let program = compile_csil(source);
    let module = compile_chart_wasm_program(&program)
        .expect("the drawing-array missing-reference check must compile");
    assert_eq!(
        module.layout.execution_mode,
        pinewasm_aot::ExecutionMode::Native,
        "na(array) must execute natively; a fallback is not validation"
    );
    assert!(imports_of(&module.wasm).is_empty());
    assert_eq!(program.inputs.len(), 1);
    assert_eq!(program.inputs[0].id, 0);
    let data = MarketData {
        time: vec![
            1_700_000_000_000,
            1_700_000_060_000,
            1_700_000_120_000,
            1_700_000_180_000,
        ],
        open: vec![1.0, 2.0, 1.0, 2.0],
        high: vec![3.0; 4],
        low: vec![0.0; 4],
        close: vec![2.0, 1.0, 2.0, 1.0],
        volume: vec![1.0; 4],
        mintick: 0.01,
        ..MarketData::default()
    };
    for (lag, historical, missing) in [
        (0, [1.0, 2.0, 3.0, 4.0], [0.0; 4]),
        (1, [-1.0, 1.0, 2.0, 3.0], [1.0, 0.0, 0.0, 0.0]),
        (2, [-1.0, -1.0, 1.0, 2.0], [1.0, 1.0, 0.0, 0.0]),
    ] {
        let mut options = RunOptions::default();
        options.inputs.insert(0, InputValue::Int(lag));
        let reference = run(&program, &data, &options);
        assert_eq!(reference.bars_executed, 4);
        let chart = run_chart(&module, &program, &data, &options);
        let context = format!("drawing-array na check, lag {lag}");
        assert_run_matches(&reference, &chart, 4, &context);
        assert_eq!(chart.mismatch, Json::Null, "{context}: no fallback credit");
        assert_eq!(chart.plots.len(), 3, "{context}");
        for (slot, expected) in [historical, missing, [1.0, 2.0, 3.0, 4.0]]
            .iter()
            .enumerate()
        {
            assert_eq!(chart.plots[slot].len(), 4, "{context}");
            for (bar, expected) in expected.iter().enumerate() {
                let reference_value = &reference.plots[slot].values[bar];
                assert!(matches!(reference_value, Value::Float(actual) if actual.to_bits() == f64::to_bits(*expected)),
                    "{context}, interpreter plot {slot} bar {bar}: {reference_value:?} != {expected}");
                assert_eq!(
                    chart.plots[slot][bar].to_bits(),
                    f64::to_bits(*expected),
                    "{context}, native plot {slot} bar {bar}"
                );
            }
        }
    }
}

// Chart-context history regression cases. Each inline source is pinned by its hash.
// The sources compile at offsets 0 and 1 only; every expected vector is listed
// below for the default chart context (chart.is_standard is true). Offset 2 and
// the dynamic input-lag case are local regression checks.
// chart.bg_color and chart.fg_color history is rejected at compile time; see
// crates/pinewasm_compiler/tests/chart_context_history.rs.
mod chart_context_history_regressions {
    use super::*;
    use sha2::{Digest, Sha256};

    fn native(source: &str, source_sha256: &str) -> (CsilProgram, AotModule) {
        let actual_sha256 = Sha256::digest(source.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        assert_eq!(
            actual_sha256, source_sha256,
            "chart-context source bytes changed"
        );
        let program = compile_csil(source);
        let module = compile_chart_wasm_program(&program)
            .expect("chart-type predicate history must compile to a linked native module");
        assert_eq!(
            module.layout.execution_mode,
            pinewasm_aot::ExecutionMode::Native,
            "chart-type history must execute the native bar loop"
        );
        assert!(
            imports_of(&module.wasm).is_empty(),
            "linked chart needs no external imports"
        );
        (program, module)
    }

    fn assert_finished(
        program: &CsilProgram,
        module: &AotModule,
        options: &RunOptions,
        expected: &[f64; 4],
        context: &str,
    ) {
        let data = MarketData {
            time: vec![
                1_700_000_000_000,
                1_700_000_060_000,
                1_700_000_120_000,
                1_700_000_180_000,
            ],
            open: vec![1.0, 2.0, 1.0, 2.0],
            high: vec![3.0; 4],
            low: vec![0.0; 4],
            close: vec![2.0, 1.0, 2.0, 1.0],
            volume: vec![1.0; 4],
            mintick: 0.01,
            ..MarketData::default()
        };
        let reference = run(program, &data, options);
        assert_eq!(
            reference.bars_executed, 4,
            "{context}: interpreter bar count"
        );
        let chart = run_chart(module, program, &data, options);
        // Includes every plot lane and all colors/styles/drawing/other wire
        // outputs. Status OK is required; handing back cannot pass.
        assert_run_matches(&reference, &chart, 4, context);
        assert_eq!(chart.mismatch, Json::Null, "{context}: no fallback reason");
        assert_eq!(chart.plots.len(), 1, "{context}: plot count");
        assert_eq!(chart.plots[0].len(), 4, "{context}: native lane length");
        for (bar, expected) in expected.iter().enumerate() {
            let reference_value = &reference.plots[0].values[bar];
            assert!(
                matches!(reference_value, Value::Float(actual) if actual.to_bits() == expected.to_bits()),
                "{context}: interpreter bar {bar}: {reference_value:?} != {expected}"
            );
            assert_eq!(
                chart.plots[0][bar].to_bits(),
                expected.to_bits(),
                "{context}: native bar {bar}"
            );
        }
    }

    #[test]
    fn all_seven_chart_type_predicates_keep_static_native_history_and_bool_warmup() {
        // Each source is pinned by hash at offsets 0 to 2.
        // Default chart.is_standard is true; all six other predicates are
        // false. Missing Boolean history produces false, including the first
        // one or two bars of chart.is_standard at offsets 1 and 2.
        let cases = [
            (
                "chart.is_standard",
                "Chart type predicate history family",
                [
                    "a5ffe1d0eca83109dd1abb100dc1e90b9435228e52080d3a3cd4949cdb855587",
                    "9149dcbed6c2adc0dede1dd96b7ecf61ff7315fb95c8d50405605b5aede3ca25",
                    "18137ac81951f455e8d26fd319403b88cd86e0cd0faefbe0e911e4cb41913674",
                ],
                [[1.0; 4], [0.0, 1.0, 1.0, 1.0], [0.0, 0.0, 1.0, 1.0]],
            ),
            (
                "chart.is_heikinashi",
                "Chart context history discriminator",
                [
                    "97d43827180c98585b985be660f2b855ab2738cd2bb6393204c8ed6b0431dc79",
                    "a995aa9e54b7c0e589c524c05d7e4953f3a0c0b00d9f1efcc23afde624492a11",
                    "a760f976c59f5adaa6da7f784a36edbb89abd9ea39caa5b061dac44c35137516",
                ],
                [[0.0; 4]; 3],
            ),
            (
                "chart.is_kagi",
                "Chart type predicate history family",
                [
                    "edf6661fc54d99b5e22d3c490479ab6119a7a6df79c73fc83fc68f24db105ab9",
                    "f8146a708fe5d8fba59697a968f2996406a606c9c4434b63e02b60efd5d6e0d7",
                    "ef49c56e0b8c5f19bffa9d1c1a31ddd0b1599f4b54ded0a11fc7cba53f626858",
                ],
                [[0.0; 4]; 3],
            ),
            (
                "chart.is_linebreak",
                "Chart type predicate history family",
                [
                    "2d1fa515e807b4961d5b0712b436720790dbd3d6b80171d0bfc2d760c97b0d9b",
                    "19e55db1141e8d1f9e08a96b1abe4f6e95df15c9021e87a0f2f2764f047da7cf",
                    "6f32664a42a8340cba6a2e2b72bc45b4eff36c9267405ac14dd10750805475bb",
                ],
                [[0.0; 4]; 3],
            ),
            (
                "chart.is_pnf",
                "Chart type predicate history family",
                [
                    "8e9d64b58c8638d2b0ca8b7214c30f552398f1aeb91857ac06e806d1f19c6b4a",
                    "04a753a3faaed20295fb650b8390bb6287f22b995d209b32116e7d06783755d5",
                    "33df028ba5a3ed7de7731e3e0e9308dfe502964469f528a86e4f5ee2614e7e17",
                ],
                [[0.0; 4]; 3],
            ),
            (
                "chart.is_range",
                "Chart type predicate history family",
                [
                    "0b5f35363f2a60a4e8324ba54f42a3638bc2d932119712a56524475888104d54",
                    "861507920c180ad31d5da470521b23ca7347fda98a38c3337a135f613ac29431",
                    "87cdec8d33b98e500b660e6df9c93433cd8deae719f9fb60776e25621320134d",
                ],
                [[0.0; 4]; 3],
            ),
            (
                "chart.is_renko",
                "Chart type predicate history family",
                [
                    "3f46d88741e657fc225d2247dab6e66bf0ee5404efccd5fffb551eaaaaf7a213",
                    "997a15039a0aa1db4b2b9939db3ee3978ef7ae9b1f58a9cb7bb1f650b89fa83b",
                    "6613519ff4287bb9c20848606b4497140fa5efa6929ec6b9feff6f290593275c",
                ],
                [[0.0; 4]; 3],
            ),
        ];
        for (predicate, title, hashes, expected) in cases {
            for offset in 0..=2 {
                let source = format!(
                    "//@version=6\nindicator(\"{title}\")\nplot({predicate}[{offset}] ? 1 : 0)\n"
                );
                let (program, module) = native(&source, hashes[offset]);
                assert!(
                    program.inputs.is_empty(),
                    "the static case has no input override"
                );
                assert_finished(
                    &program,
                    &module,
                    &RunOptions::default(),
                    &expected[offset],
                    &format!("{predicate}, static offset {offset}"),
                );
            }
        }
    }

    #[test]
    fn standard_chart_dynamic_native_history_respects_input_lag_overrides() {
        // One compiled source, three input selections. The existing context
        // remains standard; it uses the default compile options.
        let source = r#"//@version=6
indicator("Chart context history safeguards")
lag = input.int(1)
plot(chart.is_standard[lag] ? 1 : 0)
"#;
        let (program, module) = native(
            source,
            "5a48cace045d682cd811e7e36c60c6c0da35b1d3168c10b462b8601333eebfb4",
        );
        assert_eq!(program.inputs.len(), 1);
        assert_eq!(program.inputs[0].id, 0);
        for (lag, expected) in [
            (0, [1.0; 4]),
            (1, [0.0, 1.0, 1.0, 1.0]),
            (2, [0.0, 0.0, 1.0, 1.0]),
        ] {
            let mut options = RunOptions::default();
            options.inputs.insert(0, InputValue::Int(lag));
            assert_finished(
                &program,
                &module,
                &options,
                &expected,
                &format!("standard chart, dynamic offset {lag}"),
            );
        }
    }

    #[test]
    fn a_host_chart_type_reaches_the_native_module() {
        // Six predicates carry a different digit, so the sum names every true
        // value. History of offset 1 is false on the first bar.
        let source = r#"//@version=6
indicator("Host chart type")
n = (chart.is_heikinashi[1] ? 1 : 0) + (chart.is_kagi[1] ? 10 : 0) + (chart.is_linebreak[1] ? 100 : 0)
n += (chart.is_pnf[1] ? 1000 : 0) + (chart.is_range[1] ? 10000 : 0) + (chart.is_renko[1] ? 100000 : 0)
plot(chart.is_standard[1] ? -1 : n)
"#;
        for (chart_type, value) in [
            (ChartType::Standard, -1.0),
            (ChartType::HeikinAshi, 1.0),
            (ChartType::Kagi, 10.0),
            (ChartType::LineBreak, 100.0),
            (ChartType::PointFigure, 1_000.0),
            (ChartType::Range, 10_000.0),
            (ChartType::Renko, 100_000.0),
        ] {
            let options = CompileOptions {
                chart_type: Some(chart_type),
                ..CompileOptions::default()
            };
            let result = compile(source, options);
            let program = result.program.expect("compile must produce a program");
            let module = compile_chart_wasm_program(&program).expect("linked native module");
            assert_eq!(
                module.layout.execution_mode,
                pinewasm_aot::ExecutionMode::Native
            );
            assert_finished(
                &program,
                &module,
                &RunOptions::default(),
                &[0.0, value, value, value],
                &format!("{chart_type:?}"),
            );
        }
    }
}

#[test]
fn drawing_id_equality_observes_deletion_and_eviction_in_linked_chart_memory() {
    use pinewasm_csil::CsilInstr;
    let source = r#"//@version=6
indicator("Drawing IDs", max_labels_count=2)
var l = label.new(0, 5., "a")
var copy = l.copy()
var held = array.from(l)
var a = line.new(0, 1., 1, 2.)
var b = a.copy()
var line missing = na
if bar_index == 2
    line.delete(a)
    label.new(2, 7., "replacement")
plot(l == held.get(0) ? 1 : 0)
plot(copy != l ? 1 : 0)
plot(a == a[1] ? 1 : 0)
plot(a != b ? 1 : 0)
plot(missing != b or missing == missing ? 1 : 0)
"#;
    let module = assert_source_matches(source, &RunOptions::default(), &[1, 2, 3, 5]);
    let program = compile_csil(source);
    let mut hosted = module
        .layout
        .host_sites
        .iter()
        .filter(|site| site.args == [pinewasm_aot::cell_tag::REF; 2])
        .map(|site| &program.main().code[site.pc as usize]);
    assert!(hosted.clone().any(|i| matches!(i, CsilInstr::CmpEq)));
    assert!(hosted.any(|i| matches!(i, CsilInstr::CmpNe)));
}

#[test]
fn drawing_id_equality_keeps_the_container_native_and_the_drawing_hosted() {
    let source = r#"//@version=6
indicator("Hosted drawing")
type Holder
    label member
var id = label.new(0, 1.)
var held = Holder.new(id)
if bar_index == 2
    label.delete(id)
plot(id == held.member ? 1 : 0)
"#;
    let module = assert_source_matches(source, &RunOptions::default(), &[1, 4]);
    assert!(module.layout.native_heap);
}

#[test]
fn a_deleted_or_evicted_drawing_is_missing_in_linked_chart_memory() {
    let source = r#"//@version=6
indicator("Drawing references", max_labels_count=1)
var l = label.new(bar_index, 5.0, "held")
var a = array.from(l)
var b = box.new(0, 4.0, 1, 1.0)
if bar_index == 1
    label.new(bar_index, 7.0, "replacement")
    box.delete(b)
plot(na(l) and na(a.get(0)) and na(b) ? 1 : 0)
plot(label.get_y(a.get(0)))
plot(box.get_top(b))
"#;
    let options = RunOptions::default();
    let module = assert_source_matches(source, &options, &[1, 2, 5]);
    let chart = run_chart(&module, &compile_csil(source), &synthetic_data(3), &options);
    assert_eq!(chart.status, status::OK);
    assert_eq!(chart.plots[0], [0.0, 1.0, 1.0]);
    for (lane, first) in chart.plots[1..].iter().zip([5.0, 4.0]) {
        assert_eq!(lane[0], first);
        assert!(lane[1..].iter().all(|y| y.is_nan()));
    }
}

#[test]
fn retired_drawing_aliases_match_in_linked_collections_and_fields() {
    let source = r#"//@version=6
indicator("Drawing fields")
type Holder
    label item
var l = label.new(0, 5.0, "original")
var survivor = label.copy(l)
var m = matrix.new<label>(1, 1, l)
var byName = map.new<string, label>()
var holder = Holder.new(l)
if bar_index == 0
    byName.put("key", l)
if bar_index == 1
    label.delete(l)
    label.set_y(holder.item, 12.0)
    label.delete(byName.get("key"))
plot(na(holder.item) and na(m.get(0, 0)) and na(byName.get("key")) ? 1 : 0)
plot(label.get_y(holder.item))
plot(label.get_y(m.get(0, 0)))
plot(label.get_y(byName.get("key")))
plot(label.get_y(survivor))
"#;
    assert_source_matches(source, &RunOptions::default(), &[1, 2, 5]);
}

#[test]
fn array_substitutions_match_on_linked_charts_and_stop_at_the_same_limits() {
    let source = r#"//@version=6
indicator("Formatted arrays")
a = array.from(bar_index, bar_index + 1)
log.info("{0} {1}", a, array.from(true, false))
log.warning("{0,number,000}", a)
log.error("{0}", array.from("水", "x"))
text = str.format("{0,number,#.00} {1}", array.from(open, close), a)
log.info(text)
plot(str.length(text))
"#;
    assert_source_matches(source, &RunOptions::default(), &[3, 10]);
    use pinewasm_vm::RuntimeErrorKind::{InstructionLimitExceeded, StringLimitExceeded};
    for (statement, kind) in [
        (
            r#"log.warning("{0}{0}", array.from(str.repeat("é", 20479)))"#,
            StringLimitExceeded,
        ),
        (
            r#"s = str.format("{0}{0}", array.from(str.repeat("é", 20479)))"#,
            StringLimitExceeded,
        ),
        (
            r##"log.error("{0,number," + str.repeat("#", 30000) + "}", array.new<int>(10000, 1))"##,
            InstructionLimitExceeded,
        ),
    ] {
        let source = format!("//@version=6\nindicator(\"Arrays\")\nif bar_index == 1\n    {statement}\nplot(close)\n");
        let program = compile_csil(&source);
        let module = compile_chart_wasm_program(&program).expect("linked chart");
        let data = synthetic_data(3);
        let options = RunOptions::default();
        let expected = run(&program, &data, &options);
        let error = expected.errors.first().expect("array formatting must stop");
        assert_eq!(error.bar_index, Some(1));
        let chart = run_chart(&module, &program, &data, &options);
        assert_eq!(error.kind, kind, "{statement}");
        let agreement = assert_agrees(&expected, &chart, statement);
        if kind == InstructionLimitExceeded {
            // The linked host returns the instruction stop for the interpreter's
            // reference run to place (VmHost::budget_stop_needs_interpreter).
            assert_eq!(chart.status, status::ABI_MISMATCH);
            assert_eq!(agreement, Agreement::HandedBack);
        } else {
            assert_eq!(agreement, Agreement::Stopped);
        }
    }
}

#[test]
fn sparse_statistics_match_in_linked_charts() {
    let source = r#"//@version=6
indicator("Sparse observations")
x = bar_index % 13 < 7 ? na : close
n = bar_index % 3 + 1
plot(ta.wma(x, 3))
plot(ta.wma(x, n))
plot(ta.hma(x, 4))
plot(ta.median(x, 2))
plot(ta.mode(x, 3))
plot(ta.range(x, 3))
plot(ta.mfi(x, 3))
plot(ta.rising(x, 2) ? 1 : 0)
plot(ta.falling(x, 2) ? 1 : 0)
"#;
    assert_source_matches(source, &RunOptions::default(), &[1, 50]);
}

#[test]
fn sparse_sums_and_bands_match_in_linked_charts() {
    let source = r#"//@version=6
indicator("Sparse prices")
n = input.int(2, minval=1, maxval=12)
x = bar_index % 7 < 3 ? na : close
[m, u, l] = ta.bb(x, n, 1.5)
plot(math.sum(x, n))
plot(m)
plot(u)
plot(l)
plot(ta.bbw(x, n, 1.5))
plot(ta.dev(x, n))
"#;
    for n in [1, 2, 9] {
        let options = RunOptions {
            inputs: std::collections::HashMap::from([(0, InputValue::Int(n))]),
            ..RunOptions::default()
        };
        assert_source_matches(source, &options, &[1, 50]);
    }
}

#[test]
fn sparse_oscillators_match_in_linked_charts() {
    let source = r#"//@version=6
indicator("Sparse oscillators")
x = bar_index % 13 < 7 ? na : close
y = bar_index % 11 == 0 ? na : open
plot(ta.cci(x, 3))
plot(ta.cog(x, 3))
plot(ta.correlation(x, y, 3))
"#;
    assert_source_matches(source, &RunOptions::default(), &[1, 50]);
}

#[test]
fn sparse_deviations_and_ranges_match_in_linked_charts() {
    let source = r#"//@version=6
indicator("Sparse deviations")
n = input.int(2, minval=1, maxval=12)
x = bar_index % 7 < 3 ? na : close
h = bar_index % 11 == 0 ? na : high
l = bar_index % 5 == 0 ? na : low
plot(ta.stdev(x, n))
plot(ta.variance(x, n, false))
plot(ta.cmo(x, n))
plot(ta.stoch(close, h, l, n))
plot(ta.stoch(x, h, l, n))
plot(ta.wpr(n))
"#;
    for n in [1, 2, 9] {
        let options = RunOptions {
            inputs: std::collections::HashMap::from([(0, InputValue::Int(n))]),
            ..RunOptions::default()
        };
        assert_source_matches(source, &options, &[1, 50]);
    }
}

#[test]
fn linked_message_fields_match_the_interpreter() {
    let source = r#"//@version=6
indicator("Substitutions")
n = bar_index
t = n * 86400000 - 1
price = 1234.56789 + close
text = str.format("{0} {1,number,000.00E0} {2,date,yyyy-MM-dd} {2,time,HH:mm:ss.SSSZ}", price, n, t)
log.info(text)
log.warning("{0,choice,0#start|1#one|1<{0} bars on {1,date,short}}", n, t)
log.error("{0,number,¤0.00} {1,number,percent} {2,time,full}", price, 9007199254740991 + 2, t)
plot(str.length(text))
"#;
    assert_source_matches(source, &RunOptions::default(), &[1, 5]);
}

#[test]
fn numeric_timestamps_follow_the_linked_chart_and_request_timezone() {
    let program = compile_csil(
        r#"//@version=6
indicator("Exchange dates")
plot(timestamp(2024, 1, 1))
plot(timestamp(2024, 3, 10, 2, 30))
plot(timestamp(2024, 11, 3, 1, 30))
plot(timestamp(2024, 1, 1 + bar_index))
plot(timestamp("UTC", 2024, 1, 1))
plot(request.security("", "", timestamp(2024, 7, 1)))
"#,
    );
    let module = compile_chart_wasm_program(&program).expect("linked chart compile");
    let loaded = Loaded::new(&module);
    let options = RunOptions::default();
    for zone in ["America/New_York", "UTC+05:30", "UTC"] {
        let mut data = synthetic_data(4);
        zone.clone_into(&mut data.syminfo.timezone);
        let reference = run(&program, &data, &options);
        let chart = run_loaded(&loaded, &module, &program, &data, &options);
        assert_eq!(assert_agrees(&reference, &chart, zone), Agreement::Finished);
    }
}

#[test]
fn runtime_timestamp_strings_match_linked_chart_wasm() {
    let program = compile_csil(
        r#"//@version=6
indicator("Runtime dates")
s = input.string("1 Jan 1970")
plot(timestamp(bar_index < 2 ? "1970-01-02T00:00:00Z" : s))
plot(timestamp("1970-01-0" + str.tostring(bar_index + 1)))
"#,
    );
    assert!(pinewasm_aot::compile_standalone_program(&program).is_err());
    let module = compile_chart_wasm_program(&program).expect("linked chart compile");
    let loaded = Loaded::new(&module);
    let data = synthetic_data(4);
    for (text, outcome) in [
        ("3 Nov 2024 01:30 GMT-5", Agreement::Finished),
        ("31 Dec 1969 23:59:59 +0000", Agreement::Finished),
        ("2024-01-01T12:34:56-05:00", Agreement::Finished),
        ("1 Jan 24", Agreement::Finished),
        // Text that is not a date gives na.
        ("2023-02-29", Agreement::Finished),
        ("3 Nov 2024 01:30 GMT+19", Agreement::Stopped),
    ] {
        let mut options = RunOptions::default();
        options.inputs.insert(0, InputValue::String(text.into()));
        let reference = run(&program, &data, &options);
        let chart = run_loaded(&loaded, &module, &program, &data, &options);
        assert_eq!(assert_agrees(&reference, &chart, text), outcome);
    }
}

#[test]
fn tick_chart_predicates_match_the_interpreter() {
    let program = compile_csil(concat!(
        "//@version=6\nindicator(\"Tick metadata\")\n",
        "plot(timeframe.isticks ? timeframe.multiplier : 0)\n",
        "plot(timeframe.isintraday ? 1 : 0)\nplot(timeframe.isdwm ? 1 : 0)\n",
        "plot(timeframe.isticks[1] ? 1 : 0)\nplot(time)\n",
        "plot(timeframe.period == \"10T\" ? 1 : 0)\n",
    ));
    let module = compile_chart_wasm_program(&program).expect("linked chart compile");
    let loaded = Loaded::new(&module);
    let options = RunOptions::default();
    for tf in [
        "1T", "10T", "100T", "1000T", "T", " 10t ", "00T", "11T", "1D",
    ] {
        let mut data = synthetic_data(4);
        data.timeframe = tf.into();
        let reference = run(&program, &data, &options);
        let chart = run_loaded(&loaded, &module, &program, &data, &options);
        assert_eq!(assert_agrees(&reference, &chart, tf), Agreement::Finished);
    }
}

#[test]
fn linked_quandl_errors_only_when_the_retired_feed_is_read() {
    let source = r#"//@version=6
indicator("Retired feed")
skip = input.bool(false)
plot(bar_index < 2 ? close : request.quandl("DATASET/SERIES", barmerge.gaps_off, 0, skip))
"#;
    let program = compile_csil(source);
    let module = compile_chart_wasm_program(&program).expect("linked chart");
    let data = synthetic_data(4);
    for ignore in [false, true] {
        let mut options = RunOptions::default();
        options
            .inputs
            .insert(0, pinewasm_hir::InputValue::Bool(ignore));
        let reference = run(&program, &data, &options);
        let expected = if ignore {
            assert!(reference.errors.is_empty());
            assert!(matches!(reference.plots[0].values[2], Value::Na));
            Agreement::Finished
        } else {
            assert_eq!(reference.errors.len(), 1);
            assert_eq!(reference.errors[0].bar_index, Some(2));
            assert!(reference.errors[0].message.contains("request.quandl"));
            Agreement::Stopped
        };
        let chart = run_chart(&module, &program, &data, &options);
        assert_eq!(assert_agrees(&reference, &chart, source), expected);
    }
}

#[test]
fn linked_unique_request_limit_follows_the_taken_branch() {
    let calls = (0..64)
        .map(|i| format!("request.security('X:T{i}','D',close)"))
        .collect::<Vec<_>>()
        .join("+");
    let source=format!("//@version=6\nindicator('Limit')\nplot({calls}+(bar_index>0?request.dividends('X:T0'):0.))\n");
    let options = RunOptions::default();
    let program = compile_csil(&source);
    let module = compile_chart_wasm_program(&program).expect("linked chart");
    for (bars, expected) in [(1, Agreement::Finished), (3, Agreement::Stopped)] {
        let data = synthetic_data(bars);
        let reference = run(&program, &data, &options);
        if bars == 3 {
            assert_eq!(reference.errors.len(), 1);
            assert_eq!(reference.errors[0].bar_index, Some(1));
            assert!(reference.errors[0].message.contains("64 unique"));
        }
        let chart = run_chart(&module, &program, &data, &options);
        assert_eq!(assert_agrees(&reference, &chart, &source), expected);
    }
}

#[test]
fn drawing_index_errors_and_time_switches_match_the_linked_host() {
    for op in [
        "line.new(bar_index, close, bar_index + 501, high)",
        "box.new(bar_index - 10001, high, bar_index, low)",
        "v = label.new(time, high, xloc=xloc.bar_time)\n    alias = v\n    alias.xloc := xloc.bar_index",
        "label.set_xloc(label.new(time, low, xloc=xloc.bar_time), time, xloc.bar_index)",
        "polyline.new(array.from(chart.point.now(close), chart.point.from_index(bar_index + 501, high)))",
    ] {
        let source = format!("indicator(\"Range\")\nif bar_index == 2\n    {op}\nplot(close)\n");
        let program = compile_csil(&source);
        let module = compile_chart_wasm_program(&program).unwrap();
        let data = synthetic_data(5);
        let options = RunOptions::default();
        let reference = run(&program, &data, &options);
        let chart = run_chart(&module, &program, &data, &options);
        assert_eq!(reference.errors[0].bar_index, Some(2));
        assert_eq!(assert_agrees(&reference, &chart, op), Agreement::Stopped);
    }
    assert_source_matches("indicator(\"Time\")\nl = line.new(bar_index, low, bar_index + 500, high)\nline.set_xloc(l, time, time+1, xloc.bar_time)\nplot(close)\n", &RunOptions::default(), &[5]);
}

#[test]
fn linked_chart_polyline_vertex_snapshots_match_the_host() {
    assert_source_matches("indicator(\"Contour\")\na = array.from(chart.point.now(close))\npl = polyline.new(a)\npl.set_points(a)\na.push(chart.point.from_index(1500, low))\np = array.first(pl.points)\np.index := 1500\nplot(array.size(pl.points))\nplot(array.first(pl.points).index)\n", &RunOptions::default(), &[5]);
}

#[test]
fn linked_chart_copies_and_single_point_reads_match_the_host() {
    assert_source_matches("indicator(\"Copies\")\nvar l = line.new(-10000, high, 0, low)\nc = line.copy(l)\nc.set_x1(bar_index)\nc.set_x2(bar_index + 1)\npl = polyline.new(array.from(chart.point.now(close), chart.point.from_index(bar_index + 2, low)))\nfloat total = 0\nfor i = 0 to pl.points.size() - 1\n    total += pl.points.get(i).price\n    p = pl.points.get(i)\n    p.price := 0\nplot(total)\nplot(pl.points.last().index)\nplot(line.get_x1(c))\n", &RunOptions::default(), &[5]);
}

#[test]
fn array_views_match_in_linked_charts() {
    let source = r#"//@version=6
indicator("Array view")
a = array.from(open, close, high, low)
s = a.slice(1, 3)
s.set(0, close + 1)
s.push(low - 2)
s.reverse()
plot(a.get(1))
plot(s.get(2))
plot(a.size())
"#;
    assert_source_matches(source, &RunOptions::default(), &[1, 8]);
}
