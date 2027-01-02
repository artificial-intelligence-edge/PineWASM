//! The `barmerge.*` settings of a request: two types of their own, the constant
//! choices that `request.security()` takes, and the requests of host data that check
//! a setting without applying it. The types are those of the Pine v6 reference, and the
//! rules for them are in the manual:
//! <https://www.tradingview.com/pine-script-docs/language/type-system/#types> and
//! <https://www.tradingview.com/pine-script-docs/migration-guides/to-pine-version-6/>.
use pinewasm_compiler::{
    compile, compile_with_libraries, run_program, CompileOptions, Diagnostic, IncrementalSession,
    InputValue, MarketData, PreparedProgram, Program, RunOptions, RunResult,
};

const NA: f64 = f64::NAN;
const DAY: i64 = 86_400_000;

/// A setting: the parameter, its two constants and one of the other setting.
struct Family {
    name: &'static str,
    ty: &'static str,
    on: &'static str,
    off: &'static str,
    foreign: &'static str,
    foreign_ty: &'static str,
}

const GAPS: Family = Family {
    name: "gaps",
    ty: "barmerge_gaps",
    on: "barmerge.gaps_on",
    off: "barmerge.gaps_off",
    foreign: "barmerge.lookahead_on",
    foreign_ty: "barmerge_lookahead",
};
const LOOKAHEAD: Family = Family {
    name: "lookahead",
    ty: "barmerge_lookahead",
    on: "barmerge.lookahead_on",
    off: "barmerge.lookahead_off",
    foreign: "barmerge.gaps_off",
    foreign_ty: "barmerge_gaps",
};

impl Family {
    fn fill(&self, body: &str) -> String {
        body.replace("FOREIGN", self.foreign)
            .replace("NAME", self.name)
            .replace("OFF", self.off)
            .replace("ON", self.on)
    }
}

/// A call without its merge settings, and how many of the two it takes.
const DATA_REQUESTS: [(&str, usize); 6] = [
    ("request.dividends(\"X:XY\", dividends.gross", 2),
    ("request.splits(\"X:XY\", splits.numerator", 2),
    ("request.earnings(\"X:XY\", earnings.actual", 2),
    ("request.financial(\"X:XY\", \"REV\", \"FQ\"", 1),
    ("request.economic(\"US\", \"GDP\"", 1),
    ("request.quandl(\"A/B\", index = 0", 1),
];
const SECURITY: &str = "request.security(syminfo.tickerid, \"1W\", close";

/// Every call with each setting that it takes: `call, NAME = VALUE)`.
fn uses() -> Vec<(&'static Family, String)> {
    let mut uses = Vec::new();
    for (call, settings) in DATA_REQUESTS.into_iter().chain([(SECURITY, 2)]) {
        for family in [&GAPS, &LOOKAHEAD].into_iter().take(settings) {
            uses.push((family, format!("{call}, {} = VALUE)", family.name)));
        }
    }
    uses
}

fn script(body: &str) -> String {
    format!("//@version=6\nindicator(\"t\")\nb = input.bool(true)\nplot(1)\n{body}\n")
}

/// The codes and messages of the errors in `body`.
fn errors(body: &str) -> Vec<(String, String)> {
    let result = compile(&script(body), CompileOptions::default());
    let errors = result.diagnostics.into_iter().filter(Diagnostic::is_error);
    errors
        .map(|error| (error.code.unwrap_or_default(), error.message))
        .collect()
}

fn accepted(body: &str) -> Program {
    let result = compile(&script(body), CompileOptions::default());
    assert!(result.success, "{body}\n{:?}", result.diagnostics);
    result.program.unwrap()
}

/// `body` has one error with `code`. Returns its message.
fn rejected(body: &str, code: &str) -> String {
    let mut found = errors(body);
    assert_eq!(found.len(), 1, "{body}\n{found:?}");
    let (found, message) = found.remove(0);
    assert_eq!(found, code, "{body}\n{message}");
    message
}

fn market(close: Vec<f64>) -> MarketData {
    let mut data = MarketData {
        open: close.clone(),
        high: close.clone(),
        low: close.clone(),
        volume: vec![1.0; close.len()],
        // The first bar is on a Monday, 2024-01-01.
        time: (0..close.len() as i64)
            .map(|bar| 1_704_067_200_000 + bar * DAY)
            .collect(),
        timeframe: "1D".into(),
        close,
        ..MarketData::default()
    };
    data.syminfo.tickerid = "M:A".into();
    data.syminfo.prefix = "M".into();
    data.syminfo.ticker = "A".into();
    data
}

/// Two full weeks. They close at 7 and at 14.
fn two_weeks() -> MarketData {
    market((1..=14).map(f64::from).collect())
}

/// What a weekly request of values 7 and 14 gives with the two settings, worked out by
/// hand. `gaps_on` shows a week once, on the bar where it is first visible: its last
/// day, or its first one with `lookahead_on`.
fn weekly(gaps: bool, lookahead: bool, first: f64, second: f64) -> Vec<f64> {
    (0..14)
        .map(|bar| {
            let (week, day) = (bar / 7, bar % 7);
            let value = [first, second][week];
            match (gaps, lookahead) {
                (false, true) => value,
                (true, true) => [value, NA][usize::from(day > 0)],
                (true, false) => [value, NA][usize::from(day < 6)],
                (false, false) if day == 6 => value,
                (false, false) => [NA, first][week],
            }
        })
        .collect()
}

fn plot(result: &RunResult, index: usize) -> Vec<f64> {
    let errors = &result.runtime_errors;
    assert!(errors.is_empty(), "{errors:?}");
    let values = serde_json::to_value(&result.plots[index].values).unwrap();
    let values = values.as_array().unwrap().iter();
    values
        .map(|value| value.as_f64().unwrap_or(f64::NAN))
        .collect()
}

fn same(found: &[f64], expected: &[f64], what: &str) {
    let equal = |(a, b): (&f64, &f64)| a == b || a.is_nan() && b.is_nan();
    assert!(
        found.len() == expected.len() && found.iter().zip(expected).all(equal),
        "{what}\nfound    {found:?}\nexpected {expected:?}"
    );
}

/// The names under which the reads of `program` ask for host data.
fn selectors(program: &Program) -> Vec<String> {
    fn collect(value: &serde_json::Value, found: &mut Vec<String>) {
        match value {
            serde_json::Value::Object(fields) => {
                for (key, value) in fields {
                    match value.as_str() {
                        Some(name) if key == "selector" => found.push(name.to_owned()),
                        _ => collect(value, found),
                    }
                }
            }
            serde_json::Value::Array(values) => {
                for value in values {
                    collect(value, found);
                }
            }
            _ => {}
        }
    }
    let mut found = Vec::new();
    collect(&serde_json::to_value(program).unwrap(), &mut found);
    // A program can hold a second copy of its code.
    found.dedup();
    found
}

/// Run `program` as it is, read back from JSON, prepared, and in a session. All give
/// the same plots.
fn run_everywhere(program: &Program, data: &MarketData, options: &RunOptions) -> RunResult {
    let result = run_program(program, data, options);
    let json = serde_json::to_string(program).unwrap();
    let read: Program = serde_json::from_str(&json).unwrap();
    assert_eq!(&read, program);
    let prepared = PreparedProgram::new(read).unwrap();
    let again = prepared.run_profiled(data, options, None);
    assert_eq!(again.plots, result.plots);
    let mut session = IncrementalSession::new(program, data, options).unwrap();
    assert_eq!(session.advance(&[]).plots, result.plots);
    result
}

#[test]
fn each_setting_takes_its_own_family_only() {
    for (family, call) in uses() {
        for value in ["ON", "OFF"] {
            accepted(&family.fill(&format!("x = {}", call.replace("VALUE", value))));
        }
        for (value, found) in [
            ("\"x\"", "string"),
            ("\"ON\"", "string"),
            ("input.string(\"ON\")", "string"),
            ("true", "bool"),
            ("1", "int"),
            ("close", "float"),
            ("FOREIGN", family.foreign_ty),
        ] {
            let body = family.fill(&format!("x = {}", call.replace("VALUE", value)));
            let message = rejected(&body, "E0205");
            let end = format!(
                "argument `{}` must be {}, found {found}",
                family.name, family.ty
            );
            assert!(message.ends_with(&end), "{body}\n{message}");
        }
    }
    // By position.
    rejected(
        "x = request.dividends(\"A\", dividends.gross, \"x\")",
        "E0205",
    );
}

#[test]
fn both_swapped_settings_are_two_errors() {
    let found = errors(&format!(
        "x = {SECURITY}, barmerge.lookahead_on, barmerge.gaps_on)"
    ));
    let codes: Vec<_> = found.iter().map(|(code, _)| code.as_str()).collect();
    assert_eq!(codes, ["E0205", "E0205"]);
}

#[test]
fn a_setting_that_changes_in_the_run_is_refused() {
    for (family, call) in uses() {
        for body in [
            // From bar to bar.
            "x = USE",
            // In a loop, before the write.
            "g = ON\nfor i = 0 to 1\n    x = CALL_G\n    g := OFF",
            "g = ON\ni = 0\nwhile i < 2\n    i += 1\n    x = CALL_G\n    g := OFF",
            "g = ON\nfor i = 0 to 1\n    h = g\n    x = CALL_H\n    g := OFF",
            "f(g) => CALL_G\nv = ON\nfor i = 0 to 1\n    x = f(v)\n    v := OFF",
            // From the bar before.
            "var g = OFF\nx = CALL_G\ng := ON",
            "var g = OFF\nx = CALL_G\nif close > open\n    g := ON",
            "varip g = OFF\nx = CALL_G\ng := ON",
        ] {
            let body = body
                .replace("USE", &call.replace("VALUE", "close > open ? ON : OFF"))
                .replace("CALL_G", &call.replace("VALUE", "g"))
                .replace("CALL_H", &call.replace("VALUE", "h"));
            let message = rejected(&family.fill(&body), "E0206");
            assert!(message.ends_with("must be simple or weaker, found series"));
        }
        for body in [
            // The loop does not change it, or gives it a new value on every pass.
            "g = ON\nfor i = 0 to 1\n    x = CALL_G",
            "for i = 0 to 1\n    g = ON\n    x = CALL_G\n    g := OFF",
            "g = ON\nx = CALL_G\ng := OFF",
        ] {
            accepted(&family.fill(&body.replace("CALL_G", &call.replace("VALUE", "g"))));
        }
    }
}

/// A side of `and` or `or` that needs statements puts the result in a hidden variable.
#[test]
fn a_loop_changes_a_setting_through_and_or_or() {
    let helpers = "h(x) =>\n    y = x\n    y > 0\n\
                   both(c) => c and h(1) ? ON : OFF\neither(c) => c or h(-1) ? ON : OFF\n";
    for (family, call) in uses() {
        for value in [
            "t == \"US\" and h(1) ? ON : OFF",
            "t == \"US\" or h(-1) ? ON : OFF",
            "h(1) and t == \"US\" ? ON : OFF",
            "h(1) and (t == \"US\" or h(-1)) ? ON : OFF",
            "t == \"US\" and h(1) and h(2) ? ON : OFF",
            "both(t == \"US\")",
            "either(t == \"US\")",
        ] {
            let call = call.replace("VALUE", value);
            let changed =
                format!("{helpers}t = \"US\"\nfor i = 0 to 1\n    x = {call}\n    t := \"DE\"");
            rejected(&family.fill(&changed), "E0206");
            let kept = format!("{helpers}t = \"US\"\nfor i = 0 to 1\n    x = {call}");
            accepted(&family.fill(&kept));
        }
    }
}

/// So does an `if` or a `switch` that gives a value, and a `?:` with such a side.
#[test]
fn a_loop_changes_a_setting_through_a_branch() {
    let helpers = "h(x) =>\n    y = x\n    y > 0\np(x) =>\n    y = x\n    y > 0 ? ON : OFF\n\
        same(x) =>\n    y = x\n    y\n\
        by_if(c) =>\n    if c == \"US\"\n        ON\n    else\n        OFF\n\
        by_label(c) =>\n    switch c\n        \"US\" => ON\n        => OFF\n\
        by_subject(c) =>\n    switch same(c)\n        \"US\" => ON\n        => OFF\n\
        by_test(c) =>\n    switch\n        c == \"US\" => ON\n        => OFF\n\
        by_name(c) =>\n    if c == \"US\"\n        g = ON\n    else\n        g = OFF\n\
        by_value(c) =>\n    a = c == \"US\" ? ON : OFF\n    if true\n        a\n    else\n        OFF\n\
        nested(c) =>\n    if true\n        by_if(c)\n    else\n        OFF\n\
        text(c) =>\n    if c == \"US\"\n        \"a\"\n    else\n        \"b\"\n";
    for (family, call) in uses() {
        for value in [
            "by_if(t)",
            "by_label(t)",
            "by_subject(t)",
            "by_test(t)",
            "by_name(t)",
            "by_value(t)",
            "nested(t)",
            "text(t) == \"a\" ? ON : OFF",
            "t == \"US\" ? p(1) : OFF",
            "t == \"US\" ? ON : p(-1)",
            "t == \"US\" ? by_if(\"US\") : OFF",
            "t == \"US\" ? (h(1) ? ON : OFF) : OFF",
            "(t == \"US\" ? h(1) : false) ? ON : OFF",
        ] {
            let call = call.replace("VALUE", value);
            let start = format!("{helpers}t = \"US\"\n");
            for changed in [
                format!("for i = 0 to 1\n    x = {call}\n    t := \"DE\""),
                format!(
                    "for i = 0 to 1\n    for j = 0 to nz({call})\n        y = 1\n    t := \"DE\""
                ),
                format!("for i = 0 to nz({call})\n    t := \"DE\""),
                format!("i = 0\nwhile i < 2 and nz({call}) >= 0\n    i += 1\n    t := \"DE\""),
            ] {
                rejected(&family.fill(&format!("{start}{changed}")), "E0206");
            }
            // Only `request.security` needs to know the value before the run.
            let kept = family.fill(&format!("{start}for i = 0 to 1\n    x = {call}"));
            if call.starts_with("request.security") {
                rejected(&kept, "E0242");
            } else {
                accepted(&kept);
            }
        }
    }
}

/// The same hidden variable, for a name that a request reads in the run.
#[test]
fn a_loop_changes_an_identifier_through_and_or_or() {
    let mut data = market(vec![1.0; 3]);
    for (country, value) in [("US", 1.0), ("DE", 2.0)] {
        let name = format!("economic/{country}/GDP");
        data.request_data.insert(name, vec![value; 3]);
    }
    for (choice, passes) in [
        ("t == \"US\" and h(1) ? \"US\" : \"DE\"", [1.0, 2.0]),
        ("t == \"DE\" or h(-1) ? \"DE\" : \"US\"", [1.0, 2.0]),
        (
            "t == \"US\" and h(1) and h(2) ? \"US\" : \"DE\"",
            [1.0, 2.0],
        ),
        ("pick(t == \"US\")", [1.0, 2.0]),
        ("h(1) and h(2) ? \"US\" : \"DE\"", [1.0, 1.0]),
    ] {
        let program = accepted(&format!(
            "h(x) =>\n    y = x\n    y > 0\npick(x) => x and h(1) ? \"US\" : \"DE\"\nt = \"US\"\n\
             first = 0.0\nlast = 0.0\nfor i = 0 to 1\n    x = request.economic({choice}, \"GDP\")\n\
             \x20   if i == 0\n        first := x\n    last := x\n    t := \"DE\"\nplot(first)\nplot(last)"
        ));
        let result = run_everywhere(&program, &data, &RunOptions::default());
        same(&plot(&result, 1), &[passes[0]; 3], choice);
        same(&plot(&result, 2), &[passes[1]; 3], choice);
    }
}

/// The same hidden variable, for the title of an enum member. The last pass shows `B`.
#[test]
fn a_loop_changes_an_enum_title_through_and() {
    let source = "//@version=6\nindicator(\"t\")\nenum E\n    a = \"AA\"\n    b = \"B\"\n\
        h(x) =>\n    y = x\n    y > 0\nt = \"US\"\nsize = 0\nfor i = 0 to 1\n\
        \x20   size := str.length(str.tostring(t == \"US\" and h(1) ? E.a : E.b))\n    t := \"DE\"\nplot(size)\n";
    let result = compile(source, CompileOptions::default());
    assert!(result.success, "{:?}", result.diagnostics);
    let data = market(vec![1.0]);
    let result = run_everywhere(&result.program.unwrap(), &data, &RunOptions::default());
    same(&plot(&result, 0), &[1.0], "title");
}

#[test]
fn the_end_of_a_for_does_not_keep_the_first_setting() {
    for (family, call) in [
        (&GAPS, format!("{SECURITY}, gaps = VALUE)")),
        (&LOOKAHEAD, format!("{SECURITY}, lookahead = VALUE)")),
        (&GAPS, "request.dividends(\"A\", gaps = VALUE)".to_owned()),
    ] {
        for (end, body, refused) in [
            ("nz(CALL_G)", "g := OFF", true),
            ("nz(f(g))", "g := OFF", true),
            ("nz(global())", "g := OFF", true),
            ("nz(CALL_G)", "x = 1", false),
            ("nz(f(g))", "x = 1", false),
        ] {
            let source = format!(
                "g = ON\nf(m) => {}\nglobal() => CALL_G\nfor i = 0 to {end}\n    {body}",
                call.replace("VALUE", "m")
            );
            let source = family.fill(&source.replace("CALL_G", &call.replace("VALUE", "g")));
            if refused {
                rejected(&source, "E0206");
            } else {
                accepted(&source);
            }
        }
    }
}

/// Ways to give a constant setting: what stands before the call, and the argument.
const CONSTANT_FORMS: [(&str, &str); 12] = [
    ("", "THIS"),
    ("g = THIS", "g"),
    ("var g = THIS", "g"),
    ("g = THIS\nh = g", "h"),
    ("", "true ? THIS : THAT"),
    ("", "1 > 2 ? THAT : THIS"),
    ("k = 3", "k == 3 ? THIS : THAT"),
    ("f() => THIS", "f()"),
    ("f(x) => x ? THIS : THAT", "f(true)"),
    ("f(m) => m == THIS ? THIS : THAT", "f(THIS)"),
    ("f(m = THIS) => m", "f()"),
    (
        "h(x) =>\n    y = x\n    y > 0",
        "h(1) and h(2) ? THIS : THAT",
    ),
];

fn constant_form(family: &Family, form: usize, on: bool) -> (String, String) {
    let (before, value) = CONSTANT_FORMS[form];
    let (this, that) = if on {
        (family.on, family.off)
    } else {
        (family.off, family.on)
    };
    let fill = |text: &str| text.replace("THIS", this).replace("THAT", that);
    (fill(before), fill(value))
}

#[test]
fn constant_settings_equal_the_ones_written_in_the_call() {
    let data = two_weeks();
    for form in 0..CONSTANT_FORMS.len() {
        for (gaps, lookahead) in [(false, false), (true, false), (false, true), (true, true)] {
            let expected = weekly(gaps, lookahead, 7.0, 14.0);
            let (gaps_before, gaps_value) = constant_form(&GAPS, form, gaps);
            let (look_before, look_value) = constant_form(&LOOKAHEAD, form, lookahead);
            for body in [
                format!("{gaps_before}\nplot({SECURITY}, gaps = {gaps_value}, lookahead = barmerge.lookahead_{}))", if lookahead { "on" } else { "off" }),
                format!("{look_before}\nplot({SECURITY}, barmerge.gaps_{}, {look_value}))", if gaps { "on" } else { "off" }),
            ] {
                let result = run_everywhere(&accepted(&body), &data, &RunOptions::default());
                same(&plot(&result, 1), &expected, &body);
            }
        }
    }
}

#[test]
fn one_function_can_request_with_each_setting() {
    let program = accepted(
        "f(g, l) => request.security(syminfo.tickerid, \"1W\", close, g, l)\n\
         plot(f(barmerge.gaps_off, barmerge.lookahead_off))\n\
         plot(f(barmerge.gaps_on, barmerge.lookahead_off))\n\
         plot(f(barmerge.gaps_off, barmerge.lookahead_on))\n\
         plot(f(barmerge.gaps_on, barmerge.lookahead_on))",
    );
    let result = run_everywhere(&program, &two_weeks(), &RunOptions::default());
    for (index, (gaps, lookahead)) in [(false, false), (true, false), (false, true), (true, true)]
        .into_iter()
        .enumerate()
    {
        let expected = weekly(gaps, lookahead, 7.0, 14.0);
        same(&plot(&result, index + 1), &expected, "one function");
    }
}

#[test]
fn a_constant_setting_reaches_every_kind_of_request() {
    let data = two_weeks();
    let source = "G = barmerge.gaps_on\n\
        plot(request.security(syminfo.tickerid, \"1W\", ta.sma(close, 2), gaps = G))\n\
        [one, two] = request.security(syminfo.tickerid, \"1W\", [close, close * 2], gaps = G)\n\
        plot(one)\nplot(two)\n\
        total() =>\n    var sum = 0.0\n    sum += close\n    sum\n\
        plot(request.security(syminfo.tickerid, \"1W\", total(), gaps = G))\n\
        plot(request.security(syminfo.tickerid, bar_index >= 0 ? \"1W\" : \"2W\", close, gaps = G))\n";
    // Each week shows once, on its last day. The mean of the two is on the second.
    let expected = [
        weekly(true, false, NA, 10.5),
        weekly(true, false, 7.0, 14.0),
        weekly(true, false, 14.0, 28.0),
        weekly(true, false, 7.0, 21.0),
        weekly(true, false, 7.0, 14.0),
    ];
    let indicator = script(source);
    for source in [
        indicator.replace("indicator(\"t\")", "strategy(\"t\")"),
        indicator,
    ] {
        let result = compile(&source, CompileOptions::default());
        assert!(result.success, "{:?}", result.diagnostics);
        let result = run_everywhere(&result.program.unwrap(), &data, &RunOptions::default());
        for (index, expected) in expected.iter().enumerate() {
            same(
                &plot(&result, index + 1),
                expected,
                &format!("plot {index}"),
            );
        }
    }
}

#[test]
fn a_library_can_hold_the_setting() {
    let library = "//@version=6\nlibrary(\"lib\")\nG = barmerge.gaps_on\n\
        week(g) => request.security(syminfo.tickerid, \"1W\", close, gaps = g)\n\
        export own() => request.security(syminfo.tickerid, \"1W\", close, gaps = G)\n\
        export helped() => week(barmerge.gaps_on)\n";
    let libraries = [("user/lib/1".to_owned(), library.to_owned())];
    let source = "//@version=6\nindicator(\"t\")\nimport user/lib/1 as lib\n\
        plot(lib.own())\nplot(lib.helped())\n";
    let result = compile_with_libraries(source, &libraries, CompileOptions::default());
    assert!(result.success, "{:?}", result.diagnostics);
    let result = run_program(
        &result.program.unwrap(),
        &two_weeks(),
        &RunOptions::default(),
    );
    for index in 0..2 {
        same(
            &plot(&result, index),
            &weekly(true, false, 7.0, 14.0),
            "library",
        );
    }
}

/// Pine allows an input or a property of the chart here. PineWASM does not follow it,
/// and neither does it follow the value of an `if` or a `switch`.
#[test]
fn a_choice_that_the_compiler_does_not_know_is_refused_in_security_only() {
    for (family, call) in uses() {
        for body in [
            "x = USE",
            "g = syminfo.ticker == \"A\" ? ON : OFF\nx = CALL_G",
            "g = ON\ng := OFF\nx = CALL_G",
            "g = ON\nif b\n    g := OFF\nx = CALL_G",
            "g = str.length(\"ab\") == 2 ? ON : OFF\nx = CALL_G",
            "g = math.round(2.5) == 3 ? ON : OFF\nx = CALL_G",
            "n = int(na)\ng = na(n) ? ON : OFF\nx = CALL_G",
            "g = if true\n    ON\nelse\n    OFF\nx = CALL_G",
            "g = switch 1\n    1 => ON\n    => OFF\nx = CALL_G",
            "f() =>\n    if true\n        ON\n    else\n        OFF\ng = f()\nx = CALL_G",
            "[g, y] = if true\n    [ON, 1]\nelse\n    [OFF, 2]\nx = CALL_G",
            "f() => [ON, 1]\n[g, y] = f()\nx = CALL_G",
            "f(m) => CALL_M\nvar g = ON\nx = f(g)",
        ] {
            let body = body
                .replace("USE", &call.replace("VALUE", "b ? ON : OFF"))
                .replace("CALL_G", &call.replace("VALUE", "g"))
                .replace("CALL_M", &call.replace("VALUE", "m"));
            let body = family.fill(&body);
            if call.starts_with("request.security") {
                let message = rejected(&body, "E0242");
                assert_eq!(
                    message,
                    format!(
                        "`request.security` `{}` must be known when the script is compiled",
                        family.name
                    )
                );
            } else {
                accepted(&body);
            }
        }
    }
}

#[test]
fn data_requests_return_the_series_as_supplied() {
    let supplied = [1.0, 1.0, 1.0, 2.0, 2.0, 2.0];
    let names = [
        "dividends/X:XY/dividends.gross",
        "splits/X:XY/splits.numerator",
        "earnings/X:XY/earnings.actual",
        "financial/X:XY/REV/FQ",
        "economic/US/GDP",
    ];
    let mut data = market(vec![1.0; 6]);
    for (index, name) in names.iter().enumerate() {
        let values = supplied.iter().map(|value| value + index as f64);
        data.request_data.insert((*name).into(), values.collect());
    }
    for (index, ((call, settings), name)) in DATA_REQUESTS.into_iter().zip(names).enumerate() {
        let expected: Vec<f64> = supplied.iter().map(|value| value + index as f64).collect();
        let mut arguments = vec![
            "",
            ", gaps = barmerge.gaps_on",
            ", gaps = barmerge.gaps_off",
            ", gaps = b ? barmerge.gaps_on : barmerge.gaps_off",
        ];
        if settings == 2 {
            arguments.extend([
                ", lookahead = barmerge.lookahead_on",
                ", gaps = barmerge.gaps_on, lookahead = barmerge.lookahead_on",
                ", barmerge.gaps_on, b ? barmerge.lookahead_on : barmerge.lookahead_off",
            ]);
        }
        for argument in arguments {
            let program = accepted(&format!("plot({call}{argument}))"));
            assert_eq!(selectors(&program), [name], "{argument}");
            for choice in [true, false] {
                let mut options = RunOptions::default();
                options.inputs.insert(0, InputValue::Bool(choice));
                let result = run_everywhere(&program, &data, &options);
                same(&plot(&result, 1), &expected, argument);
            }
        }
    }
    // The setting is not an operand of a request that reads its name in the run.
    let dynamic = accepted(
        "plot(request.dividends(bar_index < 3 ? \"X:XY\" : \"X:Z\", dividends.gross, \
         gaps = barmerge.gaps_on, lookahead = barmerge.lookahead_on, currency = currency.EUR))",
    );
    for (name, value) in [("X:XY", 5.0), ("X:Z", 8.0)] {
        let name = format!("currency/EUR/dividends/{name}/dividends.gross");
        data.request_data.insert(name, vec![value; 6]);
    }
    let result = run_everywhere(&dynamic, &data, &RunOptions::default());
    same(
        &plot(&result, 1),
        &[5.0, 5.0, 5.0, 8.0, 8.0, 8.0],
        "dynamic",
    );
}

#[test]
fn na_cannot_stand_for_a_setting() {
    for (family, call) in uses() {
        for value in ["na", "b ? ON : na", "b ? na : ON"] {
            let body = family.fill(&format!("x = {}", call.replace("VALUE", value)));
            let message = rejected(&body, "E0220");
            assert_eq!(message, format!("a {} value cannot be missing", family.ty));
        }
    }
    for family in [&GAPS, &LOOKAHEAD] {
        for body in [
            "x = if b\n    ON",
            "x = if b\n    ON\nelse\n    na",
            "x = if b\n    na\nelse\n    ON",
            "x = switch\n    b => ON",
            "x = switch\n    b => ON\n    => na",
            "[x, y] = if b\n    [ON, 1]",
            "[x, y] = if b\n    [ON, 1]\nelse\n    [na, 2]",
            "[x, y] = switch\n    b => [ON, 1]",
            "f(c) =>\n    if c\n        ON\nx = f(b)",
            "x = ON\nx := na",
            // A loop can have no pass.
            "x = for i = 0 to 1\n    i == 1 ? ON : OFF",
            "i = 0\nx = while i < 2\n    i += 1\n    ON",
        ] {
            rejected(&family.fill(body), "E0220");
        }
        // No value compares with `na`.
        for body in ["x = ON == na", "x = na != ON"] {
            rejected(&family.fill(body), "E0207");
        }
        // Nothing takes the value of this `if`.
        accepted(&family.fill("if b\n    ON"));
    }
}

#[test]
fn a_setting_is_not_a_string() {
    for family in [&GAPS, &LOOKAHEAD] {
        for (body, code) in [
            ("string x = ON", "E0226"),
            ("int x = ON", "E0226"),
            ("x = ON + \"\"", "E0207"),
            ("x = ON == \"ON\"", "E0207"),
            ("x = ON == FOREIGN", "E0207"),
            ("x = b ? ON : FOREIGN", "E0207"),
            ("x = b ? ON : \"a\"", "E0207"),
            ("x = switch ON\n    \"ON\" => 1\n    => 2", "E0207"),
            ("x = ON\nx := \"a\"", "E0218"),
            ("x = ON\nx := FOREIGN", "E0218"),
            ("x = str.tostring(ON)", "E0205"),
            ("x = str.format(\"{0}\", ON)", "E0205"),
            ("x = str.contains(ON, \"g\")", "E0205"),
            ("f(string s) => s\nx = f(ON)", "E0205"),
            ("type T\n    string s = ON\nx = T.new()", "E0236"),
            ("type T\n    string s\nx = T.new(ON)", "E0237"),
            ("x = array.from(ON)", "E0234"),
            ("x = array.new_string()\nx.push(ON)", "E0234"),
            ("x = input(ON)", "E0230"),
            ("x = input.string(ON)", "E0230"),
            ("log.info(ON)", "E0205"),
            ("x = timeframe.change(ON)", "E0205"),
            ("g = ON\nx = timeframe.change(g)", "E0205"),
            ("plot(close, ON)", "E0205"),
            ("x = na(ON)", "E0205"),
            ("x = ON\ny = x[1]", "E0209"),
            ("x = ON\ny = x[bar_index]", "E0209"),
            ("y = (b ? ON : OFF)[1]", "E0209"),
        ] {
            rejected(&family.fill(body), code);
        }
    }
}

/// Calls with an option in the place of a string.
const NAME_USES: [&str; 14] = [
    "request.security(VALUE, \"D\", close)",
    "request.security(syminfo.tickerid, VALUE, close)",
    "request.security(syminfo.tickerid, \"D\", close, currency = VALUE)",
    "request.security_lower_tf(syminfo.tickerid, VALUE, close)",
    "request.dividends(VALUE)",
    "request.dividends(\"A\", VALUE)",
    "request.dividends(\"A\", currency = VALUE)",
    "request.splits(\"A\", VALUE)",
    "request.earnings(VALUE)",
    "request.financial(\"A\", VALUE, \"FQ\")",
    "request.economic(\"US\", VALUE)",
    "request.currency_rate(VALUE, \"USD\")",
    "request.seed(VALUE, \"A\", close)",
    "request.quandl(VALUE, barmerge.gaps_off, 0)",
];

/// `request.dividends("A", barmerge.gaps_on)` leaves the field out by mistake.
#[test]
fn a_setting_is_not_the_name_of_data() {
    for family in [&GAPS, &LOOKAHEAD] {
        for value in ["ON", "g", "b ? ON : OFF"] {
            for call in NAME_USES {
                let body = family.fill(&format!("g = ON\nx = {}", call.replace("VALUE", value)));
                let message = rejected(&body, "E0205");
                let end = format!("must be string, found {}", family.ty);
                assert!(message.ends_with(&end), "{body}\n{message}");
            }
        }
    }
}

#[test]
fn a_ticker_option_is_not_the_name_of_data() {
    for (value, ty) in [
        ("backadjustment.on", "backadjustment"),
        ("settlement_as_close.off", "settlement"),
    ] {
        for call in NAME_USES {
            let body = format!("x = {}", call.replace("VALUE", value));
            let message = rejected(&body, "E0205");
            let end = format!("must be string, found {ty}");
            assert!(message.ends_with(&end), "{body}\n{message}");
        }
    }
}

/// Older scripts take the length of the member names.
#[test]
fn lengths_and_comparisons_stay_available() {
    let program = accepted(
        "g = b ? barmerge.gaps_on : barmerge.gaps_off\n\
         plot(str.length(g))\nplot(str.length(barmerge.gaps_off))\n\
         plot(str.length(barmerge.lookahead_on))\nplot(str.length(barmerge.lookahead_off))\n\
         plot(g == barmerge.gaps_on ? 1 : 0)\nplot(g != barmerge.gaps_on ? 1 : 0)\n\
         n = switch g\n    barmerge.gaps_on => 5\n    barmerge.gaps_off => 6\nplot(n)",
    );
    for (choice, expected) in [
        (true, [16.0, 17.0, 21.0, 22.0, 1.0, 0.0, 5.0]),
        (false, [17.0, 17.0, 21.0, 22.0, 0.0, 1.0, 6.0]),
    ] {
        let mut options = RunOptions::default();
        options.inputs.insert(0, InputValue::Bool(choice));
        let result = run_everywhere(&program, &market(vec![1.0]), &options);
        for (index, expected) in expected.into_iter().enumerate() {
            same(&plot(&result, index + 1), &[expected], &format!("{index}"));
        }
    }
}

/// A price of another symbol keeps its rules, however the setting is written.
#[test]
fn other_symbols_treat_a_named_setting_like_a_written_one() {
    for (family, call) in [&GAPS, &LOOKAHEAD].map(|family| {
        let call = format!(
            "request.security(SYMBOL, \"1W\", PRICE, {} = VALUE)",
            family.name
        );
        (family, call)
    }) {
        let calls = |value: &str, symbol: &str, price: &str| {
            let call = call.replace("SYMBOL", symbol).replace("PRICE", price);
            let written = format!("plot({})", call.replace("VALUE", value));
            let named = format!("g = {value}\nplot({})", call.replace("VALUE", "g"));
            [written, named].map(|body| family.fill(&body))
        };
        let [written, named] = calls("ON", "\"X:Y\"", "close");
        assert_eq!(rejected(&written, "E0242"), rejected(&named, "E0242"));
        for (value, symbol, price) in [
            ("OFF", "\"X:Y\"", "close"),
            ("ON", "\"X:Y\"", "close + 1"),
            ("ON", "input.symbol(\"X:Y\")", "close"),
        ] {
            let asked = calls(value, symbol, price).map(|body| selectors(&accepted(&body)));
            assert_eq!(asked[0], asked[1]);
            assert_eq!(asked[0].len(), 1, "{asked:?}");
            let modes = match (value, family.name) {
                ("OFF", _) => "security/X:Y/1W/close",
                (_, "gaps") => "/gaps_on/lookahead_off/",
                _ => "/gaps_off/lookahead_on/",
            };
            assert!(asked[0][0].contains(modes), "{asked:?}");
        }
    }
}

/// The host gets the names of the constants in the formula of `active`, as before.
#[test]
fn an_input_can_depend_on_a_setting() {
    let program = accepted(
        "g = b ? barmerge.gaps_on : barmerge.gaps_off\n\
         length = input.int(3, active = g == barmerge.gaps_on)\nplot(length)",
    );
    let text = |name: &str| serde_json::json!({"kind": "value", "value": {"String": name}});
    let inputs = serde_json::to_value(&program.inputs).unwrap();
    assert_eq!(
        inputs[1]["active"]["expression"],
        serde_json::json!({
            "kind": "binary",
            "op": "eq",
            "lhs": {
                "kind": "ternary",
                "condition": {"kind": "input", "input": 0},
                "when_true": text("barmerge.gaps_on"),
                "when_false": text("barmerge.gaps_off"),
            },
            "rhs": text("barmerge.gaps_on"),
        })
    );
}
