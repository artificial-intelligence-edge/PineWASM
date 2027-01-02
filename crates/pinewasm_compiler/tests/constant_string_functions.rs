//! The compiler works out text functions whose arguments are constants, so their
//! results can be titles, input texts and other values that a host reads before
//! the first bar. Expected texts are written by hand, and the run must agree.

use pinewasm_compiler::{
    compile, compile_with_libraries, run_program, CompileOptions, CompileResult, Diagnostic,
    InputValue, MarketData, PreparedProgram, Program, RequestTimeframeBars, RunOptions, Value,
};

const UNKNOWN: &str = "title must be a constant string expression";

/// A call on the text `SRC`, that text, and the result.
const TEXTS: [(&str, &str, &str); 28] = [
    ("str.upper(SRC)", "ab", "AB"),
    ("str.upper(SRC)", "éa", "éA"),
    ("str.lower(SRC)", "AbC", "abc"),
    ("str.trim(SRC)", " \\t a b \\n", "a b"),
    ("str.trim(SRC)", "\u{1}a b\u{7f}", "a b"),
    ("str.repeat(SRC, 5)", "=", "====="),
    ("str.repeat(SRC, 3, \"-\")", "ab", "ab-ab-ab"),
    ("str.repeat(SRC, 5 / 2, \"-\")", "ab", "ab-ab"),
    ("str.repeat(SRC, -1)", "ab", ""),
    ("str.repeat(SRC, 0)", "ab", ""),
    ("str.replace(SRC, \"X\", \"-\")", "aXbXc", "a-bXc"),
    ("str.replace(SRC, \"X\", \"-\", 1)", "aXbXc", "aXb-c"),
    ("str.replace(SRC, \"X\", \"-\", 2)", "aXbXc", "aXbXc"),
    ("str.replace(SRC, \"X\", \"-\", -1)", "aXbXc", "aXbXc"),
    ("str.replace(SRC, \"\", \"-\")", "abc", "-abc"),
    ("str.replace(SRC, \"\", \"-\", 3)", "abc", "abc-"),
    (
        "str.replace(occurrence=1, replacement=\"-\", target=\"X\", source=SRC)",
        "aXbXc",
        "aXb-c",
    ),
    ("str.substring(SRC, 2)", "abcdef", "cdef"),
    ("str.substring(SRC, 1, 3)", "abcdef", "bc"),
    ("str.substring(SRC, 1, 3)", "aé😀b", "é😀"),
    ("str.substring(SRC, 7 / 2)", "abc", ""),
    ("str.substring(SRC, 1, 99)", "abc", "bc"),
    ("string(SRC)", "ab", "ab"),
    ("(str.upper(str.trim(SRC)))", " a ", "A"),
    ("str.repeat(SRC, 5) + \" G\"", "=", "===== G"),
    ("(str.contains(SRC, \"b\") ? \"y\" : \"n\")", "abc", "y"),
    ("(str.startswith(SRC, \"b\") ? \"y\" : \"n\")", "abc", "n"),
    ("(str.endswith(SRC, \"c\") ? \"y\" : \"n\")", "abc", "y"),
];

fn literal(text: &str) -> String {
    format!("\"{text}\"")
}

fn compiled(source: &str) -> CompileResult {
    compile(source, CompileOptions::default())
}

fn errors(source: &str) -> Vec<(String, String)> {
    let found = compiled(source).diagnostics.into_iter();
    let found = found.filter(Diagnostic::is_error);
    found
        .map(|diagnostic| (diagnostic.code.unwrap_or_default(), diagnostic.message))
        .collect()
}

#[track_caller]
fn program(source: &str) -> Program {
    let result = compiled(source);
    assert!(result.success, "{source}\n{:?}", result.diagnostics);
    result.program.expect("a program")
}

fn indicator(body: &str) -> String {
    format!("//@version=6\nindicator(\"t\")\n{body}\n")
}

fn market() -> MarketData {
    let close: Vec<f64> = (0..10).map(|bar| 100.0 + f64::from(bar)).collect();
    MarketData {
        open: close.clone(),
        high: close.clone(),
        low: close.clone(),
        volume: close.clone(),
        close,
        time: (0..10)
            .map(|bar| 1_706_140_800_000 + bar * 86_400_000)
            .collect(),
        timeframe: "1D".into(),
        ..MarketData::default()
    }
}

/// The values of each plot of `body`.
#[track_caller]
fn plotted(body: &str) -> Vec<Vec<Value>> {
    let outcome = run_program(
        &program(&indicator(body)),
        &market(),
        &RunOptions::default(),
    );
    assert!(
        outcome.runtime_errors.is_empty(),
        "{body}\n{:?}",
        outcome.runtime_errors
    );
    outcome.plots.into_iter().map(|plot| plot.values).collect()
}

#[track_caller]
fn assert_plots(body: &str, expected: f64) {
    for value in &plotted(body)[0] {
        let number = match value {
            Value::Int(number) => *number as f64,
            Value::Float(number) => *number,
            other => panic!("{body}: {other:?}"),
        };
        assert_eq!(number, expected, "{body}");
    }
}

/// The titles of all outputs of `program`, in their order.
fn titles(program: &Program) -> Vec<Option<String>> {
    let plots = program.plots.iter().map(|plot| plot.title.clone());
    let visuals = program.visuals.iter().map(|visual| visual.title.clone());
    let fills = program.fills.iter().map(|fill| fill.title.clone());
    plots.chain(visuals).chain(fills).collect()
}

/// Outputs with one title each, but for the two that show four values.
const OUTPUTS: [&str; 7] = [
    "plot(close, title=T)",
    "hline(1, title=T)",
    "plotshape(true, title=T)",
    "plotchar(true, title=T)",
    "plotarrow(close, title=T)",
    "bgcolor(color.red, title=T)",
    "barcolor(color.red, title=T)",
];

const FILL: &str = "p = plot(open, \"p\")\nq = plot(close, \"q\")\nfill(p, q, color.red, title=T)";

#[test]
fn every_title_takes_the_text_of_a_call() {
    for (call, source, expected) in TEXTS {
        let call = call.replace("SRC", &literal(source));
        for output in OUTPUTS {
            let program = program(&indicator(&output.replace('T', &call)));
            assert_eq!(
                titles(&program),
                [Some(expected.to_owned())],
                "{output} {call}"
            );
        }
        let fill = program(&indicator(
            &FILL.replace("title=T", &format!("title={call}")),
        ));
        assert_eq!(fill.fills[0].title.as_deref(), Some(expected), "{call}");
        for output in ["plotcandle", "plotbar"] {
            let body = format!("{output}(open, high, low, close, title={call})");
            let titles = titles(&program(&indicator(&body)));
            assert_eq!(titles[0], Some(format!("{expected}.open")), "{body}");
            assert_eq!(titles.len(), 4, "{body}");
        }
    }
}

#[test]
fn declarations_and_inputs_take_the_text_of_a_call() {
    for (call, source, expected) in TEXTS {
        let call = call.replace("SRC", &literal(source));
        let script = |declaration: &str| format!("//@version=6\n{declaration}\nplot(close)\n");
        let shown = program(&script(&format!("indicator({call}, shorttitle={call})")));
        assert_eq!(shown.metadata.title.as_deref(), Some(expected), "{call}");
        let short = shown
            .metadata
            .indicator
            .expect("the declaration")
            .shorttitle;
        assert_eq!(short.as_deref(), Some(expected), "{call}");
        let shown = program(&script(&format!("strategy({call}, shorttitle={call})")));
        assert_eq!(shown.metadata.title.as_deref(), Some(expected), "{call}");

        let input = format!(
            "plot(input.int(1, title={call}, tooltip={call}, inline={call}, group={call}))\n\
             plot(str.length(input.string({call})))"
        );
        let inputs = program(&indicator(&input)).inputs;
        for text in [
            &inputs[0].title,
            &inputs[0].tooltip,
            &inputs[0].inline,
            &inputs[0].group,
        ] {
            assert_eq!(text.as_deref(), Some(expected), "{call}");
        }
        assert_eq!(
            inputs[1].defval,
            InputValue::String(expected.into()),
            "{call}"
        );
    }
}

/// The same call on a text that only the run knows, and on the constant.
#[test]
fn the_run_gives_the_same_text() {
    for (call, source, expected) in TEXTS {
        for held in ["input.string(LIT)", "LIT", "close > 0 ? LIT : \"\""] {
            let held = held.replace("LIT", &literal(source));
            let call = call.replace("SRC", "s");
            assert_plots(
                &format!("s = {held}\nplot({call} == {} ? 1 : 0)", literal(expected)),
                1.0,
            );
        }
    }
}

#[test]
fn a_name_a_function_and_an_enum_title_carry_the_text() {
    for (body, expected) in [
        ("s = str.upper(\"ab\")\nplot(close, title=s)", "AB"),
        (
            "s = str.upper(\"ab\")\nt = s\nplotshape(true, title=t + \"!\")",
            "AB!",
        ),
        (
            "const string s = str.repeat(\"ab\", 2)\nhline(1, title=s)",
            "abab",
        ),
        ("f(x) => str.upper(x)\nplot(close, title=f(\"a\"))", "A"),
        (
            "f(x) =>\n    y = str.repeat(x, 2)\n    y\nplotchar(true, title=f(\"a\") + f(\"b\"))",
            "aabb",
        ),
        (
            "enum E\n    a = \"One\"\nplot(close, title=str.upper(str.tostring(E.a)))",
            "ONE",
        ),
        // The two arguments that may be missing where the call gives a text.
        ("plotshape(true, title=str.substring(\"abc\", na))", "abc"),
        ("hline(1, title=str.substring(\"abc\", na, 2))", "ab"),
        (
            "int n = na\nplot(close, title=str.substring(\"abc\", n))",
            "abc",
        ),
        ("plotshape(true, title=str.trim(na))", ""),
        ("string s = na\nplot(close, title=str.trim(s))", ""),
    ] {
        let found = titles(&program(&indicator(body)));
        assert_eq!(found, [Some(expected.to_owned())], "{body}");
    }
}

#[test]
fn a_library_title_and_an_imported_function_take_the_text() {
    let library =
        "//@version=6\nlibrary(str.upper(\"text\"))\nexport shout(string x) => str.upper(x)\nexport shouted() => str.upper(\"a\")\n";
    let result = compiled(library);
    assert!(result.success, "{:?}", result.diagnostics);
    let script = "//@version=6\nindicator(\"t\")\nimport me/Text/1 as text\nplotshape(true, title=text.shouted())\n";
    let libraries = [("me/Text/1".to_owned(), library.to_owned())];
    let result = compile_with_libraries(script, &libraries, CompileOptions::default());
    assert!(result.success, "{:?}", result.diagnostics);
    let program = result.program.expect("a program");
    assert_eq!(titles(&program), [Some("A".to_owned())]);
}

#[test]
fn numbers_and_conditions_from_texts_are_input_defaults() {
    for (body, expected) in [
        ("input.int(str.length(\"aé😀b\"))", InputValue::Int(4)),
        ("input.int(str.pos(\"aé😀b\", \"b\"))", InputValue::Int(3)),
        ("input.int(str.length(str.trim(na)))", InputValue::Int(0)),
        ("input.int(math.min(3, 2))", InputValue::Int(2)),
        ("input.int(math.min(3, -4, 2))", InputValue::Int(-4)),
        ("input.float(math.min(3, 2.5))", InputValue::Float(2.5)),
        (
            "input.float(str.tonumber(str.trim(\" -1.5 \")))",
            InputValue::Float(-1.5),
        ),
        (
            "(input.bool(str.contains(\"abc\", \"b\")) ? 1 : 0)",
            InputValue::Bool(true),
        ),
        (
            "(input.bool(str.contains(\"abc\", \"z\")) ? 1 : 0)",
            InputValue::Bool(false),
        ),
        (
            "(input.bool(str.startswith(\"abc\", \"ab\")) ? 1 : 0)",
            InputValue::Bool(true),
        ),
        (
            "(input.bool(str.startswith(\"abc\", \"bc\")) ? 1 : 0)",
            InputValue::Bool(false),
        ),
        (
            "(input.bool(str.endswith(\"abc\", \"bc\")) ? 1 : 0)",
            InputValue::Bool(true),
        ),
        (
            "(input.bool(str.endswith(\"abc\", \"ab\")) ? 1 : 0)",
            InputValue::Bool(false),
        ),
    ] {
        let inputs = program(&indicator(&format!("plot({body})"))).inputs;
        assert_eq!(inputs[0].defval, expected, "{body}");
    }
    assert_plots("plot(str.substring(\"abc\", na) == \"abc\" ? 1 : 0)", 1.0);
    let body = "plot(input.int(2, minval=str.length(\"a\"), maxval=str.length(\"abc\"), step=math.min(2, 5)))";
    let limits = program(&indicator(body)).inputs.remove(0).constraints;
    assert_eq!(limits.min, Some(InputValue::Int(1)));
    assert_eq!(limits.max, Some(InputValue::Int(3)));
    assert_eq!(limits.step, Some(InputValue::Int(2)));

    for body in [
        "plot(input.int(str.pos(\"abc\", \"z\")))",
        "plot(input.float(str.tonumber(\"1e3\")))",
        "plot(input.float(str.tonumber(\" -1.5 \")))",
        "plot(input.int(math.min(3, close)))",
    ] {
        let found = errors(&indicator(body));
        assert_eq!(found.len(), 1, "{body}: {found:?}");
        assert_eq!(found[0].0, "E0230", "{body}");
    }
}

#[test]
fn options_hold_the_texts_and_bind_host_values() {
    let body = "s = input.string(str.upper(\"a\"), \"L\", options=[str.upper(\"a\"), str.repeat(\"b\", 2)])\nplot(str.length(s))";
    let text = |text: &str| InputValue::String(text.into());
    let script = program(&indicator(body));
    assert_eq!(script.inputs[0].defval, text("A"));
    assert_eq!(
        script.inputs[0].constraints.options,
        [text("A"), text("bb")]
    );
    let run = |value: &str| {
        let mut options = RunOptions::default();
        options.inputs.insert(0, text(value));
        run_program(&script, &market(), &options)
    };
    assert_eq!(run("bb").plots[0].values.len(), 10);
    assert!(run("bb").runtime_errors.is_empty());
    let same = "s = input.string(\"A\", \"L\", options=[\"A\", \"bb\"])\nplot(str.length(s))";
    let same = program(&indicator(same));
    let mut options = RunOptions::default();
    options.inputs.insert(0, text("zz"));
    let expected = run_program(&same, &market(), &options).runtime_errors;
    assert_eq!(
        format!("{:?}", run("zz").runtime_errors),
        format!("{expected:?}")
    );

    let missing = "plot(str.length(input.string(\"c\", options=[str.upper(\"a\")])))";
    let found = errors(&indicator(missing));
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].0, "E0230");
}

/// The condition of an input that is a constant, and no longer an input that
/// stays enabled with a warning.
#[test]
fn a_constant_condition_of_an_input_is_known() {
    for (condition, expected) in [
        ("str.contains(\"abc\", \"z\")", false),
        ("str.contains(\"abc\", \"b\")", true),
        ("str.length(\"ab\") == 3", false),
    ] {
        let source = indicator(&format!("plot(input.int(1, \"x\", active={condition}))"));
        let result = compiled(&source);
        assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
        let inputs = result.program.expect("a program").inputs;
        assert_eq!(inputs[0].active.default, expected, "{condition}");
    }
}

/// The host gets the result of the call where a condition also reads an input, as it
/// gets the literal.
#[test]
fn a_condition_with_an_input_holds_the_result_of_a_call() {
    let active = |body: &str| {
        let result = compiled(&indicator(body));
        assert!(
            result.diagnostics.is_empty(),
            "{body}: {:?}",
            result.diagnostics
        );
        let inputs = result.program.expect("a program").inputs;
        serde_json::to_value(&inputs.last().expect("an input").active).unwrap()
    };
    for (before, condition, literal, default) in [
        (
            "m = input.string(\"AB\")",
            "m == str.upper(\"ab\")",
            "m == \"AB\"",
            true,
        ),
        (
            "m = input.string(\"x\")",
            "m == str.trim(na)",
            "m == \"\"",
            false,
        ),
        (
            "m = input.int(2)",
            "m == str.length(\"ab\")",
            "m == 2",
            true,
        ),
        (
            "m = input.int(1)",
            "m > str.tonumber(\"1.5\")",
            "m > 1.5",
            false,
        ),
        (
            "m = input.bool(true)",
            "m and str.contains(\"a\", \"z\")",
            "m and false",
            false,
        ),
        (
            "m = input.bool(false)",
            "m or str.contains(\"a\", \"a\")",
            "m or true",
            true,
        ),
    ] {
        let script =
            |condition: &str| format!("{before}\nplot(input.int(1, \"x\", active={condition}))");
        let expected = active(&script(literal));
        assert_eq!(expected["default"], default, "{literal}");
        assert!(!expected["expression"].is_null(), "{literal}");
        assert_eq!(active(&script(condition)), expected, "{condition}");
        let named = format!("{before}\nc = {condition}\nplot(input.int(1, \"x\", active=c))");
        assert_eq!(active(&named), expected, "{named}");
    }
    let body = "up = str.upper(\"ma\")\nm = input.string(\"EMA\", \"mode\", options=[up, \"EMA\"])\nplot(input.int(3, \"x\", active=m == up))";
    assert_eq!(active(body)["default"], false);

    // A description holds only small texts.
    let body =
        "m = input.string(\"a\")\nplot(input.int(1, \"x\", active=m == str.repeat(\"a\", N)))";
    active(&body.replace('N', "64"));
    let result = compiled(&indicator(&body.replace('N', "65")));
    let [warning] = &result.diagnostics[..] else {
        panic!("{:?}", result.diagnostics);
    };
    assert_eq!(warning.code.as_deref(), Some("W0011"));
}

/// An error in the operand of `string()` is reported once.
#[test]
fn an_unknown_name_in_a_title_is_one_error() {
    for body in [
        "bgcolor(color.red, title=string(zzz))",
        "hline(1, title=true ? string(zzz) : \"a\")",
        "plot(close, title=string(zzz))",
        "plot(close, title=str.upper(zzz))",
    ] {
        let found = errors(&indicator(body));
        assert_eq!(found.len(), 1, "{body}: {found:?}");
        assert_eq!(found[0].0, "E0201", "{body}");
    }
}

/// The result of an `if` or `switch` is a constant text that the compiler does not
/// know. Each output but `plot` keeps its default name, and a warning says so.
#[test]
fn a_title_from_an_if_or_switch_is_a_warning() {
    let outputs = OUTPUTS.iter().copied().chain([
        FILL,
        "plotcandle(open, high, low, close, title=T)",
        "plotbar(open, high, low, close, title=T)",
    ]);
    let block = "s = if true\n    \"a\"\nelse\n    \"b\"\n";
    for output in outputs {
        let body = format!("{block}{}", output.replace("title=T", "title=s"));
        let source = indicator(&body);
        let result = compiled(&source);
        let [found] = &result.diagnostics[..] else {
            panic!("{body}: {:?}", result.diagnostics);
        };
        let name = output
            .lines()
            .last()
            .and_then(|line| line.split('(').next())
            .unwrap();
        let (code, message) = if name == "plot" {
            ("E0205", format!("`plot` {UNKNOWN}"))
        } else {
            let message = format!("`{name}` title cannot be worked out before the run");
            ("W0015", message)
        };
        assert_eq!(found.code.as_deref(), Some(code), "{body}");
        assert_eq!(found.message, message);
        let at = source.rfind("title=s").expect("the title") + "title=".len();
        assert_eq!(found.labels[0].span.start as usize, at, "{body}");
        assert_eq!(found.labels[0].span.end as usize, at + 1, "{body}");
        if name != "plot" {
            let without = format!("{block}{}", output.replace(", title=T", ""));
            assert_eq!(
                titles(&result.program.expect("a program")),
                titles(&program(&indicator(&without))),
                "{body}"
            );
        }
    }
    let short = "//@version=6\ns = if true\n    \"a\"\nelse\n    \"b\"\nindicator(\"t\", shorttitle=s)\nplot(close)\n";
    let result = compiled(short);
    let codes: Vec<_> = result.diagnostics.iter().map(|d| d.code.clone()).collect();
    assert_eq!(codes, [Some("W0015".to_owned())]);
}

/// A constant title without a known text keeps the script running: the output has its
/// default name, and a warning says so. `plot` always refused such a title.
#[test]
fn a_title_without_a_known_text_is_a_warning() {
    for (before, title) in [
        ("s = switch true\n    true => \"a\"\n    => \"b\"\n", "s"),
        ("s = if true\n    \"a\"\nelse\n    \"b\"\nt = s\n", "t"),
        ("f(b) => if b\n    \"a\"\nelse\n    \"b\"\n", "f(true)"),
        ("s = \"a\"\ns := \"b\"\n", "s"),
        ("varip s = \"a\"\n", "s"),
        ("", "string(5)"),
        ("", "string(true)"),
        ("", "str.substring(\"abc\", 5)"),
        ("", "str.substring(\"abc\", 2, 1)"),
        ("", "\"a\" + na"),
        ("", "str.upper(na)"),
        ("string s = na\ns := \"b\"\n", "s"),
        ("string s = na\ns := \"b\"\n", "str.trim(s)"),
        ("string s = na\nif true\n    s := \"b\"\n", "s"),
        ("f() => [\"a\", \"b\"]\n[s, u] = f()\n", "s"),
        ("f(s) => s + \"x\"\n", "true ? f(\"a\") : \"b\""),
    ] {
        for (output, name) in [
            ("hline(1, title=T)", "hline"),
            ("plotshape(true, title=T)", "plotshape"),
            ("bgcolor(color.red, title=T)", "bgcolor"),
        ] {
            let shown = output.replace("title=T", &format!("title={title}"));
            let result = compiled(&indicator(&format!("{before}{shown}")));
            let [warning] = &result.diagnostics[..] else {
                panic!("{before}{shown}: {:?}", result.diagnostics);
            };
            assert_eq!(warning.code.as_deref(), Some("W0015"), "{before}{shown}");
            assert_eq!(
                warning.message,
                format!("`{name}` title cannot be worked out before the run")
            );
            let without = format!("{before}{}", output.replace(", title=T", ""));
            assert_eq!(
                titles(&result.program.expect("a program")),
                titles(&program(&indicator(&without))),
                "{before}{shown}"
            );
        }
        let found = errors(&indicator(&format!("{before}plot(close, title={title})")));
        let expected = ("E0205".to_owned(), format!("`plot` {UNKNOWN}"));
        assert_eq!(found, [expected], "{before}{title}");
    }
    let short = "//@version=6\nindicator(\"t\", shorttitle=string(5))\nplot(close)\n";
    let result = compiled(short);
    let codes: Vec<_> = result.diagnostics.iter().map(|d| d.code.clone()).collect();
    assert_eq!(codes, [Some("W0015".to_owned())]);
    let shown = result.program.expect("a program").metadata.indicator;
    assert_eq!(shown.expect("the declaration").shorttitle, None);
}

#[test]
fn a_missing_title_is_no_title() {
    let outputs = OUTPUTS.iter().copied().skip(1).chain([
        FILL,
        "plotcandle(open, high, low, close, title=T)",
        "plotbar(open, high, low, close, title=T)",
    ]);
    for output in outputs {
        for (before, title) in [("", "na"), ("", "true ? na : \"a\"")] {
            let with = format!(
                "{before}{}",
                output.replace("title=T", &format!("title={title}"))
            );
            let without = format!("{before}{}", output.replace(", title=T", ""));
            assert_eq!(
                titles(&program(&indicator(&with))),
                titles(&program(&indicator(&without))),
                "{with}"
            );
        }
    }
    // A string declaration turns `na` into an empty text.
    for output in ["hline(1, title=s)", "plotshape(true, title=s)"] {
        let shown = program(&indicator(&format!("string s = na\n{output}")));
        assert_eq!(titles(&shown), [Some(String::new())], "{output}");
    }
    for (before, title, expected) in [
        ("string n = na\n", "n", Some("")),
        ("", "true ? na : \"a\"", None),
    ] {
        let source =
            format!("//@version=6\n{before}indicator(\"t\", shorttitle={title})\nplot(close)\n");
        let shown = program(&source).metadata.indicator;
        let shown = shown.expect("the declaration").shorttitle;
        assert_eq!(shown.as_deref(), expected, "{title}");
    }
    let found = errors("//@version=6\nindicator(\"t\", shorttitle=na)\nplot(close)\n");
    assert!(found.iter().all(|(code, _)| code == "E0220"), "{found:?}");
    assert!(!found.is_empty());
}

#[test]
fn a_function_without_a_constant_form_is_still_refused_as_a_title() {
    for (title, code) in [
        ("str.format(\"{0}\", 1)", "E0206"),
        ("str.replace_all(\"a\", \"a\", \"b\")", "E0206"),
        ("str.match(\"a\", \"a\")", "E0206"),
        ("str.tostring(5)", "E0206"),
        ("str.upper(input.string(\"a\"))", "E0206"),
        ("str.upper(syminfo.ticker)", "E0206"),
        ("str.repeat(\"a\", bar_index)", "E0206"),
        ("5", "E0205"),
    ] {
        let found = errors(&indicator(&format!("plotshape(true, title={title})")));
        assert_eq!(found.len(), 1, "{title}: {found:?}");
        assert_eq!(found[0].0, code, "{title}");
    }
}

/// `color.t` of a constant color is a whole number, also where a call gives the
/// transparency, as for `50.7` and for `math.max(50.7, 20)`.
#[test]
fn the_transparency_of_a_constant_color_sees_the_call() {
    for number in [
        "50.7",
        "math.max(50.7, 20)",
        "math.min(50.7, 60)",
        "str.tonumber(\"50.7\")",
        "(str.contains(\"abc\", \"b\") ? 50.7 : 20)",
    ] {
        assert_plots(
            &format!("plot(color.t(color.new(color.red, {number})))"),
            50.0,
        );
        assert_plots(
            &format!("n = {number}\nc = color.new(color.red, n)\nplot(color.t(c))"),
            50.0,
        );
    }
}

/// Checks of a constant see through the call, as they do for the literal.
#[test]
fn checks_of_constants_see_the_value() {
    for (body, code) in [
        ("plot(close, linewidth=str.length(\"\"))", "E0219"),
        ("plot(close, precision=math.min(17, 20))", "E0219"),
        ("plot(timeframe.in_seconds(str.upper(\"bad\")))", "E0219"),
        (
            "if false\n    x = timeframe.in_seconds(str.upper(\"bad\"))\nplot(close)",
            "E0219",
        ),
        (
            "plot(timeframe.change(str.upper(\"bad\")) ? 1 : 0)",
            "E0219",
        ),
        (
            "plot(request.security(syminfo.tickerid, str.upper(\"bad\"), close))",
            "E0242",
        ),
    ] {
        let found = errors(&indicator(body));
        assert_eq!(found.len(), 1, "{body}: {found:?}");
        assert_eq!(found[0].0, code, "{body}");
    }
    program(&indicator("plot(close, precision=math.min(3, 20))"));
    assert_plots("plot(timeframe.in_seconds(str.upper(\"w\")))", 604_800.0);
    // 2020-01-01 00:00 UTC.
    assert_plots(
        "plot(timestamp(str.trim(\"2020-01-01\")))",
        1_577_836_800_000.0,
    );
}

#[test]
fn requests_read_the_text_like_the_literal() {
    for (call, literal) in [
        (
            "request.security(syminfo.tickerid, str.upper(\"w\"), close)",
            "request.security(syminfo.tickerid, \"W\", close)",
        ),
        (
            "array.size(request.security_lower_tf(syminfo.tickerid, str.repeat(\"1\", 1), close))",
            "array.size(request.security_lower_tf(syminfo.tickerid, \"1\", close))",
        ),
    ] {
        let body = |value: &str| format!("plot({value})");
        assert_eq!(plotted(&body(call)), plotted(&body(literal)), "{call}");
    }
    let mut data = market();
    data.syminfo.tickerid = "NASDAQ:MSFT".into();
    data.request_data
        .insert("security/NASDAQ:AAPL/1D/close".into(), vec![5.0; 10]);
    let body = "plot(request.security(str.upper(\"nasdaq:aapl\"), \"1D\", close))";
    let run = run_program(&program(&indicator(body)), &data, &RunOptions::default());
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    assert_eq!(run.plots[0].values, vec![Value::Float(5.0); 10]);
}

/// The host supplies the bars of such a request on demand, and the chart's own symbol
/// is the chart, as for any string that the call reads each time it runs. A literal
/// symbol would read neither.
#[test]
fn a_request_reads_a_text_from_a_call_each_time_it_runs() {
    let mut data = market();
    data.syminfo.tickerid = "NASDAQ:MSFT".into();
    data.syminfo.prefix = "NASDAQ".into();
    data.syminfo.ticker = "MSFT".into();
    let prices: Vec<f64> = (0..10).map(|bar| 50.0 + f64::from(bar)).collect();
    let feed = RequestTimeframeBars {
        time: data.time.clone(),
        time_close: data.time.iter().map(|time| time + 86_400_000).collect(),
        open: prices.clone(),
        high: prices.clone(),
        low: prices.clone(),
        close: prices.clone(),
        volume: prices.clone(),
    };
    let mut supplied = data.clone();
    supplied
        .request_feeds
        .entry("NASDAQ:AAPL".into())
        .or_default()
        .insert("1D".into(), feed);
    let run = |body: &str, data: &MarketData| {
        let outcome = run_program(&program(&indicator(body)), data, &RunOptions::default());
        assert!(
            outcome.runtime_errors.is_empty(),
            "{body}: {:?}",
            outcome.runtime_errors
        );
        let feeds = outcome.requested_feeds.into_iter();
        let feeds: Vec<_> = feeds
            .map(|feed| (feed.symbol, feed.timeframe, feed.supplied))
            .collect();
        (outcome.plots[0].values.clone(), feeds)
    };
    let floats = |first: f64| -> Vec<Value> {
        (0..10)
            .map(|bar| Value::Float(first + f64::from(bar)))
            .collect()
    };
    let pair = |symbol: &str, supplied| vec![(symbol.to_owned(), "1D".to_owned(), supplied)];
    for request in [
        "request.security(str.upper(\"nasdaq:aapl\"), \"1D\", close)",
        "request.security(\"NASDAQ:AAPL\", str.upper(\"1d\"), close)",
        "request.security(\"NASDAQ:\" + str.upper(\"aapl\"), \"1D\", close)",
        "request.security(str.contains(\"ab\", \"b\") ? \"NASDAQ:AAPL\" : \"X\", \"1D\", close)",
        "request.security(str.contains(\"ab\", \"b\") ? input.string(\"NASDAQ:AAPL\") : \"X\", \"1D\", close)",
        "request.security(\"NASDAQ:AAPL\", str.length(\"ab\") == 2 ? input.timeframe(\"1D\") : \"W\", close)",
    ] {
        let body = format!("plot({request})");
        assert_eq!(run(&body, &supplied), (floats(50.0), pair("NASDAQ:AAPL", true)), "{body}");
        let missing = (vec![Value::Na; 10], pair("NASDAQ:AAPL", false));
        assert_eq!(run(&body, &data), missing, "{body}");
    }
    for body in [
        "f(s) => request.security(\"NASDAQ:\" + str.upper(s), \"1D\", close)\nplot(f(\"aapl\"))",
        "s = str.upper(\"nasdaq:aapl\")\nt = s\nf(x) => request.security(x, \"1D\", close)\nplot(f(t))",
        "s = switch str.length(\"ab\")\n    2 => \"NASDAQ:AAPL\"\n    => \"X\"\nplot(request.security(s, \"1D\", close))",
        "b = str.contains(\"ab\", \"b\") and true\nplot(request.security(b ? \"NASDAQ:AAPL\" : \"X\", \"1D\", close))",
        "f(x) =>\n    y = x\n    y\nplot(request.security(str.contains(\"ab\", \"b\") ? f(\"NASDAQ:AAPL\") : f(\"X\"), \"1D\", close))",
    ] {
        assert_eq!(run(body, &supplied), (floats(50.0), pair("NASDAQ:AAPL", true)), "{body}");
    }
    for symbol in ["str.upper(\"nasdaq:msft\")", "str.trim(\" \")"] {
        let body = format!("plot(request.security({symbol}, \"1D\", close))");
        assert_eq!(run(&body, &data).0, floats(100.0), "{body}");
    }
    // The arm that is not chosen has no part in the symbol: this is the literal.
    let body = "plot(request.security(true ? \"NASDAQ:AAPL\" : str.upper(\"x\"), \"1D\", close))";
    assert_eq!(run(body, &supplied), (vec![Value::Na; 10], vec![]));

    // Such a call can only read a price.
    let body = "plot(request.security(str.upper(\"nasdaq:aapl\"), \"1D\", close + 1))";
    assert_eq!(errors(&indicator(body))[0].0, "E0244");
}

/// A name that changes has no constant value, and the run still works it out.
#[test]
fn values_that_change_in_a_loop_stay_with_the_run() {
    // "a", then one more letter in each of four passes.
    assert_plots(
        "s = \"a\"\nfor i = 0 to 3\n    s := str.upper(s + \"b\")\nplot(str.length(s))",
        5.0,
    );
    // 4 + 8 + 16 + 32.
    assert_plots(
        "s = \"ab\"\nsum = 0\nfor i = 0 to 3\n    t = str.repeat(s, 2)\n    sum += str.length(t)\n    s := t\nplot(sum)",
        60.0,
    );
    let body = "s = \"a\"\nfor i = 0 to 3\n    s := s + \"b\"\nplotshape(true, title=str.upper(s))";
    let found = errors(&indicator(body));
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].0, "E0206");
}

#[test]
fn a_stored_program_keeps_the_texts() {
    let body = "s = input.string(str.upper(\"a\"), group=str.repeat(\"=\", 3))\n\
                plot(str.length(s + str.repeat(\"b\", 4)), title=str.lower(\"SUM\"))";
    let script = program(&indicator(body));
    let json = serde_json::to_string(&script).expect("JSON");
    let read: Program = serde_json::from_str(&json).expect("a program");
    assert_eq!(read, script);
    assert_eq!(titles(&read), [Some("sum".to_owned())]);
    assert_eq!(read.inputs[0].group.as_deref(), Some("==="));
    let prepared = PreparedProgram::new(read).expect("a valid program");
    let run = prepared.run_profiled(&market(), &RunOptions::default(), None);
    let values = serde_json::to_value(&run.plots[0].values).unwrap();
    assert_eq!(
        values,
        serde_json::json!([5.0; 10].map(|v: f64| v)),
        "{values}"
    );
}
