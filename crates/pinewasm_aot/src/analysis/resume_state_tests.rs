//! Type inference state that resuming and replaying both compute the same
//! way, so `replay_agreement_tests` cannot see a fault in it.

use super::{analyze, VTy, SIMULATIONS};
use pinewasm_compiler::{compile, CompileOptions, Program};
use pinewasm_csil::CsilInstr;

fn must_compile(source: &str) -> Program {
    let result = compile(source, CompileOptions::default());
    match result.program {
        Some(program) => program,
        None => panic!("{:?}\n{source}", result.diagnostics.first()),
    }
}

fn simulations_for(source: &str) -> usize {
    let program = must_compile(source);
    SIMULATIONS.with(|count| count.set(0));
    analyze(&program).expect("the program lowers natively");
    SIMULATIONS.with(std::cell::Cell::get)
}

/// An `na` that only `nz` reads, with an `na` replacement, has no demand of
/// its own: `nz` defers both producers, and the convergence pass types
/// them f64 like any other deferred operand.
#[test]
fn nz_of_two_untyped_operands_defaults_both_to_f64() {
    let program = must_compile("indicator('Nz')\nplot(nz(na, na))\n");
    let analysis = analyze(&program).expect("the program lowers natively");
    let nas: Vec<_> = program
        .main()
        .code
        .iter()
        .enumerate()
        .filter(|(_, instr)| matches!(instr, CsilInstr::PushNa))
        .map(|(pc, _)| analysis.result_tys[pc].clone())
        .collect();
    assert_eq!(nas, vec![vec![VTy::F64], vec![VTy::F64]]);
}

/// A restart takes back every slot look-up after the step it resumes
/// from. Storing a copy of a variable, which first looks at the copy's slot
/// after that step, then still counts as the slot's first look-up: it pins
/// the slot without a restart of its own.
#[test]
fn a_copy_stored_after_the_resume_point_adds_no_restart() {
    let without_copy = "indicator('Copy')\nfloat a = na\na := close\nplot(a)\nplot(a * 2)\n";
    let with_copy = "indicator('Copy')\nfloat a = na\nfloat c = a\na := close\nplot(c)\n\
                     plot(c * 2)\nplot(a)\nplot(a * 2)\n";
    assert_eq!(simulations_for(with_copy), simulations_for(without_copy));
}
