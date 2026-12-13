//! Run times of the rank-based window functions (`ta.median`,
//! `ta.percentile_nearest_rank`, `ta.percentile_linear_interpolation`) on the
//! interpreter, the linked chart module and the standalone module, with a
//! digest of every output so two builds can be compared for identical
//! results (issue #11).
//!
//! Run with
//! `cargo run --release -p pinewasm_aot --example rank_selection_bench`.
//! Options: `--bars N` (feed length, default 40000) and `--lengths a,b,c`
//! (window lengths, default `5,50,2000`). Set `PINEWASM_AOT_CHART_RUNTIME`
//! (see docs/aot.md) to time the chart module; without it that route prints
//! the compiler's refusal.
//!
//! Each script plots one call, so a row times one function:
//! * fixed-length arms, at every length: `ta.median`, and both percentile
//!   functions at p = 50 and p = 90, on all three routes;
//! * the run-time-length `ta.median` (`WindowStatisticDynamic`), on the
//!   interpreter only. The chart and standalone builders must still refuse
//!   it; the benchmark fails if either accepts it.
//!
//! A row's `digest` is the SHA-256 of its plot lane's bits, so a run before
//! and a run after a change agree exactly when every value is bit-identical.
//! Every route of one fixed-length row must report the same digest.
//! Standalone and chart run times are `wasmi` interpreter times, not those of
//! a production engine. One run per cell; times are wall clock.

#[allow(dead_code)]
#[path = "../tests/support/mod.rs"]
mod support;

use pinewasm_aot::{
    chart_runtime_linked, compile_chart_wasm_program, compile_standalone_wasm_program, header,
    status, AotModule, StandaloneWasmModuleType, StandaloneWasmOptions,
};
use pinewasm_compiler::{compile, CompileOptions};
use pinewasm_csil::{CsilInstr, CsilProgram};
use pinewasm_mir::Value as VmValue;
use pinewasm_vm::{run, MarketData, RunOptions};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::time::Instant;

struct Case {
    name: String,
    source: String,
    /// The run-time-length form: interpreter only.
    dynamic: bool,
}

fn cases(lengths: &[u32]) -> Vec<Case> {
    let mut cases = Vec::new();
    for &length in lengths {
        let mut fixed = |name: String, call: String| {
            cases.push(Case {
                name,
                source: format!("//@version=6\nindicator(\"Rank bench\")\nplot({call})\n"),
                dynamic: false,
            });
        };
        fixed(
            format!("median/len={length}"),
            format!("ta.median(close, {length})"),
        );
        for p in [50, 90] {
            fixed(
                format!("percentile_nearest_rank/len={length}/p={p}"),
                format!("ta.percentile_nearest_rank(close, {length}, {p})"),
            );
            fixed(
                format!("percentile_linear_interpolation/len={length}/p={p}"),
                format!("ta.percentile_linear_interpolation(close, {length}, {p})"),
            );
        }
        cases.push(Case {
            name: format!("median_runtime_length/len={length}"),
            source: format!(
                "//@version=6\nindicator(\"Rank bench\")\n\
                 n = bar_index < 0 ? 2 : {length}\nplot(ta.median(close, n))\n"
            ),
            dynamic: true,
        });
    }
    cases
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut bars = 40_000usize;
    let mut lengths = vec![5u32, 50, 2000];
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = || it.next().unwrap_or_else(|| panic!("{arg} needs a value"));
        match arg.as_str() {
            "--bars" => bars = value().parse().expect("--bars N"),
            "--lengths" => {
                lengths = value()
                    .split(',')
                    .map(|n| n.parse().expect("--lengths a,b,c"))
                    .collect();
            }
            other => panic!("unknown argument {other}"),
        }
    }
    let data = support::synthetic_data(bars);
    println!(
        "{}",
        json!({
            "harness": "rank-selection-bench-v1",
            "bars": bars,
            "chart_runtime_linked": chart_runtime_linked(),
        })
    );
    println!(
        "{:<46} {:<10} {:>10}  {:<16}  status",
        "case", "route", "run ms", "digest"
    );
    let mut failures = Vec::new();
    for case in cases(&lengths) {
        let compiled = compile(&case.source, CompileOptions::all());
        if let Some(error) = compiled.diagnostics.iter().find(|d| d.is_error()) {
            panic!("{}: source refused: {error:?}", case.name);
        }
        let program = compiled.program.expect("program");
        let is_dynamic = program.functions[0]
            .code
            .iter()
            .any(|instr| matches!(instr, CsilInstr::WindowStatisticDynamic { .. }));
        assert_eq!(
            is_dynamic, case.dynamic,
            "{}: the run-time-length form, and only it, uses WindowStatisticDynamic",
            case.name
        );
        let mut rows = vec![vm_row(&case, &program, &data)];
        if case.dynamic {
            for (route, refused) in [
                (
                    "chart",
                    compile_chart_wasm_program(&program)
                        .err()
                        .map(|e| format!("{e:?}")),
                ),
                ("standalone", standalone(&program).err()),
            ] {
                match refused {
                    Some(reason) if reason.contains("WindowStatisticDynamic") => {
                        rows.push(json!({
                            "case": case.name, "route": route,
                            "status": "refused (WindowStatisticDynamic)",
                        }));
                    }
                    // Without the chart runtime linked, the chart builder
                    // refuses every program before it looks at the code.
                    Some(reason)
                        if route == "chart"
                            && !chart_runtime_linked()
                            && reason.contains("ChartRuntimeUnavailable") =>
                    {
                        rows.push(json!({
                            "case": case.name, "route": route,
                            "status": "refused (ChartRuntimeUnavailable)",
                        }));
                    }
                    other => failures.push(format!(
                        "{}: the {route} builder must refuse WindowStatisticDynamic, got {other:?}",
                        case.name
                    )),
                }
            }
        } else {
            rows.push(chart_row(&case, &program, &data));
            rows.push(standalone_row(&case, &program, &data));
            let digests: Vec<&Value> = rows
                .iter()
                .filter(|row| row["status"] == "ok")
                .map(|row| &row["digest"])
                .collect();
            if digests.len() < 2 {
                failures.push(format!(
                    "{}: fewer than two routes ran, so nothing was compared",
                    case.name
                ));
            }
            if digests.windows(2).any(|pair| pair[0] != pair[1]) {
                failures.push(format!("{}: routes disagree: {digests:?}", case.name));
            }
        }
        // Every route must run, or refuse for one of the expected reasons:
        // the run-time median is refused by both builders, and without the
        // chart runtime linked the chart builder refuses every program. A
        // budget stop or any other error fails the benchmark.
        for row in &rows {
            let status = row["status"].as_str().unwrap_or("");
            let expected = status == "ok"
                || status == "refused (WindowStatisticDynamic)"
                || status == "refused (ChartRuntimeUnavailable)"
                || (row["route"] == "chart"
                    && !chart_runtime_linked()
                    && status.contains("ChartRuntimeUnavailable"));
            if !expected {
                failures.push(format!(
                    "{}: the {} route failed: {status}",
                    case.name,
                    row["route"].as_str().unwrap_or("?")
                ));
            }
        }
        for row in &rows {
            println!(
                "{:<46} {:<10} {:>10}  {:<16}  {}",
                case.name,
                row["route"].as_str().unwrap_or("?"),
                row["run_ns"]
                    .as_f64()
                    .map_or("-".to_string(), |ns| format!("{:.1}", ns / 1e6)),
                row["digest"]
                    .as_str()
                    .map_or("-".to_string(), |d| d[..16].to_string()),
                row["status"].as_str().unwrap_or("?"),
            );
        }
        for row in rows {
            eprintln!("{row}");
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

fn elapsed_ns(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

/// SHA-256 of a plot lane, na as the canonical NaN.
fn digest(lane: impl Iterator<Item = f64>) -> String {
    let mut hasher = Sha256::new();
    for value in lane {
        let value = if value.is_nan() { f64::NAN } else { value };
        hasher.update(value.to_bits().to_le_bytes());
    }
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn vm_row(case: &Case, program: &CsilProgram, data: &MarketData) -> Value {
    let started = Instant::now();
    let outcome = run(program, data, &RunOptions::default());
    let run_ns = elapsed_ns(started);
    if let Some(error) = outcome.errors.first() {
        return json!({"case": case.name, "route": "vm", "status": format!("run error: {error:?}")});
    }
    let lane = outcome.plots[0].values.iter().map(|value| match value {
        VmValue::Float(v) => *v,
        VmValue::Int(v) => *v as f64,
        _ => f64::NAN,
    });
    json!({
        "case": case.name, "route": "vm", "status": "ok",
        "run_ns": run_ns, "digest": digest(lane),
    })
}

fn standalone(program: &CsilProgram) -> Result<Vec<u8>, String> {
    compile_standalone_wasm_program(
        program,
        &StandaloneWasmOptions {
            signal_plot: None,
            module_type: StandaloneWasmModuleType::Indicator,
        },
    )
    .map_err(|error| format!("{error:?}"))
}

fn standalone_row(case: &Case, program: &CsilProgram, data: &MarketData) -> Value {
    let wasm = match standalone(program) {
        Ok(wasm) => wasm,
        Err(error) => {
            return json!({"case": case.name, "route": "standalone", "status": format!("refused: {error}")})
        }
    };
    let input = support::standalone_wasm_wire(data, None);
    let mut host = support::StandaloneWasmHost::new(&wasm);
    let started = Instant::now();
    let out = host.evaluate(&input);
    let run_ns = elapsed_ns(started);
    if let Err(error) = out {
        return json!({"case": case.name, "route": "standalone", "status": format!("run error: {error}")});
    }
    json!({
        "case": case.name, "route": "standalone", "status": "ok",
        "run_ns": run_ns, "digest": digest(host.plot_lane(0).into_iter()),
    })
}

fn u32_at(memory: &[u8], offset: u32) -> u32 {
    let at = offset as usize;
    u32::from_le_bytes(memory[at..at + 4].try_into().unwrap())
}

fn put(memory: &mut [u8], at: usize, bytes: [u8; 8]) {
    memory[at..at + 8].copy_from_slice(&bytes);
}

/// Drive a linked chart module as a loader does (`prepare`, the builtin
/// lanes and budgets, `chartInit`, `run`) and read plot 0 back. These
/// scripts declare no inputs, so no input cells are written. The full
/// loader lives in `tests/chart_wasm.rs`.
fn chart_row(case: &Case, program: &CsilProgram, data: &MarketData) -> Value {
    let module: AotModule = match compile_chart_wasm_program(program) {
        Ok(module) => module,
        Err(error) => {
            return json!({"case": case.name, "route": "chart", "status": format!("refused: {error:?}")})
        }
    };
    assert!(
        program.inputs.is_empty(),
        "the bench scripts declare no inputs"
    );
    let options = RunOptions::default();
    let bars = data.bars();
    let engine = wasmi::Engine::default();
    let parsed = wasmi::Module::new(&engine, &module.wasm[..]).expect("wasmi accepts it");
    let mut store = wasmi::Store::new(&engine, ());
    let instance = <wasmi::Linker<()>>::new(&engine)
        .instantiate_and_start(&mut store, &parsed)
        .expect("a linked chart module instantiates against an empty linker");
    let memory = instance.get_memory(&store, "memory").expect("memory");
    let prepared = instance
        .get_typed_func::<i32, i32>(&store, "prepare")
        .expect("prepare")
        .call(&mut store, bars as i32)
        .expect("prepare does not trap");
    assert_eq!(prepared, status::OK, "prepare");
    {
        let mem = memory.data_mut(&mut store);
        assert_eq!(u32_at(mem, header::OFF_MAGIC), header::MAGIC);
        let builtin_base = u32_at(mem, header::OFF_BUILTIN_BASE) as usize;
        let lanes: [&[f64]; 5] = [&data.open, &data.high, &data.low, &data.close, &data.volume];
        for (lane, values) in lanes.iter().enumerate() {
            for (bar, value) in values.iter().take(bars).enumerate() {
                let value = if value.is_finite() { *value } else { f64::NAN };
                put(
                    mem,
                    builtin_base + (lane * bars + bar) * 8,
                    value.to_le_bytes(),
                );
            }
        }
        for bar in 0..bars {
            put(
                mem,
                builtin_base + (5 * bars + bar) * 8,
                (data.time[bar] as f64).to_le_bytes(),
            );
        }
        put(
            mem,
            header::OFF_BUDGET_PER_BAR as usize,
            options.max_instructions_per_bar.to_le_bytes(),
        );
        let run_budget = u32_at(mem, header::OFF_SCRATCH_BASE) as usize
            + header::SCRATCH_OFF_BUDGET_PER_RUN as usize;
        put(
            mem,
            run_budget,
            options.max_instructions_per_run.to_le_bytes(),
        );
        put(
            mem,
            header::OFF_MINTICK as usize,
            data.mintick.to_le_bytes(),
        );
        put(
            mem,
            header::OFF_MAX_ELEMS as usize,
            (options.max_collection_elements as u64).to_le_bytes(),
        );
        put(
            mem,
            header::OFF_MAX_OBJS as usize,
            pinewasm_aot::heap_defaults::MAX_OBJECTS.to_le_bytes(),
        );
    }
    let request = pinewasm_vm::chart_request_json(data, &options, bars).into_bytes();
    let at = instance
        .get_typed_func::<i32, i32>(&store, "chartAlloc")
        .expect("chartAlloc")
        .call(&mut store, request.len() as i32)
        .expect("chartAlloc does not trap") as usize;
    assert_ne!(at, 0, "the request allocation succeeds");
    memory.data_mut(&mut store)[at..at + request.len()].copy_from_slice(&request);
    let init = instance
        .get_typed_func::<(i32, i32), i32>(&store, "chartInit")
        .expect("chartInit")
        .call(&mut store, (at as i32, request.len() as i32))
        .expect("chartInit does not trap");
    if init != status::OK {
        return json!({"case": case.name, "route": "chart", "status": format!("chartInit declined: {init}")});
    }
    let run = instance
        .get_typed_func::<(), i32>(&store, "run")
        .expect("run");
    let started = Instant::now();
    let ran = run.call(&mut store, ()).expect("run does not trap");
    let run_ns = elapsed_ns(started);
    if ran != status::OK {
        return json!({"case": case.name, "route": "chart", "status": format!("run status {ran}")});
    }
    let mem = memory.data(&store);
    let plots_base = u32_at(mem, header::OFF_PLOTS_BASE) as usize;
    let lane = (0..bars).map(|bar| {
        let at = plots_base + bar * 8;
        f64::from_le_bytes(mem[at..at + 8].try_into().unwrap())
    });
    json!({
        "case": case.name, "route": "chart", "status": "ok",
        "run_ns": run_ns, "digest": digest(lane),
    })
}
