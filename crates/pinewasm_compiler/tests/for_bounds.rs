//! Every check of a counted loop includes the work of calls in its end.
//! The start and signed step are determined once, including their effects.

use pinewasm_compiler::{
    compile, compile_and_run, CompileOptions, MarketData, RunOptions, RunResult, Value,
};

fn script(body: &str) -> String {
    format!("//@version=6\nindicator(\"For bounds\")\n{body}\n")
}

fn run(body: &str) -> RunResult {
    let close = vec![10.0, 12.0, 15.0, 11.0, 10.0, 13.0, 9.0, 7.0];
    let market = MarketData {
        high: close.iter().map(|v| v + 1.0).collect(),
        low: close.iter().map(|v| v - 1.0).collect(),
        open: close.clone(),
        volume: vec![100.0; close.len()],
        time: (0..i64::try_from(close.len()).unwrap())
            .map(|i| 1_700_000_000_000 + i * 60_000)
            .collect(),
        timeframe: "1".into(),
        close,
        ..MarketData::default()
    };
    let result = compile_and_run(
        &script(body),
        &market,
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        result.compile.as_ref().is_some_and(|r| r.success),
        "{body}\n{:?}",
        result.diagnostics
    );
    result
}

fn plots(body: &str) -> Vec<Vec<Value>> {
    let result = run(body);
    assert!(
        result.runtime_errors.is_empty(),
        "{body}\n{:?}",
        result.runtime_errors
    );
    assert_eq!(result.bars_executed, 8);
    result.plots.into_iter().map(|plot| plot.values).collect()
}

fn every_bar(body: &str, expected: &[f64]) {
    let expected: Vec<_> = expected.iter().map(|v| vec![Value::Float(*v); 8]).collect();
    assert_eq!(plots(body), expected, "{body}");
}

fn refused(body: &str, code: &str, message: &str) {
    let compiled = compile(&script(body), CompileOptions::default());
    assert!(!compiled.success, "{body}");
    let errors: Vec<_> = compiled
        .diagnostics
        .iter()
        .filter(|d| d.is_error())
        .collect();
    assert_eq!(errors.len(), 1, "{body}\n{errors:?}");
    assert_eq!(errors[0].code.as_deref(), Some(code), "{body}\n{errors:?}");
    assert!(errors[0].message.contains(message), "{body}\n{errors:?}");
}

#[test]
fn a_function_in_a_changing_bound_runs_before_every_pass() {
    for function in ["g(x) => x * 2", "g(x) =>\n    y = x * 2\n    y"] {
        for bound in ["n < 2 and g(3) > 0 ? 5 : 0", "n < 2 ? g(3) : 0", "g(3 - n)"] {
            let body =
                format!("{function}\nint n = 0\nfor i = 0 to ({bound})\n    n += 1\nplot(n)");
            every_bar(&body, &[if bound == "g(3 - n)" { 3.0 } else { 2.0 }]);
        }
        let growing = format!("{function}\nint n = 0\nfor i = 0 to g(math.min(n, 2))\n    n += 1\n    continue\nplot(n)");
        every_bar(&growing, &[5.0]);
    }
}

#[test]
fn the_start_end_and_step_run_in_order_and_only_the_end_repeats() {
    // The end runs for 0, 2 and the last failed test at 4.
    every_bar(
        "a = array.new_int()\nrecord(int k, int v) =>\n    a.push(k)\n    v\nint total = 0\nfor i = record(1, 0) to record(2, 3) by record(3, 2)\n    total += i\nplot(total)\nplot(a.size())\nplot(a.get(0) * 10000 + a.get(1) * 1000 + a.get(2) * 100 + a.get(3) * 10 + a.get(4))",
        &[2.0, 5.0, 12322.0],
    );
    // A call that needs no statements must not run twice on entry either.
    every_bar(
        "a = array.from(9, 0, 1, 1)\nint n = 0\nfor i = 0 to a.pop()\n    n += 1\nplot(n)\nplot(a.size())",
        &[2.0, 1.0],
    );
    every_bar(
        "a = array.new_int()\nlast() =>\n    a.push(1)\n    10\nfor i = 0 to last()\n    break\nplot(a.size())",
        &[1.0],
    );
}

#[test]
fn a_changing_bound_keeps_the_original_direction_and_counter_type() {
    every_bar(
        "last(x) => x + 0.5\nint n = 0\nfloat total = 0\nfor i = 5 to last(n) by 2\n    n += 1\n    total += i\nplot(n)\nplot(total)",
        &[2.0, 8.0],
    );
    every_bar(
        "last(float x) => x\nfloat n = 2.0\nfloat total = 0.0\nfor i = 0.0 to last(n) by 0.5\n    n -= 0.5\n    total += i\nplot(total)",
        &[1.5],
    );
    let invalid =
        run("last(x) => x\nint n = 2\nfor i = 0 to last(n) by input.int(0)\n    n -= 1\nplot(n)");
    assert_eq!(
        invalid.runtime_errors[0].message,
        "'step' in loop must be greater than zero."
    );
}

#[test]
fn fixed_stateful_bounds_match_storing_the_call_before_the_loop() {
    for end in [
        "int(ta.ema(close, 2)) % 3",
        "nz(ta.pivothigh(high, 2, 2)) > 0 ? 2 : 1",
        "close > ta.ema(close, len * 2) ? 3 : 1",
        "close > array.get(ta.pivot_point_levels(\"Traditional\", bar_index % 2 == 0), 0) ? 3 : 1",
        "close > array.get(ta.pivot_point_levels(\"Traditional\", timeframe.change(\"1D\")), 0) ? 3 : 1",
        "nz(ta.sma(close, len)) > 10 ? 2 : 1",
    ] {
        let source = format!("len = input.int(2)\nbound = {end}\nint n = 0\nint reference = 0\nfor i = 0 to ({end})\n    n += 1\nfor i = 0 to bound\n    reference += 1\nplot(n)\nplot(reference)");
        let measured = plots(&source);
        assert_eq!(measured[0], measured[1], "{end}");
    }
}

/// A function in the end can read an object that the loop leaves alone. The
/// second loop stores the call first, so both count the same passes.
#[test]
fn a_stateful_bound_reads_the_fields_of_an_object_that_the_loop_leaves_alone() {
    let types = "type S\n    float v\ntype T\n    int q\n\
                 g(S s) =>\n    e = ta.ema(s.v, 3)\n    e > 10 ? 3 : 1\n\
                 method span(S s) =>\n    e = ta.ema(s.v, 3)\n    e > 10 ? 3 : 1\n\
                 var s = S.new(0.0)\nvar other = s\nvar t = T.new(0)\ns.v := close\n";
    for call in ["g(s)", "s.span()"] {
        let measured = plots(&format!(
            "{types}bound = {call}\nint n = 0\nint reference = 0\nfor i = 0 to {call}\n    n += 1\nfor i = 0 to bound\n    reference += 1\nplot(n)\nplot(reference)"
        ));
        assert_eq!(measured[0], measured[1], "{call}");
        let differs = measured[0].iter().any(|passes| *passes != measured[0][0]);
        assert!(differs, "{call} never reaches both results");
        // The object itself, another name for it, any other object, or the
        // variable that holds it.
        for write in ["s.v += 1", "other.v += 1", "t.q := i", "s := S.new(1.0)"] {
            refused(
                &format!("{types}for i = 0 to {call}\n    {write}\nplot(s.v)"),
                "E0222",
                "stateful `ta.ema`",
            );
        }
    }
}

/// The contents of a collection can change without an assignment, so a call
/// that reads one is not known to be the same at every check.
#[test]
fn a_stateful_bound_over_a_collection_or_a_changing_persistent_value_is_refused() {
    for (function, call) in [
        ("g(a) =>\n    e = ta.ema(a.get(0), 3)\n    e > 10 ? 3 : 1", "g(a)"),
        ("g() =>\n    b = array.from(close, open)\n    e = ta.ema(b.avg(), 3)\n    e > 10 ? 3 : 1", "g()"),
        ("g() =>\n    var float m = 0\n    m := math.max(m, close)\n    e = ta.ema(m, 3)\n    e > 10 ? 3 : 1", "g()"),
    ] {
        refused(
            &format!("{function}\na = array.from(close)\nint n = 0\nfor i = 0 to {call}\n    n += 1\nplot(n)"),
            "E0222",
            "stateful `ta.ema`",
        );
    }
}

#[test]
fn a_stateful_bound_that_must_run_again_is_refused() {
    for bound in [
        "ta.ema(close + n, 2)",
        "ta.ema(close + n, len * 2)",
        "n < 2 ? ta.ema(close, 2) : 0",
    ] {
        refused(
            &format!("len = input.int(3)\nint n = 0\nfor i = 0 to ({bound})\n    n += 1\nplot(n)"),
            "E0222",
            "stateful `ta.ema`",
        );
    }
}

#[test]
fn pivot_point_levels_is_stateful_in_every_loop_body_and_in_an_inlined_call() {
    let levels = "array.get(ta.pivot_point_levels(\"Traditional\", bar_index % 2 == 0), 0)";
    for header in ["for i = 0 to 1", "while true", "for i in array.from(0, 1)"] {
        for value in [levels, "getLevel()"] {
            refused(&format!("getLevel() => {levels}\nfloat m = na\n{header}\n    m := {value}\n    break\nplot(m)"), "E0222", "stateful `ta.pivot_point_levels`");
        }
    }
}

#[test]
fn array_from_names_the_operand_limit() {
    let array = |count: usize| {
        format!(
            "plot(array.size(array.from({})))",
            vec!["1"; count].join(", ")
        )
    };
    every_bar(&array(255), &[255.0]);
    for count in [256, 300] {
        refused(&array(count), "E0204", "`array.from` expects at most 255");
    }
}

#[test]
fn an_initial_constant_does_not_survive_a_write_in_the_body() {
    every_bar(
        "visible(t) => color.t(color.new(color.red, t)) < 30\nint t = 0\nint n = 0\nfor i = 0 to (visible(t) ? 5 : 0)\n    t += 10\n    n += 1\nplot(n)",
        &[3.0],
    );
    for bound in ["ta.ema(close, len)", "average(len)"] {
        refused(
            &format!("average(int length) => ta.ema(close, length)\nint len = 1\nfor i = 0 to ({bound} > 10 ? 2 : 1)\n    len += 1\nplot(len)"),
            "E0219",
            "simple int",
        );
    }
}

#[test]
fn an_input_or_shadowed_guard_cannot_keep_a_changing_width_fixed() {
    for (declaration, body) in [
        ("off = input.bool(false)", "if off\n        w := 3"),
        ("off = false", "off = true\n    if off\n        w := 3"),
        ("off = false", "if off\n        w := 3\n    off := true"),
        ("off = false", "w := 1\n    if not off\n        w := 3"),
    ] {
        refused(
            &format!("{declaration}\nw = 1\nn = 0\nfor i = 0 to int(nz(ta.pivothigh(close, w, 1))) % 4\n    {body}\n    n += 1\nplot(n)"),
            "E0222",
            "cannot read its widths",
        );
    }
}

#[test]
fn the_step_can_write_a_field_between_the_first_and_second_check() {
    let decl = "type Settings\n    float level\nsettings = Settings.new(3.0)\nother = settings\nstep() =>\n    other.level := 0\n    1";
    every_bar(
        &format!("{decl}\nlevel() => int(settings.level)\nn = 0\nfor i = 0 to level() by step()\n    n += 1\nplot(n)"),
        &[1.0],
    );
    refused(
        &format!("{decl}\nn = 0\nfor i = 0 to int(nz(ta.pivothigh(settings.level, 2, 1))) by step()\n    n += 1\nplot(n)"),
        "E0222",
        "stateful `ta.pivothigh`",
    );
}
