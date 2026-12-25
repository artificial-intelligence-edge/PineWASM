//! A hoisted operand has the value that its variable holds where the
//! directive stands: a later assignment does not reach back to it, and a
//! variable without one value there is refused, never read ahead of the script.

use super::*;

/// Lines that make `size` a series after the directive that reads it.
const LATER: [&str; 7] = [
    "size := close",
    "size := size + 1.0\nsize := close",
    "if close > open\n    size := 9.0",
    "for i = 0 to 2\n    size := close",
    "while size < close\n    size += 1.0",
    "switch\n    close > open => size := 9.0\n    => size := close",
    "once\n    size := 9.0",
];

#[test]
fn a_later_write_does_not_change_an_earlier_value() {
    for later in LATER {
        for (definition, read) in [
            ("size = seed * 2.0", "size"),
            ("size = seed\nwide = size * 2.0", "wide"),
            ("size = seed\nwide = size > 1.0 ? 3.0 : 4.0", "wide"),
            (
                "size = seed\nwide = if size > 1.0\n    size * 2.0\nelse\n    4.0",
                "wide",
            ),
        ] {
            let source =
                format!("{HEADER}{definition}\nstrategy.risk.max_position_size({read})\n{later}\n");
            assert_eq!(hoisted_value(&source, &SEED_ON), Scalar::Float(3.0));
        }
        // The value an `if` leaves is kept the same way.
        let source = format!(
            "{HEADER}size = 0.5\nif flag\n    size := seed\nstrategy.risk.max_position_size(size)\n{later}\n"
        );
        assert_eq!(hoisted_value(&source, &SEED_ON), Scalar::Float(1.5));
        assert_eq!(hoisted_value(&source, &SEED_OFF), Scalar::Float(0.5));
    }
}

/// The local of a helper is a series once the helper changes it, which says
/// nothing about what the helper read from it before.
#[test]
fn a_helper_local_changed_after_it_was_read_keeps_the_value_read() {
    let source = format!(
        "{HEADER}f(x) =>\n    y = x * 2.0\n    r = y\n    y := close\n    r\nstrategy.risk.max_position_size(f(seed))\n"
    );
    assert_eq!(hoisted_value(&source, &SEED_ON), Scalar::Float(3.0));
}

fn refusals(source: &str) -> Vec<Unhoistable> {
    collect_hoisted_risk_directives(&must_analyze(source))
        .refused
        .into_iter()
        .map(|(_, _, reason)| reason)
        .collect()
}

/// A pass of a loop can follow another one, so what the body assigns has no
/// single value before the assignment. After it, and in a variable that the
/// loop leaves alone, there is one.
#[test]
fn a_directive_in_a_loop_reads_only_what_every_pass_agrees_on() {
    for (body, refused) in [
        ("    strategy.risk.max_position_size(size)\n    size := 9.0\n", true),
        ("    b = size > 1.0\n    strategy.risk.max_position_size(b ? 3.0 : 4.0)\n    size := 0.5\n", true),
        ("    if flag\n        size := 9.0\n    strategy.risk.max_position_size(other)\n", false),
        ("    b = size > 1.0\n    strategy.risk.max_position_size(b ? 3.0 : 4.0)\n", false),
    ] {
        let source = format!("{HEADER}size = seed\nother = seed * 2.0\nfor i = 0 to 1\n{body}");
        if refused {
            assert_eq!(refusals(&source), [Unhoistable::Unknown], "{body}");
            let (_, diagnostics) = lower_with_diagnostics(&must_analyze(&source));
            assert_eq!(codes_of(&diagnostics), [codes::E0251], "{body}");
            assert!(diagnostics[0].message.contains("no single value"), "{body}");
        } else {
            assert_eq!(hoisted_value(&source, &SEED_ON), Scalar::Float(3.0), "{body}");
        }
    }
    // What an inner loop assigns changes between the passes of the outer one.
    let nested = format!(
        "{HEADER}size = seed\nfor i = 0 to 1\n    strategy.risk.max_position_size(size)\n    for j = 0 to 1\n        size := 9.0\n"
    );
    assert_eq!(refusals(&nested), [Unhoistable::Unknown]);
}

fn nodes_of(source: &str) -> usize {
    let hoisted = collect_hoisted_risk_directives(&must_analyze(source));
    assert!(hoisted.refused.is_empty(), "{:?}", hoisted.refused);
    let [HirStmt::Order { operands, .. }] = hoisted.directives.as_slice() else {
        panic!("one directive");
    };
    let mut budget = usize::MAX;
    substitute(&operands[0], &HashMap::new(), &mut budget)
        .expect("a hoisted operand reads no variable")
        .nodes
}

/// `and` and `or` whose right side calls a function are lowered to a hidden
/// `if`. The hoisted value is `x and y` itself, so each term adds its own size.
#[test]
fn a_chain_of_function_terms_grows_by_one_term_at_a_time() {
    let chain = |op: &str, first: &str, terms: usize| {
        let mut source = format!("{HEADER}f(x) =>\n    y = x * 2.0\n    y\nb = {first}");
        for i in 1..=terms {
            source.push_str(&format!(" {op} f({i}.0) > 100.0"));
        }
        source + "\nstrategy.risk.max_position_size(b ? 3.0 : 4.0)\n"
    };
    for op in ["and", "or"] {
        let (few, more) = (
            nodes_of(&chain(op, "flag", 10)),
            nodes_of(&chain(op, "flag", 20)),
        );
        assert_eq!((more - few) % 10, 0, "{op}");
        assert!(more < 200, "{op}: {more} nodes");
        assert_eq!(
            nodes_of(&chain(op, "flag", 100)),
            few + 9 * (more - few),
            "{op}"
        );
    }
    // `f(i) > 100` holds from the 51st term on.
    for (op, terms, on, off) in [
        ("and", 10, 4.0, 4.0),
        ("or", 10, 3.0, 4.0),
        ("or", 60, 3.0, 3.0),
    ] {
        let source = chain(op, "flag", terms);
        assert_eq!(
            hoisted_value(&source, &SEED_ON),
            Scalar::Float(on),
            "{op} {terms}"
        );
        assert_eq!(
            hoisted_value(&source, &SEED_OFF),
            Scalar::Float(off),
            "{op} {terms}"
        );
    }
}

/// Only the exact form is shortened. An `if` written in the script that
/// resembles it keeps its condition.
#[test]
fn an_if_that_is_no_short_circuit_keeps_its_condition() {
    for (branches, on, off) in [
        // The branch value is not the one the condition tests for.
        (
            "if flag == true\n    false\nelse\n    flag or seed > 1.0",
            4.0,
            3.0,
        ),
        (
            "if flag == true\n    false\nelse\n    flag and seed > 1.0",
            4.0,
            4.0,
        ),
        // The operator does not skip its right side for that value.
        (
            "if flag == true\n    true\nelse\n    flag and seed > 1.0",
            3.0,
            4.0,
        ),
        // The operator tests another value.
        (
            "if flag == true\n    true\nelse\n    seed > 9.0 or seed > 1.0",
            3.0,
            3.0,
        ),
    ] {
        let source =
            format!("{HEADER}b = {branches}\nstrategy.risk.max_position_size(b ? 3.0 : 4.0)\n");
        assert_eq!(
            hoisted_value(&source, &SEED_ON),
            Scalar::Float(on),
            "{branches}"
        );
        assert_eq!(
            hoisted_value(&source, &SEED_OFF),
            Scalar::Float(off),
            "{branches}"
        );
        let directives = collect_hoisted_risk_directives(&must_analyze(&source)).directives;
        let ternaries = format!("{directives:?}").matches("Ternary").count();
        assert_eq!(ternaries, 2, "{branches}");
    }
}
