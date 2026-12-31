//! Requests that state how many bars they read (`calc_bars_count`).
//!
//! Requests for the same expression share the count of the first one that runs. Each
//! call has a program of its own, so the compiler numbers the expressions here.

use std::collections::BTreeMap;

use crate::{CsilInstr, CsilProgram, RequestProgram};

/// The request program that the read `instr` names.
fn program_of(instr: &CsilInstr) -> Option<u32> {
    match instr {
        CsilInstr::ReadRequestProgram { program, .. }
        | CsilInstr::ReadLowerTfProgram { program, .. } => Some(*program),
        _ => None,
    }
}

/// Give each [`CsilInstr::LimitRequest`] in `code` the number of its expression: the
/// first request program with a count that has the same code.
pub(crate) fn number_expressions(code: &mut [CsilInstr], programs: &[RequestProgram<CsilProgram>]) {
    let mut known: BTreeMap<u32, u32> = BTreeMap::new();
    let mut first: BTreeMap<String, u32> = BTreeMap::new();
    for at in 1..code.len() {
        let Some(program) = program_of(&code[at]) else {
            continue;
        };
        let CsilInstr::LimitRequest { expression } = &mut code[at - 1] else {
            continue;
        };
        let Some(request) = programs.get(program as usize) else {
            continue;
        };
        *expression = *known
            .entry(program)
            .or_insert_with(|| *first.entry(expression_key(request)).or_insert(program));
    }
}

/// The code of a requested expression without what differs between two places in a
/// script that say the same: positions, and the names of variables.
fn expression_key(request: &RequestProgram<CsilProgram>) -> String {
    let mut program = request.program.clone();
    for function in &mut program.functions {
        function.source_map.clear();
        function.budget_reference = None;
    }
    for slot in &mut program.series_slots {
        slot.name.clear();
    }
    // The outputs and the script's numbers of the inputs say what these do.
    program.plots.clear();
    program.inputs.clear();
    let bars = request.intrabars.is_some();
    let key = (bars, &request.outputs, &request.inputs, &program);
    serde_json::to_string(&key).expect("a request program is serializable")
}

/// What is wrong with the [`CsilInstr::LimitRequest`] instructions of `code`, if
/// anything: each one stands directly before a read, and names an earlier program of the
/// same kind or the one that is read.
pub(crate) fn problem(
    code: &[CsilInstr],
    programs: &[RequestProgram<CsilProgram>],
) -> Option<String> {
    code.iter().enumerate().find_map(|(at, instr)| {
        let CsilInstr::LimitRequest { expression } = instr else {
            return None;
        };
        let Some(program) = code.get(at + 1).and_then(program_of) else {
            return Some("LIMIT_REQUEST without the read of a request program after it".into());
        };
        let lower = |index: u32| {
            let request = programs.get(index as usize)?;
            Some(request.intrabars.is_some())
        };
        let same = *expression <= program && lower(*expression) == lower(program);
        (!same).then(|| {
            format!("LIMIT_REQUEST {expression} before a read of request program {program}")
        })
    })
}
