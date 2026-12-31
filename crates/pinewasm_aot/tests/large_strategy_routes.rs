//! The generated large strategy (`support/large_strategy.rs`) on the
//! interpreter and on the sliced standalone WebAssembly build.
//!
//! * The two routes agree on every plot, bit for bit from linear memory, and
//!   on the strategy results (`support/strategy_results.rs`).
//! * The interpreter's output for the small size is pinned over a feed built
//!   without platform math functions, so the pin holds on every platform.
//!   This guards against unintended change; it is not a claim that the
//!   output is right.
//! * The sum of the profiler's `units` is the exact run budget.
//! * The generator is deterministic, compiles at every size, and keeps its
//!   plot count fixed.

mod support;

#[allow(dead_code)]
#[path = "support/large_strategy.rs"]
mod large_strategy;
#[path = "support/strategy_results.rs"]
mod strategy_results;

use large_strategy::{
    portable_data, LargeStrategy, FIXED_COLOR, ORDERS, PLOTS, SIZES, SMALL, WEEKLY,
};
use pinewasm_aot::{
    compile_standalone_wasm_program_with_config, StandaloneWasmBuildConfig,
    StandaloneWasmModuleType, StandaloneWasmOptions,
};
use pinewasm_compiler::{compile, CompileOptions};
use pinewasm_csil::CsilProgram;
use pinewasm_mir::Value;
use pinewasm_vm::{run, RunOptions, RuntimeErrorKind};

/// Feed length for the agreement and pin tests.
const BARS: usize = 1500;

fn compile_csil(source: &str) -> CsilProgram {
    let result = compile(source, CompileOptions::all());
    assert!(
        !result
            .diagnostics
            .iter()
            .any(pinewasm_span::Diagnostic::is_error),
        "generated source must compile: {:?}",
        result.diagnostics
    );
    result.program.expect("program")
}

/// The build the JavaScript binding makes for a strategy: signal slice on.
fn compile_sliced(program: &CsilProgram) -> Vec<u8> {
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
    .expect("sliced standalone strategy build")
}

fn plot_calls(source: &str) -> usize {
    source
        .lines()
        .filter(|line| line.starts_with("plot("))
        .count()
}

#[test]
fn vm_and_standalone_agree_on_plots_and_strategy_results() {
    let program = compile_csil(&SMALL.source());
    let data = support::synthetic_data(BARS);
    let expected = run(&program, &data, &RunOptions::default());
    assert!(expected.errors.is_empty(), "{:?}", expected.errors);
    assert_eq!(expected.bars_executed as usize, BARS);
    let strategy = expected.strategy.as_ref().expect("strategy outcome");
    assert!(
        !strategy.trades.is_empty(),
        "the strategy must close trades"
    );
    assert_eq!(strategy.equity.len(), BARS);
    assert_eq!(expected.plots.len(), PLOTS);

    let wasm = compile_sliced(&program);
    let mut host = support::StandaloneWasmHost::new(&wasm);
    let mut input: serde_json::Value =
        serde_json::from_str(&support::standalone_wasm_wire(&data, None)).unwrap();
    input["include_results"] = true.into();
    let out = host
        .evaluate(&input.to_string())
        .expect("the standalone run succeeds");
    let actual: serde_json::Value = serde_json::from_slice(&out).unwrap();

    let lanes: Vec<Vec<f64>> = (0..PLOTS).map(|plot| host.plot_lane(plot)).collect();
    for (plot, lane) in lanes.iter().enumerate() {
        let finite = lane.iter().filter(|value| value.is_finite()).count();
        assert!(finite >= 100, "plot {plot} has only {finite} finite values");
    }
    strategy_results::assert_plot_lanes_match(&lanes, &actual["plots"], &expected);
    strategy_results::assert_strategy_results_match(&actual["strategy"], strategy);
}

#[test]
fn sparse_large_strategy_summary_is_pinned() {
    let program = compile_csil(&SMALL.source());
    let outcome = run(&program, &portable_data(BARS), &RunOptions::default());
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    let strategy = outcome.strategy.as_ref().expect("strategy outcome");
    assert!(strategy.closed_trades >= 50, "{}", strategy.closed_trades);
    // FNV-1a over every plot value's bits, `na` as one fixed word.
    let mut checksum: u64 = 0xcbf2_9ce4_8422_2325;
    for plot in &outcome.plots {
        for value in &plot.values {
            let bits = match value {
                Value::Float(value) => value.to_bits(),
                Value::Int(value) => (*value as f64).to_bits(),
                Value::Na => u64::MAX,
                value => panic!("unexpected numeric plot value: {value:?}"),
            };
            for byte in bits.to_le_bytes() {
                checksum ^= u64::from(byte);
                checksum = checksum.wrapping_mul(0x0100_0000_01b3);
            }
        }
    }
    let final_equity = strategy.equity.last().expect("equity").to_bits();
    assert_eq!(
        (strategy.closed_trades, final_equity, checksum),
        PINNED_SUMMARY,
        "closed trades, final equity bits, plot checksum"
    );
}

const PINNED_SUMMARY: (u32, u64, u64) = (54, 4_666_711_484_658_740_101, 8_552_504_527_081_610_540);

#[test]
fn hot_units_total_is_the_exact_run_budget() {
    let program = compile_csil(&SMALL.source());
    let data = support::synthetic_data(BARS);
    let profiled = run(
        &program,
        &data,
        &RunOptions {
            profile: true,
            ..RunOptions::default()
        },
    );
    assert!(profiled.errors.is_empty(), "{:?}", profiled.errors);
    let profile = profiled.profile.as_ref().expect("profile");
    let total: f64 = profile.units.iter().sum();
    assert!(total > 0.0 && total < 2f64.powi(53));
    let budget = total as u64;
    let limited = |limit: u64| {
        run(
            &program,
            &data,
            &RunOptions {
                profile: false,
                max_instructions_per_bar: budget,
                max_instructions_per_run: limit,
                ..RunOptions::default()
            },
        )
    };
    let exact = limited(budget);
    assert!(exact.errors.is_empty(), "{:?}", exact.errors);
    assert_eq!(exact.bars_executed as usize, BARS);
    let short = limited(budget - 1);
    assert_eq!(short.bars_executed as usize, BARS - 1);
    assert_eq!(
        short.errors.first().map(|error| error.kind),
        Some(RuntimeErrorKind::RunInstructionLimitExceeded)
    );
}

#[test]
fn generator_is_deterministic_and_stays_under_the_scope_limit() {
    for size in SIZES {
        let source = size.source();
        assert_eq!(source, size.source(), "{} is deterministic", size.name);
        assert_eq!(plot_calls(&source), PLOTS, "{} plot count", size.name);
        // Compiling also checks the per-scope variable limit.
        let program = compile_csil(&source);
        assert_eq!(
            run(
                &program,
                &support::synthetic_data(64),
                &RunOptions::default()
            )
            .plots
            .len(),
            PLOTS,
            "{}",
            size.name
        );
    }
    let sizes: Vec<LargeStrategy> = SIZES.to_vec();
    assert!(
        sizes
            .windows(2)
            .all(|pair| pair[0].source().len() < pair[1].source().len()),
        "sizes must grow"
    );
    let outcome = run(
        &compile_csil(&SMALL.source()),
        &support::synthetic_data(BARS),
        &RunOptions::default(),
    );
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert!(
        outcome.strategy.expect("strategy").closed_trades >= 1,
        "the small size must trade on the test feed"
    );
}

#[test]
fn order_workloads_exercise_long_history_and_every_order_group() {
    let data = portable_data(2_048);
    let mut plots: Option<Vec<Value>> = None;
    for spec in [ORDERS, FIXED_COLOR, WEEKLY] {
        let source = spec.sample().source();
        let program = compile_csil(&source);
        let reference = run(&program, &data, &RunOptions::default());
        assert!(
            reference.errors.is_empty(),
            "{}: {:?}",
            spec.name,
            reference.errors
        );
        assert_eq!(reference.bars_executed, 2_048);
        assert_eq!(reference.plots.len(), PLOTS);
        let rank = &reference.plots[1].values;
        assert!(rank[1_998].is_na());
        assert!(!rank[1_999].is_na());
        let strategy = reference.strategy.as_ref().expect("strategy");
        for i in 0..spec.sample().helpers {
            let id = format!("L{i}");
            assert!(
                strategy.trades.iter().any(|trade| trade.entry_id == id),
                "no trade for {id}"
            );
        }
        if spec == WEEKLY {
            // A requested counter follows completed weeks, not the chart bar index.
            assert_ne!(
                reference.plots[2].values,
                plots.as_ref().unwrap().as_slice()
            );
            continue;
        }
        if let Some(previous) = &plots {
            assert_eq!(&reference.plots[2].values, previous);
        }
        plots = Some(reference.plots[2].values.clone());
    }
}

#[test]
fn order_sites_match_sliced_standalone_results() {
    let data = portable_data(96);
    let program = compile_csil(&ORDERS.sample().source());
    let reference = run(&program, &data, &RunOptions::default());
    assert!(reference.errors.is_empty(), "{:?}", reference.errors);
    let mut host = support::StandaloneWasmHost::new(&compile_sliced(&program));
    let mut input: serde_json::Value =
        serde_json::from_str(&support::standalone_wasm_wire(&data, None)).unwrap();
    input["include_results"] = true.into();
    let out = host.evaluate(&input.to_string()).expect("standalone run");
    let doc: serde_json::Value = serde_json::from_slice(&out).unwrap();
    let lanes: Vec<_> = (0..PLOTS).map(|plot| host.plot_lane(plot)).collect();
    strategy_results::assert_plot_lanes_match(&lanes, &doc["plots"], &reference);
    strategy_results::assert_strategy_results_match(
        &doc["strategy"],
        reference.strategy.as_ref().unwrap(),
    );
}
