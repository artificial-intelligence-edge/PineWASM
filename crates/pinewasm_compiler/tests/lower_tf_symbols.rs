//! The symbol of `request.security_lower_tf`.
//!
//! An empty symbol and every name of the chart's own symbol read the chart's rows. Any
//! other symbol is refused: when the script is compiled, if it is known then, and
//! otherwise at the call. The values of every test are worked out by hand from the rows
//! of [`chart`].

use pinewasm_compiler::{
    compile, compile_with_libraries, run_program, CompileOptions, Diagnostic, InputValue,
    MarketData, PreparedProgram, Program, RunOptions, RunResult, RuntimeErrorKind, Value,
};

const NONE: Option<f64> = None;

/// Four hourly bars of NASDAQ:AAPL with 2, 1, 0 and 3 lower-timeframe closes.
fn chart() -> MarketData {
    let mut data = MarketData {
        open: vec![5.0; 4],
        high: vec![9.0; 4],
        low: vec![1.0; 4],
        close: vec![5.0, 6.0, 7.0, 8.0],
        volume: vec![3.0; 4],
        time: (0..4).map(|bar| bar * 3_600_000).collect(),
        timeframe: "60".into(),
        ..MarketData::default()
    };
    named(&mut data, "NASDAQ", "AAPL", "NASDAQ:AAPL");
    data.security_lower_tf_data.insert(
        "security_lower_tf/syminfo.tickerid/5/Close".into(),
        vec![vec![1.0, 2.0], vec![3.0], vec![], vec![4.0, 5.0, 6.0]],
    );
    data
}

fn named(data: &mut MarketData, prefix: &str, ticker: &str, tickerid: &str) {
    data.syminfo.prefix = prefix.into();
    data.syminfo.ticker = ticker.into();
    data.syminfo.tickerid = tickerid.into();
}

/// `L(x)` in `code` stands for a request of `x` on five-minute bars.
fn source(code: &str) -> String {
    let code = code.replace("L(", "request.security_lower_tf(");
    format!("//@version=6\nindicator(\"t\")\n{code}\n")
}

fn program(source: &str) -> Program {
    let result = compile(source, CompileOptions::default());
    assert!(result.success, "{source}\n{:?}", result.diagnostics);
    result.program.expect("a compiled program")
}

fn text_input(text: &str) -> RunOptions {
    let mut options = RunOptions::default();
    options.inputs.insert(0, InputValue::String(text.into()));
    options
}

fn plots(outcome: &RunResult) -> Vec<Vec<Option<f64>>> {
    let number = |value: &Value| match value {
        Value::Float(value) => Some(*value),
        Value::Int(value) => Some(*value as f64),
        Value::Na => None,
        other => panic!("a plot of {other:?}"),
    };
    let plots = outcome.plots.iter();
    plots
        .map(|plot| plot.values.iter().map(number).collect())
        .collect()
}

fn values_with(code: &str, data: &MarketData, options: &RunOptions) -> Vec<Vec<Option<f64>>> {
    let source = source(code);
    let outcome = run_program(&program(&source), data, options);
    let errors = &outcome.runtime_errors;
    assert!(errors.is_empty(), "{source}\n{errors:?}");
    plots(&outcome)
}

/// The values of the first plot on [`chart`].
fn values(code: &str) -> Vec<Option<f64>> {
    values_with(code, &chart(), &RunOptions::default()).swap_remove(0)
}

fn some(values: [i32; 4]) -> Vec<Option<f64>> {
    values.iter().map(|value| Some(f64::from(*value))).collect()
}

/// The run of `code` stops on bar `bar` with `message`.
fn stops_with(code: &str, data: &MarketData, options: &RunOptions, bar: u32, message: &str) {
    let source = source(code);
    let outcome = run_program(&program(&source), data, options);
    let errors = &outcome.runtime_errors;
    assert_eq!(errors.len(), 1, "{source}\n{errors:?}");
    assert_eq!(errors[0].kind, RuntimeErrorKind::UserError, "{source}");
    assert_eq!(errors[0].bar_index, Some(bar), "{source}\n{errors:?}");
    assert_eq!(errors[0].message, message, "{source}");
}

fn other(symbol: &str) -> String {
    format!("request.security_lower_tf can only read the chart's own symbol, not `{symbol}`")
}

/// The run of `code` stops on bar `bar` because it asks for NYSE:IBM.
fn stops(code: &str, bar: u32) {
    let options = RunOptions::default();
    stops_with(code, &chart(), &options, bar, &other("NYSE:IBM"));
}

fn errors(source: &str) -> Vec<(String, String)> {
    let result = compile(source, CompileOptions::default());
    let errors = result.diagnostics.into_iter().filter(Diagnostic::is_error);
    let errors = errors.map(|error| (error.code.unwrap_or_default(), error.message));
    errors.collect()
}

/// `code` has one error, with this code and message.
fn refused(source: &str, code: &str, message: &str) {
    let expected = vec![(code.to_owned(), message.to_owned())];
    assert_eq!(errors(source), expected, "{source}");
}

const ONLY_THE_CHART: &str = "`request.security_lower_tf` can only read the chart's own symbol";
const CANNOT_CHANGE: &str = "`request.security_lower_tf` symbol must be known to stay the same when the declaration sets `dynamic_requests = false`";

/// Every way to name the chart, with the code that it needs before the call.
const CHART: [(&str, &str); 21] = [
    ("", "\"\""),
    ("", "syminfo.tickerid"),
    ("", "syminfo.ticker"),
    ("", "syminfo.prefix + \":\" + syminfo.ticker"),
    ("", "input.symbol(\"\")"),
    ("", "input.string(\"\")"),
    ("", "input.symbol(\"AAPL\")"),
    ("", "input.symbol(\"NASDAQ:AAPL\")"),
    ("", "bar_index % 2 == 0 ? \"\" : syminfo.tickerid"),
    ("s = syminfo.ticker", "s"),
    ("s = input.symbol(\"\")\nt = s", "t"),
    ("s = syminfo.prefix + \":\" + syminfo.ticker", "s"),
    ("var s = input.symbol(\"\")", "s"),
    ("g(p) => p", "g(input.symbol(\"\"))"),
    ("s = bar_index > 1 ? \"\" : \"AAPL\"", "s"),
    (
        "s = if bar_index > 1\n    \"\"\nelse\n    syminfo.ticker",
        "s",
    ),
    (
        "s = switch bar_index\n    1 => \"AAPL\"\n    2 => \"NASDAQ:AAPL\"\n    => \"\"",
        "s",
    ),
    ("type T\n    string s\no = T.new(\"\")", "o.s"),
    ("names = array.from(\"AAPL\")", "names.first()"),
    ("s = \"NYSE:IBM\"\ns := \"\"", "s"),
    ("s = \"NYSE:IBM\"\ns := input.symbol(\"\")", "s"),
];

#[test]
fn every_name_of_the_chart_reads_its_rows() {
    for (before, symbol) in CHART {
        let code = format!(
            "{before}\nx = L({symbol}, \"5\", close)\ny = L({symbol}, \"5\", close * 2)\n[a, b] = L({symbol}, \"5\", [close, close * 2])\nc = L({symbol}, \"5\", close, calc_bars_count = 2)\nd = L({symbol}, \"5\", close - nz(close[1]), calc_bars_count = 2)\nplot(x.size())\nplot(x.sum())\nplot(y.sum())\nplot(a.sum())\nplot(b.sum())\nplot(c.size())\nplot(c.sum())\nplot(d.size() > 1 ? d.get(0) * 10 + d.get(1) : na)"
        );
        // An input in two calls is two inputs, all with the same default.
        let plots = values_with(&code, &chart(), &RunOptions::default());
        let sums = vec![Some(3.0), Some(3.0), NONE, Some(15.0)];
        let twice = vec![Some(6.0), Some(6.0), NONE, Some(30.0)];
        assert_eq!(plots[0], some([2, 1, 0, 3]), "{code}");
        assert_eq!(plots[1], sums, "{code}");
        assert_eq!(plots[2], twice, "{code}");
        assert_eq!(plots[3], sums, "{code}");
        assert_eq!(plots[4], twice, "{code}");
        assert_eq!(plots[5], some([0, 0, 0, 2]), "{code}");
        assert_eq!(plots[6], [NONE, NONE, NONE, Some(11.0)], "{code}");
        // The first of the two bars has no bar before it: 5 - 0, then 6 - 5.
        assert_eq!(plots[7], [NONE, NONE, NONE, Some(51.0)], "{code}");
    }
}

#[test]
fn functions_methods_and_named_arguments_pass_the_symbol_on() {
    for code in [
        "f(s) => L(s, \"5\", close).size()\nplot(f(input.symbol(\"\")))",
        "f(string s, tf) => L(s, tf, close)\nplot(f(syminfo.ticker, \"5\").size())",
        "method size(string s) => L(s, \"5\", close).size()\ns = input.symbol(\"AAPL\")\nplot(s.size())",
        "plot(L(expression = close, timeframe = \"5\", symbol = input.symbol(\"\")).size())",
        "f(series string s) => L(s, \"5\", close).size()\nplot(f(\"\") + f(syminfo.tickerid) - f(syminfo.ticker))",
        "f(s) =>\n    [a, b] = L(s, \"5\", [close, close * 2])\n    a.size() + b.size()\nplot(f(input.symbol(\"\")) / 2)",
    ] {
        assert_eq!(values(code), some([2, 1, 0, 3]), "{code}");
    }
}

#[test]
fn a_library_function_takes_the_symbol_of_an_input() {
    let library = "//@version=6\nlibrary(\"Rows\")\nexport size(string s) => request.security_lower_tf(s, \"5\", close).size()\nexport twice(string s) => request.security_lower_tf(s, \"5\", close * 2).size()\n";
    let source = "//@version=6\nindicator(\"t\")\nimport me/Rows/1 as rows\ns = input.symbol(\"\")\nplot(rows.size(s))\nplot(rows.twice(s))\n";
    let libraries = [("me/Rows/1".to_owned(), library.to_owned())];
    let result = compile_with_libraries(source, &libraries, CompileOptions::default());
    assert!(result.success, "{:?}", result.diagnostics);
    let program = result.program.expect("a compiled program");
    let outcome = run_program(&program, &chart(), &RunOptions::default());
    assert!(outcome.runtime_errors.is_empty(), "{outcome:?}");
    assert_eq!(
        plots(&outcome),
        [some([2, 1, 0, 3]), some([2, 1, 0, 3])],
        "{source}"
    );
    let outcome = run_program(&program, &chart(), &text_input("NYSE:IBM"));
    assert_eq!(outcome.runtime_errors.len(), 1, "{outcome:?}");
    assert_eq!(outcome.runtime_errors[0].message, other("NYSE:IBM"));
}

/// The app needs one entry, however the script names the chart.
#[test]
fn the_compiled_entry_is_always_that_of_tickerid() {
    for symbol in ["\"\"", "syminfo.ticker", "input.symbol(\"\")"] {
        let source = source(&format!(
            "x = L({symbol}, \"5\", close)\ny = L({symbol}, \"5\", close * 2)\nplot(x.size() + y.size())"
        ));
        let program = program(&source);
        let text = pinewasm_csil::dump_csil(&program);
        let entry = "security_lower_tf/syminfo.tickerid/5/Close";
        assert!(text.contains(entry), "{text}");
        assert!(
            !text.contains("security_lower_tf/syminfo.ticker/"),
            "{text}"
        );
        let feed = program.request_programs[0].intrabars.as_ref();
        assert_eq!(feed.expect("rows").symbol, "syminfo.tickerid");
    }
}

/// A symbol that is the chart's when the script is compiled needs no check in the run.
#[test]
fn a_known_chart_symbol_has_no_check() {
    let compiled = |symbol: &str| {
        let code = format!("plot(L({symbol}, \"5\", close).size())");
        let text = pinewasm_csil::dump_csil(&program(&source(&code)));
        // Without the places in the source.
        let lines = text.lines().filter_map(|line| line.split(" ;").next());
        lines
            .map(|line| line.trim_end().to_owned() + "\n")
            .collect::<String>()
    };
    let plain = compiled("syminfo.tickerid");
    assert_eq!(compiled("\"\""), plain);
    assert_eq!(compiled("syminfo.ticker"), plain);
    assert_eq!(compiled("\"\" + \"\""), plain);
    assert_ne!(compiled("input.symbol(\"\")"), plain);
}

#[test]
fn the_app_can_set_the_symbol_of_an_input() {
    for request in ["close", "close * 2", "close, calc_bars_count = 9"] {
        for default in ["", "NYSE:IBM"] {
            let source = source(&format!(
                "plot(L(input.symbol(\"{default}\"), \"5\", {request}).size())"
            ));
            let program = program(&source);
            let stored = serde_json::to_string(&program).expect("a stored program");
            let loaded: Program = serde_json::from_str(&stored).expect("the program again");
            assert_eq!(loaded, program);
            for program in [program, loaded] {
                let prepared = PreparedProgram::new(program).expect("a prepared program");
                for symbol in ["", "AAPL", "NASDAQ:AAPL"] {
                    let run = prepared.run_profiled(&chart(), &text_input(symbol), None);
                    assert!(run.runtime_errors.is_empty(), "{symbol}: {run:?}");
                    assert_eq!(plots(&run)[0], some([2, 1, 0, 3]), "{symbol}");
                }
                for symbol in ["NYSE:IBM", "BATS:AAPL", "nasdaq:aapl", "IBM", " "] {
                    let run = prepared.run_profiled(&chart(), &text_input(symbol), None);
                    assert_eq!(run.runtime_errors.len(), 1, "{symbol}: {run:?}");
                    assert_eq!(run.runtime_errors[0].message, other(symbol));
                    assert_eq!(run.runtime_errors[0].bar_index, Some(0));
                }
            }
        }
    }
}

#[test]
fn a_built_symbol_is_compared_with_the_names_of_the_chart() {
    let code = "plot(L(\"BINANCE:\" + syminfo.basecurrency + \"USDT\", \"5\", close * 1).size())";
    let options = RunOptions::default();
    let mut data = chart();
    data.syminfo.basecurrency = "BTC".into();
    named(&mut data, "BINANCE", "BTCUSDT", "BINANCE:BTCUSDT");
    assert_eq!(values_with(code, &data, &options)[0], some([2, 1, 0, 3]));
    named(&mut data, "COINBASE", "BTCUSD", "COINBASE:BTCUSD");
    stops_with(code, &data, &options, 0, &other("BINANCE:BTCUSDT"));
}

#[test]
fn a_chart_with_few_names_has_no_others() {
    let code = "plot(L(input.symbol(\"\"), \"5\", close).size())";
    let mut data = chart();
    named(&mut data, "", "BTC", "BTC");
    for symbol in ["", "BTC"] {
        let values = values_with(code, &data, &text_input(symbol));
        assert_eq!(values[0], some([2, 1, 0, 3]), "{symbol}");
    }
    stops_with(code, &data, &text_input("X:BTC"), 0, &other("X:BTC"));
    named(&mut data, "", "", "");
    let values = values_with(code, &data, &RunOptions::default());
    assert_eq!(values[0], some([2, 1, 0, 3]));
    stops_with(code, &data, &text_input("AAPL"), 0, &other("AAPL"));
}

#[test]
fn a_symbol_can_change_between_bars() {
    // Bar 2 has no rows. The call still stops there instead of giving an empty array.
    for request in [
        "close",
        "close * 2",
        "close, calc_bars_count = 9",
        "close * 2, calc_bars_count = 9",
    ] {
        let code = format!("plot(L(bar_index < 2 ? \"\" : \"NYSE:IBM\", \"5\", {request}).size())");
        stops(&code, 2);
        let source = source(&code);
        let outcome = run_program(&program(&source), &chart(), &RunOptions::default());
        assert_eq!(plots(&outcome)[0][..2], [Some(2.0), Some(1.0)], "{code}");
    }
    let tuple = "[a, b] = L(bar_index < 2 ? \"\" : \"NYSE:IBM\", \"5\", [close, high])\nplot(a.size() + b.size())";
    stops(tuple, 2);
}

/// A call that does not run does not look at its symbol.
#[test]
fn a_skipped_call_does_not_check_its_symbol() {
    let call = "L(bar_index == 2 ? \"NYSE:IBM\" : \"\", \"5\", close).size()";
    for code in [
        format!("plot(bar_index == 2 ? 0 : {call})"),
        format!("int n = 0\nif bar_index != 2\n    n := {call}\nplot(n)"),
        format!("n = switch bar_index\n    2 => 0\n    => {call}\nplot(n)"),
    ] {
        assert_eq!(values(&code), some([2, 1, 0, 3]), "{code}");
    }
    let other = "L(input.symbol(\"NYSE:IBM\"), \"5\", close).size() > 0";
    for code in [
        format!("plot(close > 0 or {other} ? 1 : 0)"),
        format!("plot(close < 0 and {other} ? 0 : 1)"),
        format!("plot(close < 0 ? {other} ? 2 : 3 : 1)"),
        format!("x = switch\n    close > 0 => true\n    => {other}\nplot(x ? 1 : 0)"),
    ] {
        assert_eq!(values(&code), some([1, 1, 1, 1]), "{code}");
    }
}

/// What a variable keeps for the next bar counts there, also when the write comes after
/// the request.
#[test]
fn a_symbol_that_a_variable_keeps_is_checked_on_each_bar() {
    let later = "    if bar_index == 1\n        s := \"NYSE:IBM\"\n    n\nplot(f())";
    for request in [
        "L(@, \"5\", close).size()",
        "L(@, \"5\", close * 2).size()",
        "L(@, \"5\", close, calc_bars_count = 9).size()",
    ] {
        for (before, declaration, symbol) in [
            ("", "var series string s = syminfo.tickerid", "s"),
            ("", "var series string s = \"\"", "s"),
            ("", "varip series string s = syminfo.tickerid", "s"),
            ("", "var string s = input.symbol(\"\")", "s"),
            ("", "var s = syminfo.tickerid", "s"),
            ("", "var string s = \"\"", "s"),
            ("", "varip s = syminfo.ticker", "s"),
            (
                "",
                "var string s = syminfo.tickerid\n    series string q = s",
                "q",
            ),
            (
                "",
                "var string s = \"\"\n    series string q = s\n    r = q",
                "r",
            ),
            (
                "g(series string p) => p\n",
                "var string s = syminfo.tickerid",
                "g(s)",
            ),
            (
                "",
                "var series bool b = true\n    var series string s = \"\"",
                "b ? s : \"AAPL\"",
            ),
        ] {
            let request = request.replace('@', symbol);
            let code = format!("{before}f() =>\n    {declaration}\n    n = {request}\n{later}");
            stops(&code, 2);
        }
        let helper = request.replace('@', "p");
        let code = format!("g(series string p) => {helper}\nf() =>\n    var string s = syminfo.tickerid\n    n = g(s)\n{later}");
        stops(&code, 2);
        let top = request.replace('@', "s");
        stops(&format!("var s = syminfo.tickerid\ng() => {top}\nplot(g())\nif bar_index == 1\n    s := \"NYSE:IBM\""), 2);
        for declaration in ["var s = syminfo.tickerid", "varip s = \"\""] {
            stops(
                &format!("{declaration}\nplot({top})\nif bar_index == 1\n    s := \"NYSE:IBM\""),
                2,
            );
        }
    }
    let tuple = "f() =>\n    var series string s = syminfo.tickerid\n    [a, b] = L(s, \"5\", [close, close * 2])\n    n = a.size() + b.size()\n";
    stops(&format!("{tuple}{later}"), 2);
}

/// The first value of the variable is another symbol, which only a skipped call sees.
#[test]
fn a_variable_can_start_as_another_symbol() {
    for declaration in [
        "var s",
        "var string s",
        "var series string s",
        "varip s",
        "varip series string s",
    ] {
        let code = |guard: &str| {
            format!("f() =>\n    {declaration} = \"NYSE:IBM\"\n    n = {guard}L(s, \"5\", close).size()\n    s := \"\"\n    n\nplot(f())")
        };
        let expected = [Some(-1.0), Some(1.0), Some(0.0), Some(3.0)];
        assert_eq!(values(&code("bar_index == 0 ? -1 : ")), expected);
        stops(&code(""), 0);
    }
    // Nothing writes this one, so it is known.
    let code = "f() =>\n    var s = \"NYSE:IBM\"\n    L(s, \"5\", close).size()\nplot(f())";
    refused(&source(code), "E0246", ONLY_THE_CHART);
}

/// A `var` that nothing writes keeps its first value, however it reaches the call.
#[test]
fn a_variable_that_nothing_writes_is_fixed() {
    let call = "L(s, \"5\", close).size()";
    let fixed = |code: &str| source(code).replace("(\"t\")", "(\"t\", dynamic_requests = false)");
    for (start, checked) in [
        ("syminfo.tickerid", false),
        ("syminfo.ticker", false),
        ("input.symbol(\"\")", true),
    ] {
        for code in [
            format!("var s = {start}\nplot({call})"),
            format!("var series string s = {start}\nplot({call})"),
            format!("varip series string s = {start}\nplot({call})"),
            format!("series string s = {start}\nplot({call})"),
            format!("var q = {start}\nseries string s = q\nplot({call})"),
            format!("var q = {start}\nf(series string s) => {call}\nplot(f(q))"),
            format!("f() =>\n    var series string s = {start}\n    {call}\nplot(f())"),
            format!("var series string s = {start}\nplot({call})\nif false\n    s := \"NYSE:IBM\""),
        ] {
            assert_eq!(values(&code), some([2, 1, 0, 3]), "{code}");
            if checked && code.contains("f(q)") {
                // As in `request.security`, a parameter does not pass on that a `var` is
                // an input.
                refused(&fixed(&code), "E0242", CANNOT_CHANGE);
                continue;
            }
            let program = program(&fixed(&code));
            let outcome = run_program(&program, &chart(), &RunOptions::default());
            assert!(outcome.runtime_errors.is_empty(), "{code}\n{outcome:?}");
            assert_eq!(plots(&outcome)[0], some([2, 1, 0, 3]), "{code}");
            let text = pinewasm_csil::dump_csil(&program);
            assert_eq!(text.contains("own symbol, not"), checked, "{code}\n{text}");
        }
    }
    let empty = program(&fixed(&format!("var s = \"\"\nplot({call})")));
    let outcome = run_program(&empty, &chart(), &RunOptions::default());
    assert_eq!(plots(&outcome)[0], some([2, 1, 0, 3]));
    let written = "\nif bar_index == 1\n    s := \"NYSE:IBM\"";
    for code in [
        format!("var series string s = \"\"\nplot({call}){written}"),
        format!("var s = \"\"\nf() => {call}\nplot(f()){written}"),
        format!("var s = \"\"\nseries string q = s\nplot(L(q, \"5\", close).size()){written}"),
    ] {
        refused(&fixed(&code), "E0242", CANNOT_CHANGE);
    }
    // A call that never runs needs no known symbol, as before.
    let dead = "f() =>\n    n = 0\n    if false\n        var series string s = syminfo.tickerid\n        n := L(s, \"5\", close).size()\n    n\nplot(f())";
    program(&fixed(dead));
    // Its first value comes from one that is written.
    let code = "f() =>\n    var string q = \"\"\n    n = 0\n    if bar_index == 2\n        var s = q\n        n := L(s, \"5\", close).size()\n    q := \"NYSE:IBM\"\n    n\nplot(f())";
    stops(code, 2);
}

/// The entry has the timeframe in its name, so no pass can ask for another one.
#[test]
fn a_loop_cannot_change_the_timeframe() {
    let message = "`request.security_lower_tf` timeframe must be a fixed string or timeframe input";
    for request in ["close", "close * 2", "close, calc_bars_count = 9"] {
        let call = format!("L(\"\", tf, {request}).size()");
        for head in ["for i = 0 to 1", "for v in array.from(1, 2)", "while n < 1"] {
            let looped = |before: &str, first: &str, last: &str| {
                format!("{before}\nint n = 0\n{head}\n    {first}\n    n += 1 + {call}\n    {last}\nplot(n)")
            };
            let code = looped("tf = \"5\"", "n += 0", "tf := \"15\"");
            refused(&source(&code), "E0246", message);
            let code = looped("t = \"5\"", "tf = t", "t := \"15\"");
            refused(&source(&code), "E0246", message);
        }
        // Each pass declares it again.
        let code = format!(
            "int n = 0\nfor i = 0 to 1\n    tf = \"5\"\n    n += {call}\n    tf := \"15\"\nplot(n)"
        );
        assert_eq!(values(&code), some([4, 2, 0, 6]), "{code}");
    }
    // The run checks an input.
    let code = |next: &str| {
        format!("tf = input.timeframe(\"5\")\nint n = 0\nfor i = 0 to 1\n    n += L(\"\", tf, close).size()\n    tf := {next}\nplot(n)")
    };
    assert_eq!(values(&code("\"5\"")), some([4, 2, 0, 6]));
    let changed =
        "request.security_lower_tf cannot use a changed timeframe input with a fixed host selector";
    stops_with(
        &code("\"15\""),
        &chart(),
        &RunOptions::default(),
        0,
        changed,
    );
}

/// A message that holds a very long symbol would be too long itself.
#[test]
fn the_message_shows_the_start_of_a_long_symbol() {
    let code = "plot(L(input.symbol(\"\"), \"5\", close).size())";
    for length in [100, 101, 40_960] {
        let options = text_input(&"é".repeat(length));
        stops_with(code, &chart(), &options, 0, &other(&"é".repeat(100)));
        let options = text_input(&"x".repeat(length));
        stops_with(code, &chart(), &options, 0, &other(&"x".repeat(100)));
    }
}

#[test]
fn a_missing_symbol_stops_the_run() {
    let options = RunOptions::default();
    let missing = "request.security_lower_tf: the symbol is na";
    for code in [
        "string s = str.replace(na, \"a\", \"b\")\nplot(L(s, \"5\", close).size())",
        "plot(L(close[10] > 0 ? \"\" : na, \"5\", close * 2).size())",
        "string s = str.replace(na, \"a\", \"b\")\nplot(L(s, \"5\", close, ignore_invalid_symbol = true).size())",
    ] {
        stops_with(code, &chart(), &options, 0, missing);
    }
    // A string that is declared with `na` is empty, and that is the chart.
    let declared = values("string s = na\nplot(L(s, \"5\", close).size())");
    assert_eq!(declared, some([2, 1, 0, 3]));
    // A bare `na` has no type.
    let found = errors(&source("plot(L(na, \"5\", close).size())"));
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].0, "E0220");
}

#[test]
fn another_constant_symbol_is_refused_when_the_script_is_compiled() {
    for (before, symbol) in [
        ("", "\"NYSE:IBM\""),
        ("", "\"NASDAQ:AAPL\""),
        ("", "\" \""),
        ("const string s = \"NYSE:IBM\"", "s"),
        ("s = \"NYSE:IBM\"\nt = s", "t"),
        ("", "\"NYSE:\" + \"IBM\""),
        ("", "ticker.heikinashi(syminfo.tickerid)"),
        ("", "ticker.renko(syminfo.tickerid, \"ATR\", 10)"),
    ] {
        for request in ["close", "close * 2", "close, calc_bars_count = 9"] {
            let code = format!("{before}\nplot(L({symbol}, \"5\", {request}).size())");
            refused(&source(&code), "E0246", ONLY_THE_CHART);
        }
    }
    let code = "f(s) => L(s, \"5\", close).size()\nplot(f(\"NYSE:IBM\"))";
    refused(&source(code), "E0246", ONLY_THE_CHART);
    for (symbol, found) in [("5", "int"), ("close", "float")] {
        let message =
            format!("`request.security_lower_tf` argument `symbol` must be string, found {found}");
        let source = source(&format!("plot(L({symbol}, \"5\", close).size())"));
        refused(&source, "E0205", &message);
    }
}

#[test]
fn a_script_without_dynamic_requests_needs_a_fixed_symbol() {
    for declaration in [
        "indicator(\"t\", dynamic_requests = false)",
        "strategy(\"t\", dynamic_requests = false)",
    ] {
        let source = |symbol: &str| {
            format!("//@version=6\n{declaration}\nplot(request.security_lower_tf({symbol}, \"5\", close).size())\n")
        };
        for symbol in [
            "bar_index > 1 ? \"\" : syminfo.tickerid",
            "str.tostring(close)",
        ] {
            refused(&source(symbol), "E0242", CANNOT_CHANGE);
        }
        for symbol in [
            "\"\"",
            "input.symbol(\"\")",
            "syminfo.ticker",
            "syminfo.prefix + \":\" + syminfo.ticker",
        ] {
            let program = program(&source(symbol));
            let outcome = run_program(&program, &chart(), &RunOptions::default());
            assert!(outcome.runtime_errors.is_empty(), "{outcome:?}");
            assert_eq!(plots(&outcome)[0], some([2, 1, 0, 3]), "{symbol}");
        }
    }
}

#[test]
fn a_loop_that_changes_the_symbol_is_checked_on_each_pass() {
    for request in [
        "L(@, \"5\", close).size()",
        "L(@, \"5\", close * 2).size()",
        "L(@, \"5\", close, calc_bars_count = 9).size()",
        "size(@)",
    ] {
        let start = "size(p) => L(p, \"5\", close).size()\nint n = 0\n";
        let of = |symbol: &str| request.replace('@', symbol);
        let write = "s := \"NYSE:IBM\"";
        for code in [
            format!("s = syminfo.tickerid\nfor i = 0 to 1\n    n += {}\n    {write}", of("s")),
            format!("s = \"\"\nfor i = 0 to 1\n    n += {}\n    {write}", of("s")),
            format!("s = \"\"\nint i = 0\nwhile i < 2\n    n += {}\n    {write}\n    i += 1", of("s")),
            format!("s = \"\"\nfor v in array.from(1, 2)\n    n += {}\n    {write}", of("s")),
            format!("s = \"\"\nfor i = 0 to 1\n    a = s\n    n += {}\n    {write}", of("a")),
            format!("s = \"\"\nfor i = 0 to 1\n    a = s\n    for j = 0 to 1\n        n += {}\n    {write}", of("a")),
            format!("s = \"\"\na = \"\"\nfor i = 0 to 2\n    n += {}\n    a := s\n    {write}", of("a")),
            format!("b = true\nfor i = 0 to 1\n    n += {}\n    b := false", of("b ? \"\" : \"NYSE:IBM\"")),
            format!("s = \"\"\ng() => s\nfor i = 0 to 1\n    n += {}\n    {write}", of("g()")),
            format!("type C\n    string s\nc = C.new(\"\")\nfor i = 0 to 1\n    n += {}\n    c.{write}", of("c.s")),
        ] {
            stops(&format!("{start}{code}\nplot(n)"), 0);
        }
        // The chart again, and a copy from before the loop.
        for code in [
            format!(
                "s = syminfo.tickerid\nfor i = 0 to 1\n    n += {}\n    s := \"\"",
                of("s")
            ),
            format!(
                "s = \"\"\na = s\nfor i = 0 to 1\n    n += {}\n    {write}",
                of("a")
            ),
        ] {
            let code = format!("{start}{code}\nplot(n)");
            assert_eq!(values(&code), some([4, 2, 0, 6]), "{code}");
        }
    }
}

/// The end of a `for` is worked out before every pass.
#[test]
fn the_end_of_a_loop_checks_the_symbol_again() {
    let looped = |symbol: &str, write: &str| {
        format!("size(p) => L(p, \"5\", close).size()\ns = syminfo.tickerid\nint n = 0\nfor i = 0 to {symbol}\n    n += 1\n    {write}\nplot(n)")
    };
    for end in ["L(s, \"5\", close).size()", "size(s)"] {
        stops(&looped(end, "s := \"NYSE:IBM\""), 0);
        assert_eq!(values(&looped(end, "n += 0")), some([3, 2, 1, 4]), "{end}");
    }
}

/// All values of one call share one evaluation of the symbol, ahead of the arguments
/// after it.
#[test]
fn the_symbol_is_worked_out_once_and_in_order() {
    let code = "a = array.from(\"\", \"NYSE:IBM\")\n[x, y] = L(a.shift(), \"5\", [close, close * 2])\nplot(a.size())\nplot(x.size() + y.size())";
    let plots = values_with(code, &chart(), &RunOptions::default());
    assert_eq!(plots, [some([1, 1, 1, 1]), some([4, 2, 0, 6])]);
    let code = "change(a) =>\n    a.set(0, \"NYSE:IBM\")\n    true\na = array.from(\"\")\nx = L(a.first(), \"5\", close * 2, ignore_invalid_timeframe = change(a))\nplot(x.size())\nplot(a.first() == \"NYSE:IBM\" ? 1 : 0)";
    let plots = values_with(code, &chart(), &RunOptions::default());
    assert_eq!(plots, [some([2, 1, 0, 3]), some([1, 1, 1, 1])]);
}

#[test]
fn the_ignore_flags_do_not_hide_another_symbol() {
    for request in [
        "\"5\", close, ignore_invalid_symbol = true",
        "\"1D\", close, ignore_invalid_timeframe = true",
        "\"1D\", close * 2, ignore_invalid_symbol = true, ignore_invalid_timeframe = true",
    ] {
        let code = format!("plot(na(L(input.symbol(\"\"), {request})) ? 1 : 0)");
        let expected = i32::from(request.contains("1D"));
        let values = values_with(&code, &chart(), &RunOptions::default());
        assert_eq!(values[0], some([expected; 4]), "{code}");
        let options = text_input("NYSE:IBM");
        stops_with(&code, &chart(), &options, 0, &other("NYSE:IBM"));
    }
}

/// An ID without other settings is the plain name of its symbol. Any other one is not a
/// name of the chart.
#[test]
fn only_a_built_ticker_that_is_the_charts_name_gives_its_rows() {
    for symbol in [
        "ticker.new(syminfo.prefix, syminfo.ticker)",
        "ticker.standard(syminfo.tickerid)",
        "ticker.standard(ticker.modify(syminfo.tickerid, session.extended))",
    ] {
        let code = format!("plot(L({symbol}, \"5\", close).size())");
        assert_eq!(values(&code), some([2, 1, 0, 3]), "{symbol}");
    }
    for symbol in [
        "ticker.modify(syminfo.tickerid, session.extended)",
        "ticker.new(\"NYSE\", \"IBM\")",
        "ticker.inherit(syminfo.tickerid, \"NYSE:IBM\")",
        "ticker.new(syminfo.prefix, syminfo.ticker, session.extended)",
    ] {
        let source = source(&format!("plot(L({symbol}, \"5\", close).size())"));
        let outcome = run_program(&program(&source), &chart(), &RunOptions::default());
        assert_eq!(outcome.runtime_errors.len(), 1, "{source}");
        let message = &outcome.runtime_errors[0].message;
        assert!(
            message.starts_with(other("").trim_end_matches('`')),
            "{message}"
        );
    }
}

/// The check spends instructions like the script's own code.
#[test]
fn the_check_counts_towards_the_instruction_limit() {
    let least = |symbol: &str| {
        let program = program(&source(&format!("plot(L({symbol}, \"5\", close).size())")));
        let enough = (1..60).find(|&limit| {
            let options = RunOptions {
                max_instructions_per_bar: limit,
                ..RunOptions::default()
            };
            let errors = run_program(&program, &chart(), &options).runtime_errors;
            let mut kinds = errors.iter().map(|error| error.kind);
            assert!(kinds.all(|kind| kind == RuntimeErrorKind::InstructionLimitExceeded));
            errors.is_empty()
        });
        enough.expect("a limit that is enough")
    };
    // At least a read and a comparison for each of the four names.
    let (unchecked, checked) = (least("syminfo.tickerid"), least("input.symbol(\"\")"));
    assert!(checked >= unchecked + 8, "{checked} and {unchecked}");
}

/// A program from before every name of the chart had one entry reads the entry that it
/// was compiled with.
#[test]
fn an_older_program_keeps_its_entry() {
    let source =
        source("plot(L(\"\", \"5\", close).size())\nplot(L(\"\", \"5\", close * 2).size())");
    let stored = serde_json::to_string(&program(&source)).expect("a stored program");
    let older = stored.replace(
        "security_lower_tf/syminfo.tickerid/",
        "security_lower_tf/syminfo.ticker/",
    );
    let older = older.replace(
        "\"symbol\":\"syminfo.tickerid\"",
        "\"symbol\":\"syminfo.ticker\"",
    );
    assert_ne!(older, stored);
    let older: Program = serde_json::from_str(&older).expect("an older program");
    let feed = older.request_programs[0].intrabars.as_ref();
    assert_eq!(feed.expect("rows").symbol, "syminfo.ticker");
    let mut data = chart();
    let rows = vec![vec![7.0], vec![7.0], vec![7.0, 7.0], vec![]];
    let entry = "security_lower_tf/syminfo.ticker/5/Close";
    data.security_lower_tf_data.insert(entry.into(), rows);
    let outcome = run_program(&older, &data, &RunOptions::default());
    assert!(outcome.runtime_errors.is_empty(), "{outcome:?}");
    assert_eq!(plots(&outcome), [some([1, 1, 2, 0]), some([1, 1, 2, 0])]);
}
