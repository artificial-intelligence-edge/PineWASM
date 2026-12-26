//! Colors, constant strings and requests that grow with every line of a
//! script compile in bounded time and memory.
//!
//! A few kilobytes of each once made the compiler run without end, overflow
//! its stack or use hundreds of megabytes. The sizes are chosen so that the
//! compile is quick with the limit in place, and so that a regression fails
//! without exhausting the machine.

use std::sync::mpsc;
use std::time::Duration;

use pinewasm_compiler::{
    compile, compile_and_run, CompileOptions, CompileResult, MarketData, RunOptions, RunResult,
    Value,
};

/// Rust's default stack for a spawned thread, stated so that `RUST_MIN_STACK`
/// cannot hide a regression.
const STACK_BYTES: usize = 2 * 1024 * 1024;

/// Far more than the few seconds that a case needs, so that a busy machine
/// passes too. An exponential walk never gets there.
const TIME_LIMIT: Duration = Duration::from_secs(300);

/// `"ab"` doubled this many times is exactly the 65,536 bytes that the
/// compiler joins at compile time.
const LONGEST_DOUBLING: usize = 15;

const TOO_LONG: &str = "constant string is longer than the 65536 bytes the compiler can join";

const TOO_MANY_NODES: &str = "the script's `request.security` expressions are too large together: more than 1048576 nodes once expanded";

fn script(body: &str) -> String {
    format!("//@version=6\nindicator(\"Limits\")\n{body}\n")
}

#[track_caller]
fn compile_script(body: &str) -> CompileResult {
    compile_source(script(body))
}

#[track_caller]
fn compile_source(source: String) -> CompileResult {
    let (sender, receiver) = mpsc::channel();
    // Not joined: a compile that does not finish must still fail the test.
    std::thread::Builder::new()
        .stack_size(STACK_BYTES)
        .spawn(move || {
            // The receiver is gone only after a timeout already failed the test.
            let _ = sender.send(compile(&source, CompileOptions::default()));
        })
        .expect("spawn the compile thread");
    receiver
        .recv_timeout(TIME_LIMIT)
        .expect("the compile finishes in time")
}

fn errors(result: &CompileResult) -> Vec<(&str, &str)> {
    result
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.is_error())
        .map(|diagnostic| {
            (
                diagnostic.code.as_deref().unwrap_or_default(),
                diagnostic.message.as_str(),
            )
        })
        .collect()
}

/// `<name>0 = <first>`, then `<name><k> = <next of name k-1>` up to `links`.
fn chain(name: &str, first: &str, links: usize, next: impl Fn(&str) -> String) -> String {
    let mut lines = format!("{name}0 = {first}\n");
    for link in 1..=links {
        let value = next(&format!("{name}{}", link - 1));
        lines.push_str(&format!("{name}{link} = {value}\n"));
    }
    lines
}

/// The automatic palette of the first plot, as `(r, g, b)` or input numbers.
#[track_caller]
fn palette(body: &str) -> Vec<String> {
    let result = compile_script(body);
    assert_eq!(errors(&result), [], "{body}");
    let program = serde_json::to_value(result.program.expect("a program")).expect("JSON");
    program["plots"][0]["style"]["colorPalette"]
        .as_array()
        .expect("a palette")
        .iter()
        .map(|entry| {
            let source = &entry["source"];
            if source["kind"] == "input" {
                format!("input {}", source["input"])
            } else {
                format!("{},{},{}", source["r"], source["g"], source["b"])
            }
        })
        .collect()
}

#[test]
fn a_color_read_twice_on_every_line_compiles_in_linear_time() {
    let colors = chain("c", "color.red", 60, |previous| {
        format!("close > open ? {previous} : {previous}")
    });
    let mut helpers = String::from("f0(a) => close > open ? a : a\n");
    for link in 1..=40 {
        helpers.push_str(&format!(
            "f{link}(a) =>\n    b = f{}(a)\n    close > open ? b : b\n",
            link - 1
        ));
    }
    for output in [
        "plot(close, color=c60)",
        "plot(close)\nbgcolor(c60)",
        "plot(close)\nbarcolor(c60)",
        "plotcandle(open, high, low, close, color=c60, wickcolor=c60, bordercolor=c60)",
        "a = plot(close)\nb = plot(open)\nfill(a, b, color=c60)",
    ] {
        let result = compile_script(&format!("{colors}{output}"));
        assert_eq!(errors(&result), [], "{output}");
    }
    let result = compile_script(&format!("{helpers}plot(close, color=f40(color.red))"));
    assert_eq!(errors(&result), [], "helper parameters");
}

#[test]
fn a_chain_of_nested_color_choices_does_not_overflow_the_stack() {
    let choice = (0..90)
        .map(|level| format!("close > {level} ? color.blue : "))
        .collect::<String>();
    let colors = chain("c", "color.red", 100, |previous| {
        format!("{choice}{previous}")
    });
    assert_eq!(
        palette(&format!("{colors}plot(close, color=c100)")),
        ["41,98,255", "242,54,69"]
    );
}

/// Hosts show the palette in the order the choices are written, each once.
#[test]
fn a_color_palette_keeps_the_order_in_which_choices_are_reached() {
    let body = "\
picked = input.color(color.teal)
a = close > 1 ? color.new(#000001, 0) : color.new(#000002, 0)
b = close > 2 ? a : color.new(#000003, 0)
var color held = color.new(#000004, 0)
held := close > 3 ? held : close > 4 ? b : picked
c = close > 5 ? b : close > 6 ? held : a
plot(close, color=close > 7 ? c : color.new(#000005, 0))";
    assert_eq!(
        palette(body),
        ["0,0,1", "0,0,2", "0,0,3", "0,0,4", "input 0", "0,0,5"]
    );
}

#[test]
fn a_joined_constant_string_is_known_up_to_the_limit() {
    let fits = chain("v", "\"ab\"", LONGEST_DOUBLING, |v| format!("{v} + {v}"));
    let result = compile_script(&format!("{fits}plot(close, title=v{LONGEST_DOUBLING})"));
    assert_eq!(errors(&result), []);

    let links = LONGEST_DOUBLING + 1;
    let long = chain("v", "\"ab\"", links, |v| format!("{v} + {v}"));
    for use_ in [
        format!("plot(close, title=v{links})"),
        format!("plot(close, title=true ? v{links} : \"\")"),
        format!("plot(close, title=v{links} + \"c\")"),
        format!("plot(close)\nhline(1, title=v{links})"),
        format!("plotshape(close > open, title=v{links})"),
        format!("f(t) =>\n    u = t\n    u\nplot(close)\nhline(1, title=f(v{links}))"),
        format!("s = input.string(v{links})\nplot(str.length(s))"),
        format!("n = input.int(1, title=v{links})\nplot(n)"),
        format!("n = input(v{links})\nplot(str.length(n))"),
        format!("plot(request.security(v{links}, \"D\", close))"),
        format!("plot(request.security(syminfo.tickerid, v{links}, close))"),
        format!("a = request.security_lower_tf(syminfo.tickerid, v{links}, close)\nplot(close)"),
    ] {
        let result = compile_script(&format!("{long}{use_}"));
        assert_eq!(errors(&result), [("E0205", TOO_LONG)], "{use_}");
    }
}

/// A comparison with a string that is too long to join has no value at compile
/// time either. Where one is needed, that is an error too: a script must not
/// compile with another title or pane than it asks for.
#[test]
fn a_constant_that_depends_on_a_longer_string_is_not_dropped() {
    let source = |links: usize, body: &str| {
        let long = chain("v", "\"ab\"", links, |v| format!("{v} + {v}"));
        format!(
            "//@version=6\n{long}{}\n",
            body.replace("LONG", &format!("v{links}"))
        )
    };
    for body in [
        "indicator(\"t\", overlay=LONG != \"\")\nplot(close)",
        "indicator(\"t\", shorttitle=LONG != \"\" ? \"a\" : \"b\")\nplot(close)",
        "indicator(\"t\", max_bars_back=LONG == \"\" ? 10 : 20)\nplot(close)",
        "strategy(\"t\", initial_capital=LONG == \"\" ? 10 : 20)\nplot(close)",
        "indicator(\"t\")\nplot(close)\nhline(1, title=LONG == \"\" ? \"a\" : \"b\")",
        "indicator(\"t\")\nb = not (LONG == \"\")\nplotshape(b, title=b ? \"a\" : \"b\")",
        "indicator(\"t\")\nf(s) => s != \"\" ? \"a\" : \"b\"\nplot(close, title=f(LONG))",
        "indicator(\"t\")\nplot(input.int(LONG == \"\" ? 1 : 2))",
        "indicator(\"t\")\nplot(timestamp(LONG == \"\" ? \"1 Jan 2024\" : \"1 Jan 2025\"))",
        "indicator(\"t\")\nplot(request.security(syminfo.tickerid, LONG == \"\" ? \"D\" : \"W\", close))",
        "indicator(\"t\", overlay=10 / (LONG == \"\" ? 0 : 2) > 1)\nplot(close)",
        "indicator(\"t\")\nplot(close)\nhline(1, title=math.sqrt(LONG == \"\" ? -1 : 4) > 1 ? \"a\" : \"b\")",
        "indicator(\"t\")\nplot(color.t(color.new(color.red, LONG == \"\" ? 0 : 50.7)))",
        "indicator(\"t\")\nplot(close)\nhline(1, title=LONG == \"\" ? (str.length(\"a\") > 3 ? \"c\" : \"d\") : \"b\")",
    ] {
        let result = compile_source(source(LONGEST_DOUBLING, body));
        assert_eq!(errors(&result), [], "{body}");
        let result = compile_source(source(LONGEST_DOUBLING + 1, body));
        assert_eq!(errors(&result), [("E0205", TOO_LONG)], "{body}");
    }
}

fn run_over_two_bars(body: &str) -> RunResult {
    let bars = vec![1.0, 2.0];
    let data = MarketData {
        open: bars.clone(),
        high: bars.clone(),
        low: bars.clone(),
        close: bars.clone(),
        volume: bars,
        time: vec![0, 86_400_000],
        ..MarketData::default()
    };
    compile_and_run(
        &script(body),
        &data,
        CompileOptions::default(),
        &RunOptions::default(),
    )
}

/// Only the compile-time copy is limited: the run joins the same strings.
#[test]
fn a_longer_constant_string_is_joined_at_run_time() {
    let links = LONGEST_DOUBLING + 2;
    let long = chain("v", "\"ab\"", links, |v| format!("{v} + {v}"));
    let run = run_over_two_bars(&format!(
        "{long}plot(str.length(v{links}))\nplot(v{links} == \"\" ? 1 : 2, linewidth=v{links} == \"\" ? 1 : 2)"
    ));
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    let length = 2_i64 << links;
    for (plot, expected) in [(0, length), (1, 2)] {
        for value in &run.plots[plot].values {
            assert!(
                *value == Value::Int(expected) || *value == Value::Float(expected as f64),
                "{value:?}"
            );
        }
    }
}

/// A helper whose loop expands to `2^(doublings + 1) - 1` nodes.
fn doubling_helper(doublings: usize) -> String {
    format!("f() =>\n    x = close\n    for i = 1 to {doublings}\n        x := x + x\n    x\n")
}

/// A tuple request of `elements` results that each expand to the helper's nodes.
fn tuple_request(symbol: &str, doublings: usize, elements: usize) -> String {
    let list = |prefix: &str, numbered: bool| {
        (0..elements)
            .map(|element| {
                if numbered {
                    format!("{prefix}{element}")
                } else {
                    prefix.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!(
        "{}g() =>\n    y = f()\n    [{}]\n[{}] = request.security({symbol}, \"D\", g())\nplot(a0)\nplot(a{})",
        doubling_helper(doublings),
        list("y", false),
        list("a", true),
        elements - 1,
    )
}

/// A plot of the first and of the last of `requests` requests of `expression`.
fn many_requests(before: &str, symbol: &str, requests: usize, expression: &str) -> String {
    let lines = (0..requests)
        .map(|n| format!("r{n} = request.security({symbol}, \"D\", {expression})\n"))
        .collect::<String>();
    format!("{before}{lines}plot(r0)\nplot(r{})", requests - 1)
}

/// Requests over the limit run as programs on the chart's own symbol, with the
/// same values.
#[test]
fn all_requests_of_a_script_share_one_size_limit() {
    let own = "syminfo.tickerid";
    let helper = doubling_helper(12);
    // 63 history offsets of 16,383 nodes each fit, with two more nodes for each.
    let offsets = chain("n", "input.int(1)", 13, |n| format!("{n} * {n}"));
    for (body, programs) in [
        // 127 results of 2,047 nodes each: larger than a script needs.
        (tuple_request(own, 10, 127), 0),
        // 300 results of 8,191 nodes each, from one request and from many.
        (tuple_request(own, 12, 300), 1),
        (many_requests(&helper, own, 300, "f()"), 300 - 128),
        (many_requests(&offsets, own, 64, "close[n13]"), 1),
    ] {
        let result = compile_script(&body);
        assert_eq!(errors(&result), []);
        let program = result.program.expect("a program");
        assert_eq!(program.request_programs.len(), programs);
        let run = run_over_two_bars(&body);
        assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
        assert_eq!(run.plots[0].values, run.plots[1].values);
        assert!(matches!(run.plots[0].values[1], Value::Float(value) if value > 0.0));
    }
}

#[test]
fn requests_for_another_symbol_over_the_limit_are_refused_once() {
    let helper = doubling_helper(12);
    // A symbol that the run works out can be another one. Such a request has a
    // tree for that case and one for the chart's symbol.
    for (symbol, most) in [
        ("\"NASDAQ:AAPL\"", 128),
        ("input.symbol(\"NASDAQ:AAPL\")", 64),
    ] {
        for body in [
            tuple_request(symbol, 10, 127),
            many_requests(&helper, symbol, most, "f()"),
        ] {
            assert_eq!(errors(&compile_script(&body)), [], "{symbol}");
        }
        for body in [
            tuple_request(symbol, 12, 300),
            many_requests(&helper, symbol, most + 1, "f()"),
            many_requests(&helper, symbol, 300, "f()"),
        ] {
            let result = compile_script(&body);
            assert_eq!(errors(&result), [("E0244", TOO_MANY_NODES)], "{symbol}");
        }
    }
}

/// A request inside another one is analyzed again when the outer one needs a
/// program. That takes back its error, so it has to be reported again.
#[test]
fn a_refused_request_inside_another_one_keeps_its_error() {
    let inner = "request.security(\"NASDAQ:AAPL\", \"W\", f())";
    // These 128 requests fit, and the inner one of the next goes over.
    for symbol in ["syminfo.tickerid", "\"NASDAQ:AAPL\""] {
        let full = many_requests(&doubling_helper(12), symbol, 128, "f()");
        for (outer, use_) in [
            (inner.to_owned(), "plot(x)"),
            (format!("close + {inner}"), "plot(nz(x) + 1)"),
            (inner.to_owned(), "if x > 0\n    log.info(\"up\")"),
        ] {
            let result = compile_script(&format!(
                "{full}\nx = request.security(syminfo.tickerid, \"W\", {outer})\n{use_}"
            ));
            assert_eq!(
                errors(&result),
                [("E0244", TOO_MANY_NODES)],
                "{outer}, {use_}"
            );
        }
    }
}
