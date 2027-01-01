//! `request.security` with a symbol or a timeframe that is fixed for the run, but
//! built from inputs and the chart's own properties.
//!
//! These tests check what compiles, what is refused and why, and what the program
//! holds. The values are checked in `pinewasm_vm`
//! (`src/tests/request_selectors.rs`).

use pinewasm_compiler::{
    compile, compile_with_libraries, run_program, CompileOptions, Diagnostic, MarketData, Program,
    RunOptions, Value,
};
use pinewasm_csil::CsilInstr;

const DAY: i64 = 86_400_000;

fn script(body: &str) -> String {
    format!("//@version=6\nindicator(\"Worked out\")\n{body}\n")
}

fn compiled(body: &str) -> Program {
    let result = compile(&script(body), CompileOptions::default());
    assert!(result.success, "{body}\n{:?}", result.diagnostics);
    result.program.expect("a compiled program")
}

fn errors(body: &str) -> Vec<Diagnostic> {
    let result = compile(&script(body), CompileOptions::default());
    let errors = result.diagnostics.into_iter().filter(Diagnostic::is_error);
    errors.collect()
}

/// The one error of `body`.
fn error(body: &str) -> Diagnostic {
    let mut errors = errors(body);
    assert_eq!(errors.len(), 1, "{body}\n{errors:?}");
    errors.remove(0)
}

/// `body` reads its symbol or timeframe each time that the call runs. With
/// dynamic requests off, the same source is refused.
fn per_execution(body: &str) {
    assert_eq!(
        compiled(body).header.runtime_abi_version,
        pinewasm_csil::DYNAMIC_SECURITY_ABI_VERSION,
        "{body}"
    );
    let fixed = script(body).replace(
        "indicator(\"Worked out\")",
        "indicator(\"Worked out\", dynamic_requests=false)",
    );
    let result = compile(&fixed, CompileOptions::default());
    assert!(
        !result.success
            && result
                .diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some("E0242")),
        "{fixed}: {:?}",
        result.diagnostics
    );
}

/// Twenty daily bars from Thursday, January 25, 2024.
fn chart() -> MarketData {
    let close: Vec<f64> = (0..20).map(|bar| 100.0 + f64::from(bar)).collect();
    let mut data = MarketData {
        open: close.clone(),
        high: close.clone(),
        low: close.clone(),
        volume: close.clone(),
        close,
        time: (0..20).map(|bar| 1_706_140_800_000 + bar * DAY).collect(),
        timeframe: "1D".into(),
        ..MarketData::default()
    };
    data.syminfo.prefix = "NASDAQ".into();
    data.syminfo.ticker = "AAPL".into();
    data.syminfo.tickerid = "NASDAQ:AAPL".into();
    data.syminfo.root = "AAPL".into();
    data.syminfo.basecurrency = "X:".into();
    for (name, value) in [("X:AAPL", 5.0), ("X:Y", 7.0), ("Y:Z", 9.0)] {
        let name = format!("security/{name}/1D/close");
        data.request_data.insert(name, vec![value; 20]);
    }
    data
}

fn plotted(body: &str) -> Vec<Value> {
    let outcome = run_program(&compiled(body), &chart(), &RunOptions::default());
    assert!(
        outcome.runtime_errors.is_empty(),
        "{body}\n{:?}",
        outcome.runtime_errors
    );
    outcome.plots[0].values.clone()
}

// ---------------------------------------------------------------------------
// What a string can be built from
// ---------------------------------------------------------------------------

const INPUTS: &str = "u = input.bool(true)\nn = input.int(2)\ns = input.string(\"D\")\nt = input.timeframe(\"1D\")\nat = input.time(86400)\n";

/// Every form of the grammar, as the value of a string.
const STRINGS: [&str; 36] = [
    "timeframe.period + \"\"",
    "timeframe.main_period",
    "str.tostring(timeframe.multiplier * 2) + \"D\"",
    "str.tostring(timeframe.multiplier + 1) + \"D\"",
    "str.tostring(timeframe.multiplier - 1 + n) + s",
    "str.tostring(timeframe.multiplier % 2) + \"D\"",
    "str.tostring(-(-timeframe.multiplier)) + \"D\"",
    "str.tostring(+timeframe.multiplier) + \"D\"",
    "timeframe.from_seconds(604800)",
    "timeframe.from_seconds(timeframe.in_seconds() * 7)",
    "timeframe.from_seconds(timeframe.in_seconds(t) * n)",
    "timeframe.from_seconds(timeframe.in_seconds(timeframe.period) * 7)",
    "timeframe.from_seconds(at)",
    "timeframe.from_seconds(math.max(timeframe.in_seconds(), 604800))",
    "timeframe.from_seconds(math.min(timeframe.in_seconds() * 9, 604800, 700000))",
    "timeframe.isdaily ? \"1W\" : \"1D\"",
    "timeframe.isdaily ? timeframe.period : \"1D\"",
    "timeframe.isdaily ? na : \"1D\"",
    "timeframe.isdaily ? \"\" : \"1D\"",
    "u ? timeframe.period : t",
    "not timeframe.isintraday ? \"1W\" : \"1D\"",
    "timeframe.isdaily and timeframe.multiplier == 1 ? \"1W\" : \"1D\"",
    "timeframe.isweekly or u ? \"1W\" : \"1D\"",
    "timeframe.multiplier != 1 ? \"1W\" : \"1D\"",
    "timeframe.multiplier < 2 ? \"1W\" : \"1D\"",
    "timeframe.multiplier <= 1 ? \"1W\" : \"1D\"",
    "timeframe.multiplier > 2 ? \"1W\" : \"1D\"",
    "timeframe.multiplier >= n ? \"1W\" : \"1D\"",
    "timeframe.period == \"1D\" ? \"1W\" : \"1D\"",
    "syminfo.type != \"crypto\" ? \"1W\" : \"1D\"",
    "timeframe.isdaily == u ? \"1W\" : \"1D\"",
    "syminfo.prefix == \"NASDAQ\" ? \"1W\" : \"1D\"",
    "syminfo.minmove == 1 ? \"1W\" : \"1D\"",
    "syminfo.root + \"1W\"",
    "timeframe.isdaily ? timeframe.isminutes ? \"5\" : \"1W\" : u ? \"1D\" : \"2D\"",
    "(timeframe.isseconds ? 1 : 7) > n ? \"1W\" : \"1D\"",
];

#[test]
fn a_symbol_and_a_timeframe_share_one_grammar() {
    for string in STRINGS {
        for request in [
            format!("plot(request.security(syminfo.tickerid, {string}, close))"),
            format!("plot(request.security(syminfo.tickerid, {string}, ta.sma(close, 2)))"),
            format!("plot(request.security(syminfo.tickerid, {string}, bar_index))"),
            format!("plot(request.security(\"X:Y\", {string}, close[1]))"),
            format!("plot(request.security({string}, \"1D\", close))"),
            format!("plot(request.security({string}, {string}, close - open))"),
            format!("[a, b] = request.security({string}, \"1D\", [close, open])\nplot(a + b)"),
            // The same string through a variable, a parameter, a function and a
            // method.
            format!("w = {string}\nx = w\nplot(request.security(syminfo.tickerid, x, close))"),
            format!("f(w) => request.security(w, w, close)\nplot(f({string}))"),
            format!("f(string w = {string}) => request.security(w, w, close)\nplot(f())"),
            format!("f(simple string w) => request.security(w, w, close)\nplot(f({string}))"),
            format!("f(a) => {string}\nplot(request.security(syminfo.tickerid, f(1), close))"),
            format!("method g(string w, a) => {string}\nplot(request.security(syminfo.tickerid, t.g(1), close))"),
        ] {
            compiled(&format!("{INPUTS}{request}"));
        }
    }
}

/// A string that can change from bar to bar, or that only the script's own code
/// can work out. Each stands for the symbol and for the timeframe.
const SERIES: [&str; 9] = [
    "bar_index % 2 == 0 ? \"60\" : \"240\"",
    "close > open ? \"60\" : \"240\"",
    "timeframe.isdaily and close > open ? \"60\" : \"240\"",
    "str.tostring(bar_index)",
    "timeframe.from_seconds(bar_index)",
    "timeframe.period[1]",
    "syminfo.recommendations_buy > 1 ? \"60\" : \"240\"",
    "array.from(timeframe.period).get(0)",
    "listed",
];

const NOT_FIXED: [&str; 15] = [
    // Floats.
    "syminfo.mintick > 0.001 ? \"60\" : \"240\"",
    "str.tostring(timeframe.multiplier / 2)",
    "str.tostring(timeframe.multiplier * 1.5)",
    "timeframe.from_seconds(int(input.float(60.0)))",
    "timeframe.from_seconds(int(timeframe.in_seconds()))",
    // Other functions.
    "str.tostring(timeframe.multiplier, \"#\")",
    "str.upper(timeframe.period)",
    "str.replace(syminfo.tickerid, \"A\", \"B\")",
    "ticker.new(syminfo.prefix, syminfo.ticker)",
    "timeframe.from_seconds(nz(timeframe.multiplier))",
    "timeframe.from_seconds(math.abs(timeframe.multiplier))",
    // Variables that are not followed.
    "changed",
    "first",
    "chosen",
    "picked",
];

const VARIABLES: &str = "string changed = timeframe.isdaily ? \"1W\" : \"1D\"\nchanged := \"2D\"\nseries string listed = timeframe.isdaily ? \"1W\" : \"1D\"\ntwo() => [timeframe.isdaily ? \"1W\" : \"1D\", 2]\n[first, second] = two()\nchosen = if timeframe.isdaily\n    \"1W\"\nelse\n    \"1D\"\npicked = switch\n    timeframe.isdaily => \"1W\"\n    => \"1D\"\n";

#[test]
fn a_string_outside_the_fixed_forms_is_read_when_the_call_runs() {
    for string in SERIES.into_iter().chain(NOT_FIXED) {
        for request in [
            format!("request.security(syminfo.tickerid, {string}, close)"),
            format!("request.security({string}, \"1D\", close)"),
            format!("request.security(syminfo.tickerid, {string} + \"\", close)"),
        ] {
            let body = format!("{INPUTS}{VARIABLES}plot({request})");
            per_execution(&body);
        }
    }
}

/// A persistent variable that nothing changes is followed inside a larger
/// expression. When it changes, each read uses the current value.
#[test]
fn a_persistent_variable_is_followed_only_while_it_keeps_its_value() {
    let weekly = plotted("plot(request.security(syminfo.tickerid, \"1W\", close))");
    for keyword in ["var", "varip"] {
        let body = |timeframe: &str, after: &str| {
            format!("{keyword} string kept = timeframe.isdaily ? \"1W\" : \"1D\"\n{keyword} int days = timeframe.multiplier\nplot(request.security(syminfo.tickerid, {timeframe}, close))\n{after}")
        };
        for timeframe in ["kept + \"\"", "timeframe.from_seconds(days * 604800)"] {
            assert_eq!(
                plotted(&body(timeframe, "")),
                weekly,
                "{keyword} {timeframe}"
            );
        }
        let changes = "if bar_index > 5\n    kept := \"2D\"\n    days += 1";
        per_execution(&body("kept", ""));
        assert_eq!(plotted(&body("kept", "")), weekly, "{keyword}");
        for changing in [
            body("kept", changes),
            body("kept + \"\"", changes),
            body("timeframe.from_seconds(days * 604800)", changes),
        ] {
            per_execution(&changing);
        }
    }
}

/// A variable that is declared with `=` stands for its value in blocks and in
/// functions, and also when a later line changes it.
#[test]
fn a_variable_stands_for_the_value_that_it_was_declared_with() {
    let weekly = plotted("plot(request.security(syminfo.tickerid, \"1W\", close))");
    let choice = "timeframe.isdaily ? \"1W\" : \"1D\"";
    let request = "request.security(syminfo.tickerid, tf, close)";
    for body in [
        format!("string tf = {choice}\nplot({request})"),
        format!("simple string tf = {choice}\nplot({request})"),
        format!("tf = {choice}\nx = {request}\ntf := \"2D\"\nplot(x)"),
        format!("tf = {choice}\nx = {request}\nif bar_index > 5\n    tf := \"2D\"\nplot(x)"),
        format!("x = 0.0\nif close > 0\n    tf = {choice}\n    x := {request}\nplot(x)"),
        format!("tf = {choice}\nx = 0.0\nif close > 0\n    x := {request}\nplot(x)"),
        format!("x = switch\n    close > 0 =>\n        tf = {choice}\n        {request}\n    => 0.0\nplot(x)"),
        format!("f() =>\n    tf = {choice}\n    {request}\nplot(f())"),
        format!("f() =>\n    tf = {choice}\n    y = 0.0\n    if close > 0\n        y := {request}\n    y\nplot(f())"),
        format!("f(int m) =>\n    s = timeframe.in_seconds()\n    t = s * m\n    timeframe.from_seconds(t)\ntf = f(7)\nplot({request})"),
        format!("f(x) => x ? \"1W\" : \"1D\"\ntf = f(timeframe.isdaily)\nplot({request})"),
        format!("u = input.string(\"a\")\nk = switch u\n    \"a\" => \"1W\"\n    => \"1D\"\ntf = timeframe.isdaily ? k : \"1D\"\nplot({request})"),
        // The right side of `and` runs statements.
        format!("g(int k) =>\n    q = k + 1\n    q > 1\ntf = timeframe.isdaily and g(2) ? \"1W\" : \"1D\"\nplot({request})"),
    ] {
        assert_eq!(plotted(&body), weekly, "{body}");
    }
    for body in [
        format!("tf = {choice}\nif bar_index > 5\n    tf := \"2D\"\nplot({request})"),
        format!("tf = {choice}\nx = 0.0\nif bar_index > 5\n    tf := \"2D\"\nelse\n    x := {request}\nplot(x)"),
    ] {
        per_execution(&body);
    }
    let body = format!("f(int m) =>\n    s = timeframe.in_seconds()\n    s := s * m\n    timeframe.from_seconds(s)\ntf = f(7)\nplot({request})");
    per_execution(&body);
    assert_eq!(plotted(&body), weekly);
}

/// A function stands for its value in an arm of `?:` as well, where its parameters and
/// statements belong to the arm. A series choice uses a per-execution read.
#[test]
fn a_function_stands_for_its_value_in_an_arm_of_a_choice() {
    const FUNCTIONS: &str = "times(int m) => timeframe.from_seconds(timeframe.in_seconds() * m)\nsame(string x) => x\nwhole(string x) =>\n    w = x + \"\"\n    w\ndays(int m) => m * 7\nover(int m) => m > 1\npick(bool c) => c ? times(7) : \"1D\"\nbranch(int m) =>\n    if m > 1\n        \"1W\"\n    else\n        \"1D\"\n";
    let weekly = plotted("plot(request.security(syminfo.tickerid, \"1W\", close))");
    let daily = plotted("plot(request.security(syminfo.tickerid, timeframe.period, close))");
    let body = |string: &str| {
        format!("{INPUTS}{FUNCTIONS}w = {string}\nplot(request.security(syminfo.tickerid, {string}, close))\nplot(request.security(syminfo.tickerid, w, close))")
    };
    for (string, expected) in [
        ("timeframe.isdaily ? times(7) : \"1D\"", &weekly),
        ("timeframe.isintraday ? \"1D\" : times(7)", &weekly),
        ("timeframe.isdaily ? times(7) : times(2)", &weekly),
        ("timeframe.isintraday ? times(2) : whole(\"1W\")", &weekly),
        ("u ? same(\"1W\") : t", &weekly),
        ("u ? whole(str.tostring(n - 1) + \"W\") : t", &weekly),
        ("not u ? same(\"1W\") : na", &daily),
        // A choice inside a choice, a joined one, and one of an int and of a bool.
        (
            "timeframe.isdaily ? (u ? times(7) : same(t)) : \"1D\"",
            &weekly,
        ),
        ("u ? (u ? same(\"1W\") : \"2D\") : same(t)", &weekly),
        ("(u ? same(\"1\") : \"2\") + \"W\"", &weekly),
        (
            "timeframe.from_seconds(timeframe.in_seconds() * (u ? days(1) : 1))",
            &weekly,
        ),
        ("(u ? over(n) : false) ? \"1W\" : \"1D\"", &weekly),
        ("pick(timeframe.isdaily)", &weekly),
        ("same(pick(timeframe.isdaily))", &weekly),
    ] {
        let outcome = run_program(&compiled(&body(string)), &chart(), &RunOptions::default());
        assert!(outcome.runtime_errors.is_empty(), "{string}");
        for plot in &outcome.plots {
            assert_eq!(plot.values, *expected, "{string}");
        }
    }
    let symbols = format!(
        "{FUNCTIONS}{INPUTS}plot(request.security(timeframe.isdaily ? same(\"X:\" + syminfo.root) : \"X:Y\", \"1D\", close))"
    );
    assert_eq!(plotted(&symbols), vec![Value::Float(5.0); 20]);
    for string in [
        "u ? same(close > 0 ? \"1W\" : \"1D\") : \"1D\"",
        "close > 0 ? same(\"1W\") : \"1D\"",
    ] {
        per_execution(&body(string));
    }
    for string in [
        "timeframe.isdaily ? branch(2) : \"1D\"",
        "u ? same(branch(2)) : \"1D\"",
        "u ? same(str.tostring(syminfo.mintick)) : \"1D\"",
    ] {
        per_execution(&body(string));
    }
}

/// The error names everything that a string can be built from, and nothing that is
/// refused.
#[test]
fn the_refusal_says_what_a_string_can_be_built_from() {
    let source = "//@version=6\nindicator(\"t\", dynamic_requests=false)\nplot(request.security(syminfo.tickerid, str.tostring(syminfo.mintick), close))\n";
    let result = compile(source, CompileOptions::default());
    let error = result.diagnostics.first().expect("a refusal");
    assert_eq!(
        error.message,
        "`request.security` timeframe must be a string that can be worked out before the run"
    );
    let [forms, variables, switches] = &error.notes[..] else {
        panic!("{error:?}");
    };
    assert_eq!(
        forms,
        "it can be built from string, int and bool constants and inputs, and from the \
         `timeframe.*` and `syminfo.*` strings, ints and bools that are the same on every bar, \
         with `+`, `-`, `*`, `%`, comparisons, `and`, `or`, `not`, `?:`, `str.tostring` of an \
         int, `math.max`, `math.min`, `timeframe.in_seconds` and `timeframe.from_seconds`"
    );
    assert_eq!(
        variables,
        "a variable in it is followed when it is declared with `=` and not changed before the \
         request; a `var`, a `series` variable, a tuple and an `if` value are not always followed"
    );
    assert_eq!(
        switches,
        "a `switch` is followed when each arm is a single value and it holds only constants and \
         inputs, with operators, `math.max` and `math.min`; write any other choice with `?:`"
    );
}

/// What the note of the error says about a `switch`. The same choice as a ternary is
/// followed in any case.
#[test]
fn a_switch_is_followed_when_it_holds_only_constants_and_inputs() {
    let request = "plot(request.security(syminfo.tickerid, w, close))";
    let switch = |label: &str, value: &str| {
        format!("{INPUTS}w = switch\n    {label} => {value}\n    => \"1D\"\n{request}")
    };
    let choice =
        |label: &str, value: &str| format!("{INPUTS}w = {label} ? {value} : \"1D\"\n{request}");
    for (label, value) in [
        ("u", "\"1W\""),
        ("u", "t"),
        ("u", "na"),
        ("u", "\"1\" + s"),
        ("not u or n * 2 - 1 == 3", "\"1W\""),
        ("s == \"D\" and n % 2 < 1", "u ? \"1W\" : \"2D\""),
        ("math.max(n, 3) > math.min(n, 1)", "\"1W\""),
    ] {
        assert_eq!(
            plotted(&switch(label, value)),
            plotted(&choice(label, value))
        );
    }
    for (label, value) in [
        ("u", "str.tostring(n) + s"),
        ("u", "timeframe.from_seconds(604800)"),
        ("u", "timeframe.period"),
        ("timeframe.in_seconds(t) > 3600", "t"),
        ("timeframe.isdaily", "\"1W\""),
    ] {
        per_execution(&switch(label, value));
        assert_eq!(
            plotted(&switch(label, value)),
            plotted(&choice(label, value)),
            "{label} {value}"
        );
    }
    let statement = "switch\n    u =>\n        k = \"1W\"\n        k\n    => \"1D\"";
    per_execution(&format!("{INPUTS}w = {statement}\n{request}"));
}

/// What does not fit in a program is refused when the script compiles, not when it
/// runs.
#[test]
fn an_expression_that_is_too_large_is_refused() {
    let choice = |rungs: usize| {
        let rungs: String = (0..rungs)
            .map(|rung| {
                format!(
                    "timeframe.multiplier == {} ? \"{}D\" : ",
                    rung + 7,
                    rung + 2
                )
            })
            .collect();
        format!("plot(request.security(syminfo.tickerid, {rungs}\"1W\", close))")
    };
    // Each choice nests one level, and the last comparison two more.
    let weekly = plotted("plot(request.security(syminfo.tickerid, \"1W\", close))");
    let deepest = (0..200)
        .rev()
        .find(|rungs| errors(&choice(*rungs)).is_empty())
        .expect("a choice that fits");
    assert_eq!(deepest, 124);
    assert_eq!(plotted(&choice(deepest)), weekly);
    let long = "x".repeat(40_000);
    let long = format!(
        "plot(request.security(syminfo.tickerid, timeframe.period == \"{long}\" or syminfo.root == \"{long}\" ? \"1D\" : \"1W\", close))"
    );
    // Each line doubles the string, which stays shallow.
    let doubled: String = (1..20)
        .map(|line| format!("w{line} = w{} + w{}\n", line - 1, line - 1))
        .collect();
    let wide = format!(
        "w0 = timeframe.period\n{doubled}plot(request.security(syminfo.tickerid, w19, close))"
    );
    // The same in an arm that calls a function.
    let arm = wide.replace(
        "w19, close",
        "timeframe.isdaily ? same(w19) : \"1D\", close",
    );
    let arm = format!("same(string x) => x\n{arm}");
    for body in [choice(deepest + 1), long, wide, arm] {
        let error = error(&body);
        assert_eq!(error.code.as_deref(), Some("E0242"));
        assert_eq!(
            error.message,
            "`request.security` timeframe is worked out from too large an expression"
        );
        assert_eq!(
            error.notes,
            ["with the variables that it reads, it can nest about 127 levels deep and take 64 KiB"]
        );
    }
}

// ---------------------------------------------------------------------------
// Loops
// ---------------------------------------------------------------------------

/// `body` run twice by each kind of loop, after `before`, on the chart and as the
/// body of a function. It adds to `sum`. `shared` is what stands above both.
fn loops(shared: &str, before: &str, body: &[&str]) -> Vec<String> {
    let indented = |lines: &str| -> String {
        let lines = lines.lines();
        lines.map(|line| format!("    {line}\n")).collect()
    };
    let body = indented(&body.join("\n"));
    let heads = [
        "for i = 1 to 2",
        "for item in array.from(1, 2)",
        "int pass = 0\nwhile pass < 2\n    pass += 1",
    ];
    let scripts = heads.iter().flat_map(|head| {
        let lines = format!("{before}\nfloat sum = 0.0\n{head}\n{body}");
        [
            format!("{shared}\n{lines}plot(sum)"),
            format!(
                "{shared}\nwhole() =>\n{}    sum\nplot(whole())",
                indented(&lines)
            ),
        ]
    });
    scripts.collect()
}

const SECONDS: &str = "int secs = timeframe.in_seconds()";
const WEEK: &str = "int secs = timeframe.in_seconds() * 7";
const CHANGE: &str = "secs := secs * 7";
const TIMEFRAME: &str =
    "sum += nz(request.security(syminfo.tickerid, timeframe.from_seconds(secs), close))";
const READER: &str =
    "f(x) => nz(request.security(syminfo.tickerid, timeframe.from_seconds(x), close))";
const OF_ROOT: &str = "string sym = \"X:\" + syminfo.root";
const SYMBOL: &str = "sum += nz(request.security(sym, \"1D\", close))";

/// The note of an error that is due to `gaps` or `lookahead`.
const MERGED: &str = "the reason is `gaps` or `lookahead`, which published versions do not take \
    for a price of a symbol that the run works out";

/// The string of a new form has no measured value on the later passes of a loop
/// that changes a variable of it, so such a loop is refused.
#[test]
fn a_loop_may_not_change_what_a_new_form_reads() {
    let nested = format!("        {TIMEFRAME}");
    let inner = format!("    {TIMEFRAME}");
    let copied = TIMEFRAME.replace("secs", "copy");
    let chosen =
        "sum += nz(request.security(syminfo.tickerid, timeframe.isdaily ? tf : \"2D\", close))";
    let chosen_again = chosen.replace("tf", "q");
    let local = "g() =>\n    int secs = timeframe.in_seconds()\n    r = f(secs)\n    secs := secs * 7\n    r + secs * 0";
    let local = format!("{READER}\n{local}");
    let inputs = "u = input.bool(true)\nt = input.timeframe(\"1D\")\nn = input.int(2)";
    let of_days = |timeframe: &str| TIMEFRAME.replace("timeframe.from_seconds(secs)", timeframe);
    let days_compared = of_days("days == 2 ? t : \"1W\"");
    let days_chosen = of_days("str.tostring(u ? days : 7) + \"D\"");
    let skipped = "g(int k) =>\n    q = k + 1\n    q > 1";
    let of_flag = "sum += nz(request.security(syminfo.tickerid, b ? \"1W\" : \"1D\", close))";
    let arms = "on = input.bool(true)\nsame(string x) => x";
    for (shared, before, body, reads) in [
        (
            "",
            SECONDS,
            vec![TIMEFRAME, CHANGE],
            "timeframe reads `secs`",
        ),
        (
            "",
            SECONDS,
            vec![TIMEFRAME, "secs *= 7"],
            "timeframe reads `secs`",
        ),
        // Anywhere in the body: in a branch, in a value and in another loop.
        (
            "",
            SECONDS,
            vec![TIMEFRAME, "if close > 0", "    secs := secs * 7"],
            "timeframe reads `secs`",
        ),
        (
            "",
            SECONDS,
            vec!["if close > 0", &inner, "else", "    secs := secs * 7"],
            "timeframe reads `secs`",
        ),
        (
            "",
            SECONDS,
            vec![
                TIMEFRAME,
                "z = if close > 0",
                "    secs := secs * 7",
                "    1",
                "else",
                "    2",
            ],
            "timeframe reads `secs`",
        ),
        (
            "",
            SECONDS,
            vec![
                TIMEFRAME,
                "z = switch",
                "    close > 0 =>",
                "        secs := secs * 7",
                "        1",
                "    => 2",
            ],
            "timeframe reads `secs`",
        ),
        (
            "",
            SECONDS,
            vec![TIMEFRAME, "for j = 0 to 0", "    secs := secs * 7"],
            "timeframe reads `secs`",
        ),
        (
            "",
            SECONDS,
            vec!["for j = 0 to 0", "    for k = 0 to 0", &nested, CHANGE],
            "timeframe reads `secs`",
        ),
        // Through another variable, and in the body alone.
        (
            "",
            SECONDS,
            vec!["copy = secs + 0", &copied, CHANGE],
            "timeframe reads `secs`",
        ),
        (
            "",
            "",
            vec![SECONDS, TIMEFRAME, CHANGE],
            "timeframe reads `secs`",
        ),
        // In a function that the loop calls, and of a variable in that function.
        (
            READER,
            SECONDS,
            vec!["sum += f(secs)", CHANGE],
            "timeframe reads `secs`",
        ),
        (&local, "", vec!["sum += g()"], "timeframe reads `secs`"),
        // A symbol.
        (
            "",
            OF_ROOT,
            vec![SYMBOL, "sym := \"Y:Z\""],
            "symbol reads `sym`",
        ),
        (
            "",
            OF_ROOT,
            vec![SYMBOL, "if close > 0", "    sym := \"Y:Z\""],
            "symbol reads `sym`",
        ),
        // A constant, an input and a choice of them, inside a new form.
        (
            "",
            "string tf = \"1D\"",
            vec![chosen, "tf := \"1W\""],
            "timeframe reads `tf`",
        ),
        (
            inputs,
            "string tf = t",
            vec![chosen, "tf := \"1W\""],
            "timeframe reads `tf`",
        ),
        (
            inputs,
            "string tf = \"1D\"",
            vec!["q = u ? tf : \"2D\"", &chosen_again, "tf := \"1W\""],
            "timeframe reads `tf`",
        ),
        // Forms over inputs that older compilers refused: a comparison of ints and a
        // choice of ints.
        (
            inputs,
            "int days = n",
            vec![&days_compared, "days := 3"],
            "timeframe reads `days`",
        ),
        (
            inputs,
            "int days = n",
            vec![&days_chosen, "days := 3"],
            "timeframe reads `days`",
        ),
        // An `input.time`, and a joined string that can be `na`.
        (
            "opened = input.time(2)",
            "int days = opened",
            vec![&of_days("str.tostring(days) + \"D\""), "days := 3"],
            "timeframe reads `days`",
        ),
        (
            inputs,
            "string tf = u ? \"1\" : na",
            vec![&of_days("tf + \"D\""), "tf := \"2\""],
            "timeframe reads `tf`",
        ),
        // The chart's timeframe as a symbol.
        (
            "",
            "string sym = timeframe.period",
            vec![SYMBOL, "sym := \"Y:Z\""],
            "symbol reads `sym`",
        ),
        // A condition that the loop changes decides which value a string has: of `and`
        // and `or` with statements, of a `switch`, and of a choice with functions.
        (
            skipped,
            SECONDS,
            vec!["b = secs < 100000 and g(2)", of_flag, CHANGE],
            "timeframe reads `secs`",
        ),
        (
            skipped,
            SECONDS,
            vec!["b = secs > 100000 or g(2)", of_flag, CHANGE],
            "timeframe reads `secs`",
        ),
        (
            inputs,
            "string tf = t",
            vec![
                "q = switch tf",
                "    \"1D\" => \"1W\"",
                "    => \"2D\"",
                &chosen_again,
                "tf := \"1W\"",
            ],
            "timeframe reads `tf`",
        ),
        (
            arms,
            SECONDS,
            vec![
                "q = secs < 100000 ? same(\"1W\") : \"2D\"",
                &chosen_again,
                CHANGE,
            ],
            "timeframe reads `secs`",
        ),
        // A choice with a function in an arm is a new form, also over constants and
        // inputs alone.
        (
            arms,
            "string tf = \"1D\"",
            vec![&of_days("on ? same(tf) : \"2D\""), "tf := \"1W\""],
            "timeframe reads `tf`",
        ),
        (
            arms,
            "string tf = \"1D\"",
            vec![
                "q = on ? \"2D\" : same(tf)",
                &of_days("q + \"\""),
                "tf := \"1W\"",
            ],
            "timeframe reads `tf`",
        ),
    ] {
        for body in loops(shared, before, &body) {
            let error = error(&body);
            assert_eq!(error.code.as_deref(), Some("E0242"), "{body}\n{error:?}");
            let message =
                format!("`request.security` {reads}, which a loop around the request changes");
            assert_eq!(error.message, message, "{body}");
        }
    }
    // The start of a `for` runs once, but a loop around it changes what this one changes.
    let price = "nz(request.security(syminfo.tickerid, timeframe.from_seconds(secs), close))";
    let start = format!("for i = 1 to 2\n    {SECONDS}\n    for j = int({price}) to 200\n        {CHANGE}\nplot(close)");
    assert_eq!(
        error(&start).message,
        "`request.security` timeframe reads `secs`, which a loop around the request changes"
    );
    // Published versions refuse such a string, so an expression with it has no value from
    // before the loop to keep either. With a string that they take, it has.
    let constant = |timeframe: &str| {
        loops(
            "",
            "int k = 2",
            &[
                &format!("sum += nz(request.security(syminfo.tickerid, {timeframe}, close * k))"),
                "k := 5",
            ],
        )
    };
    for body in constant("timeframe.isdaily ? \"1D\" : \"1W\"") {
        let error = error(&body);
        assert_eq!(error.code.as_deref(), Some("E0244"), "{body}\n{error:?}");
        assert!(
            error.message.contains("`k`") && error.message.contains("loop"),
            "{error:?}"
        );
    }
    for body in constant("\"1D\"") {
        assert_eq!(plotted(&body), plotted("plot(close * 4)"), "{body}");
    }
    // They also refuse `gaps` and `lookahead` for a price of a symbol that the run works out,
    // whatever its string is. An expression that is no price, and one on the chart's own
    // symbol, keep their value from before the loop.
    let merged = |symbol: &str, expression: &str, modes: &str| {
        let value = if expression.starts_with('[') {
            "[a, b]"
        } else {
            "a"
        };
        let request =
            format!("{value} = request.security({symbol}, \"1D\", {expression}, {modes})");
        loops(
            "own = input.symbol(\"\")",
            "int k = 2\nfloat src = close",
            &[&request, "sum += nz(a)", "k := 5", "src := open"],
        )
    };
    for modes in [
        "gaps = barmerge.gaps_on",
        "lookahead = barmerge.lookahead_on",
    ] {
        for (expression, reads) in [("src", "src"), ("[close * k, high]", "k")] {
            for body in merged("own", expression, modes) {
                let error = error(&body);
                assert_eq!(error.code.as_deref(), Some("E0244"), "{body}\n{error:?}");
                let message = format!("`{reads}`, which changes in the loop around the call");
                assert!(error.message.ends_with(&message), "{error:?}");
                assert_eq!(error.notes, [MERGED], "{body}");
            }
        }
        for (symbol, expression, value) in [
            ("own", "close * k", "close * 4"),
            ("own", "close", "close * 2"),
            ("syminfo.tickerid", "src", "close * 2"),
        ] {
            for body in merged(symbol, expression, modes) {
                let expected = plotted(&format!("plot({value})"));
                assert_eq!(plotted(&body), expected, "{body}");
            }
        }
    }
    // An arm of `?:` counts as one with a function when that has a local variable, also
    // without a parameter. A function of one expression stands for the expression.
    let arm = |function: &str| {
        format!("on = input.bool(true)\nstring tf = \"1D\"\n{function}\nfloat sum = 0.0\nfor i = 1 to 2\n    sum += nz(request.security(syminfo.tickerid, on ? own() : \"2D\", close))\n    tf := \"1W\"\nplot(sum)")
    };
    assert_eq!(
        error(&arm("own() =>\n    x = tf\n    x")).message,
        "`request.security` timeframe reads `tf`, which a loop around the request changes"
    );
    assert_eq!(plotted(&arm("own() => tf")), plotted("plot(close * 2)"));
}

/// A variable that has changed before the request, a counter and an element of a
/// loop have no fixed value at all. The condition of a `while` runs again after
/// the body.
#[test]
fn a_value_of_the_loop_itself_is_not_fixed() {
    let mut bodies = vec![
        format!("{SECONDS}\nfor i = 0 to 1\n    {CHANGE}\nplot(request.security(syminfo.tickerid, timeframe.from_seconds(secs), close))"),
        "float x = na\nfor i = 1 to 7\n    x := request.security(syminfo.tickerid, timeframe.from_seconds(timeframe.in_seconds() * i), close)\nplot(x)".to_owned(),
        "float x = na\nfor name in array.from(\"X:Y\", \"Y:Z\")\n    x := request.security(name, \"1D\", close)\nplot(x)".to_owned(),
        "float x = na\nfor name in array.from(\"X:\", \"Y:\")\n    x := request.security(name + syminfo.root, \"1D\", close)\nplot(x)".to_owned(),
    ];
    let price = "nz(request.security(syminfo.tickerid, timeframe.from_seconds(secs), close))";
    bodies.push(format!(
        "{SECONDS}\nint n = 0\nwhile n < 3 and {price} > 0\n    {CHANGE}\n    n += 1\nplot(n)"
    ));
    bodies.extend(loops("", SECONDS, &[CHANGE, TIMEFRAME]));
    bodies.extend(loops("", OF_ROOT, &["sym := \"Y:Z\"", SYMBOL]));
    for body in bodies {
        per_execution(&body);
    }
}

/// A loop that leaves the variables alone reads the same series on every pass, and
/// may change others.
#[test]
fn a_loop_that_does_not_change_the_string_is_accepted() {
    let twice = |timeframe: &str| {
        plotted(&format!(
            "plot(nz(request.security(syminfo.tickerid, \"{timeframe}\", close)) * 2)"
        ))
    };
    let elsewhere = "h() =>\n    int secs = 5\n    secs := 6\n    secs";
    let earlier = format!("int n = 0\nfor i = 1 to 2\n    n += 1\n{WEEK}");
    let skipped = "g(int k) =>\n    q = k + 1\n    q > 1";
    for (shared, before, body) in [
        ("", WEEK, vec![TIMEFRAME]),
        ("", WEEK, vec!["int other = 1", TIMEFRAME, "other := 5"]),
        ("", "", vec![WEEK, TIMEFRAME]),
        (
            "",
            "",
            vec![
                "days = timeframe.in_seconds()",
                "secs = days * 7",
                TIMEFRAME,
            ],
        ),
        (READER, WEEK, vec!["sum += f(secs)"]),
        // Another variable of the same name changes.
        (elsewhere, WEEK, vec![TIMEFRAME, "sum += h() * 0"]),
        (
            "",
            WEEK,
            vec![
                TIMEFRAME,
                "if close > 0",
                "    int secs = 5",
                "    secs := 6",
            ],
        ),
        ("", &earlier, vec![TIMEFRAME]),
        // The loop writes the result of `and` in two branches, but only once.
        (
            skipped,
            "",
            vec![
                "b = timeframe.isdaily and g(2)",
                "sum += nz(request.security(syminfo.tickerid, b ? \"1W\" : \"1D\", close))",
            ],
        ),
    ] {
        for body in loops(shared, before, &body) {
            assert_eq!(plotted(&body), twice("1W"), "{body}");
        }
    }
    // A condition around the request may change, or read what the request gave before:
    // it decides whether the request runs, not what it asks for.
    let after = format!("{WEEK}\nint n = 0\nfloat last = na\nbool done = false");
    let nested = "        sum += f(secs)";
    for (before, body) in [
        (&after, vec!["if n < 2", "    sum += f(secs)", "n += 1"]),
        (
            &after,
            vec![
                "if n > 5",
                "    sum += 1",
                "else",
                "    sum += f(secs)",
                "n += 1",
            ],
        ),
        (
            &after,
            vec!["if na(last)", "    last := f(secs)", "sum += last"],
        ),
        (
            &after,
            vec![
                "if not done",
                "    last := f(secs)",
                "    done := true",
                "sum += last",
            ],
        ),
        (
            &after,
            vec![
                "if n < 2",
                "    if na(last) or n > 0",
                nested,
                "last := n",
                "n += 1",
            ],
        ),
        (&after, vec!["sum += n < 2 ? f(secs) : 1", "n += 1"]),
        (
            &after,
            vec!["sum += switch n", "    5 => 1", "    => f(secs)", "n += 1"],
        ),
        (
            &after,
            vec!["if n < 2 and f(secs) > 0", "    sum += f(secs)", "n += 1"],
        ),
        // The string is worked out inside the branch.
        (
            &after,
            vec![
                "if n < 2",
                "    string tf = timeframe.isdaily ? times(7) : \"1D\"",
                "    sum += nz(request.security(syminfo.tickerid, tf, close))",
                "n += 1",
            ],
        ),
    ] {
        let functions =
            format!("{READER}\ntimes(int m) => timeframe.from_seconds(timeframe.in_seconds() * m)");
        for body in loops(&functions, before, &body) {
            assert_eq!(plotted(&body), twice("1W"), "{body}");
        }
    }
    let condition = format!(
        "{READER}\n{WEEK}\nint n = 0\nwhile n < 2 and f(secs) > -1\n    n += 1\nplot(f(secs) * n)"
    );
    assert_eq!(plotted(&condition), twice("1W"));
    // The loop that changes the variable is another one.
    let body = format!("{SECONDS}\nfloat sum = 0.0\nfor i = 1 to 2\n    {TIMEFRAME}\nfor i = 1 to 2\n    {CHANGE}\nplot(sum)");
    assert_eq!(plotted(&body), twice("1D"));
    for body in loops("", OF_ROOT, &[SYMBOL]) {
        assert_eq!(plotted(&body), vec![Value::Float(10.0); 20], "{body}");
    }
}

/// Strings that the run works out, and functions for the end of a `for`.
const FOR_ENDS: &str = r#"
on = true
left = 3
level = 100.0
bench = input.symbol("X:Y")
week = timeframe.isdaily ? "1W" : "1D"
own = syminfo.prefix + ":" + syminfo.ticker + ""
price(string tf) => nz(request.security(syminfo.tickerid, tf, close))
of(string symbol) => nz(request.security(symbol, "1D", close))
of_bench(string tf) => nz(request.security(bench, tf, close))
repeated(string tf) =>
    float s = 0
    for j = 0 to 1
        s += price(tf)
    s
method above(float level, string tf) => price(tf) > level
int passes = 0
"#;

/// The loop works the end of a `for` out again before every pass. The
/// earlier restrictions on request selectors in an end still apply. A
/// request has the same value on every pass, so it can stand ahead of the loop.
#[test]
fn the_end_of_a_for_holds_no_new_form() {
    let plot = |body: &str| format!("{FOR_ENDS}{body}\nplot(passes)");
    let looped = |head: &str| format!("{head}\n    on := false\n    left -= 1\n    passes += 1");
    let modes = "nz(request.security(bench, \"1D\", close, lookahead = barmerge.lookahead_on))";
    let string = |name: &str| {
        (
            "E0242",
            format!("`request.security` cannot work out its {name} in the end of a `for`"),
        )
    };
    let expression = (
        "E0244",
        "`request.security` cannot evaluate this expression in the end of a `for`".to_owned(),
    );
    for (request, end, (code, message), marked) in [
        (
            "nz(request.security(syminfo.tickerid, week, close))",
            "(on ? (REQUEST > 0 ? 2 : 1) : 5)",
            string("timeframe"),
            "week",
        ),
        (
            "price(week)",
            "(on and REQUEST > 0 ? 2 : 5)",
            string("timeframe"),
            "tf",
        ),
        (
            "price(week)",
            "(left > 0 ? (REQUEST > 0 ? 9 : 8) : 0)",
            string("timeframe"),
            "tf",
        ),
        (
            "repeated(week)",
            "(on ? (REQUEST > 0 ? 2 : 1) : 5)",
            string("timeframe"),
            "tf",
        ),
        (
            "level.above(week)",
            "(on ? (REQUEST ? 2 : 1) : 5)",
            string("timeframe"),
            "tf",
        ),
        (
            "of(own)",
            "(on ? (REQUEST > 0 ? 2 : 1) : 5)",
            string("symbol"),
            "symbol",
        ),
        // `gaps` and `lookahead` are new for the price of a symbol from an input.
        (
            modes,
            "(on ? (REQUEST > 0 ? 2 : 1) : 5)",
            expression,
            "close",
        ),
    ] {
        let direct = end.replace("REQUEST", request);
        let source = script(&plot(&looped(&format!("for i = 0 to {direct}"))));
        let result = compile(&source, CompileOptions::default());
        let errors: Vec<_> = result
            .diagnostics
            .iter()
            .filter(|it| it.is_error())
            .collect();
        let [error] = errors[..] else {
            panic!("{direct}\n{errors:?}");
        };
        assert_eq!(error.code.as_deref(), Some(code), "{direct}");
        assert_eq!(error.message, message, "{direct}");
        let labels = error.labels.iter();
        let texts = labels.map(|label| &source[label.span.start as usize..label.span.end as usize]);
        assert_eq!(texts.collect::<Vec<_>>(), [marked, direct.as_str()]);
        let merged = request == modes;
        let note = merged.then(|| MERGED.to_owned());
        assert_eq!(error.notes.first(), note.as_ref(), "{direct}");
        // Ahead of the loop, the request gives as many passes as the loop written out.
        let ahead = end.replace("REQUEST", "ahead");
        let ahead = looped(&format!("ahead = {request}\nfor i = 0 to {ahead}"));
        let written = looped(&format!("while passes <= {direct}"));
        assert_eq!(plotted(&plot(&ahead)), plotted(&plot(&written)), "{direct}");
    }
    // Once in a loop that also changes the string, there is no second error.
    let changed = format!("{SECONDS}\nfor i = 0 to int(nz(request.security(syminfo.tickerid, timeframe.from_seconds(secs), close))) - 100\n    {CHANGE}\nplot(secs)");
    assert_eq!(
        error(&changed).message,
        "`request.security` cannot work out its timeframe in the end of a `for`"
    );
    // The start, the step, the body and the condition of a `while` hold any request, and so
    // does a loop around one with a request in its own end.
    let zero = "int(price(week) * 0)";
    for body in [
        format!("for i = {zero} to 3 by {zero} + 1\n    passes += 1 + {zero}"),
        format!("while passes < 4 + {zero}\n    passes += 1"),
        format!(
            "for q = 0 to 1\n    last = 1 + {zero}\n    for i = 0 to last\n        passes += 1"
        ),
    ] {
        assert_eq!(plotted(&plot(&body)), vec![Value::Float(4.0); 20], "{body}");
    }
    // The request can stand ahead of the loop. The condition that chooses
    // whether to call the function still changes after the first pass.
    for older in [
        "price(\"1W\")",
        "price(input.timeframe(\"1W\"))",
        "price(timeframe.period)",
        "of_bench(\"1D\")",
    ] {
        let end = format!("(on ? ({older} > 0 ? 2 : 1) : 5)");
        let counted = looped(&format!("for i = 0 to {end}"));
        let stored = looped(&format!(
            "before = {older}\nfor i = 0 to {}",
            end.replace(older, "before")
        ));
        assert_eq!(plotted(&plot(&counted)), plotted(&plot(&stored)), "{older}");
        assert_eq!(
            plotted(&plot(&counted)),
            vec![Value::Float(6.0); 20],
            "{older}"
        );
    }
}

/// A library is analyzed where it is first used, but its own code runs ahead of the script.
/// So no loop of the script changes its strings, and the end of a `for` may hold what the
/// library has requested itself.
#[test]
fn a_library_that_a_loop_uses_first_keeps_its_own_strings() {
    let library = "//@version=6
library(\"lib\")
wide = timeframe.isdaily ? \"1W\" : \"1D\"
float level = request.security(syminfo.tickerid, wide, close)
float total = 0
for i = 0 to 1
    total += nz(request.security(syminfo.tickerid, wide, open))
export get() => nz(level) + total
";
    let libraries = [("user/lib/1".to_owned(), library.to_owned())];
    for loops in [
        "for i = 0 to 2\n    sum += lib.get()",
        "for i = 0 to int(lib.get()) % 5\n    sum += i + 1",
        "int k = 0\nwhile k < int(lib.get()) % 4\n    k += 1\n    sum += k",
    ] {
        let values = |before: &str| {
            let body =
                format!("import user/lib/1 as lib\nfloat sum = 0\n{before}{loops}\nplot(sum)");
            let result =
                compile_with_libraries(&script(&body), &libraries, CompileOptions::default());
            assert!(result.success, "{body}\n{:?}", result.diagnostics);
            let program = result.program.expect("a compiled program");
            let run = run_program(&program, &chart(), &RunOptions::default());
            assert_eq!(run.runtime_errors, [], "{body}");
            run.plots[0].values.clone()
        };
        let first = values("");
        assert_eq!(first, values("used = lib.get()\n"), "{loops}");
        assert!(first.iter().any(|sum| *sum != first[0]), "{loops}");
    }
}

/// The warnings of `body`, which compiles.
fn warnings(body: &str) -> Vec<Diagnostic> {
    let result = compile(&script(body), CompileOptions::default());
    assert!(result.success, "{body}\n{:?}", result.diagnostics);
    result.diagnostics
}

/// The close of `symbol` in `timeframe`, or zero.
fn price(symbol: &str, timeframe: &str) -> String {
    format!("nz(request.security({symbol}, {timeframe}, close))")
}

const OF_TF: &str = "sum += nz(request.security(syminfo.tickerid, tf, close))";

/// Every pass requests the string from before the loop, so a loop that changes what
/// the string comes from gets `W0016`, also through an alias, an operator, a choice or
/// a parameter. The values are the ones that the first string gives on every pass.
#[test]
fn a_loop_that_changes_a_fixed_string_after_the_request_is_warned_about() {
    let helper = "f(string t) => nz(request.security(syminfo.tickerid, t, close))";
    let long = "f(t) =>\n    x = t + \"\"\n    nz(request.security(syminfo.tickerid, x, close))";
    let weekly = plotted(&format!(
        "plot(2 * {})",
        price("syminfo.tickerid", "\"1W\"")
    ));
    for (shared, before, body, argument, name) in [
        (
            "",
            "string tf = \"1W\"",
            vec![OF_TF, "tf := \"1D\""],
            "tf",
            "tf",
        ),
        (
            "",
            "string tf = input.timeframe(\"1W\")",
            vec![OF_TF, "tf := \"1D\""],
            "tf",
            "tf",
        ),
        (
            "",
            "string tf = \"1W\"",
            vec![OF_TF, "if close > open", "    tf := \"1D\""],
            "tf",
            "tf",
        ),
        (
            "",
            "string tf = \"1W\"",
            vec![
                OF_TF,
                "if close > 0",
                "    tf := \"1D\"",
                "    continue",
                "tf := \"1W\"",
            ],
            "tf",
            "tf",
        ),
        (
            "",
            "string tf = \"1W\"",
            vec![
                "for j = 0 to 0",
                "    sum += nz(request.security(syminfo.tickerid, tf, close))",
                "tf := \"1D\"",
            ],
            "tf",
            "tf",
        ),
        (
            "",
            "string tf = \"1W\"",
            vec![
                "string held = tf",
                "sum += nz(request.security(syminfo.tickerid, held, close))",
                "tf := \"1D\"",
            ],
            "held",
            "tf",
        ),
        (
            "",
            "string tf = \"1W\"",
            vec![
                "sum += nz(request.security(syminfo.tickerid, tf + \"\", close))",
                "tf := \"1D\"",
            ],
            "tf + \"\"",
            "tf",
        ),
        (
            "",
            "int k = 0",
            vec![
                "b = k < 1",
                "sum += nz(request.security(syminfo.tickerid, b ? \"1W\" : \"1M\", close))",
                "k := 1",
            ],
            "b ? \"1W\" : \"1M\"",
            "k",
        ),
        (
            helper,
            "string tf = \"1W\"",
            vec!["sum += f(tf)", "tf := \"1D\""],
            "t",
            "tf",
        ),
        // Two calls of a helper give one warning.
        (
            long,
            "string tf = \"1W\"",
            vec!["sum += f(tf) / 2", "sum += f(tf) / 2", "tf := \"1D\""],
            "x",
            "tf",
        ),
    ] {
        for source in loops(shared, before, &body) {
            let found = warnings(&source);
            let [warning] = &found[..] else {
                panic!("{source}\n{found:?}");
            };
            assert_eq!(warning.code.as_deref(), Some("W0016"), "{source}");
            assert_eq!(
                warning.message,
                format!("`request.security` timeframe comes from `{name}`, which the loop changes after the request"),
                "{source}"
            );
            let script = script(&source);
            let at = |index: usize| {
                let span = warning.labels[index].span;
                &script[span.start as usize..span.end as usize]
            };
            assert_eq!(at(0), argument, "{source}");
            assert!(at(1).starts_with(&format!("{name} := ")), "{source}");
            assert_eq!(plotted(&source), weekly, "{source}");
        }
    }
    for symbol in ["input.symbol(\"X:Y\")", "syminfo.tickerid", "\"X:Y\""] {
        for source in loops(
            "",
            &format!("string sym = {symbol}"),
            &[SYMBOL, "sym := \"Y:Z\""],
        ) {
            let found = warnings(&source);
            assert_eq!(found.len(), 1, "{source}\n{found:?}");
            assert_eq!(
                found[0].message,
                "`request.security` symbol comes from `sym`, which the loop changes after the request"
            );
        }
    }
    // The end of a `for` is worked out again after each pass.
    let end = format!(
        "string tf = \"1W\"\nint n = 0\nfor i = 0 to ({} > 0 ? 2 : 1)\n    tf := \"1D\"\n    n += 1\nplot(n)",
        price("syminfo.tickerid", "tf")
    );
    let found = warnings(&end);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].code.as_deref(), Some("W0016"));
}

/// No pass would request another string here, or the request reads the string on each
/// pass, so there is no warning.
#[test]
fn a_loop_that_leaves_a_fixed_string_alone_is_not_warned_about() {
    let daily = "tf := \"1D\"";
    for (before, body) in [
        // The write cannot run, or no pass follows it.
        ("", vec![OF_TF, "break", daily]),
        ("", vec![OF_TF, "continue", daily]),
        ("", vec![OF_TF, daily, "break"]),
        (
            "",
            vec![
                OF_TF,
                "if close > open",
                "    break",
                "else",
                "    break",
                daily,
            ],
        ),
        ("", vec![OF_TF, "if false", "    tf := \"1D\""]),
        ("debug = false", vec![OF_TF, "if debug", "    tf := \"1D\""]),
        // The next pass starts with the first value.
        ("", vec![OF_TF, "tf := \"1W\""]),
        ("", vec![OF_TF, "tf := tf"]),
        (
            "",
            vec![OF_TF, daily, "sum += str.length(tf)", "tf := \"1W\""],
        ),
        // The request has a string of its own.
        (
            "string held = tf",
            vec![
                "sum += nz(request.security(syminfo.tickerid, held, close))",
                daily,
            ],
        ),
        (
            "string other = \"1M\"",
            vec![
                "string held = tf",
                "sum += nz(request.security(syminfo.tickerid, held, close))",
                "held := other",
                "other := \"1D\"",
            ],
        ),
        // The string is read on each pass.
        ("", vec!["tf := sum > 0 ? \"1D\" : \"1W\"", OF_TF, daily]),
    ] {
        for source in loops("", &format!("string tf = \"1W\"\n{before}"), &body) {
            assert_eq!(warnings(&source), [], "{source}");
        }
    }
    for source in loops("", "", &["string tf = \"1W\"", OF_TF, daily]) {
        assert_eq!(warnings(&source), [], "{source}");
    }
    let input = "base = input.timeframe(\"1W\")\nstring tf = base";
    for source in loops("", input, &[OF_TF, daily, "tf := base"]) {
        assert_eq!(warnings(&source), [], "{source}");
    }
    for head in [
        "for i = 1 to 1",
        "for i = 1 to 2 by 5",
        "for tf in array.from(\"1D\", \"1W\")",
    ] {
        let change = if head.contains("in array") {
            "sum += 1"
        } else {
            daily
        };
        let source = format!(
            "string tf = \"1W\"\nfloat sum = 0.0\n{head}\n    {OF_TF}\n    {change}\nplot(sum)"
        );
        assert_eq!(warnings(&source), [], "{source}");
    }
    // A single pass of an inner loop leaves the change to the loop around it.
    let nested = format!("string tf = \"1W\"\nfloat sum = 0.0\nfor i = 1 to 2\n    for j = 1 to 1\n        {OF_TF}\n        {daily}\nplot(sum)");
    assert_eq!(warnings(&nested).len(), 1, "{nested}");
}

/// The advice of `W0016` is right: a copy from before the loop keeps the first value
/// without a warning, and a loop over an array reads the price of each timeframe.
#[test]
fn the_advice_about_a_changed_fixed_string_works() {
    let price = |timeframe: &str| price("syminfo.tickerid", timeframe);
    let first = format!("float sum = 0.0\nstring tf = \"1W\"\nheld = tf\nfor i = 1 to 2\n    sum += {}\n    tf := \"1D\"\nplot(sum)", price("held"));
    let array = format!(
        "float sum = 0.0\nfor tf in array.from(\"1W\", \"1D\")\n    sum += {}\nplot(sum)",
        price("tf")
    );
    let both = format!("plot({} + {})", price("\"1W\""), price("\"1D\""));
    assert_eq!(warnings(&first), []);
    assert_eq!(
        plotted(&first),
        plotted(&format!("plot(2 * {})", price("\"1W\"")))
    );
    assert_eq!(warnings(&array), []);
    assert_eq!(plotted(&array), plotted(&both));
    assert_ne!(plotted(&first), plotted(&array));
}

/// A constant, an input, the chart's timeframe and symbol and a string built from
/// constants and inputs keep the value from before the loop on every pass.
#[test]
fn a_loop_keeps_the_value_that_an_older_form_had_before_it() {
    let inputs = "u = input.bool(true)\nn = input.int(1)\nt = input.timeframe(\"1D\")\ns = input.symbol(\"X:Y\")";
    let daily = plotted("plot(close * 2)");
    let request = "sum += nz(request.security(syminfo.tickerid, tf, close))";
    let nested = format!("    {request}");
    for before in [
        "string tf = \"1D\"",
        "string tf = \"\"",
        "string tf = t",
        "string tf = timeframe.period",
        "string tf = u ? \"1D\" : \"2D\"",
        "string tf = str.tostring(n) + \"D\"",
        "string tf = na",
        "string tf = u ? na : \"2D\"",
        // `na` in what decides the choice, and one that a literal decides.
        "string tf = (u ? na : \"2D\") == \"2D\" ? \"2D\" : str.tostring(n) + \"D\"",
        "string tf = false ? timeframe.main_period : t",
    ] {
        for body in [
            vec![request, "tf := \"1W\""],
            vec![request, "if close > 0", "    tf := \"1W\""],
            vec![request, "for j = 0 to 0", "    tf := \"1W\""],
            vec!["for j = 0 to 0", &nested, "tf := \"1W\""],
        ] {
            for body in loops(inputs, before, &body) {
                assert_eq!(plotted(&body), daily, "{body}");
            }
        }
    }
    for before in [
        "string sym = \"X:Y\"",
        "string sym = s",
        "string sym = u ? \"X:Y\" : \"Y:Z\"",
    ] {
        for body in loops(inputs, before, &[SYMBOL, "sym := \"Y:Z\""]) {
            assert_eq!(plotted(&body), vec![Value::Float(14.0); 20], "{body}");
        }
    }
    // A `switch` over constants and inputs, also joined with a constant.
    let request_of = |timeframe: &str| request.replace("tf", timeframe);
    for (before, head, arms, timeframe, change) in [
        (
            "string tf = t",
            "switch tf",
            ["    \"1D\" => \"1D\"", "    => \"2D\""],
            "q",
            "tf := \"1W\"",
        ),
        (
            "bool on = u",
            "switch",
            ["    on => t", "    => \"2D\""],
            "q",
            "on := false",
        ),
        (
            "string tf = t",
            "switch tf",
            ["    \"1D\" => \"1\"", "    => \"2\""],
            "q + \"D\"",
            "tf := \"1W\"",
        ),
        (
            "string tf = t",
            "switch tf",
            ["    \"1D\" => na", "    => \"2D\""],
            "q",
            "tf := \"1W\"",
        ),
    ] {
        let chosen = format!("string q = {head}");
        let body = [&chosen, arms[0], arms[1], &request_of(timeframe), change];
        for body in loops(inputs, before, &body) {
            assert_eq!(plotted(&body), daily, "{body}");
        }
    }
    // The chart's own symbol reads the chart, also through a function that the loop calls,
    // and so does `na`.
    let of = "of(string s) => nz(request.security(s, \"1D\", close))";
    for own in [
        "string sym = syminfo.tickerid",
        "string sym = syminfo.ticker",
        "string sym = na",
    ] {
        for request in [SYMBOL, "sum += of(sym)"] {
            for body in loops(of, own, &[request, "sym := \"Y:Z\""]) {
                assert_eq!(plotted(&body), daily, "{body}");
            }
        }
    }
    let of_base = "sum += nz(request.security(base + \"Y\", \"1D\", close))";
    for body in loops(
        "",
        "string base = syminfo.basecurrency",
        &[of_base, "base := \"Y:\""],
    ) {
        assert_eq!(plotted(&body), vec![Value::Float(14.0); 20], "{body}");
    }
    // The compiler works some strings out itself, also from ints and bools.
    for (before, tf, change) in [
        ("int k = 1", "k < 2 ? \"1D\" : \"1W\"", "k := 2"),
        (
            "int k = 1\nbool b = true",
            "b and not (k > 1) ? \"1D\" : \"1W\"",
            "b := false",
        ),
    ] {
        let request = request.replace("tf", tf);
        for body in loops("", before, &[&request, change]) {
            assert_eq!(plotted(&body), daily, "{body}");
        }
    }
    // `gaps` and `lookahead` do not change what a loop does to the symbol.
    let modes = SYMBOL.replace("close", "close, barmerge.gaps_on, barmerge.lookahead_on");
    for body in loops(inputs, "string sym = s", &[&modes, "sym := \"Y:Z\""]) {
        compiled(&body);
    }
}

// ---------------------------------------------------------------------------
// The requested expression
// ---------------------------------------------------------------------------

/// A symbol that the run works out can be another one than the chart's, so the
/// expression must be one that the host can evaluate for it.
#[test]
fn an_expression_for_a_worked_out_symbol_must_suit_the_host() {
    let note = "the run works the symbol out, so it can be another one than the chart's; write \
                `syminfo.tickerid` to request the chart's own";
    for symbol in [
        "input.symbol(\"X:Y\")",
        "u ? \"X:Y\" : syminfo.tickerid",
        "syminfo.prefix + \":\" + syminfo.ticker",
        "syminfo.basecurrency + \"USD\"",
    ] {
        for expression in [
            "close > open",
            "bar_index",
            "ta.highest(close, 3)",
            "math.max(open, close)",
            "ta.sma(close, input.int(3))",
            "time",
            "nz(close)",
            "7 / 2",
        ] {
            let request = |symbol: &str| {
                format!("u = input.bool(true)\nx = request.security({symbol}, \"1D\", {expression})\nplot(close)")
            };
            compiled(&request("syminfo.tickerid"));
            let error = error(&request(symbol));
            assert_eq!(
                error.code.as_deref(),
                Some("E0244"),
                "{symbol} {expression}"
            );
            assert!(error.notes.iter().any(|text| text == note), "{error:?}");
        }
        for tuple in [
            "[close, close > open]",
            "[close, 5]",
            "[close, ta.highest(close, 3)]",
        ] {
            let errors = errors(&format!(
                "u = input.bool(true)\n[a, b] = request.security({symbol}, \"1D\", {tuple})\nplot(close)"
            ));
            assert!(!errors.is_empty(), "{symbol} {tuple}");
            for error in errors {
                assert_eq!(error.code.as_deref(), Some("E0244"), "{symbol} {tuple}");
            }
        }
    }
    // For a symbol that the script names, the note would be wrong.
    let error = error("plot(request.security(\"X:Y\", \"1D\", ta.highest(close, 3)))");
    assert_eq!(error.code.as_deref(), Some("E0244"));
    assert!(!error.notes.iter().any(|text| text == note), "{error:?}");
}

/// The host's name for a price has no merge modes. A symbol that the run works out
/// can be the chart's, whose bars the modes map, so there the price takes the name
/// that it has as an expression. For a symbol that the script writes out they stay
/// refused.
#[test]
fn the_merge_modes_of_a_price_need_a_symbol_that_can_be_the_charts() {
    for (modes, name) in [
        ("gaps = barmerge.gaps_on", "gaps_on/lookahead_off"),
        ("lookahead = barmerge.lookahead_on", "gaps_off/lookahead_on"),
    ] {
        let request =
            |symbol: &str| format!("plot(request.security({symbol}, \"1W\", close, {modes}))");
        let program = compiled(&request("input.symbol(\"X:Y\")"));
        let name = format!("security_expression/X:Y/1W/{name}/s5:close");
        assert_eq!(symbol_of(&program), (Some(&*name), Some(0)));
        for symbol in ["syminfo.basecurrency + \"Y\"", "syminfo.tickerid + \"\""] {
            let program = compiled(&request(symbol));
            assert_eq!(program.header.runtime_abi_version, 6, "{symbol}");
        }
        compiled(&request("syminfo.tickerid"));
        let named = error(&request("\"X:Y\""));
        assert_eq!(named.code.as_deref(), Some("E0242"));
        assert_eq!(
            named.message,
            "`request.security` `gaps`/`lookahead` are not supported for an external \
             host-backed symbol"
        );
    }
}

// ---------------------------------------------------------------------------
// The program
// ---------------------------------------------------------------------------

/// What the program holds for the symbol of its request: the host's selector and
/// the input that the symbol is.
fn symbol_of(program: &Program) -> (Option<&str>, Option<u32>) {
    let mut code = program.functions[0].code.iter();
    code.find_map(|instr| match instr {
        CsilInstr::ReadSecurity {
            selector,
            symbol_input,
            ..
        }
        | CsilInstr::ReadSecurityExpr {
            selector,
            symbol_input,
            ..
        } => Some((selector.as_deref(), *symbol_input)),
        CsilInstr::ReadRequest { selector, .. } => Some((Some(selector.as_str()), None)),
        CsilInstr::ReadRequestProgram { .. } => Some((None, None)),
        _ => None,
    })
    .expect("a request")
}

/// A program asks for a newer runtime when an older one would read a request
/// wrongly: when the run works the symbol out, or the timeframe by a form that it
/// does not know. A symbol input stays readable in the program: its default is in
/// the selector.
#[test]
fn a_program_asks_for_the_runtime_that_it_needs() {
    let u = "u = input.bool(true)\nn = input.int(2)\n";
    for (request, abi, symbol, input) in [
        ("syminfo.tickerid, \"1W\", close", 0, None, None),
        ("syminfo.tickerid, input.timeframe(\"1W\"), close", 0, None, None),
        ("syminfo.tickerid, u ? \"1W\" : \"1M\", close", 0, None, None),
        ("syminfo.tickerid, str.tostring(n) + \"D\", close", 0, None, None),
        ("syminfo.tickerid, \"1W\", bar_index", 5, None, None),
        ("\"X:Y\", \"1W\", close", 0, Some("security/X:Y/1W/close"), None),
        (
            "\"X:Y\", \"1W\", close[1]",
            0,
            Some("security_expression/X:Y/1W/gaps_off/lookahead_off/h1(s5:close)"),
            None,
        ),
        (
            "syminfo.basecurrency + \"USD\", timeframe.period, close",
            6,
            Some("security_chart/@basecurrency+555344/close"),
            None,
        ),
        (
            "syminfo.basecurrency + \"USD\", \"1W\", close[1]",
            6,
            Some("security_expression/@basecurrency+555344/1W/gaps_off/lookahead_off/h1(s5:close)"),
            None,
        ),
        (
            "input.symbol(\"X:Y\"), \"1W\", close",
            6,
            Some("security/X:Y/1W/close"),
            Some(2),
        ),
        (
            "input.symbol(\"X:Y\"), timeframe.period, close",
            6,
            Some("security_chart/X:Y/close"),
            Some(2),
        ),
        (
            "input.string(\"X:Y\"), \"1W\", 7 % 4",
            6,
            Some("security_expression/X:Y/1W/gaps_off/lookahead_off/b%1(c401c000000000000,c4010000000000000)"),
            Some(2),
        ),
        (
            "input.symbol(\"X:Y\"), \"1W\", close[1], barmerge.gaps_on",
            6,
            Some("security_expression/X:Y/1W/gaps_on/lookahead_off/h1(s5:close)"),
            Some(2),
        ),
        ("syminfo.tickerid, timeframe.isdaily ? \"1W\" : \"1M\", close", 6, None, None),
        ("syminfo.tickerid, timeframe.isdaily ? \"1W\" : \"1M\", bar_index", 6, None, None),
        ("syminfo.tickerid, u and n > 1 ? \"1W\" : \"1M\", close", 6, None, None),
        // An older runtime takes this for a string that it cannot work out.
        ("syminfo.tickerid, u ? \"1W\" : na, close", 6, None, None),
    ] {
        let program = compiled(&format!("{u}plot(request.security({request}))"));
        assert_eq!(program.header.runtime_abi_version, abi, "{request}");
        assert_eq!(symbol_of(&program), (symbol, input), "{request}");
    }
    // A tree over inputs keeps the bytes that hosts may already read.
    let program = compiled(&format!(
        "{u}plot(request.security(u ? \"X\" : \"Y\", \"1W\", close))"
    ));
    assert_eq!(program.header.runtime_abi_version, 6);
    let (selector, _) = symbol_of(&program);
    let hex: String = "{\"kind\":\"ternary\",\"condition\":{\"kind\":\"input\",\"input\":0},\"when_true\":{\"kind\":\"value\",\"value\":{\"String\":\"X\"}},\"when_false\":{\"kind\":\"value\",\"value\":{\"String\":\"Y\"}}}"
        .bytes()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(
        selector,
        Some(&*format!("security/@input_expr+{hex}/1W/close"))
    );
}
