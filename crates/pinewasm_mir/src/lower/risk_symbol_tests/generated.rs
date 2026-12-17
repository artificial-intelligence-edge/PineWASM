//! Risk-directive collection on pure calls, `and` conditions and loops, and
//! on the test programs and generated strategies, against the unnarrowed
//! collection and a run of the program on concrete inputs.

use super::*;

mod front_single_assignment;

/// A definition built by a pure call is substituted through its arguments:
/// the operand reads `cap`, `cap` reads `base`, and `base` reads the input.
#[test]
fn a_pure_call_definition_is_substituted_through_its_arguments() {
    let source = format!(
        "{HEADER}base = seed * 2.0\ncap = math.max(base, 2.0)\nstrategy.risk.max_position_size(cap)\n"
    );
    assert_eq!(hoisted_value(&source, &SEED_ON), Scalar::Float(3.0));
    let small = [Scalar::Float(0.5), Scalar::Bool(true)];
    assert_eq!(hoisted_value(&source, &small), Scalar::Float(2.0));

    let hir = must_analyze(&source);
    // `cap`, `base` and `seed`: the call's arguments are followed.
    assert_eq!(followed_count(&hir), 3);
    let directives = collect_hoisted_risk_directives(&hir).directives;
    let [HirStmt::Order { operands, .. }] = directives.as_slice() else {
        panic!("one directive");
    };
    let HirExprKind::CallPure {
        func: PureFunc::MathMax,
        args,
    } = &operands[0].kind
    else {
        panic!("the operand is the call: {:?}", operands[0].kind);
    };
    assert!(matches!(args[0].kind, HirExprKind::Binary { .. }));
}

/// A pure call written in the operand itself reads its arguments' definitions
/// too.
#[test]
fn a_pure_call_operand_reads_the_definitions_of_its_arguments() {
    let source = format!(
        "{HEADER}low = seed - 1.0\nhigh = seed + 1.0\nstrategy.risk.max_position_size(math.max(low, high, 0.25))\n"
    );
    assert_eq!(hoisted_value(&source, &SEED_ON), Scalar::Float(2.5));
    let negative = [Scalar::Float(-4.0), Scalar::Bool(true)];
    assert_eq!(hoisted_value(&source, &negative), Scalar::Float(0.25));
}

/// An `and` condition of an `if` expression is merged into the definition
/// with both of its operands.
#[test]
fn an_and_condition_is_merged_with_both_operands() {
    let source = format!(
        "{HEADER}cap = if flag and seed > 1.0\n    seed\nelse\n    0.5\nstrategy.risk.max_position_size(cap)\n"
    );
    assert_eq!(hoisted_value(&source, &SEED_ON), Scalar::Float(1.5));
    assert_eq!(hoisted_value(&source, &SEED_OFF), Scalar::Float(0.5));
    let small = [Scalar::Float(0.75), Scalar::Bool(true)];
    assert_eq!(hoisted_value(&source, &small), Scalar::Float(0.5));
}

/// A directive inside a loop body is one globally active rule, hoisted with
/// the definitions in force before the loop.
#[test]
fn a_directive_in_a_loop_body_is_hoisted_once() {
    let source = format!(
        "{HEADER}cap = seed * 2.0\nfor i = 0 to 2\n    strategy.risk.max_position_size(cap)\n"
    );
    assert_eq!(hoisted_value(&source, &SEED_ON), Scalar::Float(3.0));
    let source = format!(
        "{HEADER}cap = seed + 1.0\nwhile flag\n    strategy.risk.max_position_size(cap)\n    break\n"
    );
    assert_eq!(hoisted_value(&source, &SEED_ON), Scalar::Float(2.5));
}

/// The Pine programs under tests/compile-pass, tests/regression and
/// benchmarks/workloads that analyze without errors.
fn corpus() -> Vec<HirProgram> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for dir in [
        "tests/compile-pass",
        "tests/regression",
        "benchmarks/workloads",
    ] {
        for entry in std::fs::read_dir(root.join(dir)).expect("test program directory") {
            let path = entry.expect("test program entry").path();
            if path.extension().is_some_and(|ext| ext == "pine") {
                files.push(path);
            }
        }
    }
    files.sort();
    files
        .into_iter()
        .filter_map(|path| hir_of(&std::fs::read_to_string(path).expect("test program file")))
        .collect()
}

#[test]
fn corpus_programs_collect_identically() {
    let programs = corpus();
    assert!(programs.len() >= 40, "{} test programs", programs.len());
    let mut with_directives = 0;
    for hir in &programs {
        let hoisted = collect_hoisted_risk_directives(hir);
        assert!(hoisted.oversized.is_empty());
        assert_eq!(hoisted.directives, unnarrowed(hir));
        with_directives += usize::from(!hoisted.directives.is_empty());
    }
    assert!(
        with_directives >= 1,
        "the test programs include a risk directive"
    );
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

/// A generated strategy: `simple` definitions chained through inputs,
/// reassignments that read any variable in scope (their own included),
/// `if` expressions and statements under `simple` conditions, loops, and
/// risk directives reading them from any depth.
struct Generator {
    rng: Rng,
    source: String,
    /// The float variables in scope, innermost last, each with a bound
    /// on the size of its definition once every read in it is expanded.
    vars: Vec<(String, usize)>,
    /// The expanded size of the expression being written.
    size: usize,
    /// Whether to write reassignments. Without them every value is
    /// assigned once.
    reassign: bool,
    next: usize,
}

/// The largest expanded definition a variable may have and still be
/// read. A substitution copies definitions into definitions, so without
/// a bound a chain of declarations doubles it at every link and the
/// sweep would mostly write operands over [`MAX_RISK_OPERAND_NODES`].
const MAX_EXPANSION: usize = 200;

/// The size a statement `if` condition adds to a definition its
/// branches change: a flag, two flags, or a comparison of a variable no
/// larger than this.
const MAX_CONDITION: usize = 16;

impl Generator {
    fn cond(&mut self) -> String {
        match self.rng.below(5) {
            0 => "flag0".to_string(),
            1 => "flag1".to_string(),
            2 => "not flag0".to_string(),
            3 => format!("{} > 2.0", self.value(1)),
            _ => "(flag0 and flag1)".to_string(),
        }
    }

    /// The condition of a statement `if`: the merge after it puts this
    /// condition into every definition a branch changed.
    fn branch_cond(&mut self) -> String {
        let small = self
            .vars
            .iter()
            .filter(|(_, size)| *size + 2 <= MAX_CONDITION)
            .map(|(name, _)| name.clone())
            .collect::<Vec<_>>();
        match self.rng.below(5) {
            0 => "flag0".to_string(),
            1 => "flag1".to_string(),
            2 => "not flag0".to_string(),
            3 if !small.is_empty() => {
                format!("{} > 2.0", small[self.rng.below(small.len())])
            }
            _ => "(flag0 and flag1)".to_string(),
        }
    }

    fn value(&mut self, depth: usize) -> String {
        if depth == 0 || self.rng.below(3) == 0 {
            if !self.vars.is_empty() && self.rng.below(4) != 0 {
                let pick = self.rng.below(self.vars.len());
                let (name, size) = self.vars[pick].clone();
                if self.size + size <= MAX_EXPANSION {
                    self.size += size;
                    return name;
                }
            }
            self.size += 1;
            return ["1.0", "2.5", "seed0", "seed1"][self.rng.below(4)].to_string();
        }
        match self.rng.below(4) {
            0 => format!("({} + {})", self.value(depth - 1), self.value(depth - 1)),
            1 => format!("({} * 0.5)", self.value(depth - 1)),
            2 => format!(
                "({} ? {} : {})",
                self.cond(),
                self.value(depth - 1),
                self.value(depth - 1)
            ),
            _ => format!(
                "math.max({}, {})",
                self.value(depth - 1),
                self.value(depth - 1)
            ),
        }
    }

    /// The size written since the last call, and at least one.
    fn written(&mut self) -> usize {
        std::mem::take(&mut self.size).max(1)
    }

    fn line(&mut self, indent: usize, text: &str) {
        for _ in 0..indent {
            self.source.push_str("    ");
        }
        self.source.push_str(text);
        self.source.push('\n');
    }

    /// `ifs` is the number of statement `if`s around the block, and
    /// `looped` whether a loop is: a variable reassigned in a loop is a
    /// series, which no directive may read.
    fn block(&mut self, indent: usize, ifs: usize, looped: bool, statements: usize) {
        let scope = self.vars.len();
        for _ in 0..statements {
            match self.rng.below(9) {
                0 | 1 => {
                    let name = format!("v{}", self.next);
                    self.next += 1;
                    let value = self.value(2);
                    self.line(indent, &format!("{name} = {value}"));
                    let size = self.written();
                    self.vars.push((name, size));
                }
                2 => {
                    let name = format!("v{}", self.next);
                    self.next += 1;
                    let (cond, then, other) = (self.cond(), self.value(1), self.value(1));
                    self.line(indent, &format!("{name} = if {cond}"));
                    self.line(indent + 1, &then);
                    self.line(indent, "else");
                    self.line(indent + 1, &other);
                    let size = self.written();
                    self.vars.push((name, size));
                }
                3 if self.reassign && !looped && !self.vars.is_empty() => {
                    let pick = self.rng.below(self.vars.len());
                    let (name, before) = self.vars[pick].clone();
                    let value = self.value(2);
                    self.line(indent, &format!("{name} := {value}"));
                    // Each `if` around the reassignment merges it with
                    // the value before it, under that `if`'s condition.
                    let size = self.written() + ifs * (before + MAX_CONDITION + 1);
                    self.vars[pick].1 = size;
                }
                4 | 5 if indent < 3 => {
                    let cond = self.branch_cond();
                    self.line(indent, &format!("if {cond}"));
                    let inner = 1 + self.rng.below(3);
                    self.block(indent + 1, ifs + 1, looped, inner);
                    if self.rng.below(2) == 0 {
                        self.line(indent, "else");
                        let inner = 1 + self.rng.below(3);
                        self.block(indent + 1, ifs + 1, looped, inner);
                    }
                }
                6 if indent < 3 => {
                    let counter = format!("k{}", self.next);
                    self.next += 1;
                    self.line(indent, &format!("for {counter} = 0 to 2"));
                    let inner = 1 + self.rng.below(2);
                    self.block(indent + 1, ifs, true, inner);
                }
                _ => {
                    let value = self.value(2);
                    self.size = 0;
                    let directive = if self.rng.below(2) == 0 {
                        format!("strategy.risk.max_position_size({value})")
                    } else {
                        format!("strategy.risk.max_drawdown({value}, strategy.percent_of_equity)")
                    };
                    self.line(indent, &directive);
                }
            }
        }
        self.vars.truncate(scope);
    }
}

fn generated(seed: u64, reassign: bool) -> String {
    let mut generator = Generator {
        rng: Rng(seed),
        source: String::from(
            "//@version=6\nstrategy('Generated')\nseed0 = input.float(1.5)\nseed1 = input.float(4.0)\nflag0 = input.bool(false)\nflag1 = input.bool(true)\n",
        ),
        vars: Vec::new(),
        size: 0,
        reassign,
        next: 0,
    };
    let statements = 4 + generator.rng.below(20);
    generator.block(0, 0, false, statements);
    generator.source
}

/// Input values for a generated strategy: both seeds, then every
/// combination of the two flags.
fn generated_inputs() -> impl Iterator<Item = [Scalar; 4]> {
    (0..4).map(|flags| {
        [
            Scalar::Float(1.5 + flags as f64),
            Scalar::Float(4.0 - flags as f64),
            Scalar::Bool(flags & 1 != 0),
            Scalar::Bool(flags & 2 != 0),
        ]
    })
}

/// What one sweep of generated strategies covered.
#[derive(Default)]
struct Sweep {
    compiled: usize,
    with_directives: usize,
    narrowed: usize,
    reassigning: usize,
    /// Operand values compared with a run of the program.
    values: usize,
    oversized: usize,
}

fn sweep(seeds: std::ops::Range<u64>, reassign: bool) -> Sweep {
    let mut sweep = Sweep::default();
    for seed in seeds {
        let source = generated(seed, reassign);
        let Some(hir) = hir_of(&source) else {
            continue;
        };
        sweep.compiled += 1;
        let hoisted = collect_hoisted_risk_directives(&hir);
        assert_eq!(hoisted.directives, unnarrowed(&hir), "seed {seed}");
        if hoisted.directives.is_empty() {
            continue;
        }
        sweep.with_directives += 1;
        sweep.narrowed += usize::from(followed_count(&hir) < hir.symbols.len());
        sweep.reassigning += usize::from(source.contains(":="));
        if !hoisted.oversized.is_empty() {
            sweep.oversized += 1;
            continue;
        }
        for inputs in generated_inputs() {
            let values = hoisted_values(&hoisted.directives, &inputs);
            assert_eq!(values, ran(&hir, &inputs), "seed {seed}:\n{source}");
            sweep.values += values.iter().flatten().flatten().count();
        }
    }
    sweep
}

#[test]
fn generated_strategies_collect_identically() {
    let swept = sweep(0..1500, true);
    // The sweep is only evidence while the front end accepts what it
    // writes, the directives read variables, and the variables are
    // reassigned.
    assert!(swept.compiled >= 500, "{} compiled", swept.compiled);
    assert!(
        swept.with_directives >= 300,
        "{} generated strategies had a directive",
        swept.with_directives
    );
    assert!(swept.narrowed >= 200, "{} narrowed", swept.narrowed);
    assert!(swept.reassigning >= 200, "{} reassigned", swept.reassigning);
    assert!(swept.values >= 2000, "{} values compared", swept.values);
    assert!(
        swept.oversized * 20 <= swept.with_directives,
        "{} of {} over a limit",
        swept.oversized,
        swept.with_directives
    );
}
