//! The v6 string limit counts Unicode scalar values in each result.
//! The run's allocation budget still counts bytes across results.
use super::{run_outcome, RunOptions, RuntimeErrorKind};

fn check(body: &str, valid: bool) {
    let text = format!("//@version=6\nindicator(\"Length\")\n{body}\nplot(str.length(s))\n");
    let out = run_outcome(&text, &[1.0], &RunOptions::default());
    if valid {
        assert!(out.errors.is_empty(), "{body}: {:?}", out.errors);
        assert_eq!(out.bars_executed, 1);
    } else {
        assert_eq!(out.errors.len(), 1, "{body}");
        assert_eq!(
            out.errors[0].kind,
            RuntimeErrorKind::StringLimitExceeded,
            "{body}"
        );
        assert!(
            out.errors[0].message.contains("40960"),
            "{body}: {:?}",
            out.errors
        );
        assert_eq!(out.bars_executed, 0);
    }
}

#[test]
fn limit_counts_characters_including_separators() {
    for c in ["a", "é", "水", "🌲"] {
        check(&format!("s = str.repeat(\"{c}\", 40960)"), true);
        check(&format!("s = str.repeat(\"{c}\", 40961)"), false);
        check(&format!("s = str.repeat(\"\", 40961, \"{c}\")"), true);
        check(&format!("s = str.repeat(\"\", 40962, \"{c}\")"), false);
    }
    check("s = str.repeat(\"\", 9223372036854775807)", true);
    check("s = str.repeat(\"x\", 9223372036854775807)", false);
}

#[test]
fn limit_applies_to_actual_outputs_even_when_the_estimate_is_larger() {
    for (n, valid) in [(20480, true), (20481, false)] {
        let head = format!("a = str.repeat(\"🌲\", {n})\n");
        for expr in [
            "a + a",
            "str.format(\"{0}{0}\", a)",
            "array.join(array.from(a, a), \"\")",
            "str.replace_all(a, \"🌲\", \"xy\")",
            "str.replace(\"zy\", \"z\", a) + str.substring(a, 1)",
        ] {
            check(&format!("{head}s = {expr}"), valid);
        }
    }
    check(
        "s = str.replace_all(str.repeat(\"x\", 40960), \"y\", \"big\")",
        true,
    );
    check(
        "s = str.format(\"{1}\", str.repeat(\"x\", 40960), \"short\")",
        true,
    );
}

#[test]
fn join_checks_rendered_text_instead_of_the_allocation_estimate() {
    check("s = array.join(array.new_int(40960, 1))", true);
    check("s = array.join(array.new_int(40961, 1))", false);
    check(
        r#"s = array.join(array.new_string(2, ""), str.repeat("🌲", 40960))"#,
        true,
    );
    check(
        r#"s = array.join(array.new_string(3, ""), str.repeat("🌲", 40960))"#,
        false,
    );
}

#[test]
fn join_reads_and_limits_only_the_cells_of_a_slice() {
    let wide = "a = array.new_int(40962, 1)\n";
    check(&format!("{wide}s = a.slice(1, 40961).join()"), true);
    check(&format!("{wide}s = a.slice(1, 40962).join()"), false);
}

#[test]
fn growth_stops_at_the_first_overlong_bar() {
    let source = "//@version=6\nindicator(\"Length\")\nvar string s = \"\"\ns += str.repeat(\"x\", 20480)\nplot(str.length(s))\n";
    let out = run_outcome(source, &[1.0; 4], &RunOptions::default());
    assert_eq!(out.bars_executed, 2);
    assert_eq!(out.errors.len(), 1);
    assert_eq!(out.errors[0].kind, RuntimeErrorKind::StringLimitExceeded);
}

#[test]
fn oversized_unread_literals_fault_only_when_the_push_executes() {
    for (bar, expected) in [(0, Some(0)), (1, Some(1)), (7, None)] {
        let source = format!(
            "indicator(\"Length\")\nif bar_index == {bar}\n    unused = \"{}\"\nplot(close)\n",
            "x".repeat(40961)
        );
        let out = run_outcome(&source, &[1.0; 3], &RunOptions::default());
        assert_eq!(
            out.errors.first().map(|e| e.kind),
            expected.map(|_| RuntimeErrorKind::StringLimitExceeded)
        );
        assert_eq!(out.errors.first().and_then(|e| e.bar_index), expected);
        if expected.is_none() {
            assert_eq!(out.bars_executed, 3);
        }
    }
}

#[test]
fn log_format_checks_the_rendered_message_before_recording_it() {
    for level in ["info", "warning", "error"] {
        for unit in ["x", "🌲"] {
            let source = format!(
                "indicator(\"Length\")\na = str.repeat(\"{unit}\", 20480)\nif bar_index == 0\n    log.{level}(\"{{0}}{{0}}\", a)\nif bar_index == 1\n    log.{level}(\"{{0}}{{0}}!\", a)\nplot(close)\n"
            );
            let out = run_outcome(&source, &[1.0; 3], &RunOptions::default());
            assert_eq!(out.logs.len(), 1);
            assert_eq!(out.logs[0].message.chars().count(), 40960);
            assert_eq!(out.errors.len(), 1);
            assert_eq!(out.errors[0].kind, RuntimeErrorKind::StringLimitExceeded);
            assert_eq!(out.errors[0].bar_index, Some(1));
            assert_eq!(out.bars_executed, 1);
        }
    }
    let out = run_outcome(
        "indicator(\"Length\")\nlog.info(\"{1}\", str.repeat(\"x\", 40960), \"short\")\nplot(close)\n",
        &[1.0], &RunOptions::default());
    assert!(out.errors.is_empty());
    assert_eq!(out.logs[0].message, "short");
}

#[test]
fn long_host_text_can_be_read_and_held_but_not_joined() {
    for (length, body, stops) in [
        (600_000, "plot(str.length(syminfo.description))", false),
        (
            600_000,
            "s = syminfo.description\nplot(str.length(s))",
            false,
        ),
        (
            600_000,
            "s = syminfo.description\nplot(str.length(s) + str.length(s[bar_index]))",
            false,
        ),
        (
            41_000,
            "plot(str.length(syminfo.description + \"!\"))",
            true,
        ),
        // Past the byte cap of one operation, the result is not `na`.
        (
            600_000,
            "plot(str.length(syminfo.description + syminfo.description))",
            true,
        ),
    ] {
        let program = super::compile(&format!("indicator(\"Length\")\n{body}\n"));
        let mut data = super::data_from_close(&[1.0]);
        data.syminfo.description = "x".repeat(length);
        let out = crate::run(&program, &data, &RunOptions::default());
        let kind = out.errors.first().map(|error| error.kind);
        let expected = stops.then_some(RuntimeErrorKind::StringLimitExceeded);
        assert_eq!(kind, expected, "{length}: {body}");
    }
}
