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
    compile, compile_and_run, compile_with_libraries, CompileOptions, CompileResult, MarketData,
    RunOptions, RunResult, Value,
};
use pinewasm_hir::StyleColorSource;

/// Rust's default stack for a spawned thread, stated so that `RUST_MIN_STACK`
/// cannot hide a regression.
const STACK_BYTES: usize = 2 * 1024 * 1024;

/// Far more than the few seconds that a case needs, so that a busy machine
/// passes too. An exponential walk never gets there.
const TIME_LIMIT: Duration = Duration::from_secs(300);

/// `"ab"` doubled this many times is exactly the 65,536 bytes that the
/// compiler joins at compile time.
const LONGEST_DOUBLING: usize = 15;

const TOO_LONG: &str = "constant string is longer than the 40960 characters of a string or the 65536 bytes the compiler can make";

const TOO_MANY_NODES: &str = "the script's `request.security` expressions are too large together: more than 1048576 nodes once expanded";

const TOO_MANY_STEPS: &str = "the script's `request.security` expressions take too much work together: more than 8388608 steps to replace their variables by their values";

const TOO_MUCH_TEXT: &str =
    "the script needs more than the 16777216 bytes of text that the compiler can make and copy";

fn script(body: &str) -> String {
    format!("//@version=6\nindicator(\"Limits\")\n{body}\n")
}

#[track_caller]
fn compile_script(body: &str) -> CompileResult {
    compile_source(script(body))
}

#[track_caller]
fn compile_source(source: String) -> CompileResult {
    within_limits(move || compile(&source, CompileOptions::default()))
}

#[track_caller]
fn within_limits<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    let (sender, receiver) = mpsc::channel();
    // Not joined: work that does not finish must still fail the test.
    std::thread::Builder::new()
        .stack_size(STACK_BYTES)
        .spawn(move || {
            // The receiver is gone only after a timeout already failed the test.
            let _ = sender.send(work());
        })
        .expect("spawn the thread");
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

/// The values of the plots of `body` over two bars that close at 1 and at 2.
#[track_caller]
fn values_over_two_bars(body: &str) -> Vec<Vec<Value>> {
    let run = run_over_two_bars(body);
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    assert!(!run.plots.is_empty(), "{:?}", run.diagnostics);
    run.plots.into_iter().map(|plot| plot.values).collect()
}

/// A plot of an int may hold it as a float.
fn is_number(value: &Value, expected: i64) -> bool {
    *value == Value::Int(expected) || *value == Value::Float(expected as f64)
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

/// The compiler limits the bytes of its own copy. The run joins the same strings
/// and limits their characters, so a text of three-byte characters can be too
/// long for the first and short enough for the second.
#[test]
fn a_longer_constant_string_is_joined_at_run_time() {
    let links = LONGEST_DOUBLING;
    let long = chain("v", "\"水\"", links, |v| format!("{v} + {v}"));
    let plots = values_over_two_bars(&format!(
        "{long}plot(str.length(v{links}))\nplot(v{links} == \"\" ? 1 : 2, linewidth=v{links} == \"\" ? 1 : 2)"
    ));
    let length = 1_i64 << links;
    for (plot, expected) in [(0, length), (1, 2)] {
        for value in &plots[plot] {
            assert!(is_number(value, expected), "{value:?}");
        }
    }
}

/// A name for a string costs nothing, but each string that the compiler makes
/// counts toward a limit for the script. After that the run makes them.
#[test]
fn all_constant_strings_of_a_script_share_one_limit() {
    let links = LONGEST_DOUBLING - 1;
    let long = chain("v", "\"ab\"", links, |v| format!("{v} + {v}"));
    // Two strings of 32,768 bytes and a few more, and 900 names for the first.
    let few = format!(
        "{long}s0 = v{links} + \"0\"\ns1 = v{links} + \"1\"\n{}",
        chain("n", "s0", 900, str::to_owned)
    );
    let result = compile_script(&format!("{few}plot(close, title=n900 == s0 ? s1 : \"\")"));
    assert_eq!(errors(&result), []);
    let title = result.program.expect("a program").plots[0].title.clone();
    assert_eq!(title.expect("a title").len(), 32_769);

    // 600 of them.
    let many = (0..600)
        .map(|n| format!("s{n} = v{links} + \"{n}\"\n"))
        .collect::<String>();
    let many = format!("{long}{many}");
    let plots = values_over_two_bars(&format!(
        "{many}plot(str.length(s599))\nplot(s599 == s598 ? 1 : 2)"
    ));
    for (plot, expected) in [(0, 32_771), (1, 2)] {
        for value in &plots[plot] {
            assert!(is_number(value, expected), "{value:?}");
        }
    }
    let choice =
        "enum E\n    a\n    b\ne = close > open ? E.a : E.b\nplot(str.length(str.tostring(e)))";
    for use_ in [
        choice,
        "plot(close, title=s599)",
        "plot(input.int(s599 == s598 ? 1 : 2))",
        "plot(request.security(syminfo.tickerid, s599 == s598 ? \"D\" : \"W\", close))",
        // A title is a copy, so it counts as well.
        "plot(close, title=s0)",
    ] {
        let result = compile_script(&format!("{many}{use_}"));
        assert_eq!(errors(&result), [("E0205", TOO_MUCH_TEXT)], "{use_}");
    }

    // Short strings are no more than the expressions they come from. They stay
    // free, and with them what depends on them, such as the color of an arrow. Only
    // a choice among the titles of an enum counts for more than its text.
    let outputs = |before: &str| {
        let result = compile_script(&format!(
            "enum E\n    a = \"first\"\n    b\n{before}c = \"ab\" == \"cd\" ? color.red : color.blue\nplotarrow(close, colorup=c, title=\"a\" + \"b\")\nplotcandle(open, high, low, close, color=c)\nplot(close, title=str.tostring(E.a))"
        ));
        assert_eq!(errors(&result), []);
        let plots = result.program.expect("a program").plots;
        let described = plots.into_iter().map(|plot| (plot.title, plot.style));
        described.collect::<Vec<_>>()
    };
    assert_eq!(outputs(&many), outputs(""));

    // Telling two strings of one length apart reads them, so that counts too.
    let again = chain("w", "\"ab\"", links, |w| format!("{w} + {w}"));
    let compared = (0..600)
        .map(|n| format!("same{n} = v{links} == w{links}\n"))
        .collect::<String>();
    let compared = format!("{long}{again}{compared}");
    let plots = values_over_two_bars(&format!("{compared}plot(same599 ? 1 : 2)"));
    for value in &plots[0] {
        assert!(is_number(value, 1), "{value:?}");
    }
    let result = compile_script(&format!("{compared}plot(input.int(same599 ? 1 : 2))"));
    assert_eq!(errors(&result), [("E0205", TOO_MUCH_TEXT)]);
}

/// A text function gives a constant of up to the 40,960 characters of a string and
/// the 65,536 bytes that a join may have.
#[test]
fn a_text_function_makes_a_constant_up_to_the_limit() {
    let title = |call: &str| {
        let result = compile_script(&format!("plot(close, title={call})"));
        assert_eq!(errors(&result), [], "{call}");
        let program = result.program.expect("a program");
        program.plots[0].title.clone().expect("a title").len()
    };
    let longest = "str.repeat(\"a\", 40960)";
    assert_eq!(title(longest), 40_960);
    // 20,480 letters and 20,479 separators.
    assert_eq!(title("str.repeat(\"a\", 20480, \"b\")"), 40_959);
    assert_eq!(
        title(&format!("str.replace({longest}, \"a\", \"b\")")),
        40_960
    );
    // 32,768 characters of two bytes.
    assert_eq!(title("str.repeat(\"é\", 32768)"), 65_536);
    assert_eq!(title("str.repeat(\"\", 9000000000000000000)"), 0);

    for call in [
        "str.repeat(\"a\", 40961)",
        "str.repeat(\"a\", 20481, \"b\")",
        "str.repeat(\"é\", 32769)",
        "str.repeat(\"a\", 9000000000000000000)",
        "str.upper(str.repeat(\"a\", 40961))",
        "str.replace(str.repeat(\"a\", 40960), \"a\", \"bb\")",
        "(str.length(str.repeat(\"a\", 40961)) > 5 ? \"a\" : \"b\")",
    ] {
        for use_ in [
            "plot(close, title=CALL)",
            "plot(close)\nhline(1, title=CALL)",
            "plot(str.length(input.string(CALL)))",
        ] {
            let body = use_.replace("CALL", call);
            assert_eq!(
                errors(&compile_script(&body)),
                [("E0205", TOO_LONG)],
                "{body}"
            );
        }
        let source = format!("//@version=6\nindicator(\"t\", shorttitle={call})\nplot(close)\n");
        assert_eq!(
            errors(&compile_source(source)),
            [("E0205", TOO_LONG)],
            "{call}"
        );
    }
    // The run would give a transparency that is not rounded, as it would where a
    // join is too long.
    for call in ["str.repeat(\"a\", 70000)", "v0 + v0"] {
        let body = format!(
            "v0 = str.repeat(\"a\", 40000)\nplot(color.t(color.new(color.red, str.length({call}) > 5 ? 50 : 20)))"
        );
        assert_eq!(
            errors(&compile_script(&body)),
            [("E0205", TOO_LONG)],
            "{body}"
        );
    }

    // The run has no limit on the bytes.
    let plots = values_over_two_bars("plot(str.length(str.repeat(\"é\", 32769)))");
    for value in &plots[0] {
        assert!(is_number(value, 32_769), "{value:?}");
    }
}

/// What text functions read and make has a limit of its own for the script. The run
/// works out the calls over it, and joins and copies keep all of their limit.
#[test]
fn all_text_functions_of_a_script_share_one_limit() {
    let many = |call: &str| {
        let lines = (0..600).map(|n| format!("s{n} = {}\n", call.replace('#', &n.to_string())));
        lines.collect::<String>()
    };
    let made = many("str.repeat(\"a\", 40960)");
    let read = format!("t = str.repeat(\"a\", 40960)\n{}", many("str.length(t)"));
    for (body, length) in [
        (format!("{made}plot(str.length(s599))"), 40_960),
        (format!("{read}plot(s599)"), 40_960),
    ] {
        for value in &values_over_two_bars(&body)[0] {
            assert!(is_number(value, length), "{value:?}");
        }
    }
    for body in [
        format!("{made}plot(close, title=s599)"),
        format!("{read}plot(input.int(s599))"),
        format!("{made}plot(str.length(input.string(\"a\", options=[\"a\", s599, s598])))"),
    ] {
        let result = compile_script(&body);
        assert_eq!(
            errors(&result),
            [("E0205", TOO_MUCH_TEXT)],
            "{}",
            &body[body.len() - 60..]
        );
    }

    let half = "h".repeat(60);
    let uses = format!(
        "enum E\n    a = \"first\"\n    b\ne = close > open ? E.a : E.b\nplot(str.length(str.tostring(e)), title=str.upper(\"ab\"))\nplotshape(true, title=\"{half}\" + \"{half}\")\nplot(request.security(\"{half}\" + \"{half}\", \"D\", close))"
    );
    let result = compile_script(&format!("{made}{uses}"));
    assert_eq!(errors(&result), []);
    let plots = result.program.expect("a program").plots;
    assert_eq!(plots[0].title.as_deref(), Some("AB"));
    assert_eq!(plots[1].title, Some("h".repeat(120)));
}

/// The first copy of a text over the limit is an error. What reads that text or a
/// later one still gets the right value, so nothing else is reported.
#[test]
fn a_copy_over_the_text_limit_is_the_only_error() {
    let long = "x".repeat(60_000);
    // Keep the lower-timeframe key the same length while making it a
    // valid interval, so every read still spends the request text budget.
    let interval = format!("{:>width$}", "1", width = long.len());
    let times = |line: &str| {
        let lines = (0..300).map(|n| line.replace('#', &n.to_string()) + "\n");
        lines.collect::<String>()
    };
    let title = format!("enum E\n    a = \"{long}\"\n    b\ne = close > open ? E.a : E.b\n");
    for body in [
        format!(
            "f() =>\n    a = \"{long}\"\n    b = input.string(\"{long}\", \"t\")\n    c = input.int(1, tooltip=\"{long}\")\n    c\n{}",
            times("x# = f() + 1")
        ),
        format!(
            "type T\n    string s = \"{long}\"\n    int n = 1\n{}",
            times("t# = T.new()\nx# = t#.n + str.length(t#.s)")
        ),
        title.clone() + &times("s# = str.tostring(e)\nx# = str.length(s#) + 1"),
        title.clone() + &times("x# = switch str.tostring(e)\n    \"b\" => 1\n    => 2"),
        title + &times("x# = switch str.tostring(E.a)\n    \"b\" => 1\n    => 2"),
        format!(
            "s = input.string(\"{long}\")\n{}",
            times("r# = request.security(s, \"D\", close)\nx# = r# + 1")
        ),
        format!(
            "s = \"{interval}\"\n{}",
            times(
                "r# = request.security_lower_tf(syminfo.tickerid, s, close)\nx# = array.size(r#) + 1"
            )
        ),
    ] {
        let result = compile_script(&format!("{body}plot(x299)"));
        let found = errors(&result);
        assert_eq!(found, [("E0205", TOO_MUCH_TEXT)], "{}", &body[body.len() - 80..]);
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

/// A helper with `locals` lines that its result does not use, each of which
/// reads a value of `2^(doublings + 1) - 1` nodes.
fn idle_helper(doublings: usize, locals: usize) -> String {
    let mut lines = String::from("f() =>\n    x0 = close\n");
    for link in 1..=doublings {
        lines.push_str(&format!("    x{link} = x{0} + x{0}\n", link - 1));
    }
    for local in 0..locals {
        lines.push_str(&format!("    idle{local} = x{doublings}\n"));
    }
    lines + "    close\n"
}

/// Each line of a helper is expanded for each request, also one that no result
/// reads, so the work has a limit of its own.
#[test]
fn all_requests_of_a_script_share_one_limit_of_work() {
    // 200 lines that each take 16,381 steps, so two requests fit.
    let helper = idle_helper(12, 200);
    let own = many_requests(&helper, "syminfo.tickerid", 10, "f()");
    let run = within_limits(move || run_over_two_bars(&own));
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    let result = run.compile.expect("a compiled script");
    assert_eq!(errors(&result), []);
    let program = result.program.expect("a program");
    assert_eq!(program.request_programs.len(), 8);
    // The first one is a tree, the last one a program.
    assert_eq!(run.plots[0].values, run.plots[1].values);

    // Without steps, the last one would run as a program, which a loop cannot hold.
    // A symbol that the run works out can be another one, so it has no program either.
    for symbol in ["\"NASDAQ:AAPL\"", "input.symbol(\"NASDAQ:AAPL\")"] {
        let other = many_requests(&helper, symbol, 10, "f()");
        let result = compile_script(&format!(
            "{other}\nx = close\ns = 0.0\nfor i = 1 to 3\n    s += request.security(syminfo.tickerid, \"D\", x + 1)\n    x := open"
        ));
        let changes = "`request.security` cannot evaluate this expression on the requested bars: it uses `x`, which changes in the loop around the call";
        assert_eq!(
            errors(&result),
            [("E0244", TOO_MANY_STEPS), ("E0244", changes)],
            "{symbol}"
        );
        let notes = &result.diagnostics.last().expect("the last error").notes;
        assert!(notes[0].contains("more than 8388608 steps"), "{notes:?}");
    }

    // Steps that later requests take are not why an earlier one is refused.
    let own = many_requests(&helper, "syminfo.tickerid", 10, "f()");
    let result = compile_script(&format!(
        "var a = array.new<float>()\nq = request.security(syminfo.tickerid, \"D\", a.pop())\n{own}"
    ));
    let changes = "`request.security` cannot evaluate this expression on the requested bars: it may change the `array<float>` that the script holds in `a`, and a request can only change objects that it makes itself";
    assert_eq!(errors(&result), [("E0244", changes)]);
    let notes = &result.diagnostics.last().expect("the last error").notes;
    assert!(
        !notes.iter().any(|note| note.contains("steps")),
        "{notes:?}"
    );
}

/// The description of a `switch` for the host was once built with a level of the
/// stack for each arm. More labels than these are refused.
#[test]
fn a_long_switch_on_an_input_does_not_overflow_the_stack() {
    let arms: String = (0..594).map(|n| format!("    {n} => {n}\n")).collect();
    let result = compile_script(&format!(
        "n = input.int(7)\nx = switch n\n{arms}    => 0\nplot(x)"
    ));
    assert_eq!(errors(&result), []);
}

/// `term + term + ...`
fn sum(term: &str, terms: usize) -> String {
    vec![term; terms].join(" + ")
}

/// A sum of `100 * inner * outer` calls of `ta`, from functions that call each other.
fn thousands_of_calls(ta: &str, inner: usize, outer: usize) -> String {
    format!(
        "n = input.int(5)\np(x) => {}\nq(x) => {}\nu = {}\n",
        sum(ta, 100),
        sum("p(x)", inner),
        sum("q(close)", outer)
    )
}

/// Each calculated length has a formula row, a binding row and an instruction. The
/// compiler looked for the reader of each row in all of the code, and for the rows of
/// each other among all rows.
#[test]
fn thousands_of_calculated_lengths_compile_in_linear_time() {
    let body = thousands_of_calls("ta.rsi(x, n * 2)", 20, 40) + "plot(u)";
    let result = compile_script(&body);
    assert_eq!(errors(&result), []);
    let program = result.program.expect("a program");
    assert_eq!(program.ta_input_formulas.len(), 80_000);
    assert_eq!(program.ta_input_bindings.len(), 80_000);
}

/// Each `ta.sma` in the tree of a request looked for its row among all rows.
#[test]
fn requests_after_thousands_of_calculated_lengths_compile_in_linear_time() {
    let request = "r := request.security(\"\", \"D\", m12)\n".repeat(200);
    let body = format!(
        "{}{}r = close\n{request}plot(u + r)",
        thousands_of_calls("ta.sma(x, n * 2)", 20, 20),
        chain("m", "ta.sma(close, n * 2)", 12, |previous| format!(
            "{previous} + {previous}"
        )),
    );
    let result = compile_script(&body);
    assert_eq!(errors(&result), []);
    let program = result.program.expect("a program");
    assert_eq!(program.ta_input_formulas.len(), 40_001);
}

/// The requests of a library that a loop refuses are analyzed twice where a request of
/// the script is the first to use the library, and only the errors of the second time
/// are shown. They name what to correct, also where the limit of refused work is reached.
#[test]
fn a_library_that_a_request_uses_first_names_the_requests_to_correct() {
    let request = "        s += nz(request.security(syminfo.tickerid, \"D\", v(i)))\n";
    let library = format!(
        "//@version=6\nlibrary(\"lib\")\np(x) => x\nq(x) => {}\nu(x) => {}\nv(x) => {}\nf() =>\n    float s = 0\n    for i = 0 to 1\n{}    s\nfloat level = f()\nexport last() => level\nexport scaled(float k) => close * k\n",
        sum("p(x)", 30),
        sum("q(x)", 30),
        sum("u(x)", 10),
        request.repeat(8)
    );
    let source = "//@version=6\nindicator(\"Limits\")\nimport user/lib/1 as lib\nplot(request.security(syminfo.tickerid, \"60\", lib.scaled(2)))\n";
    let result = within_limits(move || {
        let libraries = [("user/lib/1".to_owned(), library)];
        compile_with_libraries(source, &libraries, CompileOptions::default())
    });
    let found = errors(&result);
    assert_eq!(found.len(), 8, "{found:?}");
    assert!(found.iter().all(|(code, _)| *code == "E0244"), "{found:?}");
    assert!(found[0]
        .1
        .contains("it uses `i`, which changes in the loop"));
    assert!(found[7].1.contains("was not checked"), "{found:?}");
}

/// To know which `var`s a script changes, the compiler walked it again for each one that
/// a condition on another one leads to, and copied all variables at each `if`.
#[test]
fn conditions_on_a_chain_of_variables_compile_in_bounded_time_with_a_candle() {
    let declared: String = (0..=100)
        .map(|n| format!("var bool b{n} = false\n"))
        .collect();
    let chained: String = (1..=100)
        .map(|n| format!("if b{n}\n    b{} := true\n", n - 1))
        .collect();
    let script = |chained: &str| {
        format!(
            "f(color x) =>\n    r = x\n{}    r\ng(color x) =>\n    a = f(x)\n{}    a\nv = color.blue\n{}{declared}{chained}if close > open\n    b100 := true\nplotcandle(open, high, low, close, color = b0 ? v : color.red)",
            "    if close > open\n        r := color.red\n".repeat(10),
            "    a := f(a)\n".repeat(9),
            "v := g(v)\n".repeat(8),
        )
    };
    // One walk is within the limit, so what the color can be is known.
    for (chained, followed) in [("", true), (&*chained, false)] {
        let result = compile_script(&script(chained));
        assert_eq!(errors(&result), []);
        let program = result.program.expect("a program");
        for plot in &program.plots {
            assert_eq!(plot.style.ohlc_body_style.is_some(), followed);
            assert_eq!(plot.style.unsupported.is_empty(), followed);
        }
    }
}

/// The operands of a chain run in their order, whether they are stored, stay in place
/// or were settled by an operator before. The statement in each function runs ahead of
/// the whole output, so an operand before it that is not stored would run too late.
#[test]
fn the_operands_of_a_chain_of_operators_run_in_their_order() {
    let digits = "array.clear(a)\nfor i = 9 to 1\n    array.push(a, i)\n";
    let body = format!(
        "\
var a = array.new<float>()
next() =>
    v = array.pop(a)
    v
zero() =>
    z = 0
    z
{digits}c = (next() * 10 + array.pop(a)) * 10 + next()
c := math.max((c * 10 + array.pop(a)) * 10 + next(), next() * 0) * 10 + array.pop(a)
plot(c)
{digits}plot((((array.pop(a) * 10 + next()) * 10 + array.pop(a)) * 10 + array.pop(a)) * 10 + next())
{digits}plot(math.pow(exponent = zero() + array.pop(a), base = 1 + array.pop(a)) * 10 + next())"
    );
    let plots = within_limits(move || values_over_two_bars(&body));
    // The arguments of a call run in the order of its parameters: (1 + 1) to the power
    // of 2, times 10, and 3.
    for (plot, expected) in plots.iter().zip([123_457, 12_345, 43]) {
        for value in plot {
            assert!(is_number(value, expected), "{value:?}, not {expected}");
        }
    }
    assert_eq!(plots.len(), 3);
}

/// An output can have thousands of colors. The check of the finished program
/// for repeated ones once compared each with all the others: with this many, it
/// takes many times the time limit.
#[test]
fn a_palette_of_thousands_of_colors_is_checked_in_linear_time() {
    let result = compile_script("plot(close, color=close > open ? #000001 : #000002)");
    assert_eq!(errors(&result), []);
    let mut program = result.program.expect("a program");
    let palette = &mut program.plots[0].style.color_palette;
    assert_eq!(palette.len(), 2);

    let first = palette[0].clone();
    palette.extend((3_u32..1_000_000).map(|n| {
        let [_, r, g, b] = n.to_be_bytes();
        let mut entry = first.clone();
        entry.source = StyleColorSource::Constant { r, g, b, t: 0.0 };
        entry
    }));
    // The two zeros are one transparency.
    let mut repeated = program.clone();
    let mut same = first;
    same.source = StyleColorSource::Constant {
        r: 0,
        g: 0,
        b: 1,
        t: -0.0,
    };
    repeated.plots[0].style.color_palette.push(same);
    let check = |program| within_limits(move || pinewasm_csil::validate(&program));
    assert_eq!(check(program), Ok(()));
    assert_eq!(check(repeated).map_err(|errors| errors.len()), Err(1));
}

/// Making an object keeps the values of all its fields at hand, and a call those of the
/// arguments before the one that is worked out. The check of a finished program adds them
/// up for each instruction, and has a limit that such a program goes over before it has
/// too much code.
///
/// It checks the code twice, before and after the optimization, and the program of a
/// request by itself. However many of these are too large, it is one error.
#[test]
fn a_program_too_large_to_check_is_not_a_compiler_bug() {
    let fields: String = (0..40).map(|n| format!("    float a{n}\n")).collect();
    let objects = format!(
        "type T\n{fields}f(x) =>\n{}    x\n{}plot(close)",
        "    T.new()\n".repeat(100),
        "f(close)\n".repeat(120)
    );
    let nested = format!(
        "{}x{}",
        "math.max(x, x, x, x, x, x, x, x, x, ".repeat(90),
        ")".repeat(90)
    );
    let calls = format!(
        "f(x) =>\n    var float y = 0.0\n    y += {nested}\n    y += {nested}\n    y\ng(x) => {}\n",
        sum("f(x)", 16)
    );
    for (what, body) in [
        ("objects", objects),
        ("the script", format!("{calls}plot(g(close))")),
        (
            "a request",
            format!("{calls}plot(request.security(\"\", \"D\", g(close)))"),
        ),
        (
            "two requests and the script",
            format!("{calls}plot(request.security(\"\", \"D\", g(close)))\nplot(request.security(\"\", \"W\", g(close)))\nplot(g(close))"),
        ),
    ] {
        let result = compile_script(&body);
        assert!(!result.success && result.program.is_none(), "{what}");
        assert_eq!(
            errors(&result),
            [(
                "E0224",
                "the script expands to a program that is too large to check"
            )],
            "{what}"
        );
    }
}
