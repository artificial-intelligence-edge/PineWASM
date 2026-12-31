//! Requests that state how many bars they read (`calc_bars_count`).
//!
//! Requests for the same expression share the count of the first one that runs. Each
//! call has a program of its own, so the compiler numbers the expressions here.

use std::collections::{BTreeMap, BTreeSet};

use pinewasm_hir::{TaFormulaOp, TaInputBinding, TaInputTarget};
use pinewasm_span::Span;

use crate::lower::retain_instructions;
use crate::{CsilInstr, CsilProgram, RequestProgram, SlotDef};

/// The request program that the read `instr` names.
fn program_of(instr: &CsilInstr) -> Option<u32> {
    match instr {
        CsilInstr::ReadRequestProgram { program, .. }
        | CsilInstr::ReadLowerTfProgram { program, .. } => Some(*program),
        _ => None,
    }
}

/// Give each [`CsilInstr::LimitRequest`] in `code` the number of its expression: the
/// lowest request program with a count that has the same code. The order of the reads can
/// be another one, because a request in an argument of a call runs before that call.
pub(crate) fn number_expressions(code: &mut [CsilInstr], programs: &[RequestProgram<CsilProgram>]) {
    let limited = |pair: &[CsilInstr]| match pair {
        [CsilInstr::LimitRequest { .. }, read] => program_of(read),
        _ => None,
    };
    let counted: BTreeSet<u32> = code.windows(2).filter_map(limited).collect();
    let mut first: BTreeMap<String, u32> = BTreeMap::new();
    let mut numbers: BTreeMap<u32, u32> = BTreeMap::new();
    for program in counted {
        if let Some(request) = programs.get(program as usize) {
            let number = *first.entry(expression_key(request)).or_insert(program);
            numbers.insert(program, number);
        }
    }
    for at in 1..code.len() {
        let number = program_of(&code[at]).and_then(|program| numbers.get(&program));
        if let (CsilInstr::LimitRequest { expression }, Some(number)) = (&mut code[at - 1], number)
        {
            *expression = *number;
        }
    }
}

/// The code of a requested expression without what differs between two places in a
/// script that say the same: positions, the names of variables, the variables and
/// parameters that only pass a price on, and those that the code does not use.
fn expression_key(request: &RequestProgram<CsilProgram>) -> String {
    let mut program = request.program.clone();
    for function in &mut program.functions {
        function.budget_reference = None;
        function.max_stack = 0;
    }
    // Every script function is part of `main`.
    if let [main] = &mut program.functions[..] {
        read_prices_directly(
            &mut main.code,
            &mut main.source_map,
            &program.series_slots,
            &program.ta_input_bindings,
        );
        number_by_use(&mut program, &request.inputs);
    }
    for function in &mut program.functions {
        function.source_map.clear();
    }
    for slot in &mut program.series_slots {
        slot.name.clear();
    }
    // The outputs say what these do, and the code has the script's numbers of the inputs.
    program.plots.clear();
    program.inputs.clear();
    let bars = request.intrabars.is_some();
    let key = (bars, &request.outputs, &program);
    serde_json::to_string(&key).expect("a request program is serializable")
}

/// Where `code` reads a variable that is always a price, an input or a constant as it is,
/// read that instead, and leave out a variable that nothing reads any more.
///
/// Such a variable has one assignment, which every bar runs before each read. So its value
/// some bars ago is the price of that bar.
fn read_prices_directly(
    code: &mut Vec<CsilInstr>,
    spans: &mut Vec<Span>,
    slots: &[SlotDef],
    bindings: &[TaInputBinding],
) {
    let mut stores = vec![0_u32; slots.len()];
    let mut first_read = vec![usize::MAX; slots.len()];
    let mut targets = BTreeSet::new();
    for (at, instr) in code.iter_mut().enumerate() {
        if let CsilInstr::StoreUserSlotCurrent { slot } = instr {
            stores[*slot as usize] += 1;
        } else if let Some(slot) = slot_of(instr) {
            first_read[*slot as usize] = first_read[*slot as usize].min(at);
        }
        targets.extend(target_of(instr));
    }
    // The run sets the offset of such a read.
    let bound = |slot: u32| {
        bindings
            .iter()
            .any(|binding| binding.target == TaInputTarget::Change { slot })
    };
    let mut passed: BTreeMap<u32, (usize, CsilInstr)> = BTreeMap::new();
    // Where the jumps so far lead at most: the code before that can be left out on a bar.
    let mut skipped = 0;
    for at in 0..code.len() {
        skipped = skipped.max(target_of(&code[at]).unwrap_or(0));
        if let CsilInstr::ReadUserSlot { slot, offset } = &code[at] {
            if let Some(value) = passed
                .get(slot)
                .and_then(|(_, value)| earlier(value, *offset))
            {
                code[at] = value;
            }
            continue;
        }
        if let CsilInstr::ReadUserSlotDynamic { slot } = &code[at] {
            let value = passed.get(slot).map(|(_, value)| value);
            if let Some(&CsilInstr::ReadBuiltin { source, offset: 0 }) = value {
                code[at] = CsilInstr::ReadBuiltinDynamic { source };
            }
            continue;
        }
        let CsilInstr::StoreUserSlotCurrent { slot } = &code[at] else {
            continue;
        };
        let index = *slot as usize;
        let always = skipped as usize <= at && !targets.contains(&(at as u32));
        let once = stores[index] == 1 && !slots[index].persistent && first_read[index] > at;
        if at > 0 && always && once && !bound(*slot) && earlier(&code[at - 1], 0).is_some() {
            passed.insert(*slot, (at, code[at - 1].clone()));
        }
    }
    for instr in code.iter_mut() {
        if !matches!(instr, CsilInstr::StoreUserSlotCurrent { .. }) {
            if let Some(slot) = slot_of(instr) {
                passed.remove(slot);
            }
        }
    }
    let mut keep = vec![true; code.len()];
    for (at, _) in passed.values() {
        keep[at - 1..=*at].fill(false);
    }
    retain_instructions(code, spans, &keep);
}

/// What the price, input or constant `value` was `bars` bars ago. `None` for anything else.
fn earlier(value: &CsilInstr, bars: u32) -> Option<CsilInstr> {
    match value {
        CsilInstr::ReadBuiltin { source, offset } => Some(CsilInstr::ReadBuiltin {
            source: *source,
            offset: offset.checked_add(bars)?,
        }),
        CsilInstr::ReadInput { .. }
        | CsilInstr::PushI64(_)
        | CsilInstr::PushF64(_)
        | CsilInstr::PushBool(_)
        | CsilInstr::PushStr(_)
            if bars == 0 =>
        {
            Some(value.clone())
        }
        _ => None,
    }
}

/// Number the variables, indicator states and texts of `program` in the order in which its
/// code uses them, without those that it does not use. Its inputs get their numbers in the
/// script, `inputs`.
fn number_by_use(program: &mut CsilProgram, inputs: &[u32]) {
    let (mut slots, mut states, mut texts) = (Used::default(), Used::default(), Used::default());
    let of_script = |input: &mut u32| *input = inputs.get(*input as usize).map_or(*input, |i| *i);
    for instr in program.functions.iter_mut().flat_map(|f| &mut f.code) {
        match instr {
            CsilInstr::CallTa { state } => states.number(state),
            CsilInstr::PushStr(text) => texts.number(text),
            CsilInstr::ReadInput { input } => of_script(input),
            _ => {
                if let Some(slot) = slot_of(instr) {
                    slots.number(slot);
                }
            }
        }
    }
    let mut target = |target: &mut TaInputTarget| match target {
        TaInputTarget::Sma { slot } | TaInputTarget::Change { slot } => slots.number(slot),
        TaInputTarget::State { state, .. } => states.number(state),
    };
    for binding in &mut program.ta_input_bindings {
        target(&mut binding.target);
        of_script(&mut binding.input);
    }
    for formula in &mut program.ta_input_formulas {
        target(&mut formula.target);
        for op in &mut formula.ops {
            if let TaFormulaOp::Input(input) = op {
                of_script(input);
            }
        }
    }
    program.series_slots = slots.rows(&program.series_slots);
    program.ta_states = states.rows(&program.ta_states);
    program.constants = texts.rows(&program.constants);
}

/// The rows of a table that code uses, in the order of their first use.
#[derive(Default)]
struct Used {
    order: Vec<u32>,
    new: BTreeMap<u32, u32>,
}

impl Used {
    fn number(&mut self, row: &mut u32) {
        let next = self.order.len() as u32;
        *row = *self.new.entry(*row).or_insert_with_key(|old| {
            self.order.push(*old);
            next
        });
    }

    fn rows<T: Clone>(&self, table: &[T]) -> Vec<T> {
        let rows = self.order.iter();
        rows.filter_map(|row| table.get(*row as usize).cloned())
            .collect()
    }
}

/// The variable that `instr` reads, writes or asks for.
fn slot_of(instr: &mut CsilInstr) -> Option<&mut u32> {
    match instr {
        CsilInstr::ReadUserSlot { slot, .. }
        | CsilInstr::ReadUserSlotDynamic { slot }
        | CsilInstr::StoreUserSlotCurrent { slot }
        | CsilInstr::JumpIfSlotWritten { slot, .. }
        | CsilInstr::WindowMean { slot, .. }
        | CsilInstr::WindowMeanDynamic { slot }
        | CsilInstr::WindowExtremumDynamic { slot, .. }
        | CsilInstr::WindowStatisticDynamic { slot, .. }
        | CsilInstr::WindowPivotDynamic { slot, .. }
        | CsilInstr::EmaSimpleDynamic { slot } => Some(slot),
        _ => None,
    }
}

fn target_of(instr: &CsilInstr) -> Option<u32> {
    match instr {
        CsilInstr::Jump { target }
        | CsilInstr::JumpIfFalse { target }
        | CsilInstr::JumpIfExact { target, .. }
        | CsilInstr::JumpIfSlotWritten { target, .. } => Some(*target),
        _ => None,
    }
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
