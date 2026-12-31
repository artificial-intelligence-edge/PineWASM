//! A `while` condition is tested before every iteration, and so is everything
//! it needs.
//!
//! PineWASM inlines a user function by running its body statements ahead of
//! the statement that holds the call. A `while` condition is part of a
//! statement that tests it many times, so those statements must run inside the
//! loop. When they ran ahead of the loop, every test read the first result:
//! the loop ran until the instruction limit, or until a `break` in its body
//! left a wrong value behind.
//!
//! `while_condition.rs` in `pinewasm_aot` runs the same kind of scripts on
//! Standalone WebAssembly.
use pinewasm_compiler::{
    compile, compile_and_run, compile_and_run_with_libraries, CompileOptions, Diagnostic,
    MarketData, RunOptions, RunResult, Value,
};

const BARS: usize = 4;
const CLOSE: [f64; BARS] = [11.0, 12.5, 11.5, 14.0];

fn market() -> MarketData {
    MarketData {
        open: vec![10.0, 11.0, 12.0, 13.0],
        high: vec![15.0; BARS],
        low: vec![8.0; BARS],
        close: CLOSE.to_vec(),
        volume: vec![100.0; BARS],
        time: (0..BARS as i64)
            .map(|bar| 1_700_000_000_000 + bar * 60_000)
            .collect(),
        timeframe: "1".into(),
        ..MarketData::default()
    }
}

fn source(body: &str) -> String {
    format!("//@version=6\nindicator(\"While condition\")\n{body}\n")
}

fn run(body: &str) -> RunResult {
    compile_and_run(
        &source(body),
        &market(),
        CompileOptions::default(),
        &RunOptions::default(),
    )
}

/// Every plot of a run that must succeed, missing values as `None`.
fn plots(case: &str, run: &RunResult) -> Vec<Vec<Option<f64>>> {
    let errors: Vec<_> = run.diagnostics.iter().filter(|d| d.is_error()).collect();
    assert!(errors.is_empty(), "{case}: {errors:?}");
    assert!(
        run.runtime_errors.is_empty(),
        "{case}: {:?}",
        run.runtime_errors
    );
    assert_eq!(run.bars_executed as usize, BARS, "{case}");
    run.plots
        .iter()
        .map(|plot| {
            plot.values
                .iter()
                .map(|value| match value {
                    Value::Float(value) => Some(*value),
                    Value::Int(value) => Some(*value as f64),
                    Value::Na => None,
                    other => panic!("{case}: unexpected value {other:?}"),
                })
                .collect()
        })
        .collect()
}

/// `expected[i]` is plot `i`'s value on every bar.
fn assert_constant_plots(case: &str, body: &str, expected: &[f64]) {
    let expected: Vec<_> = expected
        .iter()
        .map(|value| vec![Some(*value); BARS])
        .collect();
    assert_eq!(plots(case, &run(body)), expected, "{case}");
}

fn errors(body: &str) -> Vec<Diagnostic> {
    compile(&source(body), CompileOptions::default())
        .diagnostics
        .into_iter()
        .filter(Diagnostic::is_error)
        .collect()
}

/// A helper of each shape that hoists statements, and the condition that
/// calls it. Every loop counts `i` up from 0 and must stop at 4.
const STOPS_AT_FOUR: &[(&str, &str, &str)] = &[
    (
        "function with a local",
        "below(x) =>\n    y = x + 1\n    y < 5",
        "below(i)",
    ),
    ("one-line function", "below(x) => x < 4", "below(i)"),
    (
        "function reading a global",
        "int limit = 4\nbelow(x) =>\n    gap = limit - x\n    gap > 0",
        "below(i)",
    ),
    (
        "right operand of and",
        "below(x) =>\n    y = x + 1\n    y < 5",
        "i < 50 and below(i)",
    ),
    (
        "left operand of and",
        "below(x) =>\n    y = x + 1\n    y < 5",
        "below(i) and i < 50",
    ),
    (
        "right operand of or",
        "below(x) =>\n    y = x + 1\n    y < 5",
        "i < 2 or below(i)",
    ),
    (
        "not",
        "reached(x) =>\n    y = x - 4\n    y >= 0",
        "not reached(i)",
    ),
    (
        "ternary condition and arm",
        "below(x, n) =>\n    y = n - x\n    y > 0",
        "below(i, 2) ? true : below(i, 4)",
    ),
    (
        "comparison with a numeric function",
        "twice(x) =>\n    y = x * 2\n    y",
        "twice(i) < 8",
    ),
    (
        "function calling a function",
        "gap(a, b) =>\n    d = b - a\n    d\nbelow(x) =>\n    g = gap(x, 4)\n    g > 0",
        "below(i)",
    ),
    (
        "if expression",
        "below(x) =>\n    r = if x < 3\n        true\n    else\n        x == 3\n    r",
        "below(i)",
    ),
    (
        "switch",
        "below(x) =>\n    switch\n        x < 2 => true\n        x < 4 => true\n        => false",
        "below(i)",
    ),
    (
        "function with a counted loop",
        "below(x) =>\n    int sum = 0\n    for k = 0 to x\n        sum += k\n    sum < 10",
        "below(i)",
    ),
    (
        "function with a while loop whose condition calls a function",
        "lt(a, b) =>\n    d = b - a\n    d > 0\nbelow(x) =>\n    int n = 0\n    while lt(n, x)\n        n += 1\n    n < 4",
        "below(i)",
    ),
    (
        "method",
        "type Limit\n    int top\nmethod above(Limit this, int x) =>\n    t = this.top\n    t > x\nlimit = Limit.new(4)",
        "limit.above(i)",
    ),
    (
        "a missing comparison counts as false",
        "below(x) =>\n    float y = x == 4 ? na : 1.0\n    y > 0",
        "below(i)",
    ),
];

#[test]
fn a_function_in_the_condition_runs_before_every_iteration() {
    for (case, helpers, condition) in STOPS_AT_FOUR {
        assert_constant_plots(
            case,
            &format!("{helpers}\nint i = 0\nwhile {condition}\n    i += 1\nplot(i)"),
            &[4.0],
        );
        // The `break` used to end a loop that ignored its own condition, with
        // 11 here and no error.
        assert_constant_plots(
            &format!("{case}, with a break"),
            &format!(
                "{helpers}\nint i = 0\nwhile {condition}\n    i += 1\n    if i > 10\n        break\nplot(i)"
            ),
            &[4.0],
        );
    }
}

#[test]
fn a_condition_that_starts_false_skips_the_body() {
    assert_constant_plots(
        "false at once",
        "below(x) =>\n    y = x + 1\n    y < 5\nint i = 9\nint runs = 0\nwhile below(i)\n    runs += 1\n    i += 1\nplot(i)\nplot(runs)",
        &[9.0, 0.0],
    );
}

#[test]
fn continue_tests_the_condition_again() {
    assert_constant_plots(
        "continue",
        "below(x, n) =>\n    d = n - x\n    d > 0\nint i = 0\nint odd = 0\nwhile below(i, 6)\n    i += 1\n    if i % 2 == 0\n        continue\n    odd += 1\nplot(i)\nplot(odd)",
        &[6.0, 3.0],
    );
}

#[test]
fn nested_loops_test_their_own_conditions() {
    // The inner `break` leaves only the inner loop; the outer condition is
    // then tested again.
    assert_constant_plots(
        "nested",
        "below(x, n) =>\n    d = n - x\n    d > 0\nint i = 0\nint inner = 0\nwhile below(i, 3)\n    int j = 0\n    while below(j, 5)\n        j += 1\n        if j > i\n            break\n        inner += 1\n    i += 1\nplot(i)\nplot(inner)",
        &[3.0, 3.0],
    );
    assert_constant_plots(
        "inside a counted loop",
        "below(x, n) =>\n    d = n - x\n    d > 0\nint total = 0\nfor k = 1 to 3\n    int i = 0\n    while below(i, k)\n        i += 1\n        total += 1\nplot(total)",
        &[6.0],
    );
}

#[test]
fn a_loop_inside_a_function_tests_its_condition_at_each_call_site() {
    assert_constant_plots(
        "function body",
        "below(x, n) =>\n    d = n - x\n    d > 0\ncount(n) =>\n    int i = 0\n    while below(i, n)\n        i += 1\n    i\nplot(count(2))\nplot(count(5))",
        &[2.0, 5.0],
    );
}

#[test]
fn effects_in_the_condition_run_once_per_test_in_source_order() {
    // Each bar tests the condition three times. Every test pops first and
    // pushes after, so the pops see 3, then the 100 of the test before, and
    // the array keeps its length.
    assert_constant_plots(
        "pop, then a function that pushes",
        "a = array.from(1.0, 2.0, 3.0)\npush() =>\n    array.push(a, 100.0)\n    0.0\nfloat sum = 0.0\nint i = 0\npopped() =>\n    array.last(a)\nwhile array.pop(a) + push() > 0 and i < 2\n    sum += popped()\n    i += 1\nplot(i)\nplot(array.size(a))\nplot(array.get(a, 1))\nplot(array.last(a))\nplot(sum)",
        &[2.0, 3.0, 2.0, 100.0, 200.0],
    );
}

#[test]
fn a_persistent_local_of_the_function_advances_on_every_test() {
    // The function runs for each test: three that pass and the one that ends
    // the loop.
    let body = "below(x) =>\n    var int tests = 0\n    tests += 1\n    array.push(log, tests)\n    x < 3\n";
    let script =
        format!("var log = array.new_int()\n{body}int i = 0\nwhile below(i)\n    i += 1\nplot(i)\nplot(array.last(log))");
    assert_eq!(
        plots("persistent local", &run(&script)),
        [
            vec![Some(3.0); BARS],
            vec![Some(4.0), Some(8.0), Some(12.0), Some(16.0)],
        ]
    );
}

#[test]
fn the_condition_matches_the_same_test_written_in_the_body() {
    // `while true` with the test as its first statement always ran the test on
    // every iteration, so it gives the expected values here.
    let helpers = "below(x, n) =>\n    d = n - x\n    d > 0\ndrain(array<float> from, float over) =>\n    v = array.size(from) > 0 ? array.pop(from) : 0.0\n    v > over\nroot(x) =>\n    r = math.sqrt(x)\n    r\n";
    for condition in [
        "below(i, 7) and not below(close, i)",
        "drain(a, 1.5) or below(i, 2)",
        "below(i, 3) ? drain(a, 0.5) : below(i, 6)",
        "math.abs(root(i) - 2) > 0.1",
        "nz(close[i], 0) > 0 and below(i, 9)",
        "(below(i, 2) or drain(a, 2.5)) and (below(i, 5) or below(total, 12))",
    ] {
        let loop_over = |open: &str, close: &str, pad: &str| {
            format!(
                "{helpers}a = array.from(1.0, 2.0, 3.0, 4.0)\nint i = 0\nint total = 0\n{open}{pad}    i += 1\n{pad}    if i == 2\n{pad}        continue\n{pad}    total += i\n{pad}    if total > 40\n{pad}        break\n{close}plot(i)\nplot(total)\nplot(array.size(a))"
            )
        };
        let tested = loop_over(&format!("while {condition}\n"), "", "");
        let written = loop_over(
            &format!("while true\n    if {condition}\n"),
            "    else\n        break\n",
            "    ",
        );
        assert_eq!(
            plots(condition, &run(&tested)),
            plots(condition, &run(&written)),
            "{condition}"
        );
    }
}

#[test]
fn a_library_function_in_the_condition_runs_before_every_iteration() {
    let library = "//@version=6\nlibrary(\"Bounds\")\nexport below(int x, int n) =>\n    d = n - x\n    d > 0\n";
    let run = compile_and_run_with_libraries(
        &source("import tester/Bounds/1 as b\nint i = 0\nwhile b.below(i, 4)\n    i += 1\nplot(i)"),
        &[("tester/Bounds/1".into(), library.into())],
        &market(),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert_eq!(plots("library", &run), [vec![Some(4.0); BARS]]);
}

#[test]
fn a_stateful_call_the_loop_cannot_change_runs_once_per_bar() {
    // Every condition below compares `ta.ema(close, 3)` with a level that
    // rises by 0.5 per iteration. The average must advance once per bar, not
    // once per test, while the level must follow the loop.
    let expected = [
        vec![Some(0.0), Some(0.0), Some(1.0), Some(3.0)],
        // The plotted average has a call site of its own.
        vec![None, None, Some(35.0 / 3.0), Some(12.833333333333332)],
    ];
    let stored = "e = ta.ema(close, 3)\nint i = 0\nwhile nz(e, 0) > 11.4 + i * 0.5\n    i += 1\nplot(i)\nplot(e)";
    assert_eq!(
        plots("stored before the loop", &run(stored))[0],
        expected[0]
    );
    for (case, helpers, condition) in [
        (
            "in a function",
            "trend() =>\n    e = ta.ema(close, 3)\n    nz(e, 0)",
            "trend() > 11.4 + i * 0.5",
        ),
        (
            "on the right",
            "trend() =>\n    e = ta.ema(close, 3)\n    nz(e, 0)",
            "11.4 + i * 0.5 < trend()",
        ),
        (
            "through a parameter",
            "avg(src, int len) =>\n    e = ta.ema(src, len)\n    nz(e, 0)\ntrend() =>\n    a = avg(close, 3)\n    a",
            "trend() > 11.4 + i * 0.5",
        ),
        (
            "through a tuple",
            "both() =>\n    e = ta.ema(close, 3)\n    [e, close]\ntrend() =>\n    [e, c] = both()\n    c > 0 ? nz(e, 0) : 0.0",
            "trend() > 11.4 + i * 0.5",
        ),
        (
            "used by a branch",
            "trend() =>\n    e = ta.ema(close, 3)\n    if na(e)\n        0.0\n    else\n        e",
            "trend() > 11.4 + i * 0.5",
        ),
        (
            "beside an argument that changes",
            "over(x) =>\n    e = ta.ema(close, 3)\n    nz(e, 0) > 11.4 + x * 0.5",
            "over(i)",
        ),
        (
            "beside a local that changes",
            "over(x) =>\n    e = ta.ema(close, 3)\n    level = 11.4 + x * 0.5\n    nz(e, 0) > level",
            "over(i)",
        ),
        (
            "in one expression with an argument that changes",
            "over(x) =>\n    gap = nz(ta.ema(close, 3), 0) - x * 0.5\n    gap > 11.4",
            "over(i)",
        ),
        (
            "in a variable that is then reassigned",
            "over(x) =>\n    float e = ta.ema(close, 3)\n    e -= x * 0.5\n    nz(e, 0) > 11.4",
            "over(i)",
        ),
        (
            "beside a persistent constant",
            "over(x) =>\n    var float base = 11.4\n    gap = ta.ema(close, 3) - base\n    level = x * 0.5\n    nz(gap, 0) > level",
            "over(i)",
        ),
        (
            "after a loop of the function",
            "over(x) =>\n    float sum = 0.0\n    for k = 1 to 3\n        sum += close\n    e = ta.ema(sum / 3, 3)\n    level = 11.4 + x * 0.5\n    nz(e, 0) > level",
            "over(i)",
        ),
        (
            "stored in a collection",
            "seen = array.new_float()\nover(x) =>\n    array.push(seen, ta.ema(close, 3))\n    nz(array.last(seen), 0) > 11.4 + x * 0.5",
            "over(i)",
        ),
        (
            "stored in a field",
            "type Trend\n    float value = 0.0\ntrend = Trend.new()\nover(x) =>\n    trend.value := ta.ema(close, 3)\n    nz(trend.value, 0) > 11.4 + x * 0.5",
            "over(i)",
        ),
        (
            "written to the log",
            "over(x) =>\n    log.info(\"{0}\", ta.sma(close, 2))\n    e = ta.ema(close, 3)\n    nz(e, 0) > 11.4 + x * 0.5",
            "over(i)",
        ),
        (
            "at the start of a counted loop",
            "over(x) =>\n    float gap = 0.0\n    for first = nz(ta.ema(close, 3), 0) to 100\n        gap := first - x * 0.5\n        break\n    gap > 11.4",
            "over(i)",
        ),
        (
            "in a point of a drawing",
            "over(x) =>\n    mark = label.new(chart.point.now(nz(ta.ema(close, 3), 0)), \"e\")\n    mark.get_y() > 11.4 + x * 0.5",
            "over(i)",
        ),
        (
            "in a variable whose first value a changing argument needs",
            "over(x) =>\n    float v = nz(ta.ema(close, 3), 0)\n    level = x * 0.5 - v\n    v := -11.4\n    v > level",
            "over(i)",
        ),
        (
            "in variables whose first values its loops need",
            "over(x) =>\n    float a = 1.0\n    float b = 0.5\n    float c = 11.4\n    float level = 0.0\n    int n = 0\n    while n < a * x\n        level += b\n        n += 1\n    for k = 1 to 1\n        level += c\n    a := 0.0\n    b := 0.0\n    c := 0.0\n    e = ta.ema(close, 3)\n    nz(e, 0) > level + a + b + c",
            "over(i)",
        ),
        (
            "in the first operand of an and, beside a function that changes",
            "below(x) =>\n    y = x + 1\n    y < 5",
            "nz(ta.ema(close, 3), 0) > 11.4 + i * 0.5 and below(i)",
        ),
        (
            "in the condition of a ternary, beside a function that changes",
            "below(x) =>\n    y = x + 1\n    y < 5",
            "nz(ta.ema(close, 3), 0) > 11.4 + i * 0.5 ? below(i) : false",
        ),
        (
            "in the condition of an if",
            "over(x) =>\n    r = false\n    if nz(ta.ema(close, 3), 0) > 11.4 + x * 0.5\n        r := true\n    r",
            "over(i)",
        ),
        (
            "in a branch that the loop cannot change",
            "over(x) =>\n    float e = 0.0\n    if bar_index >= 0\n        e := nz(ta.ema(close, 3), 0)\n    e > 11.4 + x * 0.5",
            "over(i)",
        ),
        (
            "as the step of a counted loop",
            "over(x) =>\n    float gap = 0.0\n    for first = 0.0 to 100 by nz(ta.ema(close, 3), 1)\n        gap := first - x * 0.5\n        if first > 0\n            break\n    gap > 11.4",
            "over(i)",
        ),
        (
            "over the result of a while loop",
            "over(x) =>\n    float sum = 0.0\n    int k = 0\n    while true\n        sum += close\n        k += 1\n        if k == 3\n            break\n    e = ta.ema(sum / 3, 3)\n    level = 11.4 + x * 0.5\n    nz(e, 0) > level",
            "over(i)",
        ),
        (
            "beside a while loop that tests the argument",
            "over(x) =>\n    int n = 0\n    while n < x\n        n += 1\n    e = ta.ema(close, 3)\n    level = 11.4 + n * 0.5\n    nz(e, 0) > level",
            "over(i)",
        ),
        (
            "beside a while loop that stores the argument",
            "over(x) =>\n    float level = 0.0\n    while level == 0\n        level := 11.4 + x * 0.5\n    e = ta.ema(close, 3)\n    nz(e, 0) > level",
            "over(i)",
        ),
        (
            "beside a counted loop up to the argument",
            "over(x) =>\n    float level = 10.9\n    for k = 0 to x\n        level += 0.5\n    e = ta.ema(close, 3)\n    nz(e, 0) > level",
            "over(i)",
        ),
        (
            "beside a counted loop from the argument",
            "over(x) =>\n    float level = 13.4\n    for k = x to 3\n        level -= 0.5\n    e = ta.ema(close, 3)\n    nz(e, 0) > level",
            "over(i)",
        ),
        (
            "beside a counted loop that steps by the argument",
            "over(x) =>\n    float level = 0.0\n    for k = 0 to 9 by x + 1\n        if k > 0\n            level := 10.9 + k * 0.5\n            break\n    e = ta.ema(close, 3)\n    nz(e, 0) > level",
            "over(i)",
        ),
        (
            "beside a branch that the argument selects",
            "over(x) =>\n    float level = 11.4\n    if x > 0\n        level := 11.9\n    if x > 1\n        level := 12.4\n    if x > 2\n        level := 12.9\n    e = ta.ema(close, 3)\n    nz(e, 0) > level",
            "over(i)",
        ),
        (
            "beside a branch that stores the argument",
            "over(x) =>\n    float level = 0.0\n    if close > 0\n        level := 11.4 + x * 0.5\n    e = ta.ema(close, 3)\n    nz(e, 0) > level",
            "over(i)",
        ),
        (
            "over a variable stored twice, read again after that",
            "over(x) =>\n    float src = open\n    if close > 0\n        src := close\n    e = ta.ema(src, 3)\n    level = 11.4 + x * 0.5 + src * 0\n    nz(e, 0) > level",
            "over(i)",
        ),
        (
            "over a persistent variable that every check stores again",
            "over(x) =>\n    var float held = 0.0\n    if close > 0\n        held := close\n    e = ta.ema(held, 3)\n    level = 11.4 + x * 0.5\n    nz(e, 0) > level",
            "over(i)",
        ),
        (
            "beside a collection that changes",
            "levels = array.from(11.4)\nover() =>\n    e = ta.ema(close, 3)\n    level = array.last(levels)\n    nz(e, 0) > level",
            "over()",
        ),
        (
            "after a collection read in source order",
            "levels = array.from(11.4)\ntrend() =>\n    e = ta.ema(close, 3)\n    nz(e, 0)",
            "array.last(levels) < trend()",
        ),
        (
            "in the condition itself, beside a function that changes",
            "level(x) =>\n    y = 11.4 + x * 0.5\n    y",
            "nz(ta.ema(close, 3), 0) > level(i)",
        ),
        (
            "before a function that changes",
            "below(x) =>\n    y = x + 1\n    y < 4\ntrend() =>\n    e = ta.ema(close, 3)\n    nz(e, 0)",
            "trend() > 11.4 + i * 0.5 and below(i)",
        ),
    ] {
        // A condition that reads `levels` sees the level that the body pushed.
        let levels = if helpers.contains("levels") {
            "    array.push(levels, 11.4 + i * 0.5)\n"
        } else {
            ""
        };
        let script = format!(
            "{helpers}\nint i = 0\nwhile {condition}\n    i += 1\n{levels}plot(i)\nplot(ta.ema(close, 3))"
        );
        assert_eq!(plots(case, &run(&script)), expected, "{case}");
    }
}

/// `ta.vwap` needs statements of its own, so the condition reads the average
/// that holds the bar once, however many checks the loop makes.
#[test]
fn a_while_condition_counts_each_bar_of_ta_vwap_once() {
    // The hlc3 of the bars is (23 + close) / 3 and every volume is the same.
    // The averages are 11.333, 11.583, 11.556 and 11.75.
    for (case, body, expected) in [
        (
            "a condition that always reads it",
            "int i = 0\nwhile 11.3 + i * 0.04 < ta.vwap\n    i += 1\nplot(i)",
            [1.0, 8.0, 7.0, 12.0],
        ),
        (
            "a condition that may skip it by a value the loop cannot change",
            "int i = 0\nbool up = close > 0\nwhile (up and ta.vwap >= 11.57) and i < 50\n    i += 1\nplot(i)",
            [0.0, 50.0, 0.0, 50.0],
        ),
    ] {
        assert_eq!(plots(case, &run(body)), [expected.map(Some).to_vec()], "{case}");
    }
}

#[test]
fn per_call_site_history_also_runs_once_per_bar() {
    // Compound history keeps a stored value per bar, and `timeframe.change`
    // its last bucket. The bars open at minutes 13 to 16, so a five-minute
    // bucket change occurs only on the third bar.
    for (case, helper, condition, expected) in [
        (
            "history of an expression",
            "rising() =>\n    before = (close - open)[1]\n    close - open >= nz(before, 0)\n",
            "rising() and i < 3",
            [3.0, 3.0, 0.0, 3.0],
        ),
        (
            "timeframe.change",
            "",
            "timeframe.change(\"5\") and i < 3",
            [0.0, 0.0, 3.0, 0.0],
        ),
        (
            "not timeframe.change",
            "",
            "not timeframe.change(\"5\") and i < 3",
            [3.0, 3.0, 0.0, 3.0],
        ),
        (
            // A tuple element that is then reassigned. Both bands of length 1
            // equal the close, so the loop counts `close - 9` up.
            "one value of a tuple",
            "over(x) =>\n    [mid, up, low] = ta.bb(close, 1, 1)\n    mid -= x\n    mid > 9\n",
            "over(i)",
            [2.0, 4.0, 3.0, 5.0],
        ),
        (
            // A second call on an anchor bar would close that period again
            // and return other levels.
            "ta.pivot_point_levels",
            "pivot() =>\n    levels = ta.pivot_point_levels(\"Traditional\", bar_index % 2 == 0)\n    p = nz(array.get(levels, 0), 0)\n    p\nstored = pivot()\n",
            "pivot() == stored and i < 3",
            [3.0; BARS],
        ),
        (
            // Each call returns an array of its own, so a check never sees
            // the value that the check before it added.
            "an array of levels that the function changes",
            "full(x) =>\n    levels = ta.pivot_point_levels(\"Traditional\", bar_index % 2 == 0)\n    array.push(levels, 1.0)\n    array.size(levels) == 12 and x < 3\n",
            "full(i)",
            [3.0; BARS],
        ),
        (
            "after an and that the loop cannot change",
            "up() =>\n    e = ta.sma(close, 2)\n    close > e\n",
            "bar_index >= 0 and up() and i < 3",
            [0.0, 3.0, 0.0, 3.0],
        ),
        (
            // The length is invalid from the last bar on, so this initializer
            // must run on the first bar only.
            "a persistent variable's initializer",
            "first() =>\n    var float value = ta.sma(close, bar_index < 3 ? 1 : 0)\n    value\n",
            "first() > 0 and i < 3",
            [3.0; BARS],
        ),
        (
            "a persistent initializer after an and",
            "base() =>\n    var float first = ta.sma(close, 1)\n    first\n",
            "bar_index >= 0 and base() > 0 and i < 3",
            [3.0; BARS],
        ),
        (
            "a persistent initializer that reads the argument",
            "base(x) =>\n    var float first = ta.sma(close + x, 1)\n    first > 0 and x < 3\n",
            "base(i)",
            [3.0; BARS],
        ),
        (
            "a persistent initializer in a branch that the argument selects",
            "base(x) =>\n    float r = 0.0\n    if x < 3\n        var float first = ta.sma(close, 1)\n        r := first\n    r > 0\n",
            "base(i)",
            [3.0; BARS],
        ),
        (
            // The third bar closes below its open.
            "a persistent variable stored and then read after an and",
            "rose() =>\n    var bool up = false\n    if close > open\n        up := true\n    if close < open\n        up := false\n    ta.barssince(up) == 0\n",
            "bar_index >= 0 and rose() and i < 3",
            [3.0, 3.0, 0.0, 3.0],
        ),
        (
            // Only the third bar takes the `else`, with the second bar's close.
            "a persistent variable stored in one branch and read in the other",
            "high_mark() =>\n    var float last = 1.0\n    float mark = 5.0\n    if close > open\n        last := close\n    else\n        mark := last\n    ta.sma(mark, 1) > 6\n",
            "high_mark() and i < 3",
            [0.0, 0.0, 3.0, 0.0],
        ),
        (
            "timeframe.change in a function, with an argument that changes",
            "fresh(x) =>\n    c = timeframe.change(\"5\")\n    n = x + 1\n    c and n < 4\n",
            "fresh(i)",
            [0.0, 0.0, 3.0, 0.0],
        ),
    ] {
        let script = format!("{helper}int i = 0\nwhile {condition}\n    i += 1\nplot(i)");
        assert_eq!(
            plots(case, &run(&script)),
            [expected.map(Some).to_vec()],
            "{case}"
        );
    }
}

#[test]
fn a_call_that_a_check_may_skip_stays_accepted_in_a_plain_loop() {
    // Nothing in the loop can affect `up`, so the loop keeps its plain form and
    // the average runs in the condition itself. It gives the same value
    // however often it runs on a bar.
    assert_eq!(
        plots(
            "after a function that the loop cannot change",
            &run("up() =>\n    gap = close - open\n    gap > 0\nint i = 0\nwhile up() and ta.sma(close, 2) > 0 and i < 3\n    i += 1\nplot(i)"),
        ),
        [[0.0, 3.0, 0.0, 3.0].map(Some).to_vec()]
    );
}

#[test]
fn a_stateful_call_may_read_an_earlier_bar_of_a_variable_the_loop_assigns() {
    // The loop assigns `i`, but no assignment changes what `i` was one bar
    // ago, so the call gets the same argument at every check.
    for (case, helper, condition, stored) in [
        (
            "a global",
            "calm() =>\n    e = ta.sma(i[1], 2)\n    nz(e, 0) < 3\n",
            "calm()",
            "nz(ta.sma(i[1], 2), 0) < 3",
        ),
        (
            "a parameter",
            "calm(x) =>\n    e = ta.sma(x[1], 2)\n    nz(e, 0) < 3 and x < 99\n",
            "calm(i)",
            "nz(ta.sma(i[1], 2), 0) < 3",
        ),
        (
            "history of an expression",
            "calm() =>\n    before = (i[1] + 1)[1]\n    nz(before, 0) < 4\n",
            "calm()",
            "nz((i[1] + 1)[1], 0) < 4",
        ),
    ] {
        let tested = format!(
            "int i = 0\n{helper}while {condition} and i < bar_index + 2\n    i += 1\nplot(i)"
        );
        let written = format!(
            "int i = 0\ncalm = {stored}\nwhile calm and i < bar_index + 2\n    i += 1\nplot(i)"
        );
        let expected = [vec![Some(2.0), Some(3.0), Some(4.0), Some(0.0)]];
        assert_eq!(plots(case, &run(&written)), expected, "{case}, stored");
        assert_eq!(plots(case, &run(&tested)), expected, "{case}");
    }
}

#[test]
fn a_stateful_call_that_would_run_for_every_check_is_e0222() {
    for (case, body, construct, at) in [
        (
            "its source changes in the loop",
            "over(x) =>\n    e = ta.ema(close + x, 3)\n    e > 0\nint i = 0\nwhile over(i)\n    i += 1\nplot(i)",
            "stateful `ta.ema`",
            "ta.ema(close + x, 3)",
        ),
        (
            "its source is a local computed from a global that the loop assigns",
            "int i = 0\nover() =>\n    shifted = close + i\n    e = ta.rsi(shifted, 3)\n    e > 50\nwhile over()\n    i += 1\nplot(i)",
            "stateful `ta.rsi`",
            "ta.rsi(shifted, 3)",
        ),
        (
            "its source is reassigned from the loop's variable",
            "over(x) =>\n    float src = close\n    src += x\n    e = ta.ema(src, 3)\n    e > 0\nint i = 0\nwhile over(i)\n    i += 1\nplot(i)",
            "stateful `ta.ema`",
            "ta.ema(src, 3)",
        ),
        (
            "its source is a collection element",
            "a = array.from(1.0)\nover() =>\n    e = ta.ema(array.get(a, 0), 3)\n    n = array.size(a)\n    e > n\nwhile over()\n    array.set(a, 0, 0.0)\nplot(1)",
            "stateful `ta.ema`",
            "ta.ema(array.get(a, 0), 3)",
        ),
        (
            "its source is the text of a collection",
            "a = array.from(1.0)\nover() =>\n    e = ta.ema(str.length(str.tostring(a)), 3)\n    e > 2\nwhile over()\n    array.clear(a)\nplot(1)",
            "stateful `ta.ema`",
            "ta.ema(str.length(str.tostring(a)), 3)",
        ),
        (
            "its source is random",
            "over() =>\n    e = ta.ema(math.random(), 3)\n    e > 2\nwhile over()\n    break\nplot(1)",
            "stateful `ta.ema`",
            "ta.ema(math.random(), 3)",
        ),
        (
            "a pivot with fixed widths whose source changes in the loop",
            "over(x) =>\n    p = ta.pivothigh(close + x, 1, 1)\n    nz(p) > 0\nint i = 0\nwhile over(i)\n    i += 1\nplot(i)",
            "stateful `ta.pivothigh`",
            "ta.pivothigh(close + x, 1, 1)",
        ),
        (
            "a pivot whose width the check before changed",
            "over() =>\n    var int width = 1\n    p = ta.pivothigh(close, width, 1)\n    width := width % 3 + 1\n    nz(p) > 0\nint i = 0\nwhile over() and i < 3\n    i += 1\nplot(i)",
            "stateful `ta.pivothigh`",
            "ta.pivothigh(close, width, 1)",
        ),
        (
            "the end of a counted loop depends on the outer condition",
            "over(x) =>\n    float sum = 0.0\n    for k = 0 to ta.ema(close + x, 3)\n        sum += x\n    sum < 9\nint i = 0\nwhile over(i)\n    i += 1\nplot(i)",
            "stateful `ta.ema`",
            "ta.ema(close + x, 3)",
        ),
        (
            "its source is on a bar chosen at run time, which may be this one",
            "int i = 0\nover(int back) =>\n    e = ta.ema(i[back], 3)\n    nz(e, 0) < 5\nwhile over(bar_index % 2)\n    i += 1\nplot(i)",
            "stateful `ta.ema`",
            "ta.ema(i[back], 3)",
        ),
        (
            "its source counts the checks",
            "over() =>\n    var int tests = 0\n    tests += 1\n    ta.ema(close + tests, 3) > 20\nint i = 0\nwhile over()\n    i += 1\nplot(i)",
            "stateful `ta.ema`",
            "ta.ema(close + tests, 3)",
        ),
        (
            "only some checks reach it",
            "up() =>\n    e = ta.sma(close, 2)\n    close > e\nint i = 0\nwhile i < 3 and up()\n    i += 1\nplot(i)",
            "stateful `ta.sma`",
            "ta.sma(close, 2)",
        ),
        (
            "only some checks reach it in the condition itself",
            "below(x) =>\n    y = x + 1\n    y < 5\nint i = 0\nwhile below(i) and ta.ema(close, 3) > 0\n    i += 1\nplot(i)",
            "stateful `ta.ema`",
            "ta.ema(close, 3)",
        ),
        (
            "its source is what the check before stored, through a loop",
            "over() =>\n    var float last = 0.0\n    float before = 0.0\n    for k = 1 to 2\n        if k == 2\n            last := close\n        if k == 1\n            before := last\n    e = ta.ema(before, 3)\n    e > 0\nint i = 0\nwhile over() and i < 3\n    i += 1\nplot(i)",
            "stateful `ta.ema`",
            "ta.ema(before, 3)",
        ),
        (
            "its source is what the check before stored, in a branch",
            "over() =>\n    var float last = 0.0\n    float lost = 0.0\n    before = last\n    if close < 0\n        lost := 1.0\n    else\n        last := close\n    e = ta.ema(before, 3)\n    e > lost\nint i = 0\nwhile over() and i < 3\n    i += 1\nplot(i)",
            "stateful `ta.ema`",
            "ta.ema(before, 3)",
        ),
        (
            "its source depends on what the check before stored",
            "over() =>\n    var bool was_up = false\n    float src = open\n    if was_up\n        src := close\n    was_up := close > open\n    e = ta.ema(src, 3)\n    e > 0\nint i = 0\nwhile over() and i < 3\n    i += 1\nplot(i)",
            "stateful `ta.ema`",
            "ta.ema(src, 3)",
        ),
        (
            "an effect beside it must run for every check",
            "seen = array.new_float()\nover() =>\n    array.push(seen, close)\n    e = ta.sma(close, 2)\n    e > 0\nint i = 0\nwhile bar_index >= 0 and over() and i < 3\n    i += 1\nplot(i)",
            "stateful `ta.sma`",
            "ta.sma(close, 2)",
        ),
        (
            "only some checks reach it after an or",
            "below(x) =>\n    y = x + 1\n    y < 5\nint i = 0\nwhile below(i) or ta.ema(close, 3) > 99\n    i += 1\nplot(i)",
            "stateful `ta.ema`",
            "ta.ema(close, 3)",
        ),
        (
            "only some checks reach it in an arm",
            "below(x) =>\n    y = x + 1\n    y < 5\nint i = 0\nwhile below(i) ? ta.ema(close, 3) > 0 : false\n    i += 1\nplot(i)",
            "stateful `ta.ema`",
            "ta.ema(close, 3)",
        ),
        (
            "only some checks reach it in a branch",
            "over(x) =>\n    r = 0.0\n    if x > 1\n        r := ta.sma(close, 2)\n    r >= 0 and x < 3\nint i = 0\nwhile over(i)\n    i += 1\nplot(i)",
            "stateful `ta.sma`",
            "ta.sma(close, 2)",
        ),
        (
            "its source changes and it returns several values",
            "over(x) =>\n    [mid, up, low] = ta.bb(close + x, 3, 1)\n    mid > 12 and up > low\nint i = 0\nwhile over(i)\n    i += 1\nplot(i)",
            "stateful `ta.bb`",
            "ta.bb(close + x, 3, 1)",
        ),
        (
            "the levels restart on a bar that the loop chooses",
            "over(x) =>\n    levels = ta.pivot_point_levels(\"Traditional\", x > 1)\n    array.size(levels) > x\nint i = 0\nwhile over(i)\n    i += 1\nplot(i)",
            "stateful `ta.pivot_point_levels`",
            "ta.pivot_point_levels(\"Traditional\", x > 1)",
        ),
        (
            "its length is a constant until the loop changes it",
            "over(int len) =>\n    e = ta.sma(close, len)\n    e > 0\nint len = 1\nwhile over(len)\n    len += 1\nplot(len)",
            "stateful `ta.sma`",
            "ta.sma(close, len)",
        ),
        (
            "its timeframe is a constant until the loop changes it",
            "fresh(string tf) =>\n    c = timeframe.change(tf)\n    c\nstring tf = \"5\"\nwhile fresh(tf)\n    tf := \"D\"\nplot(1)",
            "stateful `timeframe.change`",
            "timeframe.change(tf)",
        ),
        (
            "timeframe.change that only some checks reach",
            "int i = 0\nwhile i < 3 and timeframe.change(\"5\")\n    i += 1\nplot(i)",
            "stateful `timeframe.change`",
            "timeframe.change(\"5\")",
        ),
        (
            // Each check would count the bar once more. `ta.vwap` reads its
            // day in statements of their own, as `ta.vwap(close)` does.
            "ta.vwap that only some checks reach",
            "int i = 0\nwhile i < 2 and close > ta.vwap\n    i += 1\nplot(i)",
            "stateful `ta.vwap`",
            "ta.vwap",
        ),
        (
            "ta.vwap in one arm of a conditional",
            "int i = 0\nwhile (i < 2 ? close >= ta.vwap : false)\n    i += 1\nplot(i)",
            "stateful `ta.vwap`",
            "ta.vwap",
        ),
        (
            "ta.vwap after an or",
            "int i = 0\nwhile not (i >= 2 or close < ta.vwap)\n    i += 1\nplot(i)",
            "stateful `ta.vwap`",
            "ta.vwap",
        ),
        (
            "ta.vwap of a source without an anchor",
            "int i = 0\nwhile i < 2 and close > ta.vwap(close)\n    i += 1\nplot(i)",
            "stateful `ta.vwap`",
            "ta.vwap(close)",
        ),
        (
            "history of an expression that changes in the loop",
            "over(x) =>\n    before = (close - x)[1]\n    before > 0\nint i = 0\nwhile over(i)\n    i += 1\nplot(i)",
            "history of an expression",
            "(close - x)[1]",
        ),
    ] {
        let found = errors(body);
        assert_eq!(found.len(), 1, "{case}: {found:?}");
        assert_eq!(found[0].code.as_deref(), Some("E0222"), "{case}");
        assert_eq!(
            found[0].message,
            format!("{construct} cannot run again for every check of a `while` condition"),
            "{case}"
        );
        assert_eq!(found[0].notes.len(), 1, "{case}: {found:?}");
        let text = source(body);
        let span = found[0].primary_span().expect("the error names the call");
        assert_eq!(&text[span.start as usize..span.end as usize], at, "{case}");
    }
}

#[test]
fn the_condition_does_not_keep_a_constant_that_the_loop_changes() {
    // Each variable starts with a constant, so the compiler could take the
    // value from before the loop for the call that reads it.
    for (case, body, expected) in [
        (
            // Counts the bars back to the first one, whose close is the lowest.
            "a length",
            "int n = 1\nwhile ta.lowest(close, n) > 11 and n < 9\n    n += 1\nplot(n)",
            [1.0, 2.0, 3.0, 4.0],
        ),
        (
            "a transparency",
            "int t = 0\nint i = 0\nwhile color.t(color.new(color.red, t)) < 30 and i < 9\n    i += 1\n    t += 10\nplot(i)",
            [3.0; BARS],
        ),
        (
            "the title of an enum member",
            "enum Side\n    long = \"L\"\n    short = \"S\"\nSide side = Side.long\nint i = 0\nwhile str.tostring(side) == \"L\" and i < 9\n    i += 1\n    if i == 3\n        side := Side.short\nplot(i)",
            [3.0; BARS],
        ),
    ] {
        assert_eq!(
            plots(case, &run(body)),
            [expected.map(Some).to_vec()],
            "{case}"
        );
    }
}

#[test]
fn the_condition_sees_a_trade_that_the_loop_closes() {
    // `immediately` closes the trade within the bar, so the second check no
    // longer finds one. The order of bar 0 fills on bar 1.
    let script = "//@version=6\nstrategy(\"While condition\")\nif bar_index == 0\n    strategy.entry(\"L\", strategy.long, 1)\nholds() =>\n    price = nz(strategy.opentrades.entry_price(0), 0)\n    price > 0\nint i = 0\nwhile holds() and i < 5\n    i += 1\n    strategy.close_all(immediately = true)\nplot(i)\n";
    let run = compile_and_run(
        script,
        &market(),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert_eq!(
        plots("open trade", &run),
        [[0.0, 1.0, 0.0, 0.0].map(Some).to_vec()]
    );
}

#[test]
fn a_stateful_call_is_reported_once_per_loop() {
    // `up` is expanded twice in the condition, and only its second call may
    // be skipped. The inner loop reports its own condition, so the condition
    // around it does not repeat that.
    for (case, body) in [
        (
            "two calls in one condition",
            "up(x) =>\n    e = ta.ema(close + x, 3)\n    e > x\nint i = 0\nwhile up(i) and up(i + 1)\n    i += 1\nplot(i)",
        ),
        (
            "a loop inside the function",
            "up(x) =>\n    e = ta.ema(close, 3)\n    e > x\nbelow(n) =>\n    int k = 0\n    while k < 9 and up(k)\n        k += 1\n    k < n\nint i = 5\nwhile below(i)\n    i -= 1\nplot(i)",
        ),
    ] {
        let found = errors(body);
        assert_eq!(found.len(), 1, "{case}: {found:?}");
        assert_eq!(found[0].code.as_deref(), Some("E0222"), "{case}");
    }
}

#[test]
fn a_library_global_does_not_count_as_part_of_the_condition() {
    // The call is the first use of the library, so its global is analyzed with
    // the condition. It still belongs to the library's own top level, which
    // runs once per bar.
    let library = "//@version=6\nlibrary(\"Trend\")\naverage = ta.ema(close, 3)\nexport over(int x) =>\n    level = 11.4 + x * 0.5\n    nz(average, 0) > level\n";
    let run = compile_and_run_with_libraries(
        &source("import tester/Trend/1 as t\nint i = 0\nwhile t.over(i)\n    i += 1\nplot(i)"),
        &[("tester/Trend/1".into(), library.into())],
        &market(),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert_eq!(
        plots("library global", &run),
        [vec![Some(0.0), Some(0.0), Some(1.0), Some(3.0)]]
    );
}
