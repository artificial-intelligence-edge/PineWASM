//! Unit tests for standalone WebAssembly projection certification and
//! table-well-formedness checks.

use super::kernel::{self, InstrClass};
use super::{certify, instr_class, HeapBudget, StandaloneWasmProjection};
use crate::analysis::{analyze, Block, Term};
use pinewasm_compiler::{compile, CompileOptions};
use pinewasm_csil::CsilInstr;
use pinewasm_hir::{DrawKind, PureFunc};

const LABEL_TABLE_TEXT: &str = "indicator(\"A\")\nlabel.new(bar_index, close, str.tostring(close))\nvar panel = table.new(position.top_right, 1, 1)\ntable.cell(panel, 0, 0, str.tostring(close) + \" px\")\nplot(close > open ? 1 : -1)\n";
const TABLE_CELL_OUT_OF_RANGE: &str = "indicator(\"B\")\nvar t = table.new(position.top_right, 1, 1)\ntable.cell(t, 5, 5, \"x\")\nplot(close)\n";
const STRING_REACHES_PLOT: &str =
    "indicator(\"D\")\ns = str.tostring(close)\nplot(s == \"1\" ? 1 : 0)\n";

/// An out-of-range `table.cell` is erased by `finish_with` under the
/// `instr_class` classification, so the standalone run would complete where
/// the VM fails. `finish` keeps it as a host site, so standalone emission
/// fails closed instead.
#[test]
fn out_of_range_table_cell_is_kept_by_the_corrected_rule() {
    let program = compile(TABLE_CELL_OUT_OF_RANGE, CompileOptions::default())
        .program
        .expect("compiles");
    let (program, projection) = StandaloneWasmProjection::prepare(&program).expect("prepare");
    let set_cell = program
        .main()
        .code
        .iter()
        .position(|instr| matches!(instr, CsilInstr::SetCell { .. }))
        .expect("a SetCell site");

    let mut pinned = projection.clone();
    let mut analysis = analyze(&program).expect("analyze");
    pinned
        .finish_with(
            &program,
            &mut analysis,
            program.main().code.iter().map(instr_class).collect(),
        )
        .expect("finish");
    assert!(pinned.chart_only.contains(&set_cell));
    assert!(!analysis.host_site[set_cell]);

    let mut corrected = projection;
    let mut analysis = analyze(&program).expect("analyze");
    corrected
        .finish(&program, &mut analysis, HeapBudget::default())
        .expect("finish");
    assert!(!corrected.chart_only.contains(&set_cell));
    assert!(analysis.host_site[set_cell]);
    // The table's constructor is certified, but its `SetCell` use is real, so
    // `NewObject` is not erased and stays a host site: only the certified
    // registry effect after it may be erased, and emission still fails
    // closed on the constructor.
    let code = &program.main().code;
    let table_new = code
        .iter()
        .position(|instr| matches!(instr, CsilInstr::NewObject { .. }))
        .expect("a NewObject site");
    assert!(!corrected.chart_only.contains(&table_new));
    assert!(analysis.host_site[table_new]);
    assert_eq!(corrected.max_bars, None);
    assert!(corrected
        .chart_only
        .iter()
        .all(|&pc| matches!(code[pc], CsilInstr::RegisterDrawing { .. })));
}

/// Instruction-local certificates: `Pop` keeps its class; string producers
/// and table sinks never have one, whatever the program.
#[test]
fn string_and_table_sites_are_never_certified() {
    let program = compile(LABEL_TABLE_TEXT, CompileOptions::default())
        .program
        .expect("compiles");
    let (program, _) = StandaloneWasmProjection::prepare(&program).expect("prepare");
    let analysis = analyze(&program).expect("analyze");
    let certified = certify(&program, &analysis, HeapBudget::default());
    let mut seen = 0;
    for (pc, instr) in program.main().code.iter().enumerate() {
        let expected = match instr {
            CsilInstr::Pop => Some(InstrClass::Pop),
            CsilInstr::StrConcat
            | CsilInstr::SetCell { .. }
            | CsilInstr::ClearCells
            | CsilInstr::MergeCells
            | CsilInstr::CallPure {
                func: PureFunc::StrTostring,
                ..
            } => Some(InstrClass::Other),
            _ => None,
        };
        if let Some(expected) = expected {
            assert_eq!(certified.classes[pc], expected, "{instr:?} at pc {pc}");
            seen += 1;
        }
    }
    assert!(seen >= 4, "only {seen} string/table/pop sites");
}

/// Negative: a string that reaches a plot is not chart-only.
#[test]
fn string_reaching_a_plot_is_not_erased() {
    let program = compile(STRING_REACHES_PLOT, CompileOptions::default())
        .program
        .expect("compiles");
    let (program, mut projection) = StandaloneWasmProjection::prepare(&program).expect("prepare");
    let mut analysis = analyze(&program).expect("analyze");
    projection
        .finish(&program, &mut analysis, HeapBudget::default())
        .expect("finish");
    let tostring = program
        .main()
        .code
        .iter()
        .position(|instr| {
            matches!(
                instr,
                CsilInstr::CallPure {
                    func: PureFunc::StrTostring,
                    ..
                }
            )
        })
        .expect("a str.tostring site");
    assert!(!projection.chart_only.contains(&tostring));
}

/// `flow_input_wf` rejects a table that violates the kernel's preconditions.
#[test]
fn flow_input_wf_rejects_bad_tables() {
    let input =
        |end: usize, term: Term, results: Vec<Vec<kernel::ResultCanon>>| kernel::FlowInput {
            ops: vec![kernel::FlowOp::Generic, kernel::FlowOp::Generic],
            pops: vec![0, 1],
            results,
            blocks: vec![Block { start: 0, end }],
            terms: vec![term],
            rpo_order: vec![0],
        };
    let classes = [InstrClass::Other, InstrClass::Pop];
    let good = input(2, Term::Return, vec![vec![kernel::ResultCanon::No], vec![]]);
    assert!(super::wf::flow_input_wf(&good, 2, 0, &classes));
    let late_end = input(3, Term::Return, vec![vec![kernel::ResultCanon::No], vec![]]);
    assert!(!super::wf::flow_input_wf(&late_end, 2, 0, &classes));
    let bad_target = input(
        2,
        Term::Jump(1),
        vec![vec![kernel::ResultCanon::No], vec![]],
    );
    assert!(!super::wf::flow_input_wf(&bad_target, 2, 0, &classes));
    let pop_result = input(2, Term::Return, vec![vec![], vec![kernel::ResultCanon::No]]);
    assert!(!super::wf::flow_input_wf(&pop_result, 2, 0, &classes));
    // The build gate adds: at least one block, one flag and one class per pc.
    let cmp = [false, false];
    assert!(super::wf::kernel_input_ok(&good, 2, &[], &cmp, &classes));
    let mut no_blocks = input(2, Term::Return, vec![vec![kernel::ResultCanon::No], vec![]]);
    no_blocks.blocks.clear();
    no_blocks.terms.clear();
    no_blocks.rpo_order.clear();
    assert!(super::wf::flow_input_wf(&no_blocks, 2, 0, &classes));
    assert!(!super::wf::kernel_input_ok(
        &no_blocks,
        2,
        &[],
        &cmp,
        &classes
    ));
    assert!(!super::wf::kernel_input_ok(
        &good,
        2,
        &[],
        &cmp[..1],
        &classes
    ));
    assert!(!super::wf::kernel_input_ok(
        &good,
        2,
        &[],
        &cmp,
        &classes[..1]
    ));
    assert!(!super::wf::kernel_input_ok(
        &late_end,
        2,
        &[],
        &cmp,
        &classes
    ));
}

/// The graph model reads a program with no registry-reading host site left.
/// `ReadDrawingsAll` is class `Other` (never erased), and a standalone
/// WebAssembly build of a program that still reads the drawing registry
/// refuses to import `host.vm`.
#[test]
fn registry_reads_are_never_erased_and_refused_standalone() {
    for kind in [
        DrawKind::Line,
        DrawKind::Label,
        DrawKind::Box,
        DrawKind::Table,
        DrawKind::Polyline,
        DrawKind::Linefill,
    ] {
        assert_eq!(
            instr_class(&CsilInstr::ReadDrawingsAll { kind }),
            InstrClass::Other
        );
    }
    let source = "indicator(\"R\")\nline.new(bar_index - 1, open, bar_index, close)\nplot(array.size(line.all))\n";
    let program = compile(source, CompileOptions::default())
        .program
        .expect("program");
    assert!(program
        .main()
        .code
        .iter()
        .any(|instr| matches!(instr, CsilInstr::ReadDrawingsAll { .. })));
    let result = crate::compile_standalone_wasm_program(
        &program,
        &crate::StandaloneWasmOptions {
            signal_plot: None,
            module_type: crate::StandaloneWasmModuleType::Strategy,
        },
    );
    assert!(
        matches!(result, Err(crate::AotError::StandaloneWasmNotStandalone(_))),
        "{result:?}"
    );
}
