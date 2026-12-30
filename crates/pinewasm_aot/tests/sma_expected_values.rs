//! Native WebAssembly checks use fixed numerical expectations written in each
//! test.
use pinewasm_aot::{
    compile_program, compile_standalone_wasm_program, ExecutionMode, StandaloneWasmModuleType,
    StandaloneWasmOptions,
};
use pinewasm_compiler::{compile, CompileOptions};

#[allow(dead_code)]
mod support;
use support::{standalone_wasm_wire, synthetic_data, StandaloneWasmHost};

fn assert_native(body: &str, expected: &[Option<f64>]) {
    assert_native_shared_slot(body, expected, false);
}

fn assert_native_shared_slot(body: &str, expected: &[Option<f64>], shared: bool) {
    // A run that wraps a full-size ring is long; one build and one evaluation
    // of it are enough.
    let long = expected.len() > 1_000;
    let builds = [CompileOptions::all(), CompileOptions::default()];
    for options in builds.into_iter().take(if long { 1 } else { 2 }) {
        let result = compile(
            &format!("//@version=6\nindicator(\"Native SMA missing observations\")\n{body}\n"),
            options,
        );
        assert!(result.success, "{body}: {:?}", result.diagnostics);
        let mut program = result.program.unwrap();
        if shared {
            use pinewasm_csil::CsilInstr;
            let slots = program
                .functions
                .iter()
                .flat_map(|f| &f.code)
                .filter_map(|i| match i {
                    CsilInstr::WindowMean { slot, .. }
                    | CsilInstr::WindowMeanDynamic { slot }
                    | CsilInstr::WindowStatisticDynamic { slot, .. } => Some(*slot),
                    _ => None,
                })
                .collect::<Vec<_>>();
            for instruction in program.functions.iter_mut().flat_map(|f| &mut f.code) {
                match instruction {
                    CsilInstr::WindowMean { slot, .. }
                    | CsilInstr::WindowMeanDynamic { slot }
                    | CsilInstr::WindowStatisticDynamic { slot, .. } => *slot = slots[0],
                    CsilInstr::StoreUserSlotCurrent { slot } if slots.contains(slot) => {
                        *slot = slots[0];
                    }
                    _ => {}
                }
            }
            for function in &mut program.functions {
                function.budget_reference = None;
            }
            pinewasm_csil::validate(&program).expect("shared numeric SMA slot is valid CSIL");
            if !long {
                use pinewasm_mir::Value;
                let data = synthetic_data(expected.len());
                let output = pinewasm_vm::run(&program, &data, &pinewasm_vm::RunOptions::default());
                assert!(output.errors.is_empty(), "{body}: {:?}", output.errors);
                let values: Vec<_> = expected
                    .iter()
                    .map(|v| v.map_or(Value::Na, Value::Float))
                    .collect();
                assert_eq!(output.plots[0].values, values, "{body}");
            }
        }
        let universal = compile_program(&program).expect("window averages are native");
        assert_eq!(universal.layout.execution_mode, ExecutionMode::Native);
        let wasm = compile_standalone_wasm_program(
            &program,
            &StandaloneWasmOptions {
                signal_plot: None,
                module_type: StandaloneWasmModuleType::Indicator,
            },
        )
        .expect("standalone native SMA");
        wasmparser::validate(&wasm).expect("valid emitted WebAssembly");
        let mut host = StandaloneWasmHost::new(&wasm);
        let wire = standalone_wasm_wire(&synthetic_data(expected.len()), None);
        // Reusing a resident module must reset dense observation counts.
        for _ in 0..if long { 1 } else { 2 } {
            host.evaluate(&wire).expect("native run");
            let lane = host.plot_lane(0);
            for (bar, (actual, expected)) in lane.iter().zip(expected).enumerate() {
                match expected {
                    Some(expected) => {
                        assert_eq!(actual.to_bits(), expected.to_bits(), "{body}: bar {bar}");
                    }
                    None => assert!(actual.is_nan(), "{body}: bar {bar}: {actual}"),
                }
            }
        }
    }
}

#[test]
fn first_party_native_sma_skips_missing_observations_before_and_after_warmup() {
    assert_native(
        "float x=10.0*(bar_index+1)\nfloat g=(bar_index==1 or bar_index==2 or bar_index==5)?na:x\nplot(ta.sma(g,2))",
        &[None,None,None,Some(25.0),Some(45.0),Some(45.0),Some(60.0),Some(75.0),Some(85.0),Some(95.0)],
    );
}

#[test]
fn first_party_native_sma_retains_values_across_long_missing_runs() {
    assert_native(
        "float g=bar_index==0?10.0:bar_index==5?20.0:bar_index==9?30.0:bar_index==10?40.0:na\nplot(ta.sma(g,2))",
        &[None,None,None,None,None,Some(15.0),Some(15.0),Some(15.0),Some(15.0),Some(25.0),Some(35.0),Some(35.0)],
    );
}

/// The call runs on even bars only; each window holds the two newest sources
/// it saw, not the skipped bars between them.
#[test]
fn native_sma_in_a_branch_reaches_back_past_skipped_bars() {
    for length in ["2", "bar_index < 0 ? 3 : 2"] {
        assert_native(
            &format!(
                "float x=10.0*(bar_index+1)\nfloat m=na\nif bar_index%2==0\n    m:=ta.sma(x,{length})\nplot(m)"
            ),
            &[None, None, Some(20.0), None, Some(40.0), None, Some(60.0)],
        );
    }
}

#[test]
fn native_shared_slot_sma_matches_the_loop_lifecycle() {
    for final_output in [false, true] {
        let body = format!(
            "float first=ta.sma(float(bar_index*10),2)\nfloat middle=ta.sma(float(bar_index*10+1),2)\nfloat last=ta.sma(float(bar_index*10+2),2)\nplot({})",
            if final_output { "last" } else { "first" },
        );
        let expected = std::iter::once(None)
            .chain(
                (0..11)
                    .map(|bar| Some((if final_output { 7 } else { 6 }) as f64 + 10.0 * bar as f64)),
            )
            .collect::<Vec<_>>();
        assert_native_shared_slot(&body, &expected, true);
    }
}

#[test]
fn native_input_length_follows_the_direct_source_rule() {
    {
        let body = "n=input.int(2)\nplot(ta.sma(g,n))";
        assert_native(
            &format!("float g=bar_index==1?na:10.0*(bar_index+1)\n{body}"),
            &[
                None,
                None,
                Some(20.0),
                Some(35.0),
                Some(45.0),
                Some(55.0),
                Some(65.0),
                Some(75.0),
            ],
        );
    }
}

#[test]
fn native_shared_slot_restores_history_when_the_current_bar_becomes_missing() {
    // Lifecycle check: after a full-ring overwrite, replacing the
    // current observation with na must restore both previous observations.
    assert_native_shared_slot(
        "float first=ta.sma(float(bar_index*10),2)\nfloat middle=ta.sma(float(bar_index*10+1),2)\nfloat last=ta.sma(bar_index==2?na:float(bar_index*10+2),2)\nplot(last)",
        &[None,Some(7.0),Some(7.0),Some(22.0),Some(37.0)],
        true,
    );
}

/// A length the compiler cannot fold: 2, read on every bar.
const RUNTIME_TWO: &str = "n = bar_index < 0 ? 3 : 2\n";

#[test]
fn native_runtime_length_averages_match_hand_computed_values() {
    let feed =
        "float x = bar_index==0?11.0:bar_index==1?15.0:bar_index==2?10.0:bar_index==3?7.0:13.0\n";
    for (func, length, value) in [
        ("wma", 2, 11.0),
        ("wma", 3, 10.5),
        ("wma", 4, 10.8),
        ("sma", 2, 10.0),
        ("sma", 3, 10.0),
        ("sma", 4, 11.25),
        ("sma", 5, 11.2),
    ] {
        assert_native(
            &format!(
                "{feed}n = bar_index == 4 ? {length} : 1\nm = ta.{func}(x, n)\nplot(bar_index == 4 ? m : na)"
            ),
            &[None, None, None, None, Some(value)],
        );
    }
    // The length reaches back past bars on which it was shorter.
    assert_native(
        "float x = bar_index + 1.0\nplot(ta.sma(x, bar_index % 3 + 1))",
        &[
            Some(1.0),
            Some(1.5),
            Some(2.0),
            Some(4.0),
            Some(4.5),
            Some(5.0),
        ],
    );
    assert_native(
        "float x = bar_index + 1.0\nplot(ta.wma(x, bar_index % 3 + 1))",
        &[
            Some(1.0),
            Some(5.0 / 3.0),
            Some(14.0 / 6.0),
            Some(4.0),
            Some(14.0 / 3.0),
            Some(32.0 / 6.0),
        ],
    );
}

/// Three evaluations of one site on one bar keep one observation, the last.
#[test]
fn native_shared_slot_runtime_averages_replace_the_current_observation() {
    let sma = |bars: usize| -> Vec<Option<f64>> {
        std::iter::once(None)
            .chain((1..bars).map(|bar| Some(10.0 * bar as f64 - 3.0)))
            .collect()
    };
    let body = |func: &str| {
        format!(
            "{RUNTIME_TWO}float first=ta.{func}(float(bar_index*10),n)\nfloat middle=ta.{func}(float(bar_index*10+1),n)\nfloat last=ta.{func}(float(bar_index*10+2),n)\nplot(last)"
        )
    };
    assert_native_shared_slot(&body("sma"), &sma(12), true);
    // (10b - 8 + 2 (10b + 2)) / 3
    let wma = |bars: usize| -> Vec<Option<f64>> {
        std::iter::once(None)
            .chain((1..bars).map(|bar| Some((30.0 * bar as f64 - 4.0) / 3.0)))
            .collect()
    };
    assert_native_shared_slot(&body("wma"), &wma(12), true);
    // More observations than the ring has cells, so each bar's first
    // evaluation overwrites an old cell and the next ones put it back.
    let bars = pinewasm_csil::MAX_WINDOW_LENGTH.next_power_of_two() as usize + 9;
    assert_native_shared_slot(&body("sma"), &sma(bars), true);
    assert_native_shared_slot(&body("wma"), &wma(bars), true);
}

#[test]
fn native_shared_slot_runtime_averages_restore_history_for_a_missing_replacement() {
    let body = |func: &str| {
        format!(
            "{RUNTIME_TWO}float first=ta.{func}(float(bar_index*10),n)\nfloat last=ta.{func}(bar_index==2?na:float(bar_index*10+2),n)\nplot(last)"
        )
    };
    assert_native_shared_slot(
        &body("sma"),
        &[None, Some(7.0), Some(7.0), Some(22.0), Some(37.0)],
        true,
    );
    // The final observations are 2, 12, missing, 32, 42. Retracting 20
    // preserves (2, 12) on bar 2, then bar 3 weights (12, 32).
    assert_native_shared_slot(
        &body("wma"),
        &[
            None,
            Some(26.0 / 3.0),
            Some(26.0 / 3.0),
            Some(76.0 / 3.0),
            Some(116.0 / 3.0),
        ],
        true,
    );
}
