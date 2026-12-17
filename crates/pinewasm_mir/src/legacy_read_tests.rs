//! The baked-timeframe `time()` read and the anchored pivot-levels read that
//! older serialized programs still carry: the front end no longer writes
//! them, but a program holding them lowers 1:1 and keeps its source spans.

use crate::{dump_mir_annotated, lower, MirInstr};
use pinewasm_hir::{HirExprKind, HirProgram, HirStmt, PivotSystem};
use pinewasm_parse::parse;
use pinewasm_semantics::analyze;
use pinewasm_span::has_errors;

fn hir(source: &str) -> HirProgram {
    let parsed = parse(source);
    assert!(!has_errors(&parsed.diagnostics), "{:?}", parsed.diagnostics);
    let analysis = analyze(&parsed.program);
    assert!(
        !has_errors(&analysis.diagnostics),
        "{:?}",
        analysis.diagnostics
    );
    analysis.hir
}

/// The value of the `index`th assignment in `hir`'s body.
fn assigned(hir: &mut HirProgram, index: usize) -> &mut pinewasm_hir::HirExpr {
    hir.body
        .iter_mut()
        .filter_map(|stmt| match stmt {
            HirStmt::Assign { value, .. } => Some(value),
            _ => None,
        })
        .nth(index)
        .expect("the program assigns that many values")
}

#[test]
fn legacy_time_and_pivot_reads_lower_one_to_one_with_their_spans() {
    let source = "//@version=6\nindicator(\"L\")\nt = 1.0\np = 2.0\nplot(t)\n";
    let mut hir = hir(source);
    let time_span = assigned(&mut hir, 0).span;
    let pivot_span = assigned(&mut hir, 1).span;
    assert_eq!(
        &source[time_span.start as usize..time_span.end as usize],
        "1.0"
    );
    assert_eq!(
        &source[pivot_span.start as usize..pivot_span.end as usize],
        "2.0"
    );
    assigned(&mut hir, 0).kind = HirExprKind::ReadTimeTf {
        close: true,
        tf_seconds: 3600,
    };
    assigned(&mut hir, 1).kind = HirExprKind::ReadPivotLevels {
        system: PivotSystem::Fibonacci,
        anchor_seconds: 86_400,
    };

    let body = lower(&hir);
    let instrs: Vec<&MirInstr> = body.blocks.iter().flat_map(|b| &b.instrs).collect();
    let time = instrs
        .iter()
        .find(|instr| matches!(instr, MirInstr::ReadTimeTf { .. }))
        .expect("a read_time_tf instruction");
    assert!(matches!(
        time,
        MirInstr::ReadTimeTf {
            close: true,
            tf_seconds: 3600,
            ..
        }
    ));
    assert_eq!(time.span(), time_span);
    let pivot = instrs
        .iter()
        .find(|instr| matches!(instr, MirInstr::ReadPivotLevels { .. }))
        .expect("a read_pivot_levels instruction");
    assert!(matches!(
        pivot,
        MirInstr::ReadPivotLevels {
            system: PivotSystem::Fibonacci,
            anchor_seconds: 86_400,
            ..
        }
    ));
    assert_eq!(pivot.span(), pivot_span);

    let annotated = dump_mir_annotated(&body);
    let line = |needle: &str| {
        annotated
            .lines()
            .find(|line| line.contains(needle))
            .unwrap_or_else(|| panic!("{needle} in:\n{annotated}"))
            .trim()
            .to_string()
    };
    assert_eq!(
        line("read_time_tf"),
        format!(
            "v0 = read_time_tf close [3600s]  ; {}..{}",
            time_span.start, time_span.end
        )
    );
    assert_eq!(
        line("read_pivot_levels"),
        format!(
            "v1 = read_pivot_levels Fibonacci [86400s]  ; {}..{}",
            pivot_span.start, pivot_span.end
        )
    );
}
