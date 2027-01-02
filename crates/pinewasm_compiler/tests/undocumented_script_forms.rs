//! Forms that published scripts use and the Pine reference does not describe:
//!
//! - a `max_*_count` above its limit is held at the limit, with a warning;
//! - `linktoseries` of `indicator()` and `strategy()` is accepted by name and
//!   has no effect, with a warning;
//! - `syminfo.cftc_code` is the host's code or `na`, also as the expression of a
//!   `request.security()` call, where a symbol other than the chart's gives `na`.

use pinewasm_compiler::{
    compile, compile_and_run, compile_with_libraries, CompileOptions, CompileResult, MarketData,
    RunOptions, SymInfo,
};

const COUNTS: [(&str, u32); 4] = [
    ("max_lines_count", 500),
    ("max_labels_count", 500),
    ("max_boxes_count", 500),
    ("max_polylines_count", 100),
];

fn compile_src(source: &str) -> CompileResult {
    compile(
        &format!("//@version=6\n{source}\n"),
        CompileOptions::default(),
    )
}

/// The code and the message of each diagnostic.
fn diagnostics(result: &CompileResult) -> Vec<(String, String)> {
    (result.diagnostics.iter())
        .map(|d| (d.code.clone().unwrap_or_default(), d.message.clone()))
        .collect()
}

fn codes(source: &str) -> Vec<String> {
    (diagnostics(&compile_src(source)).into_iter())
        .map(|(code, _)| code)
        .collect()
}

/// Bars that close at 100, 101, and so on.
fn market(bars: usize, syminfo: SymInfo) -> MarketData {
    let close: Vec<f64> = (0..bars).map(|bar| 100.0 + bar as f64).collect();
    MarketData {
        open: close.clone(),
        high: close.iter().map(|price| price + 1.0).collect(),
        low: close.iter().map(|price| price - 1.0).collect(),
        volume: vec![10.0; bars],
        time: (0..bars as i64)
            .map(|bar| 1_735_689_600_000 + bar * 3_600_000)
            .collect(),
        timeframe: "60".to_string(),
        close,
        syminfo,
        ..MarketData::default()
    }
}

fn corn(code: &str) -> SymInfo {
    SymInfo {
        prefix: "CBOT".to_string(),
        ticker: "ZC1!".to_string(),
        cftc_code: code.to_string(),
        ..SymInfo::default()
    }
}

/// The values of the first plot of a script that runs without an error.
fn plot(source: &str, data: &MarketData) -> Vec<f64> {
    let result = compile_and_run(
        &format!("//@version=6\nindicator(\"T\")\n{source}\n"),
        data,
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        result.compile.as_ref().is_some_and(|c| c.success) && result.runtime_errors.is_empty(),
        "{source}\n{:?}\n{:?}",
        result.diagnostics,
        result.runtime_errors
    );
    let values = serde_json::to_value(&result.plots[0].values).expect("plot values");
    serde_json::from_value(values).expect("numbers")
}

#[test]
fn a_drawing_count_above_its_limit_is_held_there_with_a_warning() {
    for declaration in ["indicator", "strategy"] {
        for (name, limit) in COUNTS {
            for count in [i64::from(limit) + 1, i64::from(u32::MAX) + 2, i64::MAX] {
                let source = format!("{declaration}(\"T\", {name}={count})\nplot(close)");
                let result = compile_src(&source);
                assert!(result.success, "{source}: {:?}", result.diagnostics);
                assert_eq!(
                    diagnostics(&result),
                    [(
                        "W0019".to_string(),
                        format!(
                            "`{declaration}` argument `{name}` is {count}, but the limit is {limit}"
                        )
                    )],
                    "{source}"
                );
                let held = compile_src(&source.replace(&count.to_string(), &limit.to_string()));
                assert_eq!(diagnostics(&held), [], "{source}");
                let caps = |result: &CompileResult| {
                    let program = result.program.as_ref().expect("a program");
                    serde_json::to_value(program.metadata.drawing_caps).expect("caps")
                };
                assert_eq!(caps(&result)[name], limit, "{source}");
                assert_eq!(caps(&result), caps(&held), "{source}");
            }
        }
    }
}

#[test]
fn a_drawing_count_from_a_constant_is_held_too() {
    let source = "const int MANY = 300\nindicator(\"T\", max_boxes_count = MANY * 2)\nplot(close)";
    assert_eq!(codes(source), ["W0019"]);
}

#[test]
fn other_wrong_drawing_counts_stay_errors() {
    for declaration in ["indicator", "strategy"] {
        for (name, _) in COUNTS {
            for (value, code) in [
                ("-1", "E0219"),
                ("600.5", "E0205"),
                ("\"600\"", "E0205"),
                ("many", "E0206"),
            ] {
                let source = format!(
                    "many = input.int(600)\n{declaration}(\"T\", {name}={value})\nplot(close)"
                );
                assert!(codes(&source).contains(&code.to_string()), "{source}");
                assert!(!compile_src(&source).success, "{source}");
            }
        }
        let none = format!("{declaration}(\"T\", max_polylines_count=0)\nplot(close)");
        assert_eq!(codes(&none), ["E0219"]);
    }
}

#[test]
fn a_held_count_keeps_the_newest_500_labels() {
    // Each of the six bars draws 100 labels, so the first 100 leave the chart.
    let source = "//@version=6\nindicator(\"T\", max_labels_count = 1000)\n\
                  for i = 0 to 99\n    label.new(bar_index, 100 * bar_index + i)\n\
                  plot(array.size(label.all))\n\
                  plot(label.get_y(array.get(label.all, 0)))\n";
    let result = compile_and_run(
        source,
        &market(6, SymInfo::default()),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(result.runtime_errors.is_empty());
    let values =
        |plot: usize| serde_json::to_value(&result.plots[plot].values).expect("plot values");
    assert_eq!(
        values(0),
        serde_json::json!([100.0, 200.0, 300.0, 400.0, 500.0, 500.0])
    );
    assert_eq!(
        values(1),
        serde_json::json!([0.0, 0.0, 0.0, 0.0, 0.0, 100.0])
    );
}

#[test]
fn linktoseries_has_no_effect_and_gives_a_warning() {
    for declaration in ["indicator", "strategy"] {
        let source = |argument: &str| {
            format!("const bool LINK = false\n{declaration}(\"T\"{argument}, overlay=true)\nplot(close)")
        };
        // The last two are constants whose value the compiler does not work out.
        let values = [
            "true",
            "false",
            "LINK",
            "bool(na)",
            "str.length(\"ab\") > 1",
        ];
        for value in values {
            let argument = format!(", linktoseries={value}");
            // Spaces in its place leave the rest of the source where it is.
            let without = compile_src(&source(&" ".repeat(argument.len())));
            let source = source(&argument);
            let result = compile_src(&source);
            assert!(result.success, "{source}: {:?}", result.diagnostics);
            assert_eq!(
                diagnostics(&result),
                [(
                    "W0019".to_string(),
                    format!("`{declaration}` argument `linktoseries` has no effect")
                )],
                "{source}"
            );
            let code = |result: &CompileResult| {
                serde_json::to_value(&result.program.as_ref().expect("a program").functions)
                    .expect("functions")
            };
            assert_eq!(code(&result), code(&without), "{source}");
        }
    }
}

#[test]
fn linktoseries_is_a_named_constant_bool_of_two_declarations() {
    for declaration in ["indicator", "strategy"] {
        for (arguments, code) in [
            ("linktoseries=\"yes\"", "E0205"),
            ("linktoseries=1", "E0205"),
            ("linktoseries=link", "E0206"),
            ("linktoseries=true, linktoseries=true", "E0228"),
        ] {
            let source =
                format!("link = input.bool(true)\n{declaration}(\"T\", {arguments})\nplot(close)");
            assert!(codes(&source).contains(&code.to_string()), "{source}");
        }
    }
    let library = "library(\"T\", linktoseries=true)\nexport f(float x) => x";
    assert_eq!(codes(library), ["E0228"]);

    // It has no position, so one argument more than the reference lists is too many.
    let listed = "\"T\", \"S\", true, format.price, 2, scale.right, 10, \"\", false, \
                  true, 1, 1, 1, 0, 1, true, true";
    let accepted = format!("indicator({listed})\nplot(close)");
    assert!(compile_src(&accepted).success, "{:?}", codes(&accepted));
    assert_eq!(
        codes(&format!("indicator({listed}, true)\nplot(close)")),
        ["E0204"]
    );
    assert_eq!(
        codes(&format!(
            "indicator({listed}, true, linktoseries=true)\nplot(close)"
        )),
        ["W0019", "E0204"]
    );
    let unknown = compile_src(&format!("indicator({listed}, true, a=true)\nplot(close)"));
    assert_eq!(unknown.diagnostics[0].code.as_deref(), Some("E0228"));
    assert!(unknown.diagnostics[0].notes.is_empty(), "{unknown:?}");
}

#[test]
fn cftc_code_is_the_hosts_code_or_na() {
    let source = "string code = syminfo.cftc_code\n\
                  plot(na(code) ? -1 : str.length(code) + (code == \"002602\" ? 10 : 0))";
    assert_eq!(plot(source, &market(2, corn(""))), [-1.0, -1.0]);
    assert_eq!(plot(source, &market(2, corn("002602"))), [16.0, 16.0]);

    // A host that sends no code sends the same market data as before.
    let json = serde_json::to_value(corn("")).expect("syminfo");
    assert!(json.get("cftc_code").is_none());
    let json = serde_json::to_string(&corn("002602")).expect("syminfo");
    let read: SymInfo = serde_json::from_str(&json).expect("syminfo");
    assert_eq!(read.cftc_code, "002602");
}

#[test]
fn a_request_reads_the_cftc_code_of_the_charts_symbol_alone() {
    let data = market(3, corn("002602"));
    let missing = market(3, corn(""));
    for (symbol, charts) in [
        ("syminfo.tickerid", true),
        ("syminfo.ticker", true),
        ("syminfo.prefix + \":\" + syminfo.ticker", true),
        ("\"\"", true),
        ("string(na)", true),
        ("\"CBOT:ZC1!\"", true),
        ("\"ZC1!\"", true),
        ("input.symbol(\"\")", true),
        ("input.symbol(\"CBOT:ZC1!\")", true),
        ("\"CBOT:ZW1!\"", false),
        ("\"CME:ZC1!\"", false),
        ("input.symbol(\"CBOT:ZW1!\")", false),
        ("\"BINANCE:\" + syminfo.basecurrency + \"USDT\"", false),
    ] {
        for timeframe in ["\"\"", "timeframe.period"] {
            let source = format!(
                "string code = request.security({symbol}, {timeframe}, syminfo.cftc_code, \
                 ignore_invalid_symbol = true)\nplot(na(code) ? 0 : code == \"002602\" ? 1 : 2)"
            );
            let expected = if charts { 1.0 } else { 0.0 };
            assert_eq!(plot(&source, &data), [expected; 3], "{source}");
            assert_eq!(plot(&source, &missing), [0.0; 3], "{source}");
        }
    }
}

#[test]
fn the_symbol_of_a_cftc_code_request_can_change_in_the_run() {
    let data = market(4, corn("002602"));
    let by_bar = "string code = request.security(close > 101 ? \"CBOT:ZW1!\" : syminfo.tickerid, \
                  \"\", syminfo.cftc_code)\nplot(na(code) ? 0 : 1)";
    assert_eq!(plot(by_bar, &data), [1.0, 1.0, 0.0, 0.0]);
    let in_a_loop = "int found = 0\n\
                     for symbol in array.from(\"CBOT:ZC1!\", \"CBOT:ZW1!\", \"ZC1!\", \"\")\n    \
                     string code = request.security(symbol, \"\", syminfo.cftc_code)\n    \
                     found := found * 10 + (na(code) ? 1 : 2)\n\
                     plot(found)";
    assert_eq!(plot(in_a_loop, &data), [2122.0; 4]);
    // The text that names the symbol is worked out once for each call.
    let once = "var array<int> calls = array.new<int>()\n\
                f() =>\n    calls.push(1)\n    \"CBOT:ZW1!\"\n\
                string code = request.security(f(), \"\", syminfo.cftc_code)\n\
                plot(calls.size())";
    assert_eq!(plot(once, &data), [1.0, 2.0, 3.0, 4.0]);
}

/// Each way to name the chart's symbol, and another symbol.
const FIRST_SYMBOLS: [(&str, f64); 7] = [
    ("syminfo.tickerid", 1.0),
    ("syminfo.ticker", 1.0),
    ("syminfo.prefix + \":\" + syminfo.ticker", 1.0),
    ("\"\"", 1.0),
    ("\"CBOT:ZC1!\"", 1.0),
    ("input.symbol(\"\")", 1.0),
    ("\"CME:ES1!\"", 0.0),
];

#[test]
fn a_loop_can_change_the_symbol_of_a_cftc_code_request() {
    let data = market(2, corn("002602"));
    let read = "na(request.security(s, \"\", syminfo.cftc_code)) ? 0 : 1";
    for (first, charts) in FIRST_SYMBOLS {
        // The first pass asks for `first`, and the second one for another symbol.
        let body = format!("    r := r * 10 + ({read})\n    s := \"CBOT:ZW1!\"\nplot(r)");
        for (head, body) in [
            ("for i = 0 to 1", body.clone()),
            ("for x in array.from(1, 2)", body.clone()),
            ("while n < 2", format!("    n += 1\n{body}")),
            (
                "for i = 0 to 1",
                format!("    for j = 0 to 0\n        r := r * 10 + ({read})\n    s := \"CBOT:ZW1!\"\nplot(r)"),
            ),
            (
                "for i = 0 to 1",
                "    r := r * 10 + code(s)\n    s := \"CBOT:ZW1!\"\nplot(r)".to_string(),
            ),
            (
                "for i = 0 to 1",
                format!("    alias = s\n    r := r * 10 + ({})\n    s := \"CBOT:ZW1!\"\nplot(r)",
                    read.replace("(s,", "(alias,")),
            ),
        ] {
            let source = format!(
                "code(s) => {read}\nstring s = {first}\nint r = 0\nint n = 0\n{head}\n{body}"
            );
            assert_eq!(plot(&source, &data), [charts * 10.0; 2], "{source}");
        }
        // The condition of a `while` is checked before every pass.
        let condition = format!(
            "string s = {first}\nint n = 0\n\
             while n < 5 and not na(request.security(s, \"\", syminfo.cftc_code))\n    \
             n += 1\n    s := \"CBOT:ZW1!\"\nplot(n)"
        );
        assert_eq!(plot(&condition, &data), [charts; 2], "{condition}");
    }
    // The code is known on the chart's timeframe alone.
    let timeframe = "indicator(\"T\")\nstring tf = \"\"\nfor i = 0 to 1\n    \
                     string code = request.security(\"\", tf, syminfo.cftc_code)\n    \
                     tf := \"D\"\nplot(close)";
    assert_eq!(codes(timeframe), ["E0244"]);
}

#[test]
fn a_symbol_without_a_value_gives_no_cftc_code() {
    let data = market(3, corn("002602"));
    // The first bar has no bar before it.
    let history = "string s = close > 1000 ? \"CBOT:ZW1!\" : syminfo.tickerid\n\
                   plot(na(request.security(s[1], \"\", syminfo.cftc_code)) ? 0 : 1)";
    assert_eq!(plot(history, &data), [0.0, 1.0, 1.0]);
    // Without a current contract this symbol is `na` for the whole run.
    let fixed =
        "plot(na(request.security(syminfo.current_contract, \"\", syminfo.cftc_code)) ? 0 : 1)";
    assert_eq!(plot(fixed, &data), [1.0; 3]);
}

#[test]
fn the_end_of_a_for_holds_no_cftc_code_request() {
    for (symbol, _) in FIRST_SYMBOLS {
        for end in [
            format!("na(request.security({symbol}, \"\", syminfo.cftc_code)) ? 1 : 2"),
            format!("passes({symbol})"),
        ] {
            let source = format!(
                "indicator(\"T\")\n\
                 passes(s) => na(request.security(s, \"\", syminfo.cftc_code)) ? 1 : 2\n\
                 int n = 0\nfor i = 1 to {end}\n    n += 1\nplot(n)"
            );
            assert_eq!(codes(&source), ["E0244"], "{source}");
        }
    }
    let ahead = "string code = request.security(\"\", \"\", syminfo.cftc_code)\n\
                 int n = 0\nfor i = 1 to str.length(code)\n    n += 1\nplot(n)";
    assert_eq!(plot(ahead, &market(2, corn("002602"))), [6.0, 6.0]);
}

#[test]
fn a_request_can_hold_a_cftc_code_request() {
    let data = market(3, corn("002602"));
    for (symbol, charts) in FIRST_SYMBOLS {
        let source = format!(
            "plot(request.security(\"\", \"\", \
             na(request.security({symbol}, \"\", syminfo.cftc_code)) ? 0 : 1))"
        );
        assert_eq!(plot(&source, &data), [charts; 3], "{source}");
    }
    // The day is complete on its last bar here.
    let day = "plot(nz(request.security(\"\", \"D\", \
               na(request.security(\"\", \"\", syminfo.cftc_code)) ? 0 : 1), 5))";
    assert_eq!(plot(day, &data), [5.0, 5.0, 1.0]);
    // The host works out what is requested for another symbol.
    let other = "indicator(\"T\")\nplot(request.security(\"CBOT:ZW1!\", \"\", \
                 na(request.security(\"\", \"\", syminfo.cftc_code)) ? 0 : 1))";
    assert_eq!(codes(other), ["E0244"]);
}

#[test]
fn a_refused_text_request_names_the_one_that_works() {
    for source in [
        "x = syminfo.cftc_code\nstring c = request.security(\"\", \"\", x)",
        "f(x) => request.security(\"\", \"\", x)\nstring c = f(syminfo.cftc_code)",
        "f() => syminfo.cftc_code\nstring c = request.security(\"\", \"\", f())",
        "x = syminfo.cftc_code\nstring c = request.security(\"CBOT:ZW1!\", \"\", x)",
        "[p, c] = request.security(\"\", \"\", [close, syminfo.cftc_code])",
    ] {
        let result = compile_src(&format!("indicator(\"T\")\n{source}\nplot(close)"));
        assert_eq!(result.diagnostics.len(), 1, "{source}");
        assert_eq!(result.diagnostics[0].code.as_deref(), Some("E0244"));
        assert!(
            (result.diagnostics[0].notes.iter())
                .any(|note| note.contains("is `syminfo.cftc_code`, written in the call")),
            "{source}: {:?}",
            result.diagnostics[0].notes
        );
    }
}

#[test]
fn a_library_reads_the_cftc_code_for_its_script() {
    let library = "//@version=6\nlibrary(\"Codes\")\n\
                   export codeOf(string symbol) =>\n    \
                   string result = switch\n        \
                   symbol == \"\" => syminfo.cftc_code\n        \
                   => request.security(symbol, \"\", syminfo.cftc_code, ignore_invalid_symbol = true)\n    \
                   result\n";
    let source = "//@version=6\nindicator(\"T\")\nimport Someone/Codes/1 as codes\n\
                  plot(na(codes.codeOf(\"\")) ? 0 : 1)\n\
                  plot(na(codes.codeOf(\"CBOT:ZW1!\")) ? 0 : 1)\n\
                  plot(na(codes.codeOf(\"CBOT:ZC1!\")) ? 0 : 1)\n";
    let libraries = [("Someone/Codes/1".to_string(), library.to_string())];
    let result = compile_with_libraries(source, &libraries, CompileOptions::default());
    assert!(result.success, "{:?}", result.diagnostics);
    let run = pinewasm_vm::run(
        result.program.as_ref().expect("a program"),
        &market(2, corn("002602")),
        &RunOptions::default(),
    );
    assert!(run.errors.is_empty(), "{:?}", run.errors);
    let values: Vec<_> = (run.plots.iter())
        .map(|plot| serde_json::to_value(&plot.values).expect("plot values"))
        .collect();
    let all = |value: f64| serde_json::json!([value, value]);
    assert_eq!(values, [all(1.0), all(0.0), all(1.0)]);
}

#[test]
fn a_cftc_code_request_keeps_the_other_rules_of_requests() {
    for (call, code) in [
        ("\"CBOT:ZW1!\", \"D\", syminfo.cftc_code", "E0244"),
        ("syminfo.tickerid, \"D\", syminfo.cftc_code", "E0244"),
        (
            "syminfo.tickerid, input.timeframe(\"D\"), syminfo.cftc_code",
            "E0244",
        ),
        ("1, \"\", syminfo.cftc_code", "E0242"),
        ("\"\", \"\", syminfo.cftc_code, gaps = 1", "E0205"),
        (
            "\"\", \"\", syminfo.cftc_code, ignore_invalid_symbol = 1",
            "E0205",
        ),
        ("\"\", \"\", syminfo.cftc_code, currency = \"EUR\"", "E0242"),
        ("\"\", \"\", syminfo.isin", "E0244"),
    ] {
        let source =
            format!("indicator(\"T\")\nstring code = request.security({call})\nplot(close)");
        assert_eq!(codes(&source), [code], "{source}");
    }
    // Another way to name the symbol would not help here.
    let result = compile_src(
        "indicator(\"T\")\nstring code = request.security(input.symbol(\"A:B\"), \"D\", \
         syminfo.cftc_code)\nplot(close)",
    );
    assert!(
        result.diagnostics[0].notes.is_empty(),
        "{:?}",
        result.diagnostics
    );
    let fixed = "indicator(\"T\", dynamic_requests = false)\n\
                 string code = request.security(close > 1 ? \"A:B\" : \"A:C\", \"\", syminfo.cftc_code)\n\
                 plot(close)";
    assert_eq!(codes(fixed), ["E0242"]);
}
