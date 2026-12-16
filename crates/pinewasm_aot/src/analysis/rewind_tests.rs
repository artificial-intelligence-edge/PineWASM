//! Bounds on how much of a program one inference restart simulates again.
//!
//! [`super::TypeInference::run_resumed`] returns to the first block step that
//! looked at a newly pinned variable. Its agreement with the from-scratch
//! replay is checked by `replay_agreement_tests`, over the corpus, generated
//! programs and every phase and derived program the compilers analyze, and
//! on targeted programs by `table_reuse_tests` and `resume_state_tests`.

use super::{analyze, SIMULATIONS, STEPS};
use pinewasm_compiler::{compile, CompileOptions, Program};

fn must_compile(source: &str) -> Program {
    let result = compile(source, CompileOptions::default());
    match result.program {
        Some(program) => program,
        None => panic!("{:?}\n{source}", result.diagnostics.first()),
    }
}

/// The restarts and the instructions simulated for one native analysis.
fn work_for(source: &str) -> (usize, usize, usize) {
    let program = must_compile(source);
    SIMULATIONS.with(|count| count.set(0));
    STEPS.with(|count| count.set(0));
    analyze(&program).expect("the program lowers natively");
    (
        SIMULATIONS.with(std::cell::Cell::get),
        STEPS.with(std::cell::Cell::get),
        program.main().code.len(),
    )
}

/// `count` uses of an `na`-initialized local, each next to its declaration:
/// every one pins twice (the slot from its use, then the `na` from the
/// store), a few instructions behind the pin.
fn local_pins(count: usize) -> String {
    let mut source = String::from("indicator('Local')\nfloat total = 0.0\n");
    for i in 0..count {
        source.push_str(&format!(
            "float t{i} = na\nif close > open\n    t{i} := close - open\ntotal += nz(t{i})\n"
        ));
    }
    source.push_str("plot(total)\n");
    source
}

#[test]
fn a_restart_simulates_its_neighbourhood_again_not_the_program() {
    let (simulations, steps, code_len) = work_for(&local_pins(300));
    // The pins are still made one restart at a time.
    assert!(simulations > 300, "{simulations} simulations");
    // Replaying from the first block cost about `simulations * code_len / 2`
    // steps; resuming costs a few blocks per restart plus the passes that
    // settle the defaults.
    assert!(
        steps <= 12 * code_len,
        "{steps} steps for {code_len} instructions and {simulations} simulations"
    );
}

#[test]
fn the_work_per_instruction_does_not_grow_with_the_program() {
    let per_instruction = |count| {
        let (_, steps, code_len) = work_for(&local_pins(count));
        steps as f64 / code_len as f64
    };
    let small = per_instruction(40);
    let large = per_instruction(640);
    assert!(
        large <= small * 1.5 + 1.0,
        "{small:.2} steps per instruction at 40 variables, {large:.2} at 640"
    );
}
