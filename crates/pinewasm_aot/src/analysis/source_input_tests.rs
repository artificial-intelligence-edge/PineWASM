//! A native module reads an `input.source` from a lane the loader lays out
//! before the run. It must never resolve that input through the host, where
//! the interpreter validates external lanes per call.

use super::analyze;
use crate::compile_program;
use pinewasm_compiler::{compile, CompileOptions};
use pinewasm_csil::CsilInstr;

#[test]
fn source_input_read_is_not_a_host_site() {
    let program = compile(
        "indicator(\"S\")\nplot(input.source(close))\n",
        CompileOptions::default(),
    )
    .program
    .expect("the source compiles");
    let pc = program
        .main()
        .code
        .iter()
        .position(|instr| matches!(instr, CsilInstr::ReadInput { input: 0 }))
        .expect("the script reads input 0");

    let analysis = analyze(&program).expect("the program lowers natively");
    assert!(!analysis.host_site[pc]);

    // `compile_program` never falls back to the hosted tier, so these pin
    // that the read above was analyzed for a native module.
    let module = compile_program(&program).expect("native compilation");
    assert_eq!(module.layout.source_inputs, [0]);
    assert!(!module.layout.imports_interpreter);
}
