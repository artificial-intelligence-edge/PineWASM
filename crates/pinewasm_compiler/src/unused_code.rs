//! Removes the statements that nothing observable depends on.
//!
//! The pass runs on the HIR, where every function call is already expanded
//! and a loop is still one statement. It starts from the statements that must
//! run, follows the variables they read back to every statement that writes
//! them, and drops the rest. All later stages see only the shorter program,
//! so every way to run it skips the same work.
//!
//! These statements must run:
//!
//! * the ones with an effect: outputs, drawings, alerts, logs, orders, field
//!   and collection writes, and `runtime.error`;
//! * the ones whose expressions are not known to be safe to drop. An
//!   expression is safe when evaluating it cannot stop the run and changes
//!   nothing that later code could see. [`Flat::scan`] holds the list, and a
//!   kind that is not on it stays. So a direct input read, a request, a random
//!   draw, indicator state, string building and every collection call stay;
//! * a loop that is not certain to end: every `while`, and a `for` that fails
//!   [`Flat::certain_to_end`]. An endless loop has to reach the instruction
//!   limit instead of disappearing.
//!
//! `time_close` is not on the list, although reading it never fails. A request
//! refuses to run a program that contains the read when the closing times of
//! the requested bars are unknown.
//!
//! Symbols, slots and all tables of the program keep their numbers.

use pinewasm_hir::{
    BinOp, BuiltinSeries, CollectionAbstract, HirExpr, HirExprKind, HirProgram, HirStmt, PureFunc,
    Symbol, TaFunc, Type, UnOp,
};
use pinewasm_semantics::expr_children;
use std::ops::Range;

/// Remove the unused statements of `hir` and of its request programs.
pub(crate) fn remove(hir: &mut HirProgram) {
    for request in &mut hir.request_programs {
        remove(&mut request.program);
    }
    let flat = Flat::new(hir);
    let kept = flat.mark(hir);
    if kept.iter().all(|kept| *kept) {
        return;
    }
    let ends: Vec<u32> = flat.nodes.iter().map(|node| node.end).collect();
    drop(flat);
    let mut next = 0;
    retain(&mut hir.body, &kept, &ends, &hir.symbols, &mut next);
    let () = debug_assert_eq!(next, kept.len(), "both walks number the statements alike");
}

const NONE: u32 = u32::MAX;

/// The number that the next entry of a list with `length` entries gets.
fn number(length: usize) -> u32 {
    u32::try_from(length).expect("a program has fewer than 2^32 statements and reads")
}

/// One statement. Its number is its place in the source order of the program,
/// a block's statements after the statement that holds them.
struct Node<'a> {
    stmt: &'a HirStmt,
    parent: u32,
    /// The number after the last statement inside this one.
    end: u32,
    /// The variables its own expressions read, in [`Flat::reads`].
    reads: Range<u32>,
    must_run: bool,
}

/// The statements of a program in source order, with what they read and write.
/// A variable is a number: a slot has the number of its symbol.
#[derive(Default)]
struct Flat<'a> {
    nodes: Vec<Node<'a>>,
    reads: Vec<u32>,
    /// (variable, statement), by ascending statement.
    writes: Vec<(u32, u32)>,
    /// The same, by variable.
    writers: Groups,
    /// (loop, `break` or `continue` that belongs to it).
    exits: Vec<(u32, u32)>,
    /// Each `for` loop that could be dropped if it is certain to end, with the
    /// variables that its end reads.
    counted: Vec<(u32, Range<u32>)>,
}

/// Pairs grouped by their first number. A group keeps the order of the pairs.
#[derive(Default)]
struct Groups {
    starts: Vec<u32>,
    items: Vec<u32>,
}

impl Groups {
    fn new(pairs: &[(u32, u32)], groups: usize) -> Self {
        let mut starts = vec![0; groups + 1];
        for (group, _) in pairs {
            starts[*group as usize + 1] += 1;
        }
        for group in 0..groups {
            starts[group + 1] += starts[group];
        }
        let mut next = starts.clone();
        let mut items = vec![0; pairs.len()];
        for (group, item) in pairs {
            let place = &mut next[*group as usize];
            items[*place as usize] = *item;
            *place += 1;
        }
        Groups { starts, items }
    }

    fn of(&self, group: u32) -> &[u32] {
        let group = group as usize;
        &self.items[self.starts[group] as usize..self.starts[group + 1] as usize]
    }
}

impl<'a> Flat<'a> {
    fn new(hir: &'a HirProgram) -> Self {
        let mut flat = Flat::default();
        flat.block(&hir.body, NONE, NONE, &hir.symbols);
        flat.writers = Groups::new(&flat.writes, hir.symbols.len());
        let mut fractions = None;
        for (node, end_reads) in std::mem::take(&mut flat.counted) {
            if !flat.certain_to_end(node, end_reads, &mut fractions) {
                flat.nodes[node as usize].must_run = true;
            }
        }
        flat
    }

    fn block(&mut self, stmts: &'a [HirStmt], parent: u32, around: u32, symbols: &[Symbol]) {
        for stmt in stmts {
            let node = number(self.nodes.len());
            self.enter(stmt, parent, around, symbols);
            match stmt {
                HirStmt::If {
                    then_branch,
                    else_branch,
                    ..
                } => {
                    self.block(then_branch, node, around, symbols);
                    self.block(else_branch, node, around, symbols);
                }
                HirStmt::For { body, .. } | HirStmt::While { body, .. } => {
                    self.block(body, node, node, symbols);
                }
                _ => {}
            }
            self.nodes[node as usize].end = number(self.nodes.len());
        }
    }

    /// Note one statement without its blocks. This is apart from the walk, so
    /// that a deep nesting of `if` takes little stack.
    #[inline(never)]
    fn enter(&mut self, stmt: &'a HirStmt, parent: u32, around: u32, symbols: &[Symbol]) {
        let node = number(self.nodes.len());
        let first = number(self.reads.len());
        self.nodes.push(Node {
            stmt,
            parent,
            end: 0,
            reads: 0..0,
            must_run: false,
        });
        let must_run = match stmt {
            HirStmt::Assign { symbol, value, .. } => {
                self.writes.push((symbol.0, node));
                !self.scan(value) && !is_literal_store(stmt, symbols)
            }
            HirStmt::Eval { expr, .. } => !self.scan(expr),
            HirStmt::If { cond, .. } => !self.scan(cond),
            HirStmt::For {
                counter,
                start,
                end,
                step,
                end_slot,
                step_slot,
                is_int,
                implicit_step,
                ..
            } => {
                for written in [counter.0, end_slot.0, step_slot.0] {
                    self.writes.push((written, node));
                }
                let start_is_safe = self.scan(start);
                let end_reads = number(self.reads.len());
                let end_is_safe = self.scan(end);
                let end_reads = end_reads..number(self.reads.len());
                let step_is_safe = self.scan(step);
                let steps = *implicit_step || matches!(step.kind, HirExprKind::ConstInt(1..));
                let candidate = start_is_safe && end_is_safe && step_is_safe && *is_int && steps;
                if candidate {
                    self.counted.push((node, end_reads));
                }
                !candidate
            }
            HirStmt::While { cond, .. } => {
                self.scan(cond);
                true
            }
            HirStmt::Break { .. } | HirStmt::Continue { .. } => {
                self.exits.push((around, node));
                false
            }
            HirStmt::Destructure { targets, value, .. } => {
                self.writes
                    .extend(targets.iter().map(|target| (target.0, node)));
                self.scan(value);
                true
            }
            HirStmt::SetField { obj, value, .. } => {
                self.scan(obj);
                self.scan(value);
                true
            }
            HirStmt::Plot { value, colors, .. } => {
                self.scan(value);
                self.scan_all(colors.iter().map(|(_, color)| color));
                true
            }
            HirStmt::Visual { colors, .. } | HirStmt::Fill { colors, .. } => {
                self.scan_all(colors.iter().map(|(_, color)| color));
                true
            }
            HirStmt::RuntimeError { message, .. } => {
                self.scan(message);
                true
            }
            HirStmt::Log { format, args, .. } => {
                self.scan(format);
                self.scan_all(args);
                true
            }
            HirStmt::Alert { message, freq, .. } => {
                self.scan_all([message, freq]);
                true
            }
            HirStmt::AlertCondition {
                condition,
                title,
                message,
                ..
            } => {
                self.scan_all([condition, title, message]);
                true
            }
            HirStmt::Order { operands, .. } => {
                self.scan_all(operands);
                true
            }
        };
        let last = number(self.reads.len());
        let entry = &mut self.nodes[node as usize];
        entry.reads = first..last;
        entry.must_run = must_run;
    }

    fn scan_all<'e>(&mut self, exprs: impl IntoIterator<Item = &'e HirExpr>) {
        for expr in exprs {
            self.scan(expr);
        }
    }

    /// Note the variables that `expr` reads and the hidden ones it writes, and
    /// say whether it is safe to drop.
    ///
    /// Every value in a safe expression is a number, a bool, a color or an
    /// enum member. That leaves out text, which takes memory that has a limit,
    /// and references.
    fn scan(&mut self, expr: &HirExpr) -> bool {
        let mut safe = is_scalar(&expr.ty);
        expr_children(expr, &mut |child| safe &= self.scan(child));
        let node = number(self.nodes.len()) - 1;
        safe & match &expr.kind {
            HirExprKind::ReadVar { symbol, .. } => {
                self.reads.push(symbol.0);
                true
            }
            HirExprKind::ReadVarDynamic { symbol, .. } => {
                // An offset past the history limit is an error.
                self.reads.push(symbol.0);
                false
            }
            HirExprKind::EvalSequence { bindings, .. } => {
                self.writes
                    .extend(bindings.iter().map(|(slot, _)| (slot.0, node)));
                true
            }
            HirExprKind::MaterializeHistory { slot, .. } => {
                self.writes.push((slot.0, node));
                true
            }
            HirExprKind::MaterializeHistoryDynamic { slot, .. } => {
                self.writes.push((slot.0, node));
                false
            }
            HirExprKind::ReadBuiltin { series, .. } => *series != BuiltinSeries::TimeClose,
            HirExprKind::CallPure { func, args } => cannot_fail(*func, args.len()),
            HirExprKind::ConstInt(_)
            | HirExprKind::ConstFloat(_)
            | HirExprKind::ConstBool(_)
            | HirExprKind::ConstColor { .. }
            | HirExprKind::ConstNa
            | HirExprKind::Unary { .. }
            | HirExprKind::Binary { .. }
            | HirExprKind::Ternary { .. }
            | HirExprKind::IntToFloat(_) => true,
            _ => false,
        }
    }

    /// Whether a `for` loop with an int counter and a constant positive step
    /// ends after finitely many iterations.
    ///
    /// The counter moves by a whole step each time and turns `na` when it
    /// overflows, and `na` ends the loop. That holds only for a whole counter:
    /// an int can carry the fraction of a division, and it is then a float,
    /// which stops moving once it is large. The end is evaluated again before
    /// each iteration, so nothing inside the loop may write what it reads.
    fn certain_to_end(
        &self,
        node: u32,
        end_reads: Range<u32>,
        fractions: &mut Option<Vec<bool>>,
    ) -> bool {
        let entry = &self.nodes[node as usize];
        let HirStmt::For { counter, start, .. } = entry.stmt else {
            return false;
        };
        let written_inside = |variable: u32| {
            let writers = self.writers.of(variable);
            let after = writers.partition_point(|writer| *writer <= node);
            writers.get(after).is_some_and(|writer| *writer < entry.end)
        };
        let end_reads = &self.reads[end_reads.start as usize..end_reads.end as usize];
        if written_inside(counter.0)
            || end_reads
                .iter()
                .any(|read| *read == counter.0 || written_inside(*read))
        {
            return false;
        }
        let mut reads = Vec::new();
        if !is_whole(start, &mut |read| reads.push(read)) {
            return false;
        }
        reads.is_empty() || {
            let fractions = fractions.get_or_insert_with(|| self.fractions());
            !reads.iter().any(|read| fractions[*read as usize])
        }
    }

    /// For each variable, whether it may hold a number with a fraction. A
    /// variable that is not an int counts as one that may.
    fn fractions(&self) -> Vec<bool> {
        let variables = self.writers.starts.len() - 1;
        let mut fractions = vec![false; variables];
        let mut found = Vec::new();
        let mut copies = Vec::new();
        for (variable, node) in &self.writes {
            let mut copy = |read| copies.push((read, *variable));
            let whole = match self.nodes[*node as usize].stmt {
                HirStmt::Assign { symbol, value, .. } if symbol.0 == *variable => {
                    is_whole(value, &mut copy)
                }
                HirStmt::For {
                    counter,
                    start,
                    step,
                    ..
                } if counter.0 == *variable => {
                    is_whole(start, &mut copy) && is_whole(step, &mut copy)
                }
                _ => false,
            };
            if !whole && !std::mem::replace(&mut fractions[*variable as usize], true) {
                found.push(*variable);
            }
        }
        let copies = Groups::new(&copies, variables);
        while let Some(variable) = found.pop() {
            for reader in copies.of(variable) {
                if !std::mem::replace(&mut fractions[*reader as usize], true) {
                    found.push(*reader);
                }
            }
        }
        fractions
    }

    /// Which statements stay: the ones that must run, and everything they
    /// depend on. That is each block around them, every write of a variable
    /// they read, and every way out of a loop that stays.
    fn mark(&self, hir: &HirProgram) -> Vec<bool> {
        let exits = Groups::new(&self.exits, self.nodes.len());
        let mut kept: Vec<bool> = self.nodes.iter().map(|node| node.must_run).collect();
        let mut pending: Vec<u32> = (0..number(self.nodes.len()))
            .filter(|node| kept[*node as usize])
            .collect();
        let mut live = vec![false; hir.symbols.len()];
        let mut keep = |node: u32, pending: &mut Vec<u32>| {
            if !std::mem::replace(&mut kept[node as usize], true) {
                pending.push(node);
            }
        };
        // The run hands these to the host, and no statement reads them.
        let styles = (hir.plots.iter().map(|plot| &plot.style))
            .chain(hir.visuals.iter().map(|visual| &visual.style))
            .chain(hir.fills.iter().map(|fill| &fill.style));
        for scalar in styles.flat_map(|style| &style.runtime_scalars) {
            for writer in self.writers.of(scalar.slot.0) {
                keep(*writer, &mut pending);
            }
        }
        while let Some(number) = pending.pop() {
            let node = &self.nodes[number as usize];
            if node.parent != NONE {
                keep(node.parent, &mut pending);
            }
            for exit in exits.of(number) {
                keep(*exit, &mut pending);
            }
            for read in &self.reads[node.reads.start as usize..node.reads.end as usize] {
                if !std::mem::replace(&mut live[*read as usize], true) {
                    for writer in self.writers.of(*read) {
                        keep(*writer, &mut pending);
                    }
                }
            }
        }
        kept
    }
}

/// Drop the statements that are not `kept`. `next` is the number of the first
/// statement of `stmts`.
fn retain(
    stmts: &mut Vec<HirStmt>,
    kept: &[bool],
    ends: &[u32],
    symbols: &[Symbol],
    next: &mut usize,
) {
    stmts.retain_mut(|stmt| {
        let node = *next;
        *next += 1;
        if !kept[node] {
            *next = ends[node] as usize;
            // A stage after this one removes these, and records them for the
            // place of an instruction limit error.
            return is_literal_store(stmt, symbols);
        }
        match stmt {
            HirStmt::If {
                then_branch,
                else_branch,
                ..
            } => {
                retain(then_branch, kept, ends, symbols, next);
                retain(else_branch, kept, ends, symbols, next);
            }
            HirStmt::For { body, .. } | HirStmt::While { body, .. } => {
                retain(body, kept, ends, symbols, next);
            }
            _ => {}
        }
        true
    });
}

/// `x = 1`, for a variable that is not `var` or `varip`.
fn is_literal_store(stmt: &HirStmt, symbols: &[Symbol]) -> bool {
    let HirStmt::Assign { symbol, value, .. } = stmt else {
        return false;
    };
    !symbols[symbol.0 as usize].persistent
        && matches!(
            value.kind,
            HirExprKind::ConstInt(_)
                | HirExprKind::ConstFloat(_)
                | HirExprKind::ConstBool(_)
                | HirExprKind::ConstString(_)
                | HirExprKind::ConstColor { .. }
                | HirExprKind::ConstNa
        )
}

fn is_scalar(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Bool | Type::Int | Type::Float | Type::Color | Type::Enum(_)
    )
}

/// Whether the function always gives a value for scalar arguments of its
/// parameter types, and does nothing else. A missing or out-of-range argument
/// gives `na` or is limited to the range in each of these.
///
/// `math.round` with a precision reports a precision that is not an int, and
/// only a later stage makes sure that it is one. It stays.
fn cannot_fail(func: PureFunc, arguments: usize) -> bool {
    match func {
        PureFunc::MathRound => arguments == 1,
        PureFunc::Na
        | PureFunc::Nz
        | PureFunc::MathAbs
        | PureFunc::MathSign
        | PureFunc::MathSqrt
        | PureFunc::MathPow
        | PureFunc::MathExp
        | PureFunc::MathLog
        | PureFunc::MathLog10
        | PureFunc::MathSin
        | PureFunc::MathCos
        | PureFunc::MathTan
        | PureFunc::MathAsin
        | PureFunc::MathAcos
        | PureFunc::MathAtan
        | PureFunc::MathToDegrees
        | PureFunc::MathToRadians
        | PureFunc::MathFloor
        | PureFunc::MathCeil
        | PureFunc::MathMin
        | PureFunc::MathMax
        | PureFunc::MathAvg
        | PureFunc::MathRoundToMintick
        | PureFunc::CastInt
        | PureFunc::CastFloat
        | PureFunc::CastBool
        | PureFunc::CastColor
        | PureFunc::ColorNew
        | PureFunc::ColorRgb
        | PureFunc::ColorFromGradient
        | PureFunc::ColorR
        | PureFunc::ColorG
        | PureFunc::ColorB
        | PureFunc::ColorT
        | PureFunc::ColorRFloat
        | PureFunc::ColorGFloat
        | PureFunc::ColorBFloat
        | PureFunc::ColorTFloat => true,
        _ => false,
    }
}

/// Whether an int expression has no fraction at run time, as long as the
/// variables passed to `reads` have none.
///
/// An array element, an object field and a requested value are not followed,
/// so they count as numbers that may have one.
fn is_whole(expr: &HirExpr, reads: &mut dyn FnMut(u32)) -> bool {
    expr.ty == Type::Int
        && match &expr.kind {
            HirExprKind::ConstInt(_)
            | HirExprKind::ConstNa
            | HirExprKind::ReadBuiltin { .. }
            | HirExprKind::ReadBuiltinDynamic { .. }
            | HirExprKind::ReadTimeTf { .. }
            | HirExprKind::ReadInput { .. } => true,
            HirExprKind::ReadVar { symbol, .. } | HirExprKind::ReadVarDynamic { symbol, .. } => {
                reads(symbol.0);
                true
            }
            HirExprKind::MaterializeHistory { expr, .. }
            | HirExprKind::MaterializeHistoryDynamic { expr, .. } => is_whole(expr, reads),
            HirExprKind::Unary {
                op: UnOp::Neg,
                operand,
            } => is_whole(operand, reads),
            HirExprKind::Binary {
                op: BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Rem,
                lhs,
                rhs,
            } => is_whole(lhs, reads) && is_whole(rhs, reads),
            HirExprKind::Ternary { then_e, else_e, .. } => {
                is_whole(then_e, reads) && is_whole(else_e, reads)
            }
            HirExprKind::CallPure { func, args } => match func {
                PureFunc::CastInt
                | PureFunc::StrLength
                | PureFunc::StrPos
                | PureFunc::ColorR
                | PureFunc::ColorG
                | PureFunc::ColorB
                | PureFunc::ColorT
                | PureFunc::StrategyClosedTrade(_)
                | PureFunc::StrategyOpenTrade(_)
                | PureFunc::TimeframeInSeconds
                | PureFunc::TimeOpen
                | PureFunc::TimeClose
                | PureFunc::Timestamp
                | PureFunc::TimestampTz
                | PureFunc::TimestampExchange
                | PureFunc::TimestampString
                | PureFunc::TimestampSeriesString
                | PureFunc::WeekOfYear
                | PureFunc::Calendar(_) => true,
                PureFunc::MathFloor | PureFunc::MathCeil | PureFunc::MathRound => args.len() == 1,
                PureFunc::Nz | PureFunc::MathAbs | PureFunc::MathMin | PureFunc::MathMax => {
                    args.iter().all(|arg| is_whole(arg, reads))
                }
                _ => false,
            },
            // Sizes and positions. An element has a result kind of its own.
            HirExprKind::CallCollection { func, .. } => func.result() == CollectionAbstract::Int,
            HirExprKind::TaCall { func, .. }
            | HirExprKind::TaCallDynamic { func, .. }
            | HirExprKind::CallTaState { func, .. } => matches!(
                func,
                TaFunc::BarsSince | TaFunc::HighestBars | TaFunc::LowestBars
            ),
            _ => false,
        }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{run_program, MarketData, Program, RunOptions};
    use std::path::Path;

    const SCRIPTS: u64 = 300;

    fn analyzed(source: &str) -> Option<HirProgram> {
        let parsed = pinewasm_parse::parse(source);
        let analysis = pinewasm_semantics::analyze_with_libraries(
            &parsed.program,
            pinewasm_semantics::BuiltinRegistry::standard_ref(),
            pinewasm_semantics::ImportedLibraries::default(),
        );
        let diagnostics = parsed.diagnostics.into_iter().chain(analysis.diagnostics);
        let failed = diagnostics
            .into_iter()
            .any(|diagnostic| diagnostic.severity == pinewasm_span::Severity::Error);
        (!failed).then_some(analysis.hir)
    }

    fn lowered(hir: &HirProgram) -> Program {
        pinewasm_csil::lower_mir(&pinewasm_mir::lower(hir)).expect("a program")
    }

    /// Everything a host sees of a run, except where in the code it stopped.
    fn observed(program: &Program, data: &MarketData) -> serde_json::Value {
        let options = RunOptions {
            max_instructions_per_bar: 500_000,
            ..RunOptions::default()
        };
        let result = run_program(program, data, &options);
        let errors: Vec<_> = (result.runtime_errors.iter())
            .map(|error| (error.kind, error.bar_index, &error.message, error.span))
            .collect();
        serde_json::json!([
            result.bars_executed,
            result.plots,
            result.visuals,
            result.fills,
            result.drawings,
            result.logs,
            result.alerts,
            result.strategy,
            format!("{errors:?}"),
        ])
    }

    fn data() -> MarketData {
        let mut data = MarketData::default();
        for bar in 0..60 {
            let base = 100.0 + f64::from(bar * 17 % 23);
            data.open.push(base);
            data.high.push(base + 3.0);
            data.low.push(base - 2.0);
            data.close.push(base + f64::from(bar % 4) - 1.5);
            data.volume.push(1_000.0 + f64::from(bar));
            data.time
                .push(1_704_067_200_000 + i64::from(bar) * 86_400_000);
        }
        data
    }

    #[test]
    fn the_fixtures_give_the_same_results_with_and_without_the_pass() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests");
        let (mut compared, mut shorter) = (0, 0);
        for folder in ["compile-pass", "regression"] {
            let entries = std::fs::read_dir(root.join(folder)).expect("a fixture folder");
            for path in entries.map(|entry| entry.unwrap().path()) {
                if path.extension().is_none_or(|extension| extension != "pine") {
                    continue;
                }
                let source = std::fs::read_to_string(&path).unwrap();
                // A script that imports a library needs its source.
                let Some(before) = analyzed(&source) else {
                    continue;
                };
                let mut after = before.clone();
                remove(&mut after);
                let mut twice = after.clone();
                remove(&mut twice);
                assert_eq!(twice, after, "{}", path.display());
                let (before, after) = (lowered(&before), lowered(&after));
                let lengths = [&before, &after].map(|program| program.main().code.len());
                assert!(lengths[1] <= lengths[0], "{}", path.display());
                shorter += usize::from(lengths[1] < lengths[0]);
                compared += 1;
                assert_eq!(
                    observed(&after, &data()),
                    observed(&before, &data()),
                    "{}",
                    path.display()
                );
            }
        }
        println!("{compared} fixtures, {shorter} of them shorter");
        assert!(compared >= 50 && shorter >= 5);
    }

    /// Writes small scripts of nested blocks. Few of their variables are used.
    struct Writer {
        state: u64,
        text: String,
        loops: u32,
        counters: Vec<u32>,
    }

    impl Writer {
        fn pick(&mut self, choices: u64) -> u64 {
            // One step of splitmix64.
            self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = self.state;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            (z ^ (z >> 31)) % choices
        }

        fn index(&mut self, length: usize) -> usize {
            usize::try_from(self.pick(length as u64)).expect("below a length")
        }

        fn int(&mut self, depth: u32) -> String {
            match self.pick(if depth == 0 { 4 } else { 9 }) {
                0 => self.pick(5).to_string(),
                1 => "bar_index".into(),
                2 if !self.counters.is_empty() => {
                    let counter = self.index(self.counters.len());
                    format!("c{}", self.counters[counter])
                }
                2 | 3 => format!("n{}", self.pick(4)),
                4 => format!("({} + {})", self.int(depth - 1), self.int(depth - 1)),
                5 => format!("({} - {})", self.int(depth - 1), self.int(depth - 1)),
                6 => format!("({} / 2)", self.int(depth - 1)),
                7 => format!("(n{}[{}])", self.pick(4), self.pick(3)),
                _ => format!("int({})", self.float(depth - 1)),
            }
        }

        fn float(&mut self, depth: u32) -> String {
            match self.pick(if depth == 0 { 3 } else { 7 }) {
                0 => "close".into(),
                1 | 2 => format!("x{}", self.pick(4)),
                3 => format!("({} * 0.5)", self.float(depth - 1)),
                4 => format!("math.sin({})", self.float(depth - 1)),
                5 => format!(
                    "({} ? {} : {})",
                    self.condition(),
                    self.float(depth - 1),
                    self.int(depth - 1)
                ),
                _ => format!("f({}, {})", self.float(depth - 1), self.int(depth - 1)),
            }
        }

        fn condition(&mut self) -> String {
            match self.pick(3) {
                0 => format!("{} % 3 == 1", self.int(1)),
                1 => format!("{} > {}", self.float(1), self.float(1)),
                _ => format!("{} > 1 and {} < 4", self.int(1), self.int(0)),
            }
        }

        fn line(&mut self, indent: usize, text: &str) {
            self.text += &format!("{}{text}\n", "    ".repeat(indent));
        }

        fn block(&mut self, indent: usize) {
            for _ in 0..=self.pick(3) {
                self.statement(indent);
            }
        }

        fn statement(&mut self, indent: usize) {
            match self.pick(if indent > 2 { 6 } else { 11 }) {
                0..=1 => {
                    let line = format!("n{} := {} % 9", self.pick(4), self.int(2));
                    self.line(indent, &line);
                }
                2..=3 => {
                    let line = format!("x{} := {}", self.pick(4), self.float(2));
                    self.line(indent, &line);
                }
                4 if !self.counters.is_empty() => {
                    let exit = ["break", "continue"][self.index(2)];
                    let line = format!("if {}", self.condition());
                    self.line(indent, &line);
                    self.line(indent + 1, exit);
                }
                5 if self.pick(3) == 0 => {
                    let line = format!("array.get(array.from(1, 2, 3, 4), {})", self.int(0));
                    self.line(indent, &line);
                }
                4 | 5 => {
                    let line = format!("math.cos({})", self.float(1));
                    self.line(indent, &line);
                }
                6..=7 => {
                    let line = format!("if {}", self.condition());
                    self.line(indent, &line);
                    self.block(indent + 1);
                    if self.pick(2) == 0 {
                        self.line(indent, "else");
                        self.block(indent + 1);
                    }
                }
                8 => {
                    let line = format!("k{} = 0", self.loops);
                    self.line(indent, &line);
                    let limit = self.int(0);
                    let line = format!("while k{} < {limit} % 4", self.loops);
                    self.line(indent, &line);
                    let line = format!("k{} += 1", self.loops);
                    self.line(indent + 1, &line);
                    self.loops += 1;
                    self.block(indent + 1);
                }
                _ => {
                    let step = ["", "", " by 2", " by 0.5"][self.index(4)];
                    let (from, to) = (self.int(1), self.int(1));
                    let line = format!("for c{} = {from} % 5 to {to} % 7{step}", self.loops);
                    self.line(indent, &line);
                    // A fractional step makes a float counter, which an int
                    // expression cannot use.
                    let int = step != " by 0.5";
                    if int {
                        self.counters.push(self.loops);
                    }
                    self.loops += 1;
                    self.block(indent + 1);
                    if int {
                        self.counters.pop();
                    }
                }
            }
        }

        fn script(seed: u64) -> String {
            let mut writer = Writer {
                state: seed,
                text: "//@version=6\nindicator(\"T\")\nf(float x, int n) =>\n    \
                       float s = x\n    int unused = n * 2\n    if n > 2\n        \
                       s += n\n        unused := unused + 1\n    s\n"
                    .into(),
                loops: 0,
                counters: Vec::new(),
            };
            for (number, kind) in ["", "", "var ", "varip "].into_iter().enumerate() {
                let line = format!("{kind}int n{number} = {number}");
                writer.line(0, &line);
                let line = format!("{kind}float x{number} = close");
                writer.line(0, &line);
            }
            for _ in 0..8 {
                writer.statement(0);
            }
            let line = format!("plot(x{})\nplot(n{}[1])", writer.pick(4), writer.pick(4));
            writer.line(0, &line);
            writer.text
        }
    }

    #[test]
    fn generated_scripts_give_the_same_results_with_and_without_the_pass() {
        let (mut shorter, mut stopped) = (0, 0);
        for seed in 0..SCRIPTS {
            let source = Writer::script(seed);
            let before = analyzed(&source).unwrap_or_else(|| panic!("{source}"));
            let mut after = before.clone();
            remove(&mut after);
            let (before, after) = (lowered(&before), lowered(&after));
            shorter += u64::from(after.main().code.len() < before.main().code.len());
            let expected = observed(&before, &data());
            stopped += u64::from(expected[0] != 60);
            assert_eq!(observed(&after, &data()), expected, "{seed}\n{source}");
        }
        println!("{shorter} shorter, {stopped} stopped");
        assert!(shorter > SCRIPTS / 2 && (SCRIPTS / 20..SCRIPTS / 2).contains(&stopped));
    }

    /// Loops that share a variable are checked together, and a long chain of
    /// variables is followed without recursion. Work that grew with the product
    /// of the two would not finish.
    #[test]
    fn the_work_grows_with_the_size_of_the_program() {
        let source = "//@version=6\nindicator(\"T\")\nint n = 3\nint a = 0\n\
                      a := a + 1\nn := a\nfor i = a to n\n    x = i\nplot(close)\n";
        let mut hir = analyzed(source).expect("a script");
        let plot = hir.body.pop().unwrap();
        let repeated = hir.body.split_off(2);
        for _ in 0..100_000 {
            hir.body.extend_from_slice(&repeated);
        }
        hir.body.push(plot);
        remove(&mut hir);
        // The two literals are left for a later stage.
        assert_eq!(hir.body.len(), 3);
    }
}
