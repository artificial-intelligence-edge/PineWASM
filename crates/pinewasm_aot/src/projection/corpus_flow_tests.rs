//! Corpus-wide checks of the standalone WebAssembly chart-only projection,
//! and the refusals of its data flow.
//!
//! `FlowFacts::build` refuses tables outside the kernel's preconditions
//! ([`super::wf::kernel_input_ok`]) by failing the projection closed, so a
//! gate that wrongly refused a real program would only show up as a lost
//! standalone build. The corpus tests require that every fixture program's
//! tables pass the gate, and that `finish` erases only certified
//! drawing-lifecycle sites. The remaining tests pin each refusal the data
//! flow can report, with its exact diagnostic.

use super::kernel::{self, FlowError, FlowInput, FlowOp, InstrClass, ResultCanon, ValueFact};
use super::{flow_error, instr_class, HeapBudget, StandaloneWasmProjection};
use crate::analysis::{analyze, Block, Term, VTy};
use crate::AotError;
use pinewasm_compiler::{compile, CompileOptions};
use pinewasm_csil::CsilInstr;
use std::collections::BTreeMap;

/// Chart- and string-heavy programs beside the repository fixtures,
/// including an out-of-range `table.cell` case.
const SYNTHETIC: &[(&str, &str)] = &[
    ("label_table_text", "indicator(\"A\")\nlabel.new(bar_index, close, str.tostring(close))\nvar panel = table.new(position.top_right, 1, 1)\ntable.cell(panel, 0, 0, str.tostring(close) + \" px\")\nplot(close > open ? 1 : -1)\n"),
    ("table_cell_out_of_range", "indicator(\"B\")\nvar t = table.new(position.top_right, 1, 1)\ntable.cell(t, 5, 5, \"x\")\nplot(close)\n"),
    ("var_string_label", "indicator(\"C\")\nvar string txt = \"\"\ntxt := txt + \"a\"\nlabel.new(bar_index, high, txt)\nplot(close)\n"),
    ("string_reaches_plot", "indicator(\"D\")\ns = str.tostring(close)\nplot(s == \"1\" ? 1 : 0)\n"),
    ("input_string_options", "indicator(\"E\")\nmode = input.string(\"fast\", options = [\"fast\", \"slow\"])\nplot(mode == \"fast\" ? ta.sma(close, 3) : ta.sma(close, 9))\n"),
    ("input_string_select", "indicator(\"F\")\nmode = input.string(\"a\", options = [\"a\", \"b\", \"c\"])\npick = close > open ? mode : \"b\"\nplot(pick == \"b\" ? 1 : 0)\n"),
    ("table_clear_merge", "indicator(\"G\")\nvar t = table.new(position.bottom_left, 2, 2)\ntable.cell(t, 0, 0, \"h\")\ntable.merge_cells(t, 0, 0, 1, 0)\nif barstate.islast\n    table.clear(t, 0, 0, 1, 1)\nplot(close)\n"),
    ("label_delete", "indicator(\"H\")\nvar label l = na\nlabel.delete(l)\nl := label.new(bar_index, close, \"x\" + str.tostring(bar_index))\nplot(open)\n"),
    ("line_box", "indicator(\"I\")\nline.new(bar_index - 1, open, bar_index, close)\nbox.new(bar_index - 1, high, bar_index, low)\nplot(close - open)\n"),
    ("string_loop", "indicator(\"J\")\nstring acc = \"\"\nfor i = 0 to 3\n    acc := acc + str.tostring(i)\nlabel.new(bar_index, close, acc)\nplot(close)\n"),
    ("color_input", "indicator(\"K\")\nc = input.color(color.red)\nlabel.new(bar_index, close, \"c\", color = c)\nplot(close)\n"),
    ("strategy_label", "strategy(\"L\")\nif close > open\n    strategy.entry(\"long\", strategy.long)\nlabel.new(bar_index, close, str.tostring(strategy.position_size))\n"),
    ("str_cmp_literal", "indicator(\"M\")\na = close > open ? \"up\" : \"down\"\nplot(a == \"up\" ? 1 : 0)\n"),
    ("label_text_branch", "indicator(\"N\")\nt = close > open ? str.tostring(close) : \"n\"\nif bar_index % 2 == 0\n    label.new(bar_index, close, t)\nplot(close)\n"),
    ("migrated_guarded_plot", "//@version=6\nindicator(\"Migration check\")\nplot(close > open ? close : open)\n"),
    ("held_text_input", "indicator(\"O\")\nmode = input.string(\"fast\")\npick = close > open ? mode : \"slow\"\nplot(pick == \"slow\" ? ta.sma(close, 3) : ta.sma(close, 9))\n"),
];

/// The held text inputs a corpus program is projected with: input 0 for the
/// synthetic `held_*` programs, nothing for every other program.
fn held_for(name: &str) -> BTreeMap<u32, String> {
    if name.starts_with("held_") {
        BTreeMap::from([(0, "fast".to_string())])
    } else {
        BTreeMap::new()
    }
}

fn corpus() -> Vec<(String, String)> {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let mut out = Vec::new();
    for dir in [
        "tests/compile-pass",
        "tests/regression",
        "benchmarks/workloads",
        "tests/compile-fail",
    ] {
        let mut files: Vec<_> = std::fs::read_dir(format!("{root}/{dir}"))
            .expect("fixture directory")
            .map(|entry| entry.expect("directory entry").path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "pine"))
            .collect();
        files.sort();
        for path in files {
            let source = std::fs::read_to_string(&path).expect("readable fixture");
            out.push((path.display().to_string(), source));
        }
    }
    for (name, source) in SYNTHETIC {
        out.push(((*name).to_string(), (*source).to_string()));
    }
    out
}

/// `finish` erases only certified drawing-lifecycle sites on the fixture
/// programs: `DeleteDrawing`, and constructor pairs (`NewObject` then
/// `RegisterDrawing`) under a request bound. Every string producer, table
/// sink and other chart producer keeps its host site, and no `NewObject` is
/// erased without a bar bound.
#[test]
fn corrected_rule_erases_only_certified_drawing_sites_on_the_corpus() {
    let mut finished = 0usize;
    let mut erased_programs = 0usize;
    for (name, source) in corpus() {
        let Some(program) = compile(&source, CompileOptions::default()).program else {
            continue;
        };
        let Ok((program, mut projection)) = StandaloneWasmProjection::prepare(&program) else {
            continue;
        };
        let Ok(mut analysis) = analyze(&program) else {
            continue;
        };
        if projection
            .finish(&program, &mut analysis, HeapBudget::default())
            .is_ok()
        {
            let code = &program.main().code;
            for &pc in &projection.chart_only {
                match code
                    .get(pc)
                    .expect("erased instruction must belong to the source program")
                {
                    CsilInstr::DeleteDrawing { .. } => {}
                    CsilInstr::NewObject { .. } => {
                        assert!(projection.max_bars.is_some(), "{name}: pc {pc}");
                        assert!(
                            matches!(code[pc + 1], CsilInstr::RegisterDrawing { .. })
                                && projection.chart_only.contains(&(pc + 1)),
                            "{name}: pc {pc}"
                        );
                    }
                    CsilInstr::RegisterDrawing { .. } => {
                        assert!(
                            matches!(code[pc - 1], CsilInstr::NewObject { .. }),
                            "{name}: pc {pc}"
                        );
                    }
                    other => panic!("{name}: erased uncertified {other:?} at pc {pc}"),
                }
                assert!(
                    !analysis.host_site[pc],
                    "{name}: erased pc {pc} is a host site"
                );
            }
            erased_programs += usize::from(!projection.chart_only.is_empty());
            finished += 1;
        }
    }
    assert!(finished >= 50, "only {finished} programs finished");
    assert!(
        erased_programs > 0,
        "no corpus program erased a drawing site"
    );
}

/// The adapter's tables satisfy the kernel's preconditions (well-formed
/// indices, at least one block, one comparison flag and one class per pc,
/// and no results for terminal instructions) on every fixture program, under
/// both the `instr_class` rule and the certified classification, so the
/// build gate never refuses a real program.
#[test]
fn corpus_flow_tables_satisfy_kernel_preconditions() {
    let mut checked = 0usize;
    for (name, source) in corpus() {
        for options in [CompileOptions::default(), CompileOptions::all()] {
            let Some(program) = compile(&source, options).program else {
                continue;
            };
            let Ok((program, projection)) =
                StandaloneWasmProjection::prepare_with_held(&program, &held_for(&name))
            else {
                continue;
            };
            let Ok(analysis) = analyze(&program) else {
                continue;
            };
            let (input, slot_canonical, cmp_candidate) =
                super::flow_tables(&program, &analysis, &projection);
            let code = &program.main().code;
            let classes: Vec<InstrClass> = code.iter().map(instr_class).collect();
            assert!(
                super::wf::flow_input_wf(&input, code.len(), slot_canonical.len(), &classes),
                "{name}: kernel preconditions fail"
            );
            assert!(!input.blocks.is_empty(), "{name}: no blocks");
            assert_eq!(cmp_candidate.len(), code.len(), "{name}: comparison flags");
            let certified = super::certify(&program, &analysis, HeapBudget::default());
            for classes in [&classes, &certified.classes] {
                assert!(
                    super::wf::kernel_input_ok(
                        &input,
                        code.len(),
                        &slot_canonical,
                        &cmp_candidate,
                        classes
                    ),
                    "{name}: the build gate refuses the tables"
                );
            }
            checked += 1;
        }
    }
    assert!(checked >= 100, "only {checked} programs checked");
}

const PLOT_SOURCE: &str = "indicator(\"P\")\nplot(close)\n";
const GATE_ERROR: &str = "standalone WebAssembly projection tables are not well formed";

/// A `Pop` typed with a result breaks the kernel's precondition that
/// terminal instructions produce nothing: `finish` fails closed with the
/// gate's diagnostic and erases nothing.
#[test]
fn a_terminal_instruction_with_a_result_is_refused_by_the_gate() {
    let source = "indicator(\"Q\")\nline.new(bar_index - 1, open, bar_index, close)\nplot(close)\n";
    let program = compile(source, CompileOptions::default())
        .program
        .expect("compiles");
    let (program, mut projection) = StandaloneWasmProjection::prepare(&program).expect("prepare");
    let mut analysis = analyze(&program).expect("analyze");
    let pop = program
        .main()
        .code
        .iter()
        .position(|instr| matches!(instr, CsilInstr::Pop))
        .expect("a Pop site");
    assert_eq!(instr_class(&program.main().code[pop]), InstrClass::Pop);
    analysis.result_tys[pop] = vec![VTy::F64];
    let host_sites = analysis.host_site.clone();
    let result = projection.finish(&program, &mut analysis, HeapBudget::default());
    assert_eq!(
        result,
        Err(AotError::InvalidProgram(GATE_ERROR.to_string()))
    );
    assert!(projection.chart_only.is_empty());
    assert_eq!(analysis.host_site, host_sites);
}

/// An instruction typed with an operand the stack does not hold underflows
/// the data flow, which reports the instruction.
#[test]
fn an_operand_missing_from_the_stack_is_a_stack_underflow() {
    let program = compile(PLOT_SOURCE, CompileOptions::default())
        .program
        .expect("compiles");
    let (program, mut projection) = StandaloneWasmProjection::prepare(&program).expect("prepare");
    let mut analysis = analyze(&program).expect("analyze");
    assert!(analysis.operand_tys[0].is_empty());
    analysis.operand_tys[0] = vec![VTy::F64];
    let result = projection.finish(&program, &mut analysis, HeapBudget::default());
    assert_eq!(
        result,
        Err(AotError::InvalidProgram(
            "standalone WebAssembly projection stack underflow at instruction 0".to_string()
        ))
    );
}

/// Every [`FlowError`] as the compiler's diagnostic.
#[test]
fn flow_errors_map_to_their_diagnostics() {
    for (error, message) in [
        (
            FlowError::StackUnderflow(7),
            "standalone WebAssembly projection stack underflow at instruction 7",
        ),
        (
            FlowError::MissingTerminator(3),
            "standalone WebAssembly projection has no terminator for block 3",
        ),
        (
            FlowError::InconsistentDepth,
            "standalone WebAssembly projection saw inconsistent stack depth",
        ),
        (
            FlowError::NoConvergence,
            "standalone WebAssembly projection data-flow did not converge",
        ),
    ] {
        assert_eq!(
            flow_error(error),
            AotError::InvalidProgram(message.to_string())
        );
    }
}

/// Kernel tables: one entry per pc of `ops`, with `pops` operands and
/// `results` non-canonical results each.
fn tables(
    ops: Vec<FlowOp>,
    pops: Vec<usize>,
    results: Vec<usize>,
    blocks: Vec<Block>,
    terms: Vec<Term>,
    rpo_order: Vec<usize>,
) -> FlowInput {
    FlowInput {
        ops,
        pops,
        results: results
            .into_iter()
            .map(|n| vec![ResultCanon::No; n])
            .collect(),
        blocks,
        terms,
        rpo_order,
    }
}

/// `Dup` on an empty stack underflows at its pc.
#[test]
fn dup_of_an_empty_stack_underflows() {
    let input = tables(
        vec![FlowOp::Dup],
        vec![1],
        vec![2],
        vec![Block { start: 0, end: 1 }],
        vec![Term::Return],
        vec![0],
    );
    let mut state = kernel::flow_init(1, 1, &[], &[false]);
    assert_eq!(
        kernel::flow_fixpoint(&input, &mut state, 8),
        Err(FlowError::StackUnderflow(0))
    );
}

/// Two paths reach block 2 with different stack depths: one directly from
/// block 0 with its value, one through block 1, which pops it.
#[test]
fn paths_with_different_depths_are_inconsistent() {
    let input = tables(
        vec![FlowOp::Generic, FlowOp::Generic],
        vec![0, 1],
        vec![1, 0],
        vec![
            Block { start: 0, end: 1 },
            Block { start: 1, end: 2 },
            Block { start: 2, end: 2 },
        ],
        vec![
            Term::Branch { taken: 1, fall: 2 },
            Term::Jump(2),
            Term::Return,
        ],
        vec![0, 1, 2],
    );
    let mut state = kernel::flow_init(3, 2, &[], &[false, false]);
    assert_eq!(
        kernel::flow_fixpoint(&input, &mut state, 8),
        Err(FlowError::InconsistentDepth)
    );
}

/// A block not yet entered contributes nothing to a round: it reports no
/// change and leaves the state as it was. Entered later in the same round,
/// it is transferred on the next one.
#[test]
fn a_block_not_yet_entered_is_skipped() {
    let input = tables(
        vec![FlowOp::Generic, FlowOp::Generic],
        vec![0, 1],
        vec![1, 0],
        vec![Block { start: 0, end: 1 }, Block { start: 1, end: 2 }],
        vec![Term::Fall(1), Term::Return],
        vec![1, 0],
    );
    let mut state = kernel::flow_init(2, 2, &[], &[false, false]);
    assert_eq!(kernel::transfer_block(&input, &mut state, 1), Ok(false));
    assert_eq!(state.entry_set, [true, false]);
    assert!(state.uses.iter().all(Vec::is_empty));
    assert_eq!(kernel::flow_fixpoint(&input, &mut state, 8), Ok(()));
    assert_eq!(state.entry_set, [true, true]);
    assert_eq!(
        state.entry[1],
        [ValueFact {
            producers: vec![0],
            canonical_string: false,
        }]
    );
    assert_eq!(state.uses, [vec![1], vec![]]);
}

/// A use cycle through a chart producer fails the chart-only proof, and the
/// path marks are cleared on the way out. On a real program, a `var` string
/// that a concatenation keeps extending is such a cycle: its `StrConcat` is
/// never erased.
#[test]
fn a_use_cycle_is_not_chart_only() {
    let uses = vec![vec![0]];
    let mut visiting = vec![false];
    assert!(!kernel::downstream_is_chart_only(
        0,
        &uses,
        &[InstrClass::ChartProducer],
        &mut visiting
    ));
    assert_eq!(visiting, [false]);

    let uses = vec![vec![1], vec![2], vec![1, 3], vec![]];
    let classes = [
        InstrClass::ChartProducer,
        InstrClass::ChartProducer,
        InstrClass::RegisterDrawing,
        InstrClass::Pop,
    ];
    let mut visiting = vec![false; 4];
    assert!(!kernel::downstream_is_chart_only(
        0,
        &uses,
        &classes,
        &mut visiting
    ));

    let source = SYNTHETIC
        .iter()
        .find(|(name, _)| *name == "var_string_label")
        .expect("synthetic program")
        .1;
    let program = compile(source, CompileOptions::default())
        .program
        .expect("compiles");
    let (program, mut projection) = StandaloneWasmProjection::prepare(&program).expect("prepare");
    let mut analysis = analyze(&program).expect("analyze");
    projection
        .finish(&program, &mut analysis, HeapBudget::default())
        .expect("finish");
    let concat = program
        .main()
        .code
        .iter()
        .position(|instr| matches!(instr, CsilInstr::StrConcat))
        .expect("a StrConcat site");
    assert!(!projection.chart_only.contains(&concat));
    assert!(analysis.host_site[concat]);
}
