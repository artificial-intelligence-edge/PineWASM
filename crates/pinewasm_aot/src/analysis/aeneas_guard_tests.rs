//! Unit tests for the integer-minimum range pass, producer gate, and
//! guard-site collector.

use super::{
    arith_fact, can_produce_valid_i64_min, guard_bounds, int_fact_step, integer_min_ambiguity,
    integer_min_ambiguity_with_fields, IntArith, IntFact, IntInputBoundary, IntOp, VTy,
};
use pinewasm_csil::{CsilInstr, CsilProgram, InputConstraints};
use pinewasm_hir::{BuiltinSeries, InputKind, InputValue, PureFunc, TradeAccessor};
use std::collections::{BTreeMap, BTreeSet};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

const INTERESTING: [i64; 14] = [
    i64::MIN,
    i64::MIN + 1,
    i64::MIN + 2,
    -4_611_686_018_427_387_904,
    -3_037_000_500,
    -2,
    -1,
    0,
    1,
    2,
    3_037_000_500,
    4_611_686_018_427_387_904,
    i64::MAX - 1,
    i64::MAX,
];

fn any_i64(rng: &mut Rng) -> i64 {
    if rng.below(3) == 0 {
        rng.next() as i64
    } else {
        INTERESTING[rng.below(INTERESTING.len() as u64) as usize]
    }
}

const SOURCES: [BuiltinSeries; 13] = [
    BuiltinSeries::BarIndex,
    BuiltinSeries::LastBarIndex,
    BuiltinSeries::DayOfWeek,
    BuiltinSeries::DayOfMonth,
    BuiltinSeries::Month,
    BuiltinSeries::Year,
    BuiltinSeries::Hour,
    BuiltinSeries::Minute,
    BuiltinSeries::Second,
    BuiltinSeries::WeekOfYear,
    BuiltinSeries::Close,
    BuiltinSeries::Time,
    BuiltinSeries::Volume,
];

fn any_instr(rng: &mut Rng, allow_jump: bool) -> CsilInstr {
    let source = SOURCES[rng.below(SOURCES.len() as u64) as usize];
    match rng.below(if allow_jump { 25 } else { 24 }) {
        0 => CsilInstr::PushNa,
        1..=3 => CsilInstr::PushI64(any_i64(rng)),
        4 => CsilInstr::ReadBuiltin { source, offset: 0 },
        5 => CsilInstr::ReadBuiltinDynamic { source },
        6 => CsilInstr::Dup,
        7 => CsilInstr::Pop,
        8 => CsilInstr::Select,
        9 => CsilInstr::CallPure {
            func: PureFunc::StrLength,
            argc: 1,
        },
        10 => CsilInstr::CallPure {
            func: PureFunc::StrPos,
            argc: 2,
        },
        11 => CsilInstr::CallCollection {
            func: pinewasm_hir::CollectionFunc::ArraySize,
            argc: 1,
        },
        12 | 13 => CsilInstr::IntAdd,
        14 | 15 => CsilInstr::IntSub,
        16 | 17 => CsilInstr::IntMul,
        18 => CsilInstr::IntNeg,
        19 => CsilInstr::IntDiv,
        20 => CsilInstr::IntRem,
        21 => CsilInstr::PushBool(true),
        22 => CsilInstr::CallTa {
            state: rng.below(3) as u32,
        },
        23 => CsilInstr::CmpGt,
        _ => CsilInstr::Jump { target: 0 },
    }
}

fn any_tys(rng: &mut Rng, instr: &CsilInstr) -> Vec<VTy> {
    let natural = match instr {
        CsilInstr::PushBool(_) | CsilInstr::CmpGt => VTy::Bool3,
        CsilInstr::ReadBuiltin {
            source: BuiltinSeries::Close | BuiltinSeries::Volume,
            ..
        } => VTy::F64,
        _ => VTy::I64,
    };
    let len = match rng.below(8) {
        0 => 0,
        1 => 2,
        _ => 1,
    };
    (0..len)
        .map(|_| match rng.below(6) {
            0 => VTy::F64,
            1 => VTy::Bool3,
            _ => natural,
        })
        .collect()
}

fn base_program() -> CsilProgram {
    let result = pinewasm_compiler::compile(
        "indicator('guard')\nplot(close)\n",
        pinewasm_compiler::CompileOptions::default(),
    );
    result.program.expect("fixture compiles")
}

/// Kernel boundary pins for the integer-guard cases.
#[test]
fn arith_fact_boundaries() {
    let lit = |v: i64| IntFact::Range(v, v);
    // (MIN + 1) + (-1) = MIN: rejected.
    assert_eq!(arith_fact(IntArith::Add, lit(i64::MIN + 1), lit(-1)), None);
    // (MIN + 1) - 1 = MIN: rejected.
    assert_eq!(arith_fact(IntArith::Sub, lit(i64::MIN + 1), lit(1)), None);
    // -2^62 * 2 = MIN: rejected.
    assert_eq!(arith_fact(IntArith::Mul, lit(-(1 << 62)), lit(2)), None);
    // (MIN + 1) * 2 overflows everywhere: na only.
    assert_eq!(
        arith_fact(IntArith::Mul, lit(i64::MIN + 1), lit(2)),
        Some(IntFact::NaOnly)
    );
    // MAX + 1 overflows everywhere: na only.
    assert_eq!(
        arith_fact(IntArith::Add, lit(i64::MAX), lit(1)),
        Some(IntFact::NaOnly)
    );
    // [MAX - 1, MAX] + 1 is finite [MAX, MAX].
    assert_eq!(
        arith_fact(
            IntArith::Add,
            IntFact::Range(i64::MAX - 1, i64::MAX),
            lit(1)
        ),
        Some(IntFact::Range(i64::MAX, i64::MAX))
    );
    // (MIN + 2) + (-1) = MIN + 1: admitted.
    assert_eq!(
        arith_fact(IntArith::Add, lit(i64::MIN + 2), lit(-1)),
        Some(lit(i64::MIN + 1))
    );
    // na absorbs; unknown operands reject.
    assert_eq!(
        arith_fact(IntArith::Add, IntFact::NaOnly, IntFact::Unknown),
        Some(IntFact::NaOnly)
    );
    assert_eq!(arith_fact(IntArith::Add, IntFact::Unknown, lit(1)), None);
    // Straddling interval below MIN is caught by the first test.
    assert_eq!(
        guard_bounds(i128::from(i64::MIN) - 5, i128::from(i64::MIN) + 5),
        None
    );
}

/// Kernel stack discipline: underflow fails closed; `Other` pushes one
/// type-derived fact per result.
#[test]
fn int_fact_step_stack_discipline() {
    let mut stack = vec![];
    assert!(int_fact_step(
        &mut stack,
        IntOp::Arith(IntArith::Add),
        2,
        1,
        &[VTy::I64]
    ));
    let mut stack = vec![IntFact::Range(1, 2), IntFact::Range(3, 4)];
    assert!(!int_fact_step(
        &mut stack,
        IntOp::Arith(IntArith::Sub),
        2,
        1,
        &[VTy::I64]
    ));
    assert_eq!(stack, vec![IntFact::Range(-3, -1)]);
    assert!(!int_fact_step(
        &mut stack,
        IntOp::Other,
        0,
        2,
        &[VTy::I64, VTy::F64]
    ));
    assert_eq!(
        stack,
        vec![IntFact::Range(-3, -1), IntFact::Unknown, IntFact::NonInt]
    );
}

/// Block-local arithmetic: `bar_index + 1` inside a branch is admitted, but an
/// operand inherited across a jump target is still `Unknown` and refused.
#[test]
fn block_local_arithmetic_admits_in_block_operands_only() {
    use CsilInstr as I;
    let mut program = base_program();
    let i64_result = vec![VTy::I64];
    let none = Vec::new();
    program.functions[0].code = vec![
        I::PushBool(true),
        I::JumpIfFalse { target: 6 },
        I::ReadBuiltin {
            source: BuiltinSeries::BarIndex,
            offset: 0,
        },
        I::PushI64(1),
        I::IntAdd,
        I::Pop,
        I::Return,
    ];
    let results = vec![
        vec![VTy::Bool3],
        none.clone(),
        i64_result.clone(),
        i64_result.clone(),
        i64_result.clone(),
        none.clone(),
        none.clone(),
    ];
    assert_eq!(
        integer_min_ambiguity(
            &program,
            &results,
            super::IntInputBoundary::HostConstraints,
            None,
        ),
        None
    );

    // The left operand is produced before the jump target at pc 3, so the
    // add at pc 4 sees an inherited, unknown operand.
    program.functions[0].code = vec![
        I::ReadBuiltin {
            source: BuiltinSeries::BarIndex,
            offset: 0,
        },
        I::PushBool(true),
        I::JumpIfFalse { target: 3 },
        I::PushI64(1),
        I::IntAdd,
        I::Pop,
        I::Return,
    ];
    let results = vec![
        i64_result.clone(),
        vec![VTy::Bool3],
        none.clone(),
        i64_result.clone(),
        i64_result,
        none.clone(),
        none,
    ];
    assert_eq!(
        integer_min_ambiguity(
            &program,
            &results,
            super::IntInputBoundary::HostConstraints,
            None,
        ),
        Some(4)
    );
}

fn assert_with_fields(
    program: &CsilProgram,
    results: &[Vec<VTy>],
    fields: &BTreeMap<usize, IntFact>,
    identities: &BTreeSet<usize>,
    expected: Option<usize>,
) {
    let inputs = IntInputBoundary::HostConstraints;
    let new = integer_min_ambiguity_with_fields(program, results, inputs, None, fields, identities);
    assert_eq!(new, expected);
}

#[test]
fn split_pass_preserves_producer_precedence_over_earlier_bad_effect() {
    let mut program = base_program();
    program.functions[0].code = vec![
        CsilInstr::CallTa { state: u32::MAX },
        CsilInstr::PushI64(i64::MIN),
    ];
    assert!(program.functions[0].code[0]
        .resolve_stack_effect(&program.ta_states)
        .is_err());
    assert_with_fields(
        &program,
        &[vec![VTy::Bool3], vec![VTy::I64]],
        &BTreeMap::new(),
        &BTreeSet::new(),
        Some(1),
    );
}

#[test]
fn split_pass_preserves_first_range_failure() {
    let mut program = base_program();
    program.functions[0].code = vec![
        CsilInstr::CallTa { state: u32::MAX },
        CsilInstr::CallTa {
            state: u32::MAX - 1,
        },
    ];
    assert_with_fields(
        &program,
        &[vec![VTy::Bool3], vec![VTy::Bool3]],
        &BTreeMap::new(),
        &BTreeSet::new(),
        Some(0),
    );
}

#[test]
fn split_pass_preserves_shorter_result_type_vectors() {
    let mut program = base_program();
    program.functions[0].code = vec![CsilInstr::PushI64(i64::MIN), CsilInstr::Return];
    assert_with_fields(&program, &[], &BTreeMap::new(), &BTreeSet::new(), None);
}

#[test]
fn split_pass_preserves_field_and_identity_precedence() {
    let mut program = base_program();
    program.functions[0].code = vec![
        CsilInstr::PushI64(i64::MIN),
        CsilInstr::Pop,
        CsilInstr::Return,
    ];
    let results = [vec![VTy::I64], Vec::new(), Vec::new()];
    let mut fields = BTreeMap::new();
    fields.insert(0, IntFact::Range(5, 9));
    assert_with_fields(&program, &results, &fields, &BTreeSet::new(), None);
    fields.insert(0, IntFact::NaOnly);
    assert_with_fields(&program, &results, &fields, &BTreeSet::new(), None);

    program.functions[0].code = vec![
        CsilInstr::PushI64(7),
        CsilInstr::CallPure {
            func: PureFunc::MathRound,
            argc: 1,
        },
        CsilInstr::PushI64(1),
        CsilInstr::IntAdd,
        CsilInstr::Return,
    ];
    let results = [
        vec![VTy::I64],
        vec![VTy::I64],
        vec![VTy::I64],
        vec![VTy::I64],
        Vec::new(),
    ];
    assert_with_fields(
        &program,
        &results,
        &BTreeMap::new(),
        &BTreeSet::from([1]),
        None,
    );

    program.functions[0].code = vec![
        CsilInstr::PushI64(7),
        CsilInstr::CallPure {
            func: PureFunc::MathMin,
            argc: 2,
        },
    ];
    assert_with_fields(
        &program,
        &[vec![VTy::I64], vec![VTy::I64]],
        &BTreeMap::new(),
        &BTreeSet::from([1]),
        Some(1),
    );
}

#[test]
fn split_pass_preserves_invalid_target_and_empty_code() {
    let mut program = base_program();
    program.functions[0].code = vec![CsilInstr::Jump { target: u32::MAX }, CsilInstr::Return];
    assert_with_fields(&program, &[], &BTreeMap::new(), &BTreeSet::new(), None);
    program.functions[0].code.clear();
    assert_with_fields(&program, &[], &BTreeMap::new(), &BTreeSet::new(), None);
}

fn assert_producer_gate(
    program: &CsilProgram,
    instr: &CsilInstr,
    boundary: IntInputBoundary,
    expected: bool,
) {
    assert_producer_gate_at_pc(program, 0, instr, boundary, expected);
}

fn assert_producer_gate_at_pc(
    program: &CsilProgram,
    pc: usize,
    instr: &CsilInstr,
    boundary: IntInputBoundary,
    expected: bool,
) {
    let result_types = [VTy::I64];
    let new = can_produce_valid_i64_min(program, pc, instr, &result_types, boundary, None);
    assert_eq!(new, expected);
}

#[test]
fn producer_gate_preserves_input_search_and_constraint_semantics() {
    let compiled = pinewasm_compiler::compile(
        "indicator(\"input sentinel gate\")\nx = input.int(0)\nplot(x)\n",
        pinewasm_compiler::CompileOptions::default(),
    );
    let mut program = compiled.program.expect("input fixture compiles");
    let mut first = program.inputs[0].clone();
    first.id = 17;
    first.kind = InputKind::Int;
    first.defval = InputValue::Int(0);
    first.constraints = InputConstraints::default();
    let mut second = first.clone();
    second.constraints.options = vec![InputValue::Int(1)];
    // `iter().find()` chooses the first duplicate id; the second declaration
    // would exclude MIN if the search accidentally chose the last match.
    program.inputs = vec![first, second];
    let instr = CsilInstr::ReadInput { input: 17 };
    assert_producer_gate(&program, &instr, IntInputBoundary::HostConstraints, true);

    program.inputs.truncate(1);
    program.inputs[0].constraints.options.clear();
    assert_producer_gate(&program, &instr, IntInputBoundary::HostConstraints, true);
    program.inputs[0].constraints.options = vec![InputValue::Int(i64::MIN), InputValue::Int(1)];
    assert_producer_gate(&program, &instr, IntInputBoundary::HostConstraints, true);
    program.inputs[0].constraints.options = vec![InputValue::Int(0), InputValue::Int(1)];
    assert_producer_gate(&program, &instr, IntInputBoundary::HostConstraints, false);

    program.inputs[0].constraints.options.clear();
    program.inputs[0].constraints.min = Some(InputValue::Int(i64::MIN + 1));
    assert_producer_gate(&program, &instr, IntInputBoundary::HostConstraints, false);

    program.inputs[0].constraints.min = None;
    program.inputs[0].defval = InputValue::Int(0);
    assert_producer_gate(&program, &instr, IntInputBoundary::RejectsSentinel, false);
    program.inputs[0].defval = InputValue::Int(i64::MIN);
    assert_producer_gate(&program, &instr, IntInputBoundary::RejectsSentinel, true);

    program.inputs.clear();
    assert_producer_gate(&program, &instr, IntInputBoundary::HostConstraints, true);
}

#[test]
fn producer_gate_explicit_match_branches() {
    let mut program = base_program();
    let round = CsilInstr::CallPure {
        func: PureFunc::MathRound,
        argc: 1,
    };
    program.functions[0].code = vec![CsilInstr::PineIntDiv, round.clone()];
    assert_producer_gate_at_pc(
        &program,
        1,
        &round,
        IntInputBoundary::HostConstraints,
        false,
    );
    program.functions[0].code = vec![round.clone()];
    assert_producer_gate(&program, &round, IntInputBoundary::HostConstraints, true);

    for (accessor, expected) in [
        (TradeAccessor::EntryBarIndex, false),
        (TradeAccessor::ExitBarIndex, false),
        (TradeAccessor::EntryTime, true),
        (TradeAccessor::EntryPrice, true),
    ] {
        assert_producer_gate(
            &program,
            &CsilInstr::CallPure {
                func: PureFunc::StrategyOpenTrade(accessor),
                argc: 0,
            },
            IntInputBoundary::HostConstraints,
            expected,
        );
    }

    assert_producer_gate(
        &program,
        &CsilInstr::ReadBuiltin {
            source: BuiltinSeries::BarIndex,
            offset: 0,
        },
        IntInputBoundary::HostConstraints,
        false,
    );
    assert_producer_gate(
        &program,
        &CsilInstr::ReadBuiltin {
            source: BuiltinSeries::Close,
            offset: 0,
        },
        IntInputBoundary::HostConstraints,
        true,
    );
    assert_producer_gate(
        &program,
        &CsilInstr::CallTa { state: u32::MAX },
        IntInputBoundary::HostConstraints,
        true,
    );

    let highest = pinewasm_compiler::compile(
        "indicator(\"highest bars gate\")\nx = ta.highestbars(close, 3)\nplot(x)\n",
        pinewasm_compiler::CompileOptions::default(),
    )
    .program
    .expect("highestbars fixture compiles");
    assert_eq!(highest.ta_states.len(), 1);
    assert_producer_gate(
        &highest,
        &CsilInstr::CallTa { state: 0 },
        IntInputBoundary::HostConstraints,
        false,
    );

    let ema = pinewasm_compiler::compile(
        "indicator(\"EMA gate\")\nx = ta.ema(close, 3)\nplot(x)\n",
        pinewasm_compiler::CompileOptions::default(),
    )
    .program
    .expect("EMA fixture compiles");
    assert_eq!(ema.ta_states.len(), 1);
    assert_producer_gate(
        &ema,
        &CsilInstr::CallTa { state: 0 },
        IntInputBoundary::HostConstraints,
        true,
    );
}

/// Field reads are admitted like slot reads (every stored integer passed the
/// producer gate at its `NewObject`/`SetField` operand), while collection
/// element reads stay refused unless the native heap plan owns the site.
#[test]
fn field_reads_are_admitted_but_host_collection_reads_are_not() {
    let program = base_program();
    let int_result = [VTy::I64];
    let boundary = super::IntInputBoundary::HostConstraints;
    assert!(!can_produce_valid_i64_min(
        &program,
        0,
        &CsilInstr::GetField { field_idx: 0 },
        &int_result,
        boundary,
        None,
    ));
    for func in [
        pinewasm_hir::CollectionFunc::ArrayGet,
        pinewasm_hir::CollectionFunc::ArrayPush,
        pinewasm_hir::CollectionFunc::MapGet,
        pinewasm_hir::CollectionFunc::MatrixGet,
    ] {
        assert!(can_produce_valid_i64_min(
            &program,
            0,
            &CsilInstr::CallCollection { func, argc: 2 },
            &int_result,
            boundary,
            None,
        ));
    }
}

#[test]
fn last_bar_index_present_domain_excludes_empty_run_value() {
    for instr in [
        CsilInstr::ReadBuiltin {
            source: BuiltinSeries::LastBarIndex,
            offset: 0,
        },
        CsilInstr::ReadBuiltinDynamic {
            source: BuiltinSeries::LastBarIndex,
        },
    ] {
        assert_eq!(super::int_op(&instr), IntOp::PushRange(0, u32::MAX as i64));
    }
    assert_eq!(
        arith_fact(
            IntArith::Sub,
            IntFact::Range(0, u32::MAX as i64),
            IntFact::Range(i64::MAX, i64::MAX)
        ),
        Some(IntFact::Range(-i64::MAX, u32::MAX as i64 - i64::MAX))
    );
}

/// The guard-site collector checked against the refusing pass
/// (`integer_min_ambiguity`) as the verdict: on random programs, a program the pass clears has no guard; a
/// site the pass reports is either guarded or keeps the refusal; and an
/// arithmetic guard sits only on a checked add, subtract or multiply.
#[test]
fn guard_sites_cover_every_reported_ambiguity() {
    use super::{integer_min_guard_sites, IntMinGuard};

    let mut program = base_program();
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    let (mut cleared, mut guarded, mut refused) = (0, 0, 0);
    for case in 0..60_000 {
        let len = 1 + rng.below(12) as usize;
        let allow_jump = case % 4 == 0;
        let code: Vec<CsilInstr> = (0..len).map(|_| any_instr(&mut rng, allow_jump)).collect();
        let results: Vec<Vec<VTy>> = code.iter().map(|i| any_tys(&mut rng, i)).collect();
        let operands: Vec<Vec<VTy>> = code.iter().map(|_| vec![VTy::F64]).collect();
        program.functions[0].code = code;
        let boundary = super::IntInputBoundary::HostConstraints;
        let reported = integer_min_ambiguity(&program, &results, boundary, None);
        let sites = integer_min_guard_sites(
            &program,
            &operands,
            &results,
            &[],
            boundary,
            None,
            &BTreeMap::new(),
            &BTreeSet::new(),
        );
        match (reported, sites) {
            (None, sites) => {
                assert_eq!(sites, Ok(BTreeMap::new()), "case {case}");
                cleared += 1;
            }
            (Some(pc), Ok(guards)) => {
                assert!(guards.contains_key(&pc), "case {case}: {pc} unguarded");
                for (&site, guard) in &guards {
                    let instr = &program.functions[0].code[site];
                    assert_eq!(
                        *guard == IntMinGuard::Arith,
                        matches!(
                            instr,
                            CsilInstr::IntAdd | CsilInstr::IntSub | CsilInstr::IntMul
                        ),
                        "case {case}: {guard:?} on {instr:?}"
                    );
                }
                guarded += 1;
            }
            (Some(_), Err(_)) => refused += 1,
        }
    }
    assert!(
        cleared > 1_000 && guarded > 100 && refused > 1_000,
        "{cleared} cleared, {guarded} guarded, {refused} refused"
    );
}
