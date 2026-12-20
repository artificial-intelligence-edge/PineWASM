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

#[test]
fn per_call_site_history_also_runs_once_per_bar() {
    // Compound history keeps a stored value per bar, and `timeframe.change`
    // its last bucket. The bars open at minutes 13 to 16, so a five-minute
    // bucket starts on the first and the third.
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
            [3.0, 0.0, 3.0, 0.0],
        ),
        (
            "not timeframe.change",
            "",
            "not timeframe.change(\"5\") and i < 3",
            [0.0, 3.0, 0.0, 3.0],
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
            // The length is invalid from the last bar on, so this initializer
            // must run on the first bar only.
            "a persistent variable's initializer",
            "first() =>\n    var float value = ta.sma(close, bar_index < 3 ? 1 : 0)\n    value\n",
            "first() > 0 and i < 3",
            [3.0; BARS],
        ),
        (
            "timeframe.change in a function, with an argument that changes",
            "fresh(x) =>\n    c = timeframe.change(\"5\")\n    n = x + 1\n    c and n < 4\n",
            "fresh(i)",
            [3.0, 0.0, 3.0, 0.0],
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
            "timeframe.change that only some checks reach",
            "int i = 0\nwhile i < 3 and timeframe.change(\"5\")\n    i += 1\nplot(i)",
            "stateful `timeframe.change`",
            "timeframe.change(\"5\")",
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
