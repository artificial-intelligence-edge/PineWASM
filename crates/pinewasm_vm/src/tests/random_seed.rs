//! The run seed of `math.random` calls that pass no `seed` argument. The
//! expected numbers are literals. A separate program calculated them from the
//! published SplitMix64 constants: output `n` of key `k` mixes
//! `k + (n + 1) * 0x9E3779B97F4A7C15`, and its top 53 bits divided by 2^53
//! are the draw.
use super::{compile, data_from_close, floats, run_outcome};
use crate::{run, PreparedProgram, RunOptions, RunOutcome, RuntimeErrorKind};

/// The built-in seed, `0x5EED_5EED_5EED_5EED`, as a script writes it.
const BUILT_IN: i64 = 6_840_227_782_638_526_189;

const BUILT_IN_DRAWS: [f64; 9] = [
    0.9843323055455528,
    0.8873841623658728,
    0.1529925589376323,
    0.6732346945342899,
    0.6354193672586647,
    0.038619089123365424,
    0.563105471471096,
    0.29817139099889245,
    0.5042343742462717,
];
const SEED_42_DRAWS: [f64; 12] = [
    0.7415648787718233,
    0.1599103928769201,
    0.27860113025513866,
    0.34419071652363753,
    0.03803016854024621,
    0.8682280765465323,
    0.21840519371218436,
    0.8006318767135033,
    0.3399310389170206,
    0.6184820663561348,
    0.20490183179877552,
    0.4929891857946924,
];
const SEED_7_DRAWS: [f64; 4] = [
    0.3898297483912715,
    0.01678829452815611,
    0.9007606806068834,
    0.5829302930280781,
];
const SEED_MINUS_7_DRAWS: [f64; 9] = [
    0.4223342175278125,
    0.4786370309856862,
    0.9070014883393078,
    0.15940421119544657,
    0.5659100917825678,
    0.8078917995693092,
    0.5506260133517186,
    0.006663371782152483,
    0.02814483429198633,
];

fn seeded(random_seed: Option<i64>) -> RunOptions {
    RunOptions {
        random_seed,
        ..RunOptions::default()
    }
}

/// Every plot of a run that has no errors.
fn lanes_of(outcome: &RunOutcome) -> Vec<Vec<Option<f64>>> {
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    outcome.plots.iter().map(|p| floats(&p.values)).collect()
}

/// Every plot of `body` on `bars` bars, with this run seed.
fn lanes(body: &str, bars: usize, random_seed: Option<i64>) -> Vec<Vec<Option<f64>>> {
    let source = format!("//@version=6\nindicator(\"Run seed\")\n{body}");
    lanes_of(&run_outcome(
        &source,
        &vec![1.0; bars],
        &seeded(random_seed),
    ))
}

fn some(values: &[f64]) -> Vec<Option<f64>> {
    values.iter().copied().map(Some).collect()
}

#[test]
fn random_seed_selects_the_stream_of_unseeded_calls() {
    for (seed, expected) in [
        (None, &BUILT_IN_DRAWS[..2]),
        (Some(42), &SEED_42_DRAWS[..2]),
        (Some(-7), &SEED_MINUS_7_DRAWS[..2]),
        (Some(0), &[0.8833108082136426, 0.43152799704850997]),
        (Some(-1), &[0.8939429202831845, 0.9125972035944532]),
        (Some(i64::MIN), &[0.2817192454992108, 0.7673286331466349]),
        (Some(i64::MAX), &[0.16564699010451844, 0.9454956800914366]),
        (
            Some(9_007_199_254_740_993),
            &[0.02094845469691875, 0.7108737905568498],
        ),
        (Some(BUILT_IN), &BUILT_IN_DRAWS[..2]),
    ] {
        assert_eq!(
            lanes("plot(math.random())\n", 2, seed),
            [some(expected)],
            "{seed:?}"
        );
    }
}

/// Every way to leave `seed` out reads the same stream, in the order the
/// calls run: positional and named bounds, a function body, a loop, a branch
/// and a `var` initializer.
#[test]
fn random_seed_applies_to_every_form_without_a_seed() {
    let body = "\
f(float top) => math.random(max = top)
var first = math.random()
a = math.random()
b = math.random(0, 1)
c = math.random(max = 1)
d = f(1)
e = 0.0
for i = 1 to 2
    e := math.random(min = 0)
g = bar_index >= 0 ? math.random() : -1.0
h = math.random(5, 10)
plot(first)\nplot(a)\nplot(b)\nplot(c)\nplot(d)\nplot(e)\nplot(g)\nplot(h)
";
    let s = SEED_42_DRAWS;
    let one = |draw: f64| vec![Some(draw)];
    assert_eq!(
        lanes(body, 1, Some(42)),
        [
            one(s[0]),
            one(s[1]),
            one(s[2]),
            one(s[3]),
            one(s[4]),
            one(s[6]),
            one(s[7]),
            one(5.0 + s[8] * 5.0),
        ]
    );
}

#[test]
fn random_seed_never_changes_a_call_with_a_seed_argument() {
    let body = format!(
        "seed = input.int(7)
plot(math.random())
plot(math.random(0, 1, 7))
plot(math.random(0, 1, -7))
plot(math.random(0, 1, seed = bar_index % 3))
plot(math.random(seed = seed))
plot(math.random(0, 1, {BUILT_IN}))
plot(math.random())
"
    );
    let default = lanes(&body, 6, None);
    for seed in [7, -7, 0, BUILT_IN] {
        let chosen = lanes(&body, 6, Some(seed));
        assert_eq!(chosen[1..6], default[1..6], "run seed {seed}");
        assert_eq!(chosen[0] == default[0], seed == BUILT_IN, "run seed {seed}");
        assert_eq!(chosen[6] == default[6], seed == BUILT_IN, "run seed {seed}");
    }
}

/// A call that passes the built-in seed itself shares one position with the
/// calls that pass no seed. The run seed changes the numbers of the latter
/// and moves no position.
#[test]
fn built_in_seed_and_unseeded_calls_share_a_position() {
    let body =
        format!("plot(math.random())\nplot(math.random(0, 1, {BUILT_IN}))\nplot(math.random())\n");
    let every_third =
        |draws: [f64; 9], from: usize| some(&[draws[from], draws[from + 3], draws[from + 6]]);
    let default = [0, 1, 2].map(|from| every_third(BUILT_IN_DRAWS, from));
    assert_eq!(lanes(&body, 3, None), default);
    assert_eq!(lanes(&body, 3, Some(BUILT_IN)), default);
    assert_eq!(
        lanes(&body, 3, Some(-7)),
        [
            every_third(SEED_MINUS_7_DRAWS, 0),
            every_third(BUILT_IN_DRAWS, 1),
            every_third(SEED_MINUS_7_DRAWS, 2),
        ]
    );
}

/// The script draws again only when its first number is large, so the run
/// seed decides how many unseeded draws there are. A call with a seed of its
/// own does not notice. A call with the built-in seed takes the next shared
/// position, which is another one then.
#[test]
fn a_changed_number_of_unseeded_draws_moves_only_the_built_in_seed() {
    let body = format!(
        "a = math.random()
b = 0.0
if a > 0.5
    b := math.random()
plot(math.random(0, 1, 7))
plot(math.random(0, 1, {BUILT_IN}))
"
    );
    assert_eq!(
        lanes(&body, 1, None),
        [some(&SEED_7_DRAWS[..1]), some(&BUILT_IN_DRAWS[2..3])]
    );
    assert_eq!(
        lanes(&body, 1, Some(-7)),
        [some(&SEED_7_DRAWS[..1]), some(&BUILT_IN_DRAWS[1..2])]
    );
}

#[test]
fn equal_run_and_explicit_seeds_are_independent() {
    let body = "plot(math.random())\nplot(math.random(0, 1, 7))\n";
    assert_eq!(
        lanes(body, 4, Some(7)),
        [some(&SEED_7_DRAWS), some(&SEED_7_DRAWS)]
    );
}

/// An `na` seed is a seed that is missing, not one that is left out.
#[test]
fn a_missing_seed_or_bound_draws_nothing_with_a_run_seed() {
    let body = "\
int none = na
plot(math.random(0, 1, int(na)))
plot(math.random(seed = none))
plot(math.random(float(na), 1))
plot(math.random(0, close[1000]))
plot(math.random())
";
    let missing = vec![None; 4];
    assert_eq!(
        lanes(body, 4, Some(42)),
        [
            missing.clone(),
            missing.clone(),
            missing.clone(),
            missing,
            some(&SEED_42_DRAWS[..4]),
        ]
    );
}

/// The smallest budget with which `accepts` holds.
fn smallest(mut accepts: impl FnMut(u64) -> bool) -> u64 {
    let (mut low, mut high) = (0, 1 << 24);
    assert!(accepts(high));
    while low < high {
        let middle = low + (high - low) / 2;
        if accepts(middle) {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    low
}

#[test]
fn a_run_seed_needs_no_budget() {
    let needs = |body: &str, random_seed| {
        let program = compile(&format!("indicator(\"Budget\")\n{body}"));
        let data = data_from_close(&[1.0; 3]);
        let bytes = smallest(|budget| {
            let options = RunOptions {
                max_vm_bytes_per_run: budget as usize,
                ..seeded(random_seed)
            };
            match run(&program, &data, &options).errors.first() {
                None => true,
                Some(error) => {
                    assert_eq!(error.kind, RuntimeErrorKind::VmMemoryLimitExceeded);
                    false
                }
            }
        });
        let instructions = smallest(|budget| {
            let options = RunOptions {
                max_instructions_per_run: budget,
                ..seeded(random_seed)
            };
            run(&program, &data, &options).errors.is_empty()
        });
        (bytes, instructions)
    };
    let unseeded = "plot(math.random(0, 1))\n";
    let built_in = format!("plot(math.random(0, 1, {BUILT_IN}))\n");
    let own_seed = "plot(math.random(0, 1, 7))\n";
    for body in [unseeded, &built_in, own_seed] {
        let default = needs(body, None);
        for seed in [7, -7, BUILT_IN] {
            assert_eq!(needs(body, Some(seed)), default, "{body}, run seed {seed}");
        }
    }
    // The two scripts have the same instructions and differ in one constant.
    // A seed other than the built-in one reserves its 48 bytes once, also
    // when it equals the run seed.
    assert_eq!(needs(own_seed, Some(7)).0, needs(&built_in, Some(7)).0 + 48);
}

#[test]
fn prepared_runs_start_the_random_stream_again() {
    let program = compile("indicator(\"Prepared\")\nplot(math.random())\n");
    let data = data_from_close(&[1.0; 4]);
    let prepared = PreparedProgram::new(program.clone()).unwrap();
    for (seed, expected) in [
        (Some(42), &SEED_42_DRAWS[..4]),
        (Some(-7), &SEED_MINUS_7_DRAWS[..4]),
        (Some(42), &SEED_42_DRAWS[..4]),
        (None, &BUILT_IN_DRAWS[..4]),
    ] {
        let outcome = prepared.run(&data, &seeded(seed));
        assert_eq!(lanes_of(&outcome), [some(expected)], "{seed:?}");
        assert_eq!(outcome, run(&program, &data, &seeded(seed)), "{seed:?}");
    }
}
