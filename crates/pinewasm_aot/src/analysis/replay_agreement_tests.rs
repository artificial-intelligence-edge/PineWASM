//! Resuming the type inference after a pin against replaying it from the
//! first block.
//!
//! [`TypeInference::run_resumed`] returns to the first block step that looked
//! at a newly pinned variable; [`TypeInference::run_from_scratch`] replays the
//! whole program on fresh state. Over programs built to pin late, through
//! loop-carried state and the native heap, and over a seeded sweep of
//! generated programs, both must give the same types, host sites and stack
//! depths, or the same error.

use super::{
    infer_collection_elems, recover_cfg, InferenceMode, StrategyBroker, TypeInference, TypedOut,
};
use pinewasm_compiler::{compile, CompileOptions, Program};
use pinewasm_csil::CsilInstr as I;
use std::collections::BTreeMap;

/// The inference of `program`, resumed after each pin or replayed.
fn infer(program: &Program, resumed: bool) -> Result<TypedOut, String> {
    let cfg = recover_cfg(&program.main().code).map_err(|error| format!("{error:?}"))?;
    let facts = infer_collection_elems(
        program,
        &cfg.blocks,
        &cfg.term,
        &cfg.rpo_order,
        &BTreeMap::new(),
    );
    let infer = TypeInference::new(
        program,
        &cfg.blocks,
        &cfg.term,
        &cfg.rpo_order,
        &facts,
        None,
        InferenceMode::imported_host(StrategyBroker::Host),
    )
    .map_err(|error| format!("{error:?}"))?;
    let typed = if resumed {
        infer.run_resumed()
    } else {
        infer.run_from_scratch()
    };
    typed.map_err(|error| format!("{error:?}"))
}

/// Both inferences of `program` agree; returns whether they succeeded.
fn agree(program: &Program, source: &str) -> bool {
    let resumed = infer(program, true);
    let replayed = infer(program, false);
    assert_eq!(resumed, replayed, "{source}");
    resumed.is_ok()
}

fn compiled(source: &str) -> Option<Program> {
    compile(source, CompileOptions::default()).program
}

/// [`compiled`] for a source the front end must accept.
fn must_compile(source: &str) -> Program {
    let result = compile(source, CompileOptions::default());
    match result.program {
        Some(program) => program,
        None => panic!("{:?}\n{source}", result.diagnostics.first()),
    }
}

/// `count` variables declared `na` at the top and given their type only by a
/// use after all the declarations: each pin has to return to a declaration
/// far behind the instruction that made it.
fn late_typed(count: usize) -> String {
    let mut source = String::from(
        "indicator('Late')
",
    );
    for i in 0..count {
        let kind = ["float", "int", "color"][i % 3];
        source.push_str(&format!(
            "{kind} v{i} = na
"
        ));
    }
    for i in 0..count {
        let value = match i % 3 {
            0 => "close * 2.0",
            1 => "bar_index + 1",
            _ => "close > open ? color.red : color.blue",
        };
        source.push_str(&format!(
            "if bar_index % {} == 0
    v{i} := {value}
",
            i + 2
        ));
    }
    source.push_str(
        "float total = 0.0
",
    );
    for i in 0..count {
        match i % 3 {
            0 => source.push_str(&format!(
                "total += nz(v{i})
"
            )),
            1 => source.push_str(&format!(
                "total += nz(v{i}) * 1.0
"
            )),
            _ => source.push_str(&format!(
                "plot(close, color = v{i})
"
            )),
        }
    }
    source.push_str(
        "plot(total)
",
    );
    source
}

/// Loop-carried and self-referencing state: slots read before their store,
/// history reads, and `na` joined with a typed value at a merge.
fn carried(count: usize) -> String {
    let mut source = String::from(
        "indicator('Carried')
",
    );
    for i in 0..count {
        source.push_str(&format!(
            "var float a{i} = na
a{i} := nz(a{i}[1], close) + (close > open ? 1.0 : na)
"
        ));
        source.push_str(&format!(
            "var int n{i} = na
n{i} := na(n{i}) ? 0 : n{i} + 1
"
        ));
        source.push_str(&format!(
            "float s{i} = 0.0
for k = 0 to 3
    s{i} += na(a{i}[k]) ? 0.0 : a{i}[k]
"
        ));
        source.push_str(&format!(
            "x{i} = n{i} > 2 ? s{i} : na
"
        ));
        source.push_str(&format!(
            "plot(nz(x{i}) + a{i})
"
        ));
    }
    source
}

/// Collections and objects: the programs the native-heap typing retypes.
fn heaped(count: usize) -> String {
    let mut source = String::from(
        "indicator('Heaped')
type Pair
    float left
    float right
",
    );
    for i in 0..count {
        source.push_str(&format!(
            "var array<float> xs{i} = array.new_float()
array.push(xs{i}, close)
"
        ));
        source.push_str(&format!(
            "if array.size(xs{i}) > {}
    array.shift(xs{i})
",
            i + 3
        ));
        source.push_str(&format!(
            "Pair p{i} = Pair.new(array.sum(xs{i}), na)
float q{i} = na
"
        ));
        source.push_str(&format!(
            "if array.size(xs{i}) > 1
    q{i} := array.get(xs{i}, 0) + p{i}.left
"
        ));
        source.push_str(&format!(
            "plot(nz(q{i}) + nz(p{i}.right))
"
        ));
    }
    source
}

#[test]
fn late_and_carried_pins_resume_as_they_replay() {
    for count in [1, 2, 3, 5, 8] {
        for source in [late_typed(count), carried(count), heaped(count)] {
            assert!(agree(&must_compile(&source), &source), "{source}");
        }
    }
}

/// Hand-written bodies the compiler does not emit: an unreachable block, and
/// an `na` that crosses into a block and is dropped there, so nothing states
/// its type before the entry stacks are read off.
#[test]
fn unreachable_blocks_and_untyped_entry_cells_resume_as_they_replay() {
    let base = must_compile("indicator('Hand')\nplot(close)\n");
    for code in [
        vec![I::Jump { target: 2 }, I::Return, I::Return],
        vec![
            I::PushNa,
            I::PushBool(true),
            I::JumpIfFalse { target: 3 },
            I::Pop,
            I::Return,
        ],
    ] {
        let mut program = base.clone();
        program.functions[0].code = code;
        let label = format!("{:?}", program.main().code);
        assert!(agree(&program, &label), "{label}");
    }
}

/// SplitMix64: a fixed stream per seed, with no dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }
}

/// One generated variable: its name and the type its declaration states.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Float,
    Int,
    Bool,
    Color,
}

impl Kind {
    fn keyword(self) -> &'static str {
        match self {
            Kind::Float => "float",
            Kind::Int => "int",
            Kind::Bool => "bool",
            Kind::Color => "color",
        }
    }
}

/// An expression of `kind` over the variables declared so far. `na` arms,
/// history reads and `nz` are frequent on purpose: they are what leaves a
/// producer untyped until something later states its type. A bool is never
/// `na`.
fn expr(rng: &mut Rng, kind: Kind, vars: &[(String, Kind)], depth: usize) -> String {
    let same: Vec<&String> = vars
        .iter()
        .filter(|(_, k)| *k == kind)
        .map(|(name, _)| name)
        .collect();
    let leaf = |rng: &mut Rng| -> String {
        if !same.is_empty() && rng.below(3) != 0 {
            let name = same[rng.below(same.len())];
            return if rng.below(4) == 0 {
                format!("{name}[{}]", 1 + rng.below(3))
            } else {
                name.clone()
            };
        }
        match kind {
            Kind::Float => ["close", "open", "1.5", "high - low"][rng.below(4)].to_string(),
            Kind::Int => ["bar_index", "3", "bar_index % 7"][rng.below(3)].to_string(),
            Kind::Bool => ["close > open", "true", "bar_index % 2 == 0"][rng.below(3)].to_string(),
            Kind::Color => ["color.red", "color.blue", "#11223344"][rng.below(3)].to_string(),
        }
    };
    if depth == 0 {
        return leaf(rng);
    }
    let cond = |rng: &mut Rng| expr(rng, Kind::Bool, vars, depth - 1);
    match (kind, rng.below(6)) {
        (Kind::Float | Kind::Int | Kind::Color, 0) => format!(
            "({} ? {} : na)",
            cond(rng),
            expr(rng, kind, vars, depth - 1)
        ),
        (Kind::Float | Kind::Int | Kind::Color, 1) => format!(
            "({} ? na : {})",
            cond(rng),
            expr(rng, kind, vars, depth - 1)
        ),
        (Kind::Bool, 0) => format!("na({})", expr(rng, Kind::Int, vars, depth - 1)),
        (Kind::Bool, 1) => format!(
            "({} > {})",
            expr(rng, Kind::Float, vars, depth - 1),
            expr(rng, Kind::Float, vars, depth - 1)
        ),
        (Kind::Float | Kind::Int, 2) => format!(
            "nz({}, {})",
            expr(rng, kind, vars, depth - 1),
            expr(rng, kind, vars, depth - 1)
        ),
        (Kind::Float, 3) => format!(
            "({} + {} * 0.5)",
            expr(rng, kind, vars, depth - 1),
            expr(rng, Kind::Float, vars, depth - 1)
        ),
        (Kind::Int, 3) => format!(
            "({} + {})",
            expr(rng, kind, vars, depth - 1),
            expr(rng, Kind::Int, vars, depth - 1)
        ),
        (Kind::Bool, 2) => format!("na({})", expr(rng, Kind::Float, vars, depth - 1)),
        (Kind::Bool, 3) => format!(
            "({} and not {})",
            expr(rng, kind, vars, depth - 1),
            cond(rng)
        ),
        _ => leaf(rng),
    }
}

/// A script of declarations (often `na`), conditional and loop
/// reassignments, and uses that state a type late.
fn generated(seed: u64) -> String {
    let mut rng = Rng(seed);
    let mut source = String::from(
        "indicator('Generated')
",
    );
    let mut vars: Vec<(String, Kind)> = Vec::new();
    let statements = 4 + rng.below(28);
    for index in 0..statements {
        let kind = [Kind::Float, Kind::Int, Kind::Bool, Kind::Color][rng.below(4)];
        match rng.below(7) {
            0..=2 => {
                let name = format!("v{index}");
                let persistent = if rng.below(3) == 0 { "var " } else { "" };
                let init = if kind != Kind::Bool && rng.below(2) == 0 {
                    "na".to_string()
                } else {
                    expr(&mut rng, kind, &vars, 2)
                };
                source.push_str(&format!(
                    "{persistent}{} {name} = {init}
",
                    kind.keyword()
                ));
                vars.push((name, kind));
            }
            3 | 4 if !vars.is_empty() => {
                let (name, kind) = vars[rng.below(vars.len())].clone();
                let cond = expr(&mut rng, Kind::Bool, &vars, 1);
                let then = expr(&mut rng, kind, &vars, 2);
                source.push_str(&format!(
                    "if {cond}
    {name} := {then}
"
                ));
                if rng.below(2) == 0 {
                    let other = expr(&mut rng, kind, &vars, 1);
                    source.push_str(&format!(
                        "else
    {name} := {other}
"
                    ));
                }
            }
            5 if !vars.is_empty() => {
                let (name, kind) = vars[rng.below(vars.len())].clone();
                let value = expr(&mut rng, kind, &vars, 1);
                source.push_str(&format!(
                    "for k{index} = 0 to {}
    {name} := {value}
",
                    1 + rng.below(3)
                ));
            }
            _ => {
                let value = expr(&mut rng, Kind::Float, &vars, 2);
                let color = expr(&mut rng, Kind::Color, &vars, 1);
                source.push_str(&format!(
                    "plot({value}, color = {color})
"
                ));
            }
        }
    }
    for (name, kind) in &vars {
        match kind {
            Kind::Float => source.push_str(&format!(
                "plot({name})
"
            )),
            Kind::Int => source.push_str(&format!(
                "plot({name} * 1.0)
"
            )),
            Kind::Bool => source.push_str(&format!(
                "plot({name} ? 1.0 : 0.0)
"
            )),
            Kind::Color => source.push_str(&format!(
                "plot(close, color = {name})
"
            )),
        }
    }
    source
}

#[test]
fn generated_programs_resume_as_they_replay() {
    let mut compiled_count = 0;
    for seed in 0..120 {
        let source = generated(seed);
        if let Some(program) = compiled(&source) {
            compiled_count += 1;
            agree(&program, &source);
        }
    }
    // The sweep is only evidence while the front end accepts what it writes.
    assert!(
        compiled_count >= 60,
        "{compiled_count} generated programs compiled"
    );
}
