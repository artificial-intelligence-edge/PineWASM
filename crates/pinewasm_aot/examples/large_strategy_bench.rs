//! Cold compile and run timings for generated large strategies on every
//! compile route, plus the interpreter's profile counters.
//!
//! Run with `cargo run --release -p pinewasm_aot --example large_strategy_bench`.
//! Options: `--bars N` (feed length, default 10000) and `--warm N` (extra
//! route compiles per cell, reported separately, default 3). Select one
//! size with --size small, medium, large, orders, fixed or weekly.
//!
//! The parent process starts one child process per (route, size) cell, so the
//! first source compile and the first route compile in each child are cold:
//! the runtime templates the emitter caches per process are not yet built.
//! The OS file cache is warm after the first cell. Further compiles in the
//! same child are reported only as `warm_route_compile_ns`.
//!
//! Routes:
//! * `vm`: the interpreter runs the CSIL program; one more run collects the
//!   profile counters, untimed.
//! * `standalone`: the sliced standalone WebAssembly build (the build the
//!   JavaScript binding makes), run in the `wasmi` interpreter with the
//!   `include_results` document. Run times are `wasmi` times, not those of
//!   a production engine.
//! * Hosted AOT compiles only. For the order workloads, the linked chart
//!   module also runs in wasmi and checks its results against the interpreter.
//!
//! A route that refuses the program prints a refusal row with the reason.
//! This is a contributor tool. It is not a tier of the subject benchmark
//! suite and does not replace that suite's AOT tiers.

#[allow(dead_code)]
#[path = "../tests/support/chart.rs"]
mod chart;
#[path = "../tests/support/large_strategy.rs"]
mod large_strategy;
#[path = "../tests/support/strategy_results.rs"]
mod strategy_results;
#[allow(dead_code)]
#[path = "../tests/support/mod.rs"]
mod support;

use large_strategy::{size_named, LargeStrategy, Shape, SIZES};
use pinewasm_aot::{
    chart_runtime_linked, compile_chart_wasm_program, compile_program,
    compile_standalone_wasm_program_with_config, status, AotModule, StandaloneWasmBuildConfig,
    StandaloneWasmModuleType, StandaloneWasmOptions,
};
use pinewasm_compiler::{compile, CompileOptions};
use pinewasm_csil::{CsilInstr, CsilProgram};
use pinewasm_vm::{run, MarketData, RunOptions, RunOutcome};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::process::Command;
use std::time::Instant;

const ROUTES: [&str; 4] = ["vm", "standalone", "hosted_aot", "chart_wasm"];
/// Instruction kinds listed per profile row.
const TOP_KINDS: usize = 8;

struct Settings {
    bars: usize,
    warm: usize,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut settings = Settings {
        bars: 10_000,
        warm: 3,
    };
    let mut cell = None;
    let mut sizes = SIZES.to_vec();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = || it.next().unwrap_or_else(|| panic!("{arg} needs a value"));
        match arg.as_str() {
            "--bars" => settings.bars = value().parse().expect("--bars N"),
            "--warm" => settings.warm = value().parse().expect("--warm N"),
            "--size" => {
                let name = value();
                sizes = vec![size_named(name).unwrap_or_else(|| panic!("unknown size {name}"))];
            }
            "--cell" => cell = Some(value().clone()),
            other => panic!("unknown argument {other}"),
        }
    }
    assert!(settings.bars > 0, "--bars must be positive");
    match cell {
        Some(cell) => {
            let (route, size) = cell.split_once(':').expect("--cell route:size");
            let size = size_named(size).unwrap_or_else(|| panic!("unknown size {size}"));
            println!("{}", run_cell(route, size, &settings));
        }
        None => run_all(&settings, &sizes),
    }
}

/// Start one child process per cell and print the table and JSON lines.
fn run_all(settings: &Settings, sizes: &[LargeStrategy]) {
    let exe = std::env::current_exe().expect("current executable");
    let mut rows = Vec::new();
    let mut failed = false;
    for size in sizes {
        for route in ROUTES {
            let output = Command::new(&exe)
                .args([
                    "--cell",
                    &format!("{route}:{}", size.name),
                    "--bars",
                    &settings.bars.to_string(),
                    "--warm",
                    &settings.warm.to_string(),
                ])
                .output()
                .expect("start the cell process");
            let stdout = String::from_utf8_lossy(&output.stdout);
            let row = match stdout.lines().last().map(serde_json::from_str::<Value>) {
                Some(Ok(row)) if output.status.success() => row,
                _ => {
                    failed = true;
                    json!({
                        "route": route,
                        "size": size.name,
                        "status": format!(
                            "failed: exit {:?}: {}",
                            output.status.code(),
                            String::from_utf8_lossy(&output.stderr).trim()
                        ),
                    })
                }
            };
            rows.push(row);
        }
    }
    println!(
        "{}",
        json!({
            "harness": "large-strategy-bench-v1",
            "bars": settings.bars,
            "warm_compiles": settings.warm,
            "chart_runtime_linked": chart_runtime_linked(),
            "isolation": "cold process, warm OS file cache",
        })
    );
    println!();
    println!("WebAssembly runs use wasmi. Cold time includes compilation. Times in ms.");
    println!(
        "{:<11} {:<7} {:>8} {:>8} {:>9} {:>9} {:>10} {:>9} {:>9} {:>10}  status",
        "route",
        "size",
        "src KiB",
        "CSIL",
        "src ms",
        "route ms",
        "out KiB",
        "run ms",
        "cold ms",
        "bars/s"
    );
    for row in &rows {
        let ms = |key: &str| {
            row[key]
                .as_f64()
                .map_or("-".to_string(), |ns| format!("{:.1}", ns / 1e6))
        };
        let kib = |key: &str| {
            row[key]
                .as_f64()
                .map_or("-".to_string(), |bytes| format!("{:.1}", bytes / 1024.0))
        };
        // Only a completed run has a throughput. The interpreter records the
        // bars it ran; a completed standalone run ran the whole feed.
        let bars_run = row["bars_executed"]
            .as_f64()
            .unwrap_or(settings.bars as f64);
        let bars_per_s = match (row["status"].as_str(), row["run_ns"].as_f64()) {
            (Some("ok"), Some(ns)) if ns > 0.0 => format!("{:.0}", bars_run / (ns / 1e9)),
            _ => "-".to_string(),
        };
        println!(
            "{:<11} {:<7} {:>8} {:>8} {:>9} {:>9} {:>10} {:>9} {:>9} {:>10}  {}",
            row["route"].as_str().unwrap_or("?"),
            row["size"].as_str().unwrap_or("?"),
            kib("source_bytes"),
            row["csil_instructions"]
                .as_u64()
                .map_or("-".to_string(), |n| n.to_string()),
            ms("source_compile_ns"),
            ms("route_compile_ns"),
            kib("artifact_bytes"),
            ms("run_ns"),
            ms("cold_ns"),
            bars_per_s,
            row["status"].as_str().unwrap_or("?"),
        );
    }
    println!();
    println!("VM profile, per bar (dispatches = logical - combined):");
    for row in rows.iter().filter(|row| row["route"] == "vm") {
        let profile = &row["profile"];
        if profile.is_null() {
            continue;
        }
        let per_bar = |key: &str| format!("{:.1}", profile[key].as_f64().unwrap_or(f64::NAN));
        println!(
            "{:<7} logical {:>10} combined {:>10} dispatches {:>10} units {:>10}",
            row["size"].as_str().unwrap_or("?"),
            per_bar("logical_per_bar"),
            per_bar("combined_per_bar"),
            per_bar("dispatches_per_bar"),
            per_bar("units_per_bar"),
        );
        if let Some(kinds) = profile["top_kinds_by_units"].as_array() {
            for kind in kinds {
                println!(
                    "        {:<28} {:>6.2}% of units",
                    kind["kind"].as_str().unwrap_or("?"),
                    kind["units_share"].as_f64().unwrap_or(f64::NAN) * 100.0
                );
            }
        }
    }
    println!();
    for row in &rows {
        println!("{row}");
    }
    assert!(
        !failed,
        "a benchmark process failed or returned invalid output"
    );
}

fn elapsed_ns(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

/// One cell, in its own process. Returns one JSON object.
fn run_cell(route: &str, size: LargeStrategy, settings: &Settings) -> Value {
    let source = size.source();
    let orders = size.shape != Shape::Sparse;
    let data = if orders {
        large_strategy::portable_data(settings.bars)
    } else {
        support::synthetic_data(settings.bars)
    };
    let mut row = json!({
        "route": route,
        "size": size.name,
        "bars": settings.bars,
        "source_bytes": source.len(),
        "compiler_version": pinewasm_compiler::COMPILER_VERSION,
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
    });

    // Cold source compile: the same `CompileOptions::all()` for every route.
    let started = Instant::now();
    let compiled = compile(&source, CompileOptions::all());
    row["source_compile_ns"] = elapsed_ns(started).into();
    if let Some(error) = compiled
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.is_error())
    {
        row["status"] = format!("source refused: {error:?}").into();
        return row;
    }
    let program = compiled.program.expect("program");
    row["csil_instructions"] = program.functions[0].code.len().into();
    row["series_slots"] = program.series_slots.len().into();
    row["inputs"] = program.inputs.len().into();

    match route {
        "vm" => vm_cell(&program, &data, &mut row, started),
        "standalone" => {
            let build = |program: &CsilProgram| {
                compile_standalone_wasm_program_with_config(
                    program,
                    &StandaloneWasmOptions {
                        signal_plot: None,
                        module_type: StandaloneWasmModuleType::Strategy,
                    },
                    &StandaloneWasmBuildConfig {
                        signal_slice: true,
                        ..StandaloneWasmBuildConfig::default()
                    },
                )
            };
            if let Some(wasm) = compile_route(&program, &mut row, build, Vec::len) {
                standalone_run(&wasm, &data, orders.then_some(&program), &mut row, started);
                warm_compiles(&program, settings, &mut row, build);
            }
        }
        "hosted_aot" | "chart_wasm" => {
            let linked = route == "chart_wasm";
            let build = if linked {
                compile_chart_wasm_program
            } else {
                compile_program
            };
            if let Some(module) = compile_route(&program, &mut row, build, |m| m.wasm.len()) {
                row["status"] = "compiled, not executed".into();
                row["host_sites"] = module.layout.host_sites.len().into();
                if orders {
                    let result = if linked {
                        chart_run(&module, &program, &data, &mut row, started)
                    } else {
                        None
                    };
                    // All counters and checks are outside the timed run.
                    let expected = profile_host_sites(&module, &program, &data, &mut row);
                    if let Some(chart) = result {
                        check_chart(chart, &module, &expected, data.bars(), &mut row);
                    }
                }
                warm_compiles(&program, settings, &mut row, build);
            }
        }
        other => panic!("unknown route {other}"),
    }
    if row["status"] != "ok" {
        row.as_object_mut().unwrap().remove("cold_ns");
    }
    if orders {
        // The order workloads have no TA input overrides.
        let mut depths = BTreeMap::<u32, usize>::new();
        for depth in pinewasm_csil::slot_history_depths_with_ta_inputs(&program, &HashMap::new()) {
            *depths.entry(depth).or_default() += 1;
        }
        row["slots_by_history_depth"] = json!(depths);
    }

    row
}

/// Compile once in the fresh process. A refusal becomes the row's status.
fn compile_route<T, E: std::fmt::Debug>(
    program: &CsilProgram,
    row: &mut Value,
    build: impl Fn(&CsilProgram) -> Result<T, E>,
    byte_len: impl Fn(&T) -> usize,
) -> Option<T> {
    let started = Instant::now();
    let built = build(program);
    row["route_compile_ns"] = elapsed_ns(started).into();
    let wasm = match built {
        Ok(wasm) => wasm,
        Err(error) => {
            row["status"] = format!("refused: {error:?}").into();
            return None;
        }
    };
    row["artifact_bytes"] = byte_len(&wasm).into();
    Some(wasm)
}

/// Keep warm compilation, profiling and verification outside the cold clock.
fn warm_compiles<T, E>(
    program: &CsilProgram,
    settings: &Settings,
    row: &mut Value,
    build: impl Fn(&CsilProgram) -> Result<T, E>,
) {
    let warm: Vec<u64> = (0..settings.warm)
        .map(|_| {
            let started = Instant::now();
            let again = build(program);
            let ns = elapsed_ns(started);
            assert!(
                again.is_ok(),
                "a warm compile must succeed like the cold one"
            );
            ns
        })
        .collect();
    row["warm_route_compile_ns"] = warm.into();
}

fn vm_cell(program: &CsilProgram, data: &MarketData, row: &mut Value, cold: Instant) {
    let started = Instant::now();
    let outcome = run(program, data, &RunOptions::default());
    row["run_ns"] = elapsed_ns(started).into();
    row["cold_ns"] = elapsed_ns(cold).into();
    row["bars_executed"] = outcome.bars_executed.into();
    if let Some(strategy) = &outcome.strategy {
        row["closed_trades"] = strategy.closed_trades.into();
    }
    row["status"] = match outcome.errors.first() {
        None => "ok".into(),
        Some(error) => format!("run error: {:?} at bar {:?}", error.kind, error.bar_index).into(),
    };

    // A separate, untimed run collects the profile counters.
    let profiled = run(
        program,
        data,
        &RunOptions {
            profile: true,
            ..RunOptions::default()
        },
    );
    let Some(profile) = profiled.profile else {
        return;
    };
    let bars = f64::from(profiled.bars_executed.max(1));
    let logical: f64 = profile.count.iter().sum();
    let units: f64 = profile.units.iter().sum();
    let mut by_kind: Vec<(String, f64)> = Vec::new();
    for (pc, units) in profile.units.iter().enumerate() {
        let debug = format!("{:?}", program.functions[0].code[pc]);
        let kind = debug
            .split(['(', '{', ' '])
            .next()
            .unwrap_or("")
            .to_string();
        match by_kind.iter_mut().find(|(name, _)| *name == kind) {
            Some((_, total)) => *total += units,
            None => by_kind.push((kind, *units)),
        }
    }
    by_kind.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    row["profile"] = json!({
        "logical_per_bar": logical / bars,
        "combined_per_bar": profile.combined_dispatch_count / bars,
        "dispatches_per_bar": (logical - profile.combined_dispatch_count) / bars,
        "units_per_bar": units / bars,
        "top_kinds_by_units": by_kind
            .iter()
            .take(TOP_KINDS)
            .map(|(kind, total)| json!({
                "kind": kind,
                "units_share": if units > 0.0 { total / units } else { 0.0 },
            }))
            .collect::<Vec<_>>(),
    });
}

fn standalone_run(
    wasm: &[u8],
    data: &MarketData,
    verify: Option<&CsilProgram>,
    row: &mut Value,
    cold: Instant,
) {
    let mut input: Value =
        serde_json::from_str(&support::standalone_wasm_wire(data, None)).expect("IN document");
    input["include_results"] = true.into();
    let input = input.to_string();
    let started = Instant::now();
    let mut host = support::StandaloneWasmHost::new(wasm);
    row["instantiate_ns"] = elapsed_ns(started).into();
    let started = Instant::now();
    let out = host.evaluate(&input);
    row["run_ns"] = elapsed_ns(started).into();
    row["cold_ns"] = elapsed_ns(cold).into();
    row["status"] = match out {
        Ok(out) => {
            let out: Value = serde_json::from_slice(&out).expect("OUT document");
            if let Some(program) = verify {
                let expected = run(program, data, &RunOptions::default());
                assert!(expected.errors.is_empty(), "{:?}", expected.errors);
                let lanes: Vec<_> = (0..expected.plots.len())
                    .map(|plot| host.plot_lane(plot))
                    .collect();
                strategy_results::assert_plot_lanes_match(&lanes, &out["plots"], &expected);
                strategy_results::assert_strategy_results_match(
                    &out["strategy"],
                    expected.strategy.as_ref().expect("strategy"),
                );
                row["checked_against_vm"] = true.into();
            }
            if let Some(trades) = out["strategy"]["closedTrades"].as_f64() {
                row["closed_trades"] = trades.into();
            }
            "ok".into()
        }
        Err(error) => format!("run error: {error}").into(),
    };
}

/// Count the emitted sites by what they do. The second count measures how
/// often the original interpreter ran their instructions. It is neither
/// a timer nor an instrumented count of calls in the emitted module.
fn profile_host_sites(
    module: &AotModule,
    program: &CsilProgram,
    data: &MarketData,
    row: &mut Value,
) -> RunOutcome {
    let expected = run(
        program,
        data,
        &RunOptions {
            profile: true,
            ..RunOptions::default()
        },
    );
    let profile = expected.profile.as_ref().expect("VM profile");
    let mut sites = BTreeMap::<String, usize>::new();
    let mut hits = BTreeMap::<String, f64>::new();
    for site in &module.layout.host_sites {
        let pc = site.pc as usize;
        let kind = match &program.functions[0].code[pc] {
            CsilInstr::CallPure { func, .. } => func.name().to_owned(),
            CsilInstr::Order { kind } => format!("Order.{kind:?}"),
            instr => format!("{instr:?}")
                .split(['(', '{', ' '])
                .next()
                .unwrap()
                .to_owned(),
        };
        *sites.entry(kind.clone()).or_default() += 1;
        *hits.entry(kind).or_default() += profile.count[pc];
    }
    row["host_sites_by_kind"] = json!(sites);
    row["vm_hits_at_host_sites"] = json!(hits);
    row["vm_profile_bars"] = expected.bars_executed.into();
    if let Some(error) = expected.errors.first() {
        row["vm_profile_error"] = format!("{:?}", error.kind).into();
    }
    expected
}

/// Time loading and chart initialization separately from the run export.
fn chart_run(
    module: &AotModule,
    program: &CsilProgram,
    data: &MarketData,
    row: &mut Value,
    cold: Instant,
) -> Option<chart::Chart> {
    let options = RunOptions::default();
    let bars = data.bars();
    let started = Instant::now();
    let mut chart = chart::Chart::new(module);
    row["instantiate_ns"] = elapsed_ns(started).into();
    let started = Instant::now();
    let code = chart.prepare(bars);
    if code != status::OK {
        row["status"] = format!("prepare status {code}").into();
        return None;
    }
    chart.load(module, program, data, &options, bars);
    if let Err(reason) = chart.init(&chart::request(data, &options, bars)) {
        row["status"] = format!("init refused: {reason}").into();
        return None;
    }
    row["init_ns"] = elapsed_ns(started).into();
    let started = Instant::now();
    let code = chart.run();
    row["run_ns"] = elapsed_ns(started).into();
    row["cold_ns"] = elapsed_ns(cold).into();
    if code != status::OK {
        let bar = chart::u32_at(chart.memory(), pinewasm_aot::header::OFF_ERR_BAR);
        row["status"] = format!("run status {code} at bar {bar}").into();
        return None;
    }
    Some(chart)
}

fn check_chart(
    mut chart: chart::Chart,
    module: &AotModule,
    expected: &RunOutcome,
    bars: usize,
    row: &mut Value,
) {
    assert!(expected.errors.is_empty(), "{:?}", expected.errors);
    let lanes = chart.plot_lanes(module, bars);
    strategy_results::assert_memory_plots_match(&lanes, expected);
    let strategy = chart
        .command(
            chart::command::DRAIN_STRATEGY,
            status::OK,
            i32::try_from(bars).unwrap(),
            0,
        )
        .expect("strategy");
    let alerts = chart
        .command(chart::command::DRAIN_ALERTS, 0, 0, 0)
        .expect("alerts");
    assert_eq!(strategy, json!(&expected.strategy), "strategy");
    assert_eq!(alerts, json!(&expected.alerts), "alerts");
    row["closed_trades"] = expected
        .strategy
        .as_ref()
        .expect("strategy")
        .closed_trades
        .into();
    row["bars_executed"] = bars.into();
    row["checked_against_vm"] = true.into();
    row["status"] = "ok".into();
}
