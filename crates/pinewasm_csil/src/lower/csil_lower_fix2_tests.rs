//! Lowering tests that need no reference copy of earlier production code.
//!
//! - A fixed-seed random sweep over multi-block MIR (mostly well formed,
//!   sometimes deliberately broken). Neither lowering mode panics, both modes
//!   return the same error, and every stack-shape error kind is reached.
//! - On the fixture corpus, the flow-alias and jump-threading stages remove
//!   copies and jumps, and `optimize_stages` is the named pass sequence, with
//!   each certificate equal to the analysis of its stage's input.
//! - Each stackifier `?` that propagates an operand-pop, merge or target
//!   failure returns the exact error of the inner check.

use super::*;
use pinewasm_hir::{
    BuiltinSeries, CellAttr, CollectionFunc, DrawKind, FillSlot, HtfExpr, LogLevel, OrderKind,
    PivotSystem, PlotSlot, PureFunc, RequestFunc, SeriesSlot, VisualSlot,
};
use pinewasm_mir::{BlockId, HandleId};
use std::panic::{catch_unwind, AssertUnwindSafe};

fn span(index: u32) -> Span {
    Span::new(pinewasm_span::SourceId(1), index, index + 1)
}

fn body(blocks: Vec<MirBlock>) -> MirBody {
    let parsed = pinewasm_parse::parse("//@version=6\nindicator(\"t\")\nplot(close)\n");
    let analysis = pinewasm_semantics::analyze(&parsed.program);
    let mut mir = pinewasm_mir::lower(&analysis.hir);
    // The synthetic MIR emits slot-zero reads; keep the metadata sized for
    // them.
    mir.metadata.series_slots.push(crate::SlotDef {
        name: "stackifier-test".to_string(),
        persistent: false,
        varip: false,
        user_objects: false,
        lane: None,
    });
    mir.blocks = blocks;
    mir
}

fn block(id: u32, instrs: Vec<MirInstr>, terminator: Terminator) -> MirBlock {
    MirBlock {
        id: BlockId(id),
        instrs,
        terminator,
    }
}

fn konst(dst: u32, value: Value) -> MirInstr {
    MirInstr::Const {
        dst: ValueId(dst),
        value,
        span: span(dst),
    }
}

fn v(id: u32) -> ValueId {
    ValueId(id)
}

// ---- deterministic random sweep over every `MirInstr` variant ----

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }

    fn chance(&mut self, numerator: u64, denominator: u64) -> bool {
        self.below(denominator) < numerator
    }
}

/// Generates MIR that mostly follows the register discipline (so long
/// runs lower successfully) and sometimes breaks it (so every error and
/// panic path is reached).
struct Gen {
    rng: Rng,
    stack: Vec<ValueId>,
    next: u32,
    blocks: u32,
}

const BIN_OPS: [BinOp; 13] = [
    BinOp::Add,
    BinOp::Sub,
    BinOp::Mul,
    BinOp::Div,
    BinOp::Rem,
    BinOp::Gt,
    BinOp::Ge,
    BinOp::Lt,
    BinOp::Le,
    BinOp::Eq,
    BinOp::Ne,
    BinOp::And,
    BinOp::Or,
];

impl Gen {
    fn fresh(&mut self) -> ValueId {
        let value = ValueId(self.next);
        self.next += 1;
        self.stack.push(value);
        value
    }

    /// Pop the operand the model stack expects, or (rarely) a wrong one.
    fn take(&mut self) -> ValueId {
        if self.rng.chance(1, 400) {
            return ValueId(self.rng.below(u64::from(self.next) + 2) as u32);
        }
        match self.stack.pop() {
            Some(value) => value,
            None => ValueId(self.rng.below(u64::from(self.next) + 2) as u32),
        }
    }

    /// `count` operands in push order.
    fn take_many(&mut self, count: u64) -> Vec<ValueId> {
        let mut values: Vec<_> = (0..count).map(|_| self.take()).collect();
        values.reverse();
        values
    }

    fn colors(&mut self) -> Vec<(PlotColorRole, ValueId)> {
        let count = self.rng.below(3);
        self.take_many(count)
            .into_iter()
            .map(|value| (PlotColorRole::Color, value))
            .collect()
    }

    fn value(&mut self) -> Value {
        match self.rng.below(8) {
            0 => Value::Na,
            1 => Value::Bool(self.rng.chance(1, 2)),
            2 => Value::Int(self.rng.below(5) as i64 - 2),
            3 => Value::Float(self.rng.below(5) as f64 / 4.0),
            4 | 5 => Value::String(["a", "b", "c"][self.rng.below(3) as usize].into()),
            6 => Value::Color {
                r: 1,
                g: 2,
                b: 3,
                t: 4.0,
                input_origin: None,
            },
            _ if self.rng.chance(1, 30) => Value::Ref(HandleId(0)),
            _ => Value::Na,
        }
    }

    fn block_id(&mut self) -> BlockId {
        // One past the last block, now and then, reaches the panics.
        let past_end = u64::from(self.rng.chance(1, 60));
        BlockId(self.rng.below(u64::from(self.blocks) + past_end) as u32)
    }

    #[allow(clippy::too_many_lines)]
    fn instr(&mut self, out: &mut Vec<MirInstr>) {
        // Keep enough operands around that consumers usually match.
        while self.stack.len() < 5 && !self.rng.chance(1, 200) {
            let value = Value::Int(i64::from(self.next));
            let dst = self.fresh();
            out.push(MirInstr::Const {
                dst,
                value,
                span: span(dst.0),
            });
        }
        let span = span(self.next);
        let instr = match self.rng.below(45) {
            0 | 1 => {
                let value = self.value();
                let dst = self.fresh();
                MirInstr::Const { dst, value, span }
            }
            2 => MirInstr::ReadBuiltinSeries {
                dst: self.fresh(),
                source: BuiltinSeries::Close,
                offset: 1,
                span,
            },
            3 => MirInstr::ReadUserSeries {
                dst: self.fresh(),
                slot: SeriesSlot(0),
                offset: 0,
                span,
            },
            4 => {
                let offset = self.take();
                MirInstr::ReadBuiltinSeriesDynamic {
                    dst: self.fresh(),
                    source: BuiltinSeries::High,
                    offset,
                    span,
                }
            }
            5 => {
                let offset = self.take();
                MirInstr::ReadUserSeriesDynamic {
                    dst: self.fresh(),
                    slot: SeriesSlot(0),
                    offset,
                    span,
                }
            }
            6 => MirInstr::ReadInput {
                dst: self.fresh(),
                input: 0,
                span,
            },
            7 => MirInstr::ReadSecurity {
                dst: self.fresh(),
                selector: self.rng.chance(1, 2).then(|| "sym".to_string()),
                symbol_input: None,
                source: BuiltinSeries::Close,
                htf_seconds: 3600,
                timeframe_expr: None,
                calendar_months: None,
                gaps_on: false,
                lookahead_on: true,
                span,
            },
            8 => MirInstr::ReadSecurityExpr {
                dst: self.fresh(),
                expr: Box::new(HtfExpr::Const(2.5)),
                selector: None,
                symbol_input: None,
                htf_seconds: 60,
                timeframe_expr: None,
                calendar_months: Some(1),
                gaps_on: true,
                lookahead_on: false,
                span,
            },
            9 => MirInstr::ReadRequest {
                dst: self.fresh(),
                func: RequestFunc::Dividends,
                selector: "div".into(),
                span,
            },
            10 => MirInstr::BuildFootprint {
                dst: self.fresh(),
                selector: "fp".into(),
                span,
            },
            11 => MirInstr::ReadSecurityLowerTf {
                dst: self.fresh(),
                selector: "ltf".into(),
                span,
            },
            12 => MirInstr::ReadPivotLevels {
                dst: self.fresh(),
                system: PivotSystem::Fibonacci,
                anchor_seconds: 86400,
                span,
            },
            13 => MirInstr::ReadTimeTf {
                dst: self.fresh(),
                close: true,
                tf_seconds: 60,
                span,
            },
            14 => {
                let price = self.take();
                let footprint = self.take();
                MirInstr::FootprintRowByPrice {
                    dst: self.fresh(),
                    footprint,
                    price,
                    span,
                }
            }
            15 => MirInstr::StoreUserSeriesCurrent {
                slot: SeriesSlot(0),
                value: self.take(),
                span,
            },
            16 => {
                let operand = self.take();
                MirInstr::Unary {
                    dst: self.fresh(),
                    op: if self.rng.chance(1, 2) {
                        UnOp::Neg
                    } else {
                        UnOp::Not
                    },
                    operand,
                    is_int: self.rng.chance(1, 2),
                    span,
                }
            }
            17 | 18 => {
                let rhs = self.take();
                let lhs = self.take();
                MirInstr::Binary {
                    dst: self.fresh(),
                    op: BIN_OPS[self.rng.below(13) as usize],
                    lhs,
                    rhs,
                    is_int: self.rng.chance(1, 2),
                    is_string: self.rng.chance(1, 3),
                    span,
                }
            }
            19 | 20 => {
                // A whole lazy expression `lhs op rhs`, or (rarely) a
                // stray guard with any operator.
                let lhs = match self.stack.last() {
                    Some(lhs) => *lhs,
                    None => {
                        let dst = self.fresh();
                        out.push(MirInstr::Const {
                            dst,
                            value: Value::Bool(true),
                            span,
                        });
                        dst
                    }
                };
                let op = if self.rng.chance(1, 100) {
                    BIN_OPS[self.rng.below(13) as usize]
                } else if self.rng.chance(1, 2) {
                    BinOp::And
                } else {
                    BinOp::Or
                };
                out.push(MirInstr::LazyBoolGuard { op, lhs, span });
                if self.rng.chance(1, 60) {
                    return;
                }
                if self.rng.chance(1, 4) {
                    self.instr(out);
                } else {
                    let dst = self.fresh();
                    out.push(MirInstr::Const {
                        dst,
                        value: Value::Bool(false),
                        span,
                    });
                }
                let rhs = self.take();
                let lhs = self.take();
                MirInstr::Binary {
                    dst: self.fresh(),
                    op,
                    lhs,
                    rhs,
                    is_int: false,
                    is_string: false,
                    span,
                }
            }
            21 => {
                let operand = self.take();
                MirInstr::IntToFloat {
                    dst: self.fresh(),
                    operand,
                    span,
                }
            }
            22 => {
                let rhs = self.take();
                let lhs = self.take();
                let cond = self.take();
                MirInstr::Select {
                    dst: self.fresh(),
                    cond,
                    lhs,
                    rhs,
                    span,
                }
            }
            23 => MirInstr::WindowMean {
                dst: self.fresh(),
                slot: SeriesSlot(0),
                length: 3,
                span,
            },
            24 => {
                let count = self.rng.below(4);
                let args = self.take_many(count);
                MirInstr::CallPure {
                    dst: self.fresh(),
                    func: PureFunc::Na,
                    args,
                    span,
                }
            }
            25 => {
                let count = self.rng.below(4);
                let args = self.take_many(count);
                MirInstr::CallCollection {
                    dst: self.fresh(),
                    func: CollectionFunc::ArrayNewFloat,
                    args,
                    span,
                }
            }
            26 => {
                let count = self.rng.below(3);
                let args = self.take_many(count);
                let results = 1 + self.rng.below(3);
                MirInstr::CallTa {
                    dsts: (0..results).map(|_| self.fresh()).collect(),
                    state: 0,
                    args,
                    span,
                }
            }
            27 => {
                let count = self.rng.below(4);
                let fields = self.take_many(count);
                MirInstr::NewObject {
                    dst: self.fresh(),
                    type_id: 0,
                    fields,
                    span,
                }
            }
            28 => {
                let obj = self.take();
                MirInstr::CopyObject {
                    dst: self.fresh(),
                    type_id: 0,
                    obj,
                    span,
                }
            }
            29 => {
                let obj = self.take();
                MirInstr::GetField {
                    dst: self.fresh(),
                    obj,
                    field_idx: 1,
                    span,
                }
            }
            30 => {
                let value = self.take();
                let obj = self.take();
                MirInstr::SetField {
                    obj,
                    field_idx: 0,
                    value,
                    span,
                }
            }
            31 => {
                let obj = self.take();
                MirInstr::RegisterDrawing {
                    dst: self.fresh(),
                    kind: DrawKind::Label,
                    obj,
                    span,
                }
            }
            32 => MirInstr::ReadDrawingsAll {
                dst: self.fresh(),
                kind: DrawKind::Line,
                span,
            },
            33 => {
                let id = self.take();
                MirInstr::DeleteDrawing {
                    dst: self.fresh(),
                    kind: DrawKind::Line,
                    id,
                    span,
                }
            }
            34 => {
                let count = self.rng.below(3);
                let values = self.take_many(count);
                let row = self.take();
                let column = self.take();
                let obj = self.take();
                MirInstr::SetCell {
                    dst: self.fresh(),
                    obj,
                    column,
                    row,
                    attrs: vec![CellAttr::Text; count as usize],
                    values,
                    span,
                }
            }
            35 | 36 => {
                let end_row = self.take();
                let end_column = self.take();
                let start_row = self.take();
                let start_column = self.take();
                let obj = self.take();
                let dst = self.fresh();
                if self.rng.chance(1, 2) {
                    MirInstr::ClearCells {
                        dst,
                        obj,
                        start_column,
                        start_row,
                        end_column,
                        end_row,
                        span,
                    }
                } else {
                    MirInstr::MergeCells {
                        dst,
                        obj,
                        start_column,
                        start_row,
                        end_column,
                        end_row,
                        span,
                    }
                }
            }
            37 => {
                let colors = self.colors();
                MirInstr::Plot {
                    plot_slot: PlotSlot(0),
                    value: self.take(),
                    colors,
                    span,
                }
            }
            38 => MirInstr::Visual {
                visual_slot: VisualSlot(0),
                colors: self.colors(),
                span,
            },
            39 => MirInstr::Fill {
                fill_slot: FillSlot(0),
                colors: self.colors(),
                span,
            },
            40 => MirInstr::RuntimeError {
                message: self.take(),
                span,
            },
            41 => {
                let count = self.rng.below(4);
                MirInstr::Log {
                    level: LogLevel::Warning,
                    operands: self.take_many(count),
                    span,
                }
            }
            42 => {
                let freq = self.take();
                let message = self.take();
                MirInstr::Alert {
                    message,
                    freq,
                    span,
                }
            }
            43 => {
                let message = self.take();
                let title = self.take();
                let condition = self.take();
                MirInstr::AlertCondition {
                    condition,
                    title,
                    message,
                    span,
                }
            }
            _ => {
                if self.rng.chance(1, 2) {
                    let count = self.rng.below(4);
                    MirInstr::Order {
                        kind: OrderKind::Entry,
                        operands: self.take_many(count),
                        span,
                    }
                } else {
                    MirInstr::Discard {
                        value: self.take(),
                        span,
                    }
                }
            }
        };
        out.push(instr);
    }

    fn terminator(&mut self) -> Terminator {
        let span = span(1000 + self.next);
        match self.rng.below(31) {
            0..=9 => Terminator::Return { span },
            10..=19 => Terminator::Jump {
                target: self.block_id(),
                span,
            },
            20 => Terminator::Branch {
                // The stack is balanced here: usually an empty-stack
                // mismatch.
                cond: self.take(),
                then_block: self.block_id(),
                else_block: self.block_id(),
                span,
            },
            _ => Terminator::BranchIfSlotWritten {
                slot: SeriesSlot(0),
                written_block: self.block_id(),
                unwritten_block: self.block_id(),
                span,
            },
        }
    }

    fn block(&mut self, index: u32) -> MirBlock {
        let mut instrs = Vec::new();
        let length = self.rng.below(10);
        for _ in 0..length {
            self.instr(&mut instrs);
        }
        let terminator = if matches!(self.rng.below(4), 2) {
            // A branch condition: produce it, then balance the rest.
            let cond = ValueId(self.next);
            self.next += 1;
            let mut rest = Vec::new();
            while !self.stack.is_empty() && !self.rng.chance(1, 150) {
                let value = self.take();
                rest.push(MirInstr::Discard {
                    value,
                    span: span(self.next),
                });
            }
            instrs.extend(rest);
            instrs.push(MirInstr::Const {
                dst: cond,
                value: Value::Bool(true),
                span: span(cond.0),
            });
            Terminator::Branch {
                cond: if self.rng.chance(1, 200) {
                    ValueId(cond.0 + 1)
                } else {
                    cond
                },
                then_block: self.block_id(),
                else_block: self.block_id(),
                span: span(2000 + index),
            }
        } else {
            while !self.stack.is_empty() && !self.rng.chance(1, 150) {
                let value = self.take();
                instrs.push(MirInstr::Discard {
                    value,
                    span: span(self.next),
                });
            }
            self.terminator()
        };
        self.stack.clear();
        let id = if self.rng.chance(1, 200) {
            self.block_id().0
        } else {
            index
        };
        block(id, instrs, terminator)
    }
}

/// The input checks: errors about the shape of the MIR body itself rather
/// than about the stack discipline inside a block.
fn is_input_check(error: &LowerError) -> bool {
    matches!(
        error,
        LowerError::BlockIdOutOfRange(..)
            | LowerError::DuplicateBlockId(..)
            | LowerError::MissingBlockId(..)
            | LowerError::BranchTargetOutOfRange(..)
            | LowerError::RedefinedRegister(..)
            | LowerError::TooManyOperands(..)
            | LowerError::LazyGuardOperatorMismatch(..)
            | LowerError::StackMergeMismatch(..)
            | LowerError::GuardMergeMismatch(..)
    )
}

fn variant_name(error: &LowerError) -> String {
    format!("{error:?}")
        .split(['(', ' '])
        .next()
        .unwrap()
        .to_string()
}

#[test]
fn random_mir_never_panics_and_both_modes_agree() {
    let template = body(Vec::new());
    let mut gen = Gen {
        rng: Rng(0x9E37_79B9_7F4A_7C15),
        stack: Vec::new(),
        next: 0,
        blocks: 0,
    };
    let (mut ok, mut errors, mut panics, mut guarded) = (0, 0, 0, 0);
    let mut seen = std::collections::BTreeSet::new();
    let mut checks = std::collections::BTreeMap::new();
    for _ in 0..4000 {
        gen.blocks = 1 + gen.rng.below(4) as u32;
        gen.next = 0;
        let blocks = (0..gen.blocks).map(|index| gen.block(index)).collect();
        let mut mir = template.clone();
        mir.blocks = blocks;
        let unoptimized = catch_unwind(AssertUnwindSafe(|| lower_mir_with(&mir, |_, _, _| {})));
        let optimized = catch_unwind(AssertUnwindSafe(|| lower_mir(&mir)));
        let (Ok(unoptimized), Ok(optimized)) = (unoptimized, optimized) else {
            panics += 1;
            continue;
        };
        // The optimizer cannot fail, so both modes fail at the same check.
        assert_eq!(
            optimized.as_ref().err(),
            unoptimized.as_ref().err(),
            "{:#?}",
            mir.blocks
        );
        match unoptimized {
            Ok(program) => {
                assert!(optimized.is_ok());
                ok += 1;
                if program.functions[0]
                    .code
                    .iter()
                    .any(|instr| matches!(instr, CsilInstr::JumpIfExact { .. }))
                {
                    guarded += 1;
                }
            }
            Err(error) if is_input_check(&error) => {
                *checks.entry(variant_name(&error)).or_insert(0u32) += 1;
            }
            Err(error) => {
                errors += 1;
                seen.insert(variant_name(&error));
            }
        }
    }
    eprintln!(
        "sweep: {ok} ok, {errors} errors {seen:?}, {panics} panics, {guarded} guarded, \
         input checks {checks:?}"
    );
    assert_eq!(panics, 0);
    assert!(
        ok > 400 && errors > 400 && guarded > 100,
        "{ok} {errors} {guarded}"
    );
    let expected: std::collections::BTreeSet<String> = [
        "MalformedLazyGuard",
        "NonConstValue",
        "StackMismatch",
        "UnbalancedBlock",
        "UnclosedLazyGuard",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(seen, expected, "not every error kind was reached");
    let fired: u32 = checks.values().sum();
    assert!(fired > 20, "{checks:?}");
}

// ---- the optimization stages on the fixture corpus ----

fn corpus_mirs() -> Vec<(std::path::PathBuf, MirBody)> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for dir in [
        "tests/compile-pass",
        "tests/compile-fail",
        "tests/regression",
        "benchmarks/workloads",
    ] {
        for entry in std::fs::read_dir(root.join(dir)).expect("fixture directory") {
            let path = entry.expect("fixture entry").path();
            if path.extension().is_some_and(|ext| ext == "pine") {
                files.push(path);
            }
        }
    }
    files.sort();
    let mut mirs = Vec::new();
    for path in files {
        let source = std::fs::read_to_string(&path).expect("fixture file");
        let parsed = pinewasm_parse::parse(&source);
        if pinewasm_span::has_errors(&parsed.diagnostics) {
            continue;
        }
        let analysis = pinewasm_semantics::analyze(&parsed.program);
        if pinewasm_span::has_errors(&analysis.diagnostics) {
            continue;
        }
        mirs.push((path, pinewasm_mir::lower(&analysis.hir)));
    }
    mirs
}

/// The stackified and patched code of a real body: the input of the first
/// optimization stage.
fn pass_inputs(mir: &MirBody) -> (Vec<CsilInstr>, Vec<Span>) {
    let mut ctx = stackify(&mir.blocks).expect("stackify");
    assert_eq!(
        apply_fixups(&mut ctx.code, &ctx.block_starts, &ctx.fixups),
        None
    );
    (ctx.code, ctx.source_map)
}

/// The flow-alias and jump-threading stages fire on the fixture programs
/// (their checkers run on every fixture body in `corpus_programs_validate`).
#[test]
fn corpus_flow_alias_and_jump_threading_fire() {
    let (mut aliased, mut erased_jumps) = (0usize, 0usize);
    for (_, mir) in corpus_mirs() {
        let (mut code, mut spans) = pass_inputs(&mir);
        let certs = optimize_stages(&mut code, &mut spans, &mir.metadata.series_slots);
        for cert in certs {
            match cert {
                StageCert::FlowAliases(rounds) => {
                    for (keep, _) in rounds {
                        aliased += keep.iter().filter(|kept| !**kept).count() / 2;
                    }
                }
                StageCert::Threads((keep, _)) => {
                    erased_jumps += keep.iter().filter(|kept| !**kept).count();
                }
                _ => {}
            }
        }
    }
    eprintln!("fixtures: {aliased} copies aliased, {erased_jumps} jumps erased");
    assert!(aliased > 100, "flow alias removed only {aliased} copies");
    assert!(
        erased_jumps > 100,
        "threading erased only {erased_jumps} jumps"
    );
}

/// `optimize_stages` is the pass sequence (each pass on the previous
/// pass's output), and each certificate is the analysis of its stage's
/// input.
#[test]
fn corpus_optimize_stages_is_the_pass_sequence() {
    let mut bodies = 0;
    for (path, mir) in corpus_mirs() {
        let (code0, spans0) = pass_inputs(&mir);
        let slots = &mir.metadata.series_slots;
        let (mut code, mut spans) = (code0.clone(), spans0.clone());
        let certs = optimize_stages(&mut code, &mut spans, slots);
        let (mut c, mut s) = (code0.clone(), spans0.clone());
        let dead = dead_constant_store_keep(&c, slots);
        elide_dead_constant_stores(&mut c, &mut s, slots);
        let single = single_use_slot_keep(&c, slots);
        coalesce_single_use_slots(&mut c, &mut s, slots);
        let (alias_keep, aliases) = entry_alias_plan(&c, slots);
        coalesce_entry_aliases(&mut c, &mut s, slots);
        let rounds = flow_alias::flow_alias_rounds(&mut c, &mut s, slots);
        let threads = jump_thread::jump_thread_plan(&c);
        jump_thread::thread_jumps(&mut c, &mut s);
        assert_eq!((&code, &spans), (&c, &s), "{}", path.display());
        assert_eq!(
            certs,
            vec![
                StageCert::Pairs(dead),
                StageCert::Pairs(single),
                StageCert::Aliases(alias_keep, aliases),
                StageCert::FlowAliases(rounds),
                StageCert::Threads(threads),
            ],
            "{}",
            path.display()
        );
        bodies += 1;
    }
    assert!(bodies >= 40, "only {bodies} fixture bodies");
}

// ---- exact errors propagated by the stackifier ----

/// The span every instruction under test carries.
const AT: u32 = 77;
/// The register every instruction under test defines (`CallTa` also `DST + 1`).
const DST: u32 = 50;
/// A register that is none of the operands, left on the stack below them.
const WRONG: u32 = 99;

/// Every instruction form that pops operands, with its operands in pop order.
/// MIR defines operands in evaluation order and the stack pops the last one
/// first, so the pop order is the reverse of the evaluation order.
#[allow(clippy::too_many_lines)]
fn popping_instrs() -> Vec<(MirInstr, Vec<u32>)> {
    let span = span(AT);
    let dst = v(DST);
    let colors = vec![(PlotColorRole::Color, v(11)), (PlotColorRole::Color, v(12))];
    vec![
        (
            MirInstr::ReadBuiltinSeriesDynamic {
                dst,
                source: BuiltinSeries::High,
                offset: v(10),
                span,
            },
            vec![10],
        ),
        (
            MirInstr::ReadUserSeriesDynamic {
                dst,
                slot: SeriesSlot(0),
                offset: v(10),
                span,
            },
            vec![10],
        ),
        (
            MirInstr::StoreUserSeriesCurrent {
                slot: SeriesSlot(0),
                value: v(10),
                span,
            },
            vec![10],
        ),
        (
            MirInstr::Unary {
                dst,
                op: UnOp::Neg,
                operand: v(10),
                is_int: true,
                span,
            },
            vec![10],
        ),
        (
            MirInstr::Binary {
                dst,
                op: BinOp::Add,
                lhs: v(10),
                rhs: v(11),
                is_int: true,
                is_string: false,
                span,
            },
            vec![11, 10],
        ),
        (
            MirInstr::IntToFloat {
                dst,
                operand: v(10),
                span,
            },
            vec![10],
        ),
        (
            MirInstr::Select {
                dst,
                cond: v(10),
                lhs: v(11),
                rhs: v(12),
                span,
            },
            vec![12, 11, 10],
        ),
        (
            MirInstr::CallPure {
                dst,
                func: PureFunc::Na,
                args: vec![v(10), v(11)],
                span,
            },
            vec![11, 10],
        ),
        (
            MirInstr::BuildFootprintRequest {
                dst,
                ticks_per_row: v(10),
                va_percent: v(11),
                imbalance_percent: v(12),
                span,
            },
            vec![12, 11, 10],
        ),
        (
            MirInstr::CallPivotPointLevels {
                dst,
                args: vec![v(10), v(11)],
                span,
            },
            vec![11, 10],
        ),
        (
            MirInstr::CallCollection {
                dst,
                func: CollectionFunc::ArrayNewFloat,
                args: vec![v(10), v(11)],
                span,
            },
            vec![11, 10],
        ),
        (
            MirInstr::CallTa {
                dsts: vec![dst, v(DST + 1)],
                state: 0,
                args: vec![v(10), v(11)],
                span,
            },
            vec![11, 10],
        ),
        (
            MirInstr::NewObject {
                dst,
                type_id: 0,
                fields: vec![v(10), v(11)],
                span,
            },
            vec![11, 10],
        ),
        (
            MirInstr::CopyObject {
                dst,
                type_id: 0,
                obj: v(10),
                span,
            },
            vec![10],
        ),
        (
            MirInstr::GetField {
                dst,
                obj: v(10),
                field_idx: 1,
                span,
            },
            vec![10],
        ),
        (
            MirInstr::FootprintRowByPrice {
                dst,
                footprint: v(10),
                price: v(11),
                span,
            },
            vec![11, 10],
        ),
        (
            MirInstr::SetField {
                obj: v(10),
                field_idx: 0,
                value: v(11),
                span,
            },
            vec![11, 10],
        ),
        (
            MirInstr::RegisterDrawing {
                dst,
                kind: DrawKind::Label,
                obj: v(10),
                span,
            },
            vec![10],
        ),
        (
            MirInstr::DeleteDrawing {
                dst,
                kind: DrawKind::Line,
                id: v(10),
                span,
            },
            vec![10],
        ),
        (
            MirInstr::SetCell {
                dst,
                obj: v(10),
                column: v(11),
                row: v(12),
                attrs: vec![CellAttr::Text; 2],
                values: vec![v(13), v(14)],
                span,
            },
            vec![14, 13, 12, 11, 10],
        ),
        (
            MirInstr::ClearCells {
                dst,
                obj: v(10),
                start_column: v(11),
                start_row: v(12),
                end_column: v(13),
                end_row: v(14),
                span,
            },
            vec![14, 13, 12, 11, 10],
        ),
        (
            MirInstr::MergeCells {
                dst,
                obj: v(10),
                start_column: v(11),
                start_row: v(12),
                end_column: v(13),
                end_row: v(14),
                span,
            },
            vec![14, 13, 12, 11, 10],
        ),
        (
            MirInstr::Plot {
                plot_slot: PlotSlot(0),
                value: v(10),
                colors: colors.clone(),
                span,
            },
            vec![12, 11, 10],
        ),
        (
            MirInstr::Visual {
                visual_slot: VisualSlot(0),
                colors: colors.clone(),
                span,
            },
            vec![12, 11],
        ),
        (
            MirInstr::Fill {
                fill_slot: FillSlot(0),
                colors,
                span,
            },
            vec![12, 11],
        ),
        (
            MirInstr::RuntimeError {
                message: v(10),
                span,
            },
            vec![10],
        ),
        (
            MirInstr::Log {
                level: LogLevel::Warning,
                operands: vec![v(10), v(11)],
                span,
            },
            vec![11, 10],
        ),
        (
            MirInstr::Alert {
                message: v(10),
                freq: v(11),
                span,
            },
            vec![11, 10],
        ),
        (
            MirInstr::AlertCondition {
                condition: v(10),
                title: v(11),
                message: v(12),
                span,
            },
            vec![12, 11, 10],
        ),
        (
            MirInstr::Order {
                kind: OrderKind::Entry,
                operands: vec![v(10), v(11)],
                span,
            },
            vec![11, 10],
        ),
        (MirInstr::Discard { value: v(10), span }, vec![10]),
    ]
}

/// One block: constants for `stack` (bottom first), then `instr`, then a
/// return.
fn single_block(stack: &[u32], instr: MirInstr) -> MirBody {
    let mut instrs: Vec<MirInstr> = stack
        .iter()
        .map(|&id| konst(id, Value::Int(i64::from(id))))
        .collect();
    instrs.push(instr);
    body(vec![block(
        0,
        instrs,
        Terminator::Return { span: span(98) },
    )])
}

/// Lower in both modes; they must agree, and the error is returned.
fn lower_error(mir: &MirBody) -> LowerError {
    let unoptimized = lower_mir_with(mir, |_, _, _| {}).expect_err("lowering must fail");
    assert_eq!(lower_mir(mir).err().as_ref(), Some(&unoptimized));
    unoptimized
}

/// For each operand of each popping instruction: with exactly the operands
/// popped before it on the stack, its pop finds an empty stack; with an
/// unrelated register below them, its pop finds that register. Either way
/// the error names the operand and the instruction's span.
#[test]
fn every_operand_pop_propagates_its_stack_mismatch() {
    let mut cases = 0;
    for (instr, pops) in popping_instrs() {
        for failing in 0..pops.len() {
            // Bottom to top: the operands that pop before `failing`, in push
            // order (the first one popped is on top).
            let before: Vec<u32> = pops[..failing].iter().rev().copied().collect();
            let expected = pops[failing];

            let mir = single_block(&before, instr.clone());
            assert_eq!(
                lower_error(&mir),
                LowerError::StackMismatch(span(AT), expected, None),
                "{instr:?}, operand {failing}"
            );

            let mut with_wrong = vec![WRONG];
            with_wrong.extend(&before);
            let mir = single_block(&with_wrong, instr.clone());
            assert_eq!(
                lower_error(&mir),
                LowerError::StackMismatch(span(AT), expected, Some(WRONG)),
                "{instr:?}, operand {failing}"
            );
            cases += 1;
        }
    }
    assert_eq!(cases, 64);
}

/// With every operand present, each popping instruction lowers: the table's
/// pop orders are the ones the stackifier uses, not merely failing ones.
#[test]
fn every_popping_instruction_lowers_with_its_operands_in_order() {
    for (instr, pops) in popping_instrs() {
        let stack: Vec<u32> = pops.iter().rev().copied().collect();
        let mut instrs: Vec<MirInstr> = stack
            .iter()
            .map(|&id| konst(id, Value::Int(i64::from(id))))
            .collect();
        instrs.push(instr.clone());
        // Discard whatever the instruction defines, so the return balances.
        match &instr {
            MirInstr::CallTa { dsts, .. } => {
                for dst in dsts.iter().rev() {
                    instrs.push(MirInstr::Discard {
                        value: *dst,
                        span: span(97),
                    });
                }
            }
            MirInstr::StoreUserSeriesCurrent { .. }
            | MirInstr::SetField { .. }
            | MirInstr::Plot { .. }
            | MirInstr::Visual { .. }
            | MirInstr::Fill { .. }
            | MirInstr::RuntimeError { .. }
            | MirInstr::Log { .. }
            | MirInstr::Alert { .. }
            | MirInstr::AlertCondition { .. }
            | MirInstr::Order { .. }
            | MirInstr::Discard { .. } => {}
            _ => instrs.push(MirInstr::Discard {
                value: v(DST),
                span: span(97),
            }),
        }
        let mir = body(vec![block(
            0,
            instrs,
            Terminator::Return { span: span(98) },
        )]);
        lower_mir_with(&mir, |_, _, _| {})
            .unwrap_or_else(|error| panic!("{instr:?} with operands {stack:?}: {error}"));
    }
}

/// A lazy guard over a register the stack does not hold: the guard's first
/// pop reports it. (Its second pop follows a push of the same register and
/// cannot fail.)
#[test]
fn lazy_guard_operand_pop_propagates_its_stack_mismatch() {
    let guard = MirInstr::LazyBoolGuard {
        op: BinOp::Or,
        lhs: v(10),
        span: span(AT),
    };
    assert_eq!(
        lower_error(&single_block(&[], guard.clone())),
        LowerError::StackMismatch(span(AT), 10, None)
    );
    assert_eq!(
        lower_error(&single_block(&[WRONG], guard)),
        LowerError::StackMismatch(span(AT), 10, Some(WRONG))
    );
}

/// A branch condition the stack does not hold: the terminator's pop reports
/// the condition register at the terminator's span.
#[test]
fn branch_condition_pop_propagates_its_stack_mismatch() {
    let branch = |cond: u32| Terminator::Branch {
        cond: v(cond),
        then_block: BlockId(1),
        else_block: BlockId(1),
        span: span(AT),
    };
    let ret = Terminator::Return { span: span(98) };
    let mir = body(vec![
        block(0, Vec::new(), branch(3)),
        block(1, Vec::new(), ret.clone()),
    ]);
    assert_eq!(
        lower_error(&mir),
        LowerError::StackMismatch(span(AT), 3, None)
    );
    let mir = body(vec![
        block(0, vec![konst(4, Value::Bool(true))], branch(3)),
        block(1, Vec::new(), ret),
    ]);
    assert_eq!(
        lower_error(&mir),
        LowerError::StackMismatch(span(AT), 3, Some(4))
    );
}

/// The first target of a two-way terminator out of range: the check runs
/// before the second target's and reports the first.
#[test]
fn first_branch_target_out_of_range_is_reported() {
    let ret = Terminator::Return { span: span(98) };
    let branch = Terminator::Branch {
        cond: v(0),
        then_block: BlockId(9),
        else_block: BlockId(1),
        span: span(AT),
    };
    let mir = body(vec![
        block(0, vec![konst(0, Value::Bool(true))], branch),
        block(1, Vec::new(), ret.clone()),
    ]);
    assert_eq!(
        lower_error(&mir),
        LowerError::BranchTargetOutOfRange(span(AT), 9)
    );
    let written = Terminator::BranchIfSlotWritten {
        slot: SeriesSlot(0),
        written_block: BlockId(9),
        unwritten_block: BlockId(1),
        span: span(AT),
    };
    let mir = body(vec![
        block(0, Vec::new(), written),
        block(1, Vec::new(), ret),
    ]);
    assert_eq!(
        lower_error(&mir),
        LowerError::BranchTargetOutOfRange(span(AT), 9)
    );
}

/// Which successor of a two-way terminator disagrees with an earlier
/// predecessor of block b2.
#[derive(Clone, Copy)]
enum Edge {
    /// The first successor (`then_block` / `written_block`).
    First,
    /// The second successor (`else_block` / `unwritten_block`).
    Second,
}

/// `b0` leaves `stack` on the operand stack (and, when `guarded`, a lazy
/// guard open over v0) and branches to b1 and b2; b1 rebuilds the stack
/// without the guard (or empties it) and then branches to b2 and b3, with b2
/// on `edge`. `slot_branch` picks `BranchIfSlotWritten` for b1's terminator.
fn merge_body(guarded: bool, edge: Edge, slot_branch: bool) -> MirBody {
    let mut b0 = vec![konst(0, Value::Bool(true))];
    if guarded {
        b0.push(MirInstr::LazyBoolGuard {
            op: BinOp::And,
            lhs: v(0),
            span: span(0),
        });
    }
    b0.push(konst(1, Value::Bool(true)));
    let b0 = block(
        0,
        b0,
        Terminator::Branch {
            cond: v(1),
            then_block: BlockId(1),
            else_block: BlockId(2),
            span: span(90),
        },
    );
    // b1 starts with [v0] (and the guard, when `guarded`).
    let mut b1 = Vec::new();
    if guarded {
        // Close the guard, then rebuild a stack equal to b2's entry stack
        // [v0] with no guard open.
        b1.push(konst(2, Value::Bool(false)));
        b1.push(MirInstr::Binary {
            dst: v(3),
            op: BinOp::And,
            lhs: v(0),
            rhs: v(2),
            is_int: false,
            is_string: false,
            span: span(3),
        });
        b1.push(MirInstr::Discard {
            value: v(3),
            span: span(4),
        });
        b1.push(konst(0, Value::Bool(true)));
    } else {
        // Leave an empty stack, unlike b2's entry stack [v0].
        b1.push(MirInstr::Discard {
            value: v(0),
            span: span(4),
        });
    }
    let (first, second) = match edge {
        Edge::First => (BlockId(2), BlockId(3)),
        Edge::Second => (BlockId(3), BlockId(2)),
    };
    let terminator = if slot_branch {
        Terminator::BranchIfSlotWritten {
            slot: SeriesSlot(0),
            written_block: first,
            unwritten_block: second,
            span: span(91),
        }
    } else {
        b1.push(konst(5, Value::Bool(true)));
        Terminator::Branch {
            cond: v(5),
            then_block: first,
            else_block: second,
            span: span(91),
        }
    };
    let b1 = block(1, b1, terminator);
    let ret = |at| Terminator::Return { span: span(at) };
    body(vec![
        b0,
        b1,
        block(2, Vec::new(), ret(92)),
        block(3, Vec::new(), ret(93)),
    ])
}

/// A second predecessor of b2 delivering a different operand stack, or the
/// same stack with a different set of open guards, through either successor
/// of either two-way terminator: the merge error names b2.
#[test]
fn every_two_way_edge_propagates_its_merge_mismatch() {
    for slot_branch in [false, true] {
        for edge in [Edge::First, Edge::Second] {
            assert_eq!(
                lower_error(&merge_body(false, edge, slot_branch)),
                LowerError::StackMergeMismatch(2)
            );
            assert_eq!(
                lower_error(&merge_body(true, edge, slot_branch)),
                LowerError::GuardMergeMismatch(2)
            );
        }
    }
}

/// A return reached with a lazy guard still open fails at that return and
/// counts only the guards open there, before later blocks are lowered: b0
/// returns with one guard open, and the dead block b1 would leave two more
/// unpatched jumps (three in the whole body).
#[test]
fn return_with_open_guard_reports_the_guards_open_there() {
    let open_and_drop = |register: u32, op| {
        vec![
            konst(register, Value::Bool(true)),
            MirInstr::LazyBoolGuard {
                op,
                lhs: v(register),
                span: span(register),
            },
            MirInstr::Discard {
                value: v(register),
                span: span(register),
            },
        ]
    };
    let mut b1 = open_and_drop(1, BinOp::And);
    b1.extend(open_and_drop(2, BinOp::Or));
    let mir = body(vec![
        block(
            0,
            open_and_drop(0, BinOp::Or),
            Terminator::Return { span: span(98) },
        ),
        block(1, b1, Terminator::Return { span: span(99) }),
    ]);
    assert_eq!(lower_error(&mir), LowerError::UnclosedLazyGuard(1));
}
