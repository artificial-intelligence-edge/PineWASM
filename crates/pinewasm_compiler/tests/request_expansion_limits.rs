//! A `request.security` expression that is very large once its variables are
//! replaced by their values neither overflows the compiler's stack nor keeps
//! it busy without end.
//!
//! The tree that the secondary context or the host evaluates has no variables,
//! so lowering walks from a variable into the expression that gave it its
//! value, and on into the next variable. The parser and analyzer limits bound
//! each value alone. A long chain of short declarations passed both and then
//! recursed once per link, and a variable read twice on each line doubled the
//! work with every line. Over the limit of a tree, a request for the chart's
//! own symbol runs as a program, which keeps its variables, and one for
//! another symbol, or for one that the run works out, ends as an ordinary
//! diagnostic.
//!
//! Each case compiles on a thread with an explicit stack, so that an overflow
//! aborts this test binary instead of depending on the harness.

use pinewasm_compiler::{
    compile, compile_and_run, CompileOptions, CompileResult, MarketData, RunOptions, Value,
};

/// Rust's default stack for a spawned thread, stated so that `RUST_MIN_STACK`
/// cannot hide a regression.
const STACK_BYTES: usize = 2 * 1024 * 1024;

/// Running an accepted program is not what these tests bound, and unoptimized
/// frames of the interpreter are large, so a run gets a stack of its own.
const RUN_STACK_BYTES: usize = 8 * 1024 * 1024;

/// Links that fit a tree: each costs a level for the read and one for the
/// operator, and the first value and the request's own read take the remaining
/// two.
const LONGEST_CHAIN: usize = 99;

/// The longest chain that one scope can hold is 1,200 variables.
const LONGEST_SCOPE: usize = 1_190;

const TOO_LARGE: &str =
    "`request.security` expression is too large once its variables are replaced by their values";

/// Chains of declarations: a name, the first value, and what follows the
/// previous variable on each line.
const SHAPES: [(&str, &str, &str); 3] = [
    ("sum", "close", " + close"),
    ("history", "close[1]", "[1] + close"),
    ("alias then negate", "close", " * -close"),
];

fn on_stack<T: Send + 'static>(bytes: usize, work: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(bytes)
        .spawn(work)
        .expect("spawn the compile thread")
        .join()
        .expect("the compile thread panicked")
}

fn script(body: &str) -> String {
    format!("//@version=6\nindicator(\"Expansion\")\n{body}\n")
}

fn compile_script(body: &str) -> CompileResult {
    let source = script(body);
    on_stack(STACK_BYTES, move || {
        compile(&source, CompileOptions::default())
    })
}

/// `v0 = <first>`, then `v<k> = <next of v<k-1>>` for `k` in `1..=links`, one
/// per line behind `indent`.
fn declarations(indent: &str, first: &str, links: usize, next: impl Fn(&str) -> String) -> String {
    let mut lines = format!("{indent}v0 = {first}\n");
    for link in 1..=links {
        let value = next(&format!("v{}", link - 1));
        lines.push_str(&format!("{indent}v{link} = {value}\n"));
    }
    lines
}

/// A request for the chart's own symbol.
fn own(expression: &str) -> String {
    format!("request.security(syminfo.tickerid, timeframe.period, {expression})")
}

/// A request for another symbol, which the host evaluates.
fn other(expression: &str) -> String {
    format!("request.security(\"NASDAQ:AAPL\", \"D\", {expression})")
}

/// A request for a symbol that the run works out. It can be the chart's or
/// another one, so its expression has to be a tree as well.
fn worked_out(expression: &str) -> String {
    format!("request.security(input.symbol(\"NASDAQ:AAPL\"), \"D\", {expression})")
}

/// `chain` as the variables of a script, a helper and a helper that returns a
/// tuple: what stands before the request, its expression, and whether that is
/// a tuple.
fn placements(links: usize, chain: impl Fn(&str) -> String) -> [(String, String, bool); 3] {
    [
        (chain(""), format!("v{links}"), false),
        (
            format!("f() =>\n{}    v{links}\n", chain("    ")),
            "f()".to_owned(),
            false,
        ),
        (
            format!("f() =>\n{}    [v{links}, close]\n", chain("    ")),
            "f()".to_owned(),
            true,
        ),
    ]
}

/// `before`, then a plot of `call`.
fn plot_of(before: &str, call: &str, tuple: bool) -> String {
    if tuple {
        format!("{before}[a, b] = {call}\nplot(a)")
    } else {
        format!("{before}plot({call})")
    }
}

#[track_caller]
fn assert_too_large(what: &str, body: &str) {
    let result = compile_script(body);
    let errors: Vec<_> = result
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.is_error())
        .map(|diagnostic| (diagnostic.code.as_deref(), diagnostic.message.as_str()))
        .collect();
    assert_eq!(errors, [(Some("E0244"), TOO_LARGE)], "{what}");
}

/// How many request programs the script needs. Panics where it does not compile.
#[track_caller]
fn programs(what: &str, body: &str) -> usize {
    let result = compile_script(body);
    let program = result
        .program
        .unwrap_or_else(|| panic!("{what}: {:?}", result.diagnostics));
    program.request_programs.len()
}

/// The first plot of `body` over `bars` bars whose close is 1, 2, 3, ...
#[track_caller]
fn plotted(what: &str, body: &str, bars: usize) -> Vec<Value> {
    let source = script(body);
    let result = on_stack(RUN_STACK_BYTES, move || {
        let close: Vec<f64> = (1..=bars).map(|bar| bar as f64).collect();
        let market = MarketData {
            open: close.clone(),
            high: close.clone(),
            low: close.clone(),
            volume: vec![1.0; bars],
            time: (0..bars as i64).map(|bar| bar * 86_400_000).collect(),
            timeframe: "D".into(),
            close,
            ..MarketData::default()
        };
        compile_and_run(
            &source,
            &market,
            CompileOptions::default(),
            &RunOptions::default(),
        )
    });
    assert!(
        result.compile.as_ref().is_some_and(|c| c.success),
        "{what}: {:?}",
        result.diagnostics
    );
    assert!(
        result.runtime_errors.is_empty(),
        "{what}: {:?}",
        result.runtime_errors
    );
    result.plots[0].values.clone()
}

/// A request for the chart's own bars has the values that its expression has
/// on the chart. `programs` tells whether it needs a program for them.
#[track_caller]
fn assert_runs(
    what: &str,
    before: &str,
    expression: &str,
    tuple: bool,
    bars: usize,
    program: bool,
) {
    let requested = plot_of(before, &own(expression), tuple);
    assert_eq!(
        programs(what, &requested),
        usize::from(program),
        "programs of {what}"
    );
    let values = plotted(what, &requested, bars);
    let chart = plotted(what, &plot_of(before, expression, tuple), bars);
    assert_eq!(values, chart, "{what}");
}

#[test]
fn long_variable_chains_run_as_programs() {
    for links in [LONGEST_CHAIN, LONGEST_CHAIN + 1, 300, LONGEST_SCOPE] {
        for (shape, first, next) in SHAPES {
            // A history chain has its first value after as many bars as links.
            // At 1,190 links this checks only that it compiles and runs.
            let bars = if shape == "history" && links <= 300 {
                links + 4
            } else {
                3
            };
            let chain = |indent: &str| declarations(indent, first, links, |v| format!("{v}{next}"));
            for (before, expression, tuple) in placements(links, chain) {
                assert_runs(
                    &format!("{links} links of {shape} in {expression}, tuple: {tuple}"),
                    &before,
                    &expression,
                    tuple,
                    bars,
                    links > LONGEST_CHAIN,
                );
            }
        }
    }
    // v300 = 301 * close.
    let chain = declarations("", "close", 300, |v| format!("{v} + close"));
    assert_eq!(
        plotted("300 links", &plot_of(&chain, &own("v300"), false), 2),
        [Value::Float(301.0), Value::Float(602.0)]
    );
}

#[test]
fn long_variable_chains_for_another_symbol_are_refused() {
    for links in [LONGEST_CHAIN, LONGEST_CHAIN + 1, 300, LONGEST_SCOPE] {
        for (shape, first, next) in SHAPES {
            let chain = |indent: &str| declarations(indent, first, links, |v| format!("{v}{next}"));
            for (before, expression, tuple) in placements(links, chain) {
                for call in [other(&expression), worked_out(&expression)] {
                    let what = format!("{links} links of {shape} in {call}, tuple: {tuple}");
                    let body = plot_of(&before, &call, tuple);
                    if links > LONGEST_CHAIN {
                        assert_too_large(&what, &body);
                    } else {
                        assert_eq!(programs(&what, &body), 0, "{what}");
                    }
                }
            }
        }
    }
}

#[test]
fn chains_joined_across_helpers_share_one_limit() {
    // Each helper alone is well under the limit.
    let mut body = String::new();
    for helper in 0..10 {
        let first = match helper {
            0 => "close[1]".to_string(),
            _ => format!("f{}()", helper - 1),
        };
        body.push_str(&format!(
            "f{helper}() =>\n{}    v60\n",
            declarations("    ", &first, 60, |v| format!("{v}[1] + close"))
        ));
    }
    assert_runs("one helper of 60 links", &body, "f0()", false, 64, false);
    assert_runs("ten helpers of 60 links", &body, "f9()", false, 64, true);
    let refused = plot_of(&body, &other("f9()"), false);
    assert_too_large("ten helpers of 60 links", &refused);
    let accepted = plot_of(&body, &other("f0()"), false);
    assert_eq!(programs("one helper of 60 links", &accepted), 0);
}

#[test]
fn long_chains_of_ta_calls_have_the_same_limit() {
    for call in ["ta.sma", "ta.ema"] {
        for links in [LONGEST_CHAIN, 300] {
            let what = format!("{links} links of {call}");
            let before = declarations("", "close", links, |v| format!("{call}({v}, 2)"));
            let expression = format!("v{links}");
            let program = links > LONGEST_CHAIN;
            assert_runs(&what, &before, &expression, false, links + 4, program);
            let body = plot_of(&before, &other(&expression), false);
            if program {
                assert_too_large(&what, &body);
            } else {
                assert_eq!(programs(&what, &body), 0, "{what}");
            }
        }
    }
}

#[test]
fn long_history_offset_chains_have_the_same_limit() {
    // The request's own history read costs a level of its own here.
    for links in [LONGEST_CHAIN - 1, LONGEST_CHAIN, LONGEST_SCOPE] {
        let before = declarations("", "1", links, |v| format!("{v} + 0"));
        let expression = format!("close[v{links}]");
        let body = |call: String| plot_of(&before, &call, false);
        let what = format!("{links} links");
        let program = links >= LONGEST_CHAIN;
        assert_eq!(
            programs(&what, &body(own(&expression))),
            usize::from(program)
        );
        assert_eq!(
            plotted(&what, &body(own(&expression)), 3)[1..],
            [Value::Float(1.0), Value::Float(2.0)]
        );
        if program {
            assert_too_large(&what, &body(other(&expression)));
        } else {
            assert_eq!(programs(&what, &body(other(&expression))), 0, "{what}");
        }
    }
}

#[test]
fn a_variable_read_twice_per_line_does_not_double_the_work_without_end() {
    // Without the node limit, 90 lines ask for 2^90 nodes at a depth of 181.
    // 14 doublings need fewer than 65,536 steps, and 15 need more.
    for links in [14, 15, 20, 90, LONGEST_SCOPE] {
        let chain = |indent: &str| declarations(indent, "close", links, |v| format!("{v} + {v}"));
        for (before, expression, tuple) in placements(links, chain) {
            let what = format!("{links} doublings in {expression}, tuple: {tuple}");
            assert_runs(&what, &before, &expression, tuple, 3, links > 14);
            for call in [other(&expression), worked_out(&expression)] {
                let what = format!("{links} doublings in {call}, tuple: {tuple}");
                let body = plot_of(&before, &call, tuple);
                if links > 14 {
                    assert_too_large(&what, &body);
                } else {
                    assert_eq!(programs(&what, &body), 0, "{what}");
                }
            }
        }
    }
    let chain = declarations("", "close", 90, |v| format!("{v} + {v}"));
    assert_eq!(
        plotted("90 doublings", &plot_of(&chain, &own("v90"), false), 2),
        [Value::Float(90_f64.exp2()), Value::Float(91_f64.exp2())]
    );
    // In the script, not in a helper: a helper's constants are folded.
    for links in [90, LONGEST_SCOPE] {
        let what = format!("{links} doubled offsets");
        let before = declarations("", "0", links, |v| format!("{v} + {v}"));
        let expression = format!("close[v{links}]");
        assert_eq!(
            plotted(&what, &plot_of(&before, &own(&expression), false), 2),
            [Value::Float(1.0), Value::Float(2.0)]
        );
        assert_too_large(&what, &plot_of(&before, &other(&expression), false));
    }
}

#[test]
fn a_requested_helper_reads_three_preceding_variables_per_link() {
    use std::fmt::Write;

    let mut body = String::from("v0 = close\n");
    for i in 1_usize..=60 {
        writeln!(
            body,
            "v{i} = v{} + v{} + v{}",
            i - 1,
            i.saturating_sub(2),
            i.saturating_sub(3)
        )
        .unwrap();
    }
    // The helper reads the last variable even though it returns its argument.
    // Expanding that read as a tree would repeat each earlier definition.
    body.push_str("f(float x) =>\n    y = v60\n    x\n");
    body.push_str(r#"plot(request.security(syminfo.tickerid, "D", f(close)))"#);
    let what = "three reads per link in a helper";
    let result = compile_script(&body);
    assert!(result.success, "{what}: {:?}", result.diagnostics);
    let expected: Vec<_> = (1..=30).map(|i| Value::Float(f64::from(i))).collect();
    assert_eq!(plotted(what, &body, expected.len()), expected);
}

#[test]
fn realtime_offset_conditions_share_the_limit() {
    // The condition that picks a history offset is followed through the
    // parameters of the calls that lead to it, here read twice per call.
    for calls in [3, 20, 40] {
        let mut before = String::from("f0(bool live) => close[live ? 0 : 1]\n");
        for call in 1..=calls {
            before.push_str(&format!(
                "f{call}(bool live) => f{}(live or live)\n",
                call - 1
            ));
        }
        let what = format!("{calls} doubled conditions");
        let expression = format!("f{calls}(barstate.isrealtime)");
        let body = plot_of(&before, &own(&expression), false);
        assert_eq!(programs(&what, &body), usize::from(calls > 3), "{what}");
        assert_eq!(
            plotted(&what, &body, 3)[1..],
            [Value::Float(1.0), Value::Float(2.0)],
            "{what}"
        );
        let body = plot_of(&before, &other(&expression), false);
        if calls > 3 {
            assert_too_large(&what, &body);
        } else {
            assert_eq!(programs(&what, &body), 0, "{what}");
        }
    }
}

#[test]
fn long_chains_compile_below_deep_nesting() {
    // The analyzer is 190 levels down when it reaches the request.
    let deep = |links: usize, call: String| {
        format!(
            "{}x = {call}{}\nplot(x)",
            declarations("", "close[1]", links, |v| format!("{v}[1] + close")),
            " + close".repeat(190)
        )
    };
    for links in [LONGEST_CHAIN, LONGEST_SCOPE] {
        let what = format!("{links} links below 190 levels");
        let body = deep(links, own(&format!("v{links}")));
        assert_eq!(
            programs(&what, &body),
            usize::from(links > LONGEST_CHAIN),
            "{what}"
        );
        plotted(&what, &body, 3);
    }
    let what = "another symbol below 190 levels";
    let accepted = deep(LONGEST_CHAIN, other(&format!("v{LONGEST_CHAIN}")));
    assert_eq!(programs(what, &accepted), 0);
    let refused = deep(LONGEST_SCOPE, other(&format!("v{LONGEST_SCOPE}")));
    assert_too_large(what, &refused);
}

/// Where a program cannot stand, a request over the limit is refused. One that
/// fits a tree still compiles there.
#[test]
fn requests_over_the_limit_follow_the_rules_for_programs_in_loops() {
    for links in [LONGEST_CHAIN, LONGEST_CHAIN + 1] {
        let chain = declarations("", "close", links, |v| format!("{v} + close"));
        let call = own(&format!("v{links}"));
        let end = format!(
            "{chain}int passes = 0\nfor i = 0 to ({call} > 0 ? 2 : 1)\n    passes += 1\nplot(passes)"
        );
        let changed = format!(
            "{chain}float total = 0\nfor i = 0 to 1\n    total += {call}\n    v0 += 1\nplot(total)"
        );
        for (what, body) in [("the end of a `for`", end), ("a changed variable", changed)] {
            let result = compile_script(&body);
            let codes: Vec<_> = result
                .diagnostics
                .iter()
                .filter(|diagnostic| diagnostic.is_error())
                .map(|diagnostic| diagnostic.code.as_deref())
                .collect();
            let refused = links > LONGEST_CHAIN;
            let expected = if refused { vec![Some("E0244")] } else { vec![] };
            assert_eq!(codes, expected, "{links} links, {what}");
        }
        let what = format!("{links} links in a loop that changes none of them");
        let same =
            format!("{chain}float total = 0\nfor i = 0 to 1\n    total += {call}\nplot(total)");
        assert_eq!(programs(&what, &same), usize::from(links > LONGEST_CHAIN));
        let twice = 2.0 * (links + 1) as f64;
        assert_eq!(
            plotted(&what, &same, 2),
            [Value::Float(twice), Value::Float(2.0 * twice)],
            "{what}"
        );
    }
}

#[test]
fn a_refused_request_does_not_affect_the_next_one() {
    // The budget starts again for each request, and an unsupported construct
    // keeps its own message after a request that was too large.
    let chain = declarations("", "close", 300, |v| format!("{v} + close"));
    let result = compile_script(&format!(
        "{chain}plot({})\nplot({})\nplot({})\nplot({})",
        other("v300"),
        other("ta.rma(close, 3)"),
        other("v50"),
        own("v300"),
    ));
    let messages: Vec<_> = result
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.is_error())
        .map(|diagnostic| diagnostic.message.as_str())
        .collect();
    assert_eq!(messages.len(), 2, "{messages:?}");
    assert_eq!(messages[0], TOO_LARGE);
    assert!(messages[1].contains("uses a construct"), "{messages:?}");
}
