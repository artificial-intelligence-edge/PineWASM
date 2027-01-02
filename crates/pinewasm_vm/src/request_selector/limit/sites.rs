//! Find the instructions whose results contribute to the request limit.
//! Inspect validated code so cached programs do not need new metadata.
use crate::{RuntimeError, Vm};
use pinewasm_csil::CsilInstr;
use pinewasm_hir::MAX_UNIQUE_REQUESTS;
use std::collections::{HashMap, VecDeque};
use std::ops::Range;

/// A read through history, a window, a persistent slot or a written flag
/// can observe an earlier store even when this block never reads the slot.
struct LocalSlots {
    local: Vec<bool>,
    unread: Vec<bool>,
}

impl LocalSlots {
    fn classify(program: &pinewasm_csil::CsilProgram, loops: bool) -> Self {
        use CsilInstr as I;
        let mut local = vec![true; program.series_slots.len()];
        let mut unread = local.clone();
        for instr in &program.main().code {
            match *instr {
                I::ReadUserSlot { slot, offset: 0 } => unread[slot as usize] = false,
                I::ReadUserSlot { slot, .. }
                | I::ReadUserSlotDynamic { slot }
                | I::WindowMean { slot, .. }
                | I::WindowMeanDynamic { slot }
                | I::WindowExtremumDynamic { slot, .. }
                | I::WindowStatisticDynamic { slot, .. }
                | I::WindowPivotDynamic { slot, .. }
                | I::JumpIfSlotWritten { slot, .. } => local[slot as usize] = false,
                I::StoreUserSlotCurrent { slot }
                    if program.series_slots[slot as usize].persistent =>
                {
                    local[slot as usize] = false;
                }
                _ => {}
            }
        }
        // A temporary cannot be read after the bar ends. The same
        // initial state also represents unresolved back edges. A loop
        // may still read a slot on its next iteration.
        for (unused, &temporary) in unread.iter_mut().zip(&local) {
            *unused = temporary && (!loops || *unused);
        }
        Self { local, unread }
    }
}

/// For fixed calls prove a dependency on an output. For changing contexts
/// keep each executed call unless its result is provably discarded. Neither
/// analysis depends on a variable's location in the user slot table.
#[derive(Clone)]
struct Demand {
    slots: Vec<bool>,
    // Index zero is the top of the operand stack. Missing bits are false.
    stack: VecDeque<bool>,
    /// The run stops with an error on every path from here. Such a path, as in the check
    /// of a lower timeframe, says nothing about what the other paths use.
    stops: bool,
}

/// The straight runs of `code`, each after those that it can lead to, except around a
/// loop, and whether there is a loop. An arm that can stop the run lies behind the end
/// of the script, so a jump back does not mean a loop.
fn blocks(code: &[CsilInstr]) -> (Vec<Range<usize>>, bool) {
    let mut starts = vec![false; code.len() + 1];
    for (pc, instr) in code.iter().enumerate() {
        if let Some(to) = target(instr).filter(|to| *to < code.len()) {
            starts[to] = true;
            starts[pc + 1] = true;
        } else if matches!(instr, CsilInstr::Return | CsilInstr::RuntimeError) {
            starts[pc + 1] = true;
        }
    }
    let end_of = |start: usize| {
        let next = starts[start + 1..].iter().position(|starts| *starts);
        next.map_or(code.len(), |next| start + 1 + next)
    };
    let after = |end: usize| {
        let last = &code[end - 1];
        let ends = matches!(
            last,
            CsilInstr::Jump { .. } | CsilInstr::Return | CsilInstr::RuntimeError
        );
        let next = (!ends).then_some(end);
        [next, target(last)].map(|to| to.filter(|to| *to < code.len()))
    };
    let (mut order, mut loops) = (Vec::new(), false);
    let mut entered = vec![false; code.len()];
    let mut finished = vec![false; code.len()];
    // A run with the places after it that are still to be visited.
    let mut open = Vec::new();
    if !code.is_empty() {
        entered[0] = true;
        open.push((0..end_of(0), after(end_of(0))));
    }
    while let Some((block, next)) = open.last_mut() {
        if let Some(to) = next.iter_mut().find_map(Option::take) {
            if !entered[to] {
                entered[to] = true;
                open.push((to..end_of(to), after(end_of(to))));
            } else if !finished[to] {
                loops = true;
            }
            continue;
        }
        finished[block.start] = true;
        order.push(block.clone());
        open.pop();
    }
    (order, loops)
}

fn target(instr: &CsilInstr) -> Option<usize> {
    use CsilInstr as I;
    match instr {
        I::Jump { target }
        | I::JumpIfFalse { target }
        | I::JumpIfExact { target, .. }
        | I::JumpIfSlotWritten { target, .. } => Some(*target as usize),
        _ => None,
    }
}

impl Demand {
    fn meet(&mut self, other: &Self) {
        if other.stops {
            return;
        }
        if self.stops {
            self.clone_from(other);
            return;
        }
        self.stack.truncate(other.stack.len());
        for (here, &there) in self.stack.iter_mut().zip(&other.stack) {
            *here &= there;
        }
        for (here, &there) in self.slots.iter_mut().zip(&other.slots) {
            *here &= there;
        }
    }

    fn sites(
        program: &pinewasm_csil::CsilProgram,
        order: &[Range<usize>],
        discard: Option<&LocalSlots>,
    ) -> Vec<bool> {
        use pinewasm_hir::PureFunc;
        use CsilInstr as I;
        let code = &program.main().code;
        let depth = program.main().max_stack as usize;
        let end = Self {
            stack: VecDeque::new(),
            slots: discard.map_or_else(
                || vec![false; program.series_slots.len()],
                |s| s.unread.clone(),
            ),
            stops: false,
        };
        // A run of instructions comes after those that it leads to. Only around a loop
        // one of them is missing. There accept no fact that requires observing a future
        // iteration.
        let mut before: HashMap<usize, Self> = HashMap::new();
        let mut sites = vec![false; code.len()];
        let mut live = end.clone();
        let steps = order.iter().flat_map(|block| {
            let pcs = block.clone().rev();
            pcs.map(move |pc| (block, pc))
        });
        for (block, pc) in steps {
            let instr = &code[pc];
            if pc + 1 == block.end {
                live.clone_from(before.get(&block.end).unwrap_or(&end));
            }
            if let Some(to) = target(instr) {
                let other = before.get(&to).unwrap_or(&end);
                if matches!(instr, I::Jump { .. }) {
                    live.clone_from(other);
                } else {
                    live.meet(other);
                }
            } else if matches!(instr, I::Return | I::RuntimeError) {
                live.clone_from(&end);
                live.stops = matches!(instr, I::RuntimeError);
            }
            let Ok(effect) = instr.resolve_stack_effect(&program.ta_states) else {
                live.clone_from(&end);
                before.insert(pc, live.clone());
                continue;
            };
            let needed = live.stack.front() == Some(&true);
            let removed = (effect.pushes as usize).min(live.stack.len());
            live.stack.drain(..removed);
            let pops = (effect.pops as usize).min(depth);
            live.stack.truncate(depth - pops);
            for _ in 0..pops {
                live.stack.push_front(false);
            }
            match instr {
                I::ReadRequest { .. }
                | I::ReadSecurity { .. }
                | I::ReadSecurityExpr { .. }
                | I::ReadSecurityLowerTf { .. }
                | I::ReadLowerTfProgram { .. }
                | I::ReadDynamicRequest { .. }
                | I::ReadRequestProgram { .. }
                | I::ReadDynamicSecurity { .. } => sites[pc] = needed != discard.is_some(),
                I::PlotF64 { .. } | I::PlotStyledF64 { .. } if discard.is_none() && pops > 0 => {
                    live.stack[pops - 1] = true;
                }
                I::Pop if discard.is_some() && pops > 0 => live.stack[0] = true,
                I::StoreUserSlotCurrent { slot } if pops > 0 => {
                    let slot = *slot as usize;
                    live.stack[0] = live.slots[slot];
                    live.slots[slot] = discard.is_some_and(|s| s.local[slot]);
                }
                I::ReadUserSlot { slot, offset: 0 } if discard.is_some() => {
                    // Reading a discarded copy, including the temporary
                    // used for a conditional, keeps a dead value dead.
                    live.slots[*slot as usize] &= needed;
                }
                I::ReadUserSlot { slot, offset: 0 } if needed => live.slots[*slot as usize] = true,
                I::IntAdd
                | I::IntSub
                | I::IntMul
                | I::F64Add
                | I::F64Sub
                | I::F64Mul
                | I::F64Div
                | I::F64Rem
                | I::CmpEq
                | I::CmpNe
                | I::CmpGt
                | I::CmpGe
                | I::CmpLt
                | I::CmpLe
                    if needed && pops == 2 =>
                {
                    live.stack[0] = true;
                    live.stack[1] = true;
                }
                I::F64Neg | I::IntNeg | I::IntToF64 | I::BoolNot if needed && pops > 0 => {
                    live.stack[0] = true;
                }
                I::Select if needed && pops == 3 => {
                    live.stack[2] = true;
                    if discard.is_some() {
                        live.stack[0] = true;
                        live.stack[1] = true;
                    }
                }
                I::CallCollection {
                    func:
                        pinewasm_hir::CollectionFunc::ArraySum
                        | pinewasm_hir::CollectionFunc::IntAggregate(pinewasm_hir::IntAggregate::ArraySum)
                        | pinewasm_hir::CollectionFunc::ArrayAvg
                        | pinewasm_hir::CollectionFunc::ArraySize
                        | pinewasm_hir::CollectionFunc::ArrayGet,
                    ..
                } if needed && pops > 0 => live.stack[pops - 1] = true,
                I::WindowMean { slot, .. }
                | I::WindowMeanDynamic { slot }
                | I::WindowExtremumDynamic { slot, .. }
                | I::WindowStatisticDynamic { slot, .. }
                | I::WindowPivotDynamic { slot, .. }
                    if needed && discard.is_none() =>
                {
                    live.slots[*slot as usize] = true;
                }
                I::CallTa { .. }
                | I::EmaSimpleDynamic { .. }
                | I::CallPure {
                    func:
                        PureFunc::MathMin | PureFunc::MathMax | PureFunc::MathAvg | PureFunc::MathSqrt,
                    ..
                } if needed && effect.pushes == 1 => {
                    for bit in live.stack.iter_mut().take(pops) {
                        *bit = true;
                    }
                }
                I::CallPure {
                    func: PureFunc::MathAbs | PureFunc::Nz,
                    ..
                } if needed && pops > 0 => live.stack[pops - 1] = true,
                _ => {}
            }
            if pc == block.start {
                before.insert(pc, live.clone());
            }
        }
        sites
    }
}

impl Vm {
    /// Evaluate the dependency information once, at the first reached
    /// call. On a script with few fixed requests no two executions can
    /// differ in their selectors and no table is necessary.
    pub(crate) fn prepare_request_counts(
        &mut self,
        pc: usize,
        budget: &mut u64,
    ) -> Result<(), RuntimeError> {
        if self.request_feeds.count.sites.is_some() {
            return Ok(());
        }
        let main = self.program.main();
        let mut dynamic = false;
        let mut fixed = 0usize;
        let mut edges = 0usize;
        let mut stops = 0usize;
        for instr in &main.code {
            match instr {
                CsilInstr::ReadDynamicSecurity { .. } | CsilInstr::ReadDynamicRequest { .. } => {
                    dynamic = true;
                }
                CsilInstr::ReadSecurity { .. }
                | CsilInstr::ReadSecurityExpr { .. }
                | CsilInstr::ReadRequestProgram { .. }
                | CsilInstr::ReadSecurityLowerTf { .. }
                | CsilInstr::ReadLowerTfProgram { .. }
                | CsilInstr::ReadRequest { .. } => fixed += 1,
                CsilInstr::RuntimeError => stops += 1,
                _ => edges += usize::from(target(instr).is_some()),
            }
        }
        if !dynamic && fixed <= MAX_UNIQUE_REQUESTS {
            self.request_feeds.count.sites = Some(Vec::new());
            return Ok(());
        }
        // Meter the site flags, the order of the code, the live operand and variable
        // sets, and all possible snapshots before allocating any of them.
        let len = main.code.len();
        let depth = main.max_stack as usize;
        let width = self
            .program
            .series_slots
            .len()
            .saturating_add(depth.saturating_mul(2));
        let blocks_held = edges.saturating_mul(2).saturating_add(stops + 1);
        let bytes = len
            .saturating_mul(4)
            .saturating_add(width.saturating_mul(4))
            .saturating_add(blocks_held.saturating_mul(width.saturating_add(256)));
        let passes = if dynamic { 2 } else { 1 };
        let joins = edges.saturating_mul(width.div_ceil(64));
        let cost = len.saturating_mul(passes).saturating_add(joins);
        self.charge_extra_work(budget, cost as u64, pc)?;
        self.reserve_vm_bytes(bytes, pc)?;
        let (order, loops) = blocks(&self.program.main().code);
        let slots = dynamic.then(|| LocalSlots::classify(&self.program, loops));
        let sites = Demand::sites(&self.program, &order, slots.as_ref());
        self.request_feeds.count.sites = Some(sites);
        Ok(())
    }

    pub(in crate::request_selector) fn counts_request(&self, pc: usize) -> bool {
        self.request_feeds
            .count
            .sites
            .as_ref()
            .and_then(|sites| sites.get(pc))
            .copied()
            .unwrap_or(false)
    }
}
