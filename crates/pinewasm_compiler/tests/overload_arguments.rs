//! Which overload a call picks when an argument has to be calculated first,
//! and when the overloads differ only in the qualifiers of their parameters.
//! The expected values follow from the bars and literals of each script.

use pinewasm_compiler::{
    compile, compile_and_run_with_libraries, compile_with_libraries, CompileOptions, InputValue,
    MarketData, RunOptions, Value,
};

const CLOSE: [f64; 3] = [10.0, 12.0, 14.0];

fn script(body: &str) -> String {
    format!("//@version=6\nindicator(\"Overloads\")\n{body}\n")
}

fn library(body: &str) -> [(String, String); 1] {
    let source = format!("//@version=6\nlibrary(\"Lib\")\n{body}\n");
    [("me/Lib/1".to_string(), source)]
}

/// Each plot of `body` on the bars of [`CLOSE`]; `None` is `na`.
fn run_with(body: &str, libs: &[(String, String)], options: &RunOptions) -> Vec<Vec<Option<f64>>> {
    let data = MarketData {
        open: CLOSE.to_vec(),
        high: CLOSE.iter().map(|x| x + 1.0).collect(),
        low: CLOSE.iter().map(|x| x - 1.0).collect(),
        close: CLOSE.to_vec(),
        volume: vec![1.0; 3],
        ..MarketData::default()
    };
    let compile = CompileOptions::default();
    let run = compile_and_run_with_libraries(&script(body), libs, &data, compile, options);
    let compiled = run.compile.as_ref().unwrap().success;
    assert!(compiled, "{body}\n{:?}", run.diagnostics);
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    let number = |value: &Value| match value {
        Value::Float(x) if !x.is_nan() => Some(*x),
        Value::Int(x) => Some(*x as f64),
        _ => None,
    };
    let plots = run.plots.iter();
    plots
        .map(|plot| plot.values.iter().map(number).collect())
        .collect()
}

fn plots(body: &str) -> Vec<Vec<Option<f64>>> {
    run_with(body, &[], &RunOptions::default())
}

/// The value of each plot on the last bar.
fn last(body: &str) -> Vec<f64> {
    last_with(body, &[])
}

fn last_with(body: &str, libs: &[(String, String)]) -> Vec<f64> {
    let plots = run_with(body, libs, &RunOptions::default());
    plots.iter().map(|plot| plot[2].expect("a value")).collect()
}

/// `body` has one error, and it contains `needle`.
fn assert_error(body: &str, needle: &str) {
    assert_library_error(body, &[], needle);
}

fn assert_library_error(body: &str, libs: &[(String, String)], needle: &str) {
    let out = compile_with_libraries(&script(body), libs, CompileOptions::default());
    let errors = out.diagnostics.iter().filter(|d| d.is_error());
    let found: Vec<_> = errors
        .map(|d| format!("{} {}", d.code.as_deref().unwrap_or(""), d.message))
        .collect();
    // An `na` without a type also says so itself.
    let others = found.iter().skip(1).all(|e| e.starts_with("E0220"));
    assert!(!found.is_empty() && others, "{body}\n{found:?}");
    assert!(found[0].contains(needle), "{body}\n{found:?}");
}

// ===== A calculated argument chooses by its type. =====

#[test]
fn a_calculated_argument_chooses_a_function_overload() {
    let body = "f(float x) => x + 0.5\nf(string x) => 2.0\nplot(f(ta.sma(close, 2)))";
    assert_eq!(plots(body), [[None, Some(11.5), Some(13.5)]]);
}

#[test]
fn each_kind_of_calculated_argument_chooses_by_its_type() {
    let overloads = "type P\n    float y = 1.0\nenum E\n    a\n    b\ng() => \"a\"\np = P.new()\n\
        f(int x) => 1\nf(float x) => 2\nf(string x) => 3\nf(bool x) => 4\nf(E x) => 5\n\
        f(array<int> x) => 6\nf(array<float> x) => 7\nf(P x) => 8\n";
    for (argument, chosen) in [
        ("input.int(3)", 1.0),
        ("math.round(close)", 1.0),
        ("math.abs(-2)", 1.0),
        ("math.max(1, 2.5)", 2.0),
        ("ta.tr", 2.0),
        ("nz(close[1])", 2.0),
        ("p.y", 2.0),
        ("close > 0 ? 1.0 : na", 2.0),
        ("if close > 0\n    1.5\nelse\n    2.5", 2.0),
        ("input.string(\"a\")", 3.0),
        ("str.tostring(close)", 3.0),
        ("g()", 3.0),
        ("input.bool(true)", 4.0),
        ("ta.crossover(close, open)", 4.0),
        ("E.b", 5.0),
        ("array.new<int>()", 6.0),
        ("array.new<float>()", 7.0),
        ("P.new()", 8.0),
    ] {
        // An `if` is not an argument on its own, but a function can return it.
        let call = if argument.starts_with("if") {
            format!(
                "h() =>\n    {}\nplot(f(h()))",
                argument.replace('\n', "\n    ")
            )
        } else {
            format!("plot(f({argument}))")
        };
        assert_eq!(last(&format!("{overloads}{call}")), [chosen], "{argument}");
    }
}

#[test]
fn a_calculated_argument_chooses_a_library_overload() {
    let lib = library(
        "helper() => \"library\"\nf(bool x) => 9.0\nexport f(float x) => x + 0.5\n\
         export f(string x) => str.length(x) * 1.0\nexport own() => f(helper())",
    );
    let body = "import me/Lib/1 as lib\nhelper() => 3.0\nyes() => close > 0\n\
        plot(lib.f(ta.sma(close, 2)))\nplot(lib.f(helper()))\nplot(lib.own())";
    // The average of 12 and 14, the importer's helper and the library's.
    assert_eq!(last_with(body, &lib), [13.5, 3.5, 7.0]);
    // The overload for a bool is private.
    let private = "import me/Lib/1 as lib\nyes() => close > 0\nplot(lib.f(yes()))";
    assert_library_error(private, &lib, "no overload of `lib.f`");
}

const COUNTER: &str = "type C\n    int n = 0\nc = C.new()\nnx() =>\n    c.n += 1\n    c.n\n";

#[test]
fn calculated_arguments_run_once_in_the_order_of_the_parameters() {
    for call in ["f(nx(), nx())", "f(b = nx(), a = nx())"] {
        let one = format!("{COUNTER}f(int a, int b) => a * 10 + b\nplot({call})\nplot(c.n)");
        let two = format!(
            "{COUNTER}f(string a, string b) => 0\n{}",
            &one[COUNTER.len()..]
        );
        assert_eq!(last(&one), [12.0, 2.0], "{call}");
        assert_eq!(last(&two), [12.0, 2.0], "{call}");
    }
    // An earlier argument with a known type reads the counter first.
    let mixed = format!(
        "{COUNTER}f(int a, int b) => a * 10 + b\nf(int a, string b) => 0\nplot(f(c.n + 0, nx()))"
    );
    assert_eq!(last(&mixed), [1.0]);
    let inside = format!(
        "{COUNTER}f(int a, int b) => a + b\nf(string a, int b) => 0\nplot(c.n * 100 + f(nx(), 0))"
    );
    assert_eq!(last(&inside), [1.0]);
}

#[test]
fn a_calculated_argument_works_in_every_form_of_a_call() {
    let named = "f(float x, float k = 5.0, float z = 7.0) => x * k + z\n\
        f(string x, float k = 5.0, float z = 7.0) => 0.0\nplot(f(k = 2.0, x = ta.sma(close, 2)))";
    assert_eq!(last(named), [33.0]);
    let tuple =
        "g() => 1\nf(int x) => [x, 2]\nf(string x) => [3, 4]\n[a, b] = f(g())\nplot(a)\nplot(b)";
    assert_eq!(last(tuple), [1.0, 2.0]);
    let statement = format!(
        "{COUNTER}note(int v) =>\n    if v > 0\n        c.n += 10\nnote(string v) =>\n    if true\n        c.n += 100\nnote(nx())\nplot(c.n)"
    );
    assert_eq!(last(&statement), [11.0]);
    let nested = "g() => 1\nf(int x) => x + 0.5\nf(float x) => x * 2\nplot(f(f(f(g()))))";
    assert_eq!(last(nested), [6.0]);
}

/// A staged argument must not change what the call calculates.
#[test]
fn a_calculated_argument_gives_the_values_of_a_single_definition() {
    for uses in [
        "var y = f(ta.sma(close, 2))\nplot(y)",
        "var y = f(math.round(close))\ny += 1\nplot(y)",
        "plot((f(ta.sma(close, 2)))[1])",
        "plot(f(ta.ema(close, 2))[1])",
        "plot(bar_index > 0 ? f(nz(close[1])) : 0)",
        "plot(bar_index > 0 and f(nz(close[1])) > 10 ? 1 : 0)",
        "z = 0.0\nfor i = 0 to 2\n    z += f(math.max(i, 1))\nplot(z)",
        "z = 0.0\ni = 0\nwhile i < 3\n    i += 1\n    z += f(math.max(i, 1))\nplot(z)",
        "z = 0.0\nif close > 11\n    z := f(math.max(close, 1))\nplot(z)",
        "plot(request.security(syminfo.tickerid, \"1W\", f(nz(close, 1))))",
        "z = switch\n    close > 11 => f(math.max(close, 1))\n    => 0\nplot(z)",
    ] {
        for function in [
            "f(float x) => x * 2",
            "f(float x) => x - nz(x[1])",
            "f(float x) =>\n    var s = 0.0\n    s += x\n    s",
        ] {
            let one = format!("{function}\n{uses}");
            let two = format!("f(string x) => 0.0\n{one}");
            assert_eq!(plots(&two), plots(&one), "{two}");
        }
    }
    // The average of 10 and 12, and of 12 and 14, times two and one bar late.
    let late = "f(string x) => 0.0\nf(float x) => x * 2\nplot((f(ta.sma(close, 2)))[1])";
    assert_eq!(plots(late), [[None, None, Some(22.0)]]);
}

#[test]
fn a_calculated_argument_reaches_a_request_in_the_body() {
    let request = "r(float x) => request.security(syminfo.tickerid, \"1W\", x)\n";
    for uses in [
        "plot(r(nz(close, 1)))",
        "z = 0.0\nif close > 11\n    z := r(nz(close, 1))\nplot(z)",
    ] {
        let one = format!("{request}{uses}");
        let two = format!("r(string x) => 0.0\n{one}");
        assert_eq!(plots(&two), plots(&one), "{two}");
    }
}

#[test]
fn a_length_from_an_input_survives_the_choice() {
    let body = "f(int n) => ta.sma(close, n)\nf(string n) => 0.0\nplot(f(input.int(3)))";
    assert_eq!(plots(body), [[None, None, Some(12.0)]]);
    let mut options = RunOptions::default();
    options.inputs.insert(0, InputValue::Int(2));
    let shorter = run_with(body, &[], &options);
    assert_eq!(shorter, [[None, Some(11.0), Some(13.0)]]);
}

/// The host shows the title of an input and addresses it by its id.
#[test]
fn an_input_in_an_overloaded_call_keeps_its_title_and_its_number() {
    let inputs = |body: &str, libs: &[(String, String)]| {
        let out = compile_with_libraries(&script(body), libs, CompileOptions::default());
        assert!(out.success, "{body}\n{:?}", out.diagnostics);
        let inputs = out.program.unwrap().inputs;
        inputs.into_iter().map(|i| i.title).collect::<Vec<_>>()
    };
    let lib = library("export f(int x) => x\nexport f(string x) => 0");
    let object = "type P\n    int a = 0\np = P.new()\n";
    for body in [
        "f(int x) => x\nplot(f(input.int(3)))".to_string(),
        "f(int x) => x\nf(string x) => 0\nplot(f(input.int(3)))".to_string(),
        "import me/Lib/1 as lib\nplot(lib.f(input.int(3)))".to_string(),
        "method m(int x) => x\nplot(input.int(3).m())".to_string(),
        format!(
            "{object}method m(P p, int x) => x\nmethod m(P p, string x) => 0\nplot(p.m(input.int(3)))"
        ),
    ] {
        assert_eq!(inputs(&body, &lib), [None], "{body}");
    }
    assert_eq!(
        inputs("n = input.int(3)\nplot(n)", &[]),
        [Some("n".to_string())]
    );

    // The first argument has a known type and the second one does not.
    let calls = [
        "f(int(input.float(1.0, \"A\")), input.float(2.0, \"B\"))",
        "f(y = input.float(2.0, \"B\"), x = int(input.float(1.0, \"A\")))",
        "f(int(input.float(1.0, \"A\")), y = input.float(2.0, \"B\"))",
    ];
    for call in calls {
        let one = format!("f(int x, float y) => x * 10 + y\nplot({call})");
        let two = format!("f(int x, string y) => 0\n{one}");
        for body in [&one, &two] {
            let titles = ["A", "B"].map(|title| Some(title.to_string()));
            assert_eq!(inputs(body, &[]), titles, "{body}");
            let mut options = RunOptions::default();
            options.inputs.insert(1, InputValue::Float(9.0));
            assert_eq!(run_with(body, &[], &options)[0][2], Some(19.0), "{body}");
        }
    }

    // The first argument has a known type, and a function or a method asks for the input.
    let own = "g() => input.int(1, \"A\")\nmethod m(const int x) => input.int(x, \"A\")\n";
    for first in ["int(g())", "close > 0 ? int(g()) : 5", "int((1).m())"] {
        let one = format!(
            "{own}f(int x, simple float y) => x * 10 + y\nplot(f({first}, input.float(2.0, \"B\")))"
        );
        let by_type = format!("{one}\nf(int x, string y) => 0");
        let by_qualifier = format!("{one}\nf(int x, series float y) => 0");
        for body in [one, by_type, by_qualifier] {
            let titles = ["A", "B"].map(|title| Some(title.to_string()));
            assert_eq!(inputs(&body, &[]), titles, "{body}");
            let mut options = RunOptions::default();
            options.inputs.insert(1, InputValue::Float(7.0));
            assert_eq!(run_with(&body, &[], &options)[0][2], Some(17.0), "{body}");
        }
    }
}

#[test]
fn an_argument_without_an_answer_is_one_error() {
    let two = "f(int x) => 1\nf(string x) => 2\n";
    for (call, error) in [
        ("plot(f(na))", "cannot tell which overload of `f`"),
        (
            "plot(f(close > 0 ? na : na))",
            "cannot tell which overload of `f`",
        ),
        ("plot(f(missing()))", "E0202"),
        ("plot(f(ta.sma(close, 2)))", "no overload of `f`"),
        (
            "v() => label.delete(label.new(0, 0))\nplot(f(v()))",
            "E0212",
        ),
    ] {
        assert_error(&format!("{two}{call}"), error);
    }
    let tie = "g(float x, float y = 1.0) => x + y\ng(float x) => x\nplot(g(ta.sma(close, 2)))";
    assert_error(tie, "cannot tell which overload of `g`");
    let itself = "k() => 1\nf(int x) => f(k())\nf(string x) => 2\nplot(f(1))";
    assert_error(itself, "recursi");
}

// ===== Overloads that differ in a qualifier. =====

#[test]
fn the_closest_qualifier_that_takes_the_argument_wins() {
    let simple = "f(simple int x) => 1";
    let series = "f(series int x) => 2";
    for (first, second) in [(simple, series), (series, simple)] {
        for (argument, chosen) in [
            ("1", 1.0),
            ("(1 + 2)", 1.0),
            ("input.int(3)", 1.0),
            ("int(syminfo.pricescale)", 1.0),
            ("bar_index", 2.0),
            ("bar_index - bar_index", 2.0),
            ("math.round(close)", 2.0),
            ("na", 1.0),
        ] {
            let body = format!("{first}\n{second}\nplot(f({argument}))");
            assert_eq!(last(&body), [chosen], "{body}");
        }
    }
    let three = "f(const int x) => 1\nf(simple int x) => 2\nf(series int x) => 3\n\
        plot(f(1))\nplot(f(input.int(3)))\nplot(f(bar_index))\nplot(f(x = bar_index))";
    assert_eq!(last(three), [1.0, 2.0, 3.0, 3.0]);
    let colors = "f(const color x) => 1\nf(series color x) => 2\nplot(f(color.red))\nplot(f(#ff0000))\nplot(f(close > 1 ? color.red : color.blue))";
    assert_eq!(last(colors), [1.0, 1.0, 2.0]);
}

/// An unqualified typed parameter of an overload takes any argument, as `series` does.
#[test]
fn an_unqualified_parameter_compares_as_series() {
    let pair = "f(int x) => 1\nf(simple int x) => 2\nplot(f(3))\nplot(f(bar_index))";
    assert_eq!(last(pair), [2.0, 1.0]);
    assert_error(
        "f(int x) => 1\nf(series int x) => 2\nplot(f(3))",
        "`f` is already defined",
    );
    // Also where the body needs a simple value.
    assert_error(
        "f(int n) => ta.ema(close, n)\nf(series int n) => 0.0\nplot(f(3))",
        "`f` is already defined",
    );
    assert_error(
        "f(int n) => ta.ema(close, n)\nf(simple int n) => 0.0\nplot(f(bar_index))",
        "ta.ema",
    );
}

const PAIR: &str = "f(simple int x) => 1\nf(series int x) => 2\n";

/// The choice must not depend on where the variable is reassigned.
#[test]
fn a_reassigned_variable_counts_as_series() {
    for (body, chosen) in [
        ("n = 5\nplot(f(n))", 1.0),
        ("n = 5\nm = n\nplot(f(m + 1))", 1.0),
        ("var n = 5\nplot(f(n))", 1.0),
        ("n = input.int(5)\nplot(f(n))", 1.0),
        ("n = 1\nplot(f(n))\nn := bar_index", 2.0),
        ("n = 1\nn := bar_index\nplot(f(n))", 2.0),
        ("n = 1\nplot(f(n + 1))\nn := bar_index", 2.0),
        ("n = 1\nm = n\nplot(f(m))\nn := bar_index", 2.0),
        ("n = 1\nplot(f(n))\nif close > 11\n    n := 2", 2.0),
        ("n = 1\nplot(f(n))\nn += 1", 2.0),
        ("var n = 0\nplot(f(n))\nn += 1", 2.0),
        ("varip n = 0\nplot(f(n))\nn += 1", 2.0),
        ("n = 1\ng() => f(n)\nplot(g())\nn := bar_index", 2.0),
        (
            "g() =>\n    n = 1\n    a = f(n)\n    n := bar_index\n    a\nplot(g())",
            2.0,
        ),
        (
            "g() =>\n    n = 1\n    m = n\n    a = f(m + 1)\n    n := bar_index\n    a\nplot(g())",
            2.0,
        ),
        ("g() =>\n    n = 1\n    n := 2\n    n\nplot(f(g()))", 1.0),
        ("g(int x) => f(x)\nn = 1\nplot(g(n))\nn := bar_index", 2.0),
        ("g(int x) => f(x)\nplot(g(1))", 1.0),
        ("g(x) => f(x)\nplot(g(1))", 1.0),
        ("g(simple int x) => f(x)\nplot(g(1))", 1.0),
        ("g(series int x) => f(x)\nplot(g(1))", 2.0),
        (
            "[a, b] = ta.supertrend(1, 2)\nn = 1\n[c, d] = [n, 3]\nplot(f(c))\nn := bar_index",
            2.0,
        ),
        // An equal name in another scope is another variable.
        (
            "n = 1\ng() =>\n    n = 1\n    n := bar_index\n    n\nplot(f(n) + 0 * g())",
            1.0,
        ),
        // A keyword settles the qualifier.
        ("simple int n = 1\nplot(f(n))\nn := 2", 1.0),
        ("series int n = 1\nplot(f(n))", 2.0),
        ("const int n = 1\nplot(f(n))", 1.0),
    ] {
        let body = body.replace("[c, d] = [n, 3]", "t(x) => [x, 3]\n[c, d] = t(n)");
        assert_eq!(last(&format!("{PAIR}{body}")), [chosen], "{body}");
    }
}

#[test]
fn a_declared_type_does_not_change_the_qualifier() {
    for (body, chosen) in [
        ("n = 3\nplot(f(n))", 1.0),
        ("int m = 3\nplot(f(m))", 1.0),
        ("var int j = 1\nplot(f(j))", 1.0),
        ("int k = 1\nif close > 0\n    k := 2\nplot(f(k))", 2.0),
    ] {
        assert_eq!(last(&format!("{PAIR}{body}")), [chosen], "{body}");
    }
    let three = "f(const int x) => 1\nf(simple int x) => 2\nf(series int x) => 3\n\
        plot(f(3))\nplot(f(syminfo.pointvalue > 0 ? 1 : 2))\nplot(f(input.int(3)))\nplot(f(bar_index))";
    assert_eq!(last(three), [1.0, 2.0, 2.0, 3.0]);
}

/// A parameter without a qualifier has that of the argument of each call, and
/// so has a value that comes from one.
#[test]
fn a_parameter_without_a_qualifier_takes_that_of_each_argument() {
    for function in [
        "h(int n) => f(n)",
        "h(n) => f(n)",
        "h(int n = 3) => f(n)",
        "h(int n) => f(n + 1)",
        "h(int n) => f(x = n)",
        "h(int n) =>\n    k = n\n    f(k)",
        "h(int n) =>\n    k = 1\n    k := n\n    f(k)",
        "h(int n) =>\n    int k = n\n    k += 1\n    k := k * 2\n    m = k\n    f(m)",
        "k(n) => f(n)\nh(int n) => k(n)",
        "k(int n) => f(n)\nh(int n) => k(n)",
        "method h(int n) => f(n)",
    ] {
        for (first, second) in [("3", "bar_index"), ("bar_index", "3")] {
            let body = format!("{PAIR}{function}\nplot(h({first}))\nplot(h({second}))");
            let expected = if first == "3" { [1.0, 2.0] } else { [2.0, 1.0] };
            assert_eq!(last(&body), expected, "{body}");
        }
        let input = format!("{PAIR}{function}\nplot(h(input.int(3)))");
        assert_eq!(last(&input), [1.0], "{input}");
    }
    // A later `:=` still counts for an earlier call, and so does one in a block.
    for (body, chosen) in [
        ("h(int n) =>\n    k = 1\n    a = f(k)\n    k := n\n    a\nplot(h(bar_index))", 2.0),
        ("h(int n) =>\n    k = 1\n    k := 2\n    a = f(k)\n    k := n\n    a\nplot(h(bar_index))", 2.0),
        ("h(int n) =>\n    k = 1\n    k := n\n    if close > 0\n        k := 2\n    f(k)\nplot(h(3))", 2.0),
        ("h(int n) =>\n    var k = 1\n    k := n\n    f(k)\nplot(h(3))", 2.0),
        ("h(int n) => f(n)\nk = 1\nplot(h(k))\nk := 2", 2.0),
    ] {
        assert_eq!(last(&format!("{PAIR}{body}")), [chosen], "{body}");
    }
    // The choice between two methods follows the same rule.
    let methods = "type P\n    int a = 0\nmethod m(P p, simple int x) => 1\n\
        method m(P p, series int x) => 2\nh(P p, int n) => p.m(n)\nplot(h(P.new(), 1))\n\
        plot(h(P.new(), bar_index))\nmethod r(simple int t) => 1\nmethod r(series int t) => 2\n\
        k(int n) => n.r()\nplot(k(1))\nplot(k(bar_index))";
    assert_eq!(last(methods), [1.0, 2.0, 1.0, 2.0]);
    let lib = library(
        "export f(simple int x) => 1\nexport f(series int x) => 2\n\
         export h(int n) => f(n)\nexport method hm(int n) => f(n)",
    );
    let importer = "import me/Lib/1 as lib\nq = 1\nown(int n) => lib.f(n)\n\
        plot(lib.h(1))\nplot(lib.h(bar_index))\nplot(own(1))\nplot(own(bar_index))\n\
        plot(q.hm())\nplot(lib.hm(q))\nplot(bar_index.hm())";
    assert_eq!(
        last_with(importer, &lib),
        [1.0, 2.0, 1.0, 2.0, 1.0, 1.0, 2.0]
    );
}

/// The value that a function returns from such a parameter is series outside of
/// it, unless the function needs the parameter to be simple.
#[test]
fn a_returned_parameter_chooses_series() {
    for body in [
        "pass(int n) => n\nplot(f(pass(3)))",
        "pass(int n) => n\nm = pass(3)\nplot(f(m))",
        "pass(int n) => n\nh(int n) => f(n)\nplot(h(pass(3)))",
        "pass(int n) => [n, 1]\n[m, _] = pass(3)\nplot(f(m))",
        "type P\n    int a = 0\nmethod pass(P p, int n) => n\nplot(f(P.new().pass(3)))",
        "method pass(int n) => n\nq = 1\nplot(f(q.pass()))",
    ] {
        assert_eq!(last(&format!("{PAIR}{body}")), [2.0], "{body}");
    }
    let simple = "pass(int n) =>\n    ta.ema(close, n)\n    n\nplot(f(pass(3)))";
    assert_eq!(last(&format!("{PAIR}{simple}")), [1.0]);
    let lib = library("export pass(int n) => n\nexport method passed(int n) => n");
    let importer = format!(
        "import me/Lib/1 as lib\n{PAIR}q = 1\nplot(f(lib.pass(3)))\nplot(f(q.passed()))\nplot(f(q))"
    );
    assert_eq!(last_with(&importer, &lib), [2.0, 2.0, 1.0]);
}

/// A typed parameter cannot supply a const or an input argument, so it is at
/// least simple for the choice, also for a literal.
#[test]
fn a_typed_parameter_without_a_qualifier_is_at_least_simple() {
    let fixed = "f(const int x) => 1\nf(simple int x) => 2\n";
    let body = "h(int n) => f(n)\nplot(h(1))\nplot(h(input.int(3)))\nplot(f(1))";
    assert_eq!(last(&format!("{fixed}{body}")), [2.0, 2.0, 1.0]);
    let three = format!("{fixed}f(series int x) => 3\n");
    assert_eq!(last(&format!("{three}{body}")), [2.0, 2.0, 1.0]);
    let colors = "f(const color c) => 1\nf(series color c) => 2\nh(color c) => f(c)\n\
        plot(f(color.red))\nplot(h(color.red))";
    assert_eq!(last(colors), [1.0, 2.0]);
    assert_error(
        &format!("{fixed}h(int n) => f(n)\nplot(h(bar_index))"),
        "no overload of `f`",
    );
    // A variable that changes stays series in such a call.
    assert_error(
        &format!("{fixed}h(int n) => f(n)\nk = 1\nplot(h(k))\nk := 2"),
        "no overload of `f`",
    );
    let both = "f(const int a, int b) => 1\nf(int a, const int b) => 2\n\
        h(int n, int m) => f(n, m)\nplot(h(1, 1))";
    assert_error(both, "no overload of `f`");
    let two = "f(simple int a, simple int b) => 1\nf(simple int a, series int b) => 2\n\
        h(int n, int m) => f(n, m)\nplot(h(1, bar_index))\nplot(h(1, 1))";
    assert_eq!(last(two), [2.0, 1.0]);
    // The result of a function is series outside of it.
    assert_error(
        &format!("{fixed}pass(int n) => n\nplot(f(pass(3)))"),
        "no overload of `f`",
    );
}

/// Also a `:=` in code that never runs counts, on both sides of it.
#[test]
fn a_reassignment_that_never_runs_counts_too() {
    for body in [
        "const bool SHOW = false\nn = 1\nCALLS\nif SHOW\n    n := bar_index\nCALLS",
        "DEBUG = false\nvar n = 1\nCALLS\nif DEBUG\n    n += 1\nCALLS",
        "n = 1\nCALLS\nif false and close > 1\n    n := 2\nCALLS",
        "n = 1\nCALLS\nif true\n    1\nelse\n    n := 2\nCALLS",
        "n = 1\nCALLS\nif false\n    for i = 0 to 1\n        if close > 1\n            n := i\nCALLS",
        "n = 1\nCALLS\nwhile false\n    n := 2\nCALLS",
        "n = 1\nCALLS\nswitch 1\n    2 => n := 2\n    => 0\nCALLS",
        "n = 1\nCALLS\nswitch\n    true => 0\n    close > 1 => n := 2\n    => 0\nCALLS",
    ] {
        let calls = "plot(f(n))\nplot(f(n + 1))";
        let global = format!("{PAIR}{}", body.replace("CALLS", calls));
        assert_eq!(last(&global), [2.0; 4], "{global}");
        let mut local = format!("    {}", body.replace('\n', "\n    "));
        for name in ["a", "b"] {
            local = local.replacen("CALLS", &format!("{name} = f(n)"), 1);
        }
        let local = format!("{PAIR}g() =>\n{local}\n    a * 10 + b\nplot(g())");
        assert_eq!(last(&local), [22.0], "{local}");
    }
    // Another variable of the same name.
    let other = format!("{PAIR}n = 1\nif false\n    n = 2\n    n := 3\nplot(f(n))");
    assert_eq!(last(&other), [1.0]);
}

#[test]
fn a_persistent_variable_of_a_function_chooses_series() {
    for body in [
        "    a = f(n)\n    n += 1\n    a",
        "    a = f(n)\n    if close > 11\n        n += 1\n    a",
        "    m = n\n    a = f(m)\n    n += 1\n    a",
        "    a = f(n + 1)\n    n += 1\n    a",
    ] {
        let body = format!("{PAIR}g() =>\n    var n = 0\n{body}\nplot(g())");
        assert_eq!(last(&body), [2.0], "{body}");
    }
    let kept = format!("{PAIR}g() =>\n    var n = 0\n    f(n)\nplot(g())");
    assert_eq!(last(&kept), [1.0]);
}

#[test]
fn a_variable_that_a_loop_changes_chooses_series_on_every_pass() {
    let body =
        format!("{PAIR}n = 1\nz = 0\nfor i = 0 to 2\n    z += f(n)\n    n := n + 1\nplot(z)");
    assert_eq!(last(&body), [6.0]);
    let counter = format!("{PAIR}z = 0\nfor i = 0 to 2\n    z += f(i)\nplot(z)");
    assert_eq!(last(&counter), [6.0]);
    let fixed = format!("{PAIR}n = 1\nz = 0\nfor i = 0 to 2\n    z += f(n)\nplot(z)");
    assert_eq!(last(&fixed), [3.0]);
}

#[test]
fn an_argument_that_no_qualifier_takes_is_an_error() {
    let fixed = "f(const int x) => 1\nf(simple int x) => 2\n";
    assert_error(&format!("{fixed}plot(f(bar_index))"), "no overload of `f`");
    assert_error(
        &format!("{fixed}n = 1\nplot(f(n))\nn := 2"),
        "no overload of `f`",
    );
    let undecided = "f(close > 0 ? na : na)";
    assert_error(
        &format!("{PAIR}plot({undecided})"),
        "cannot tell which overload",
    );
}

#[test]
fn every_argument_must_agree_on_the_closest_overload() {
    let crossed = "f(simple int a, series int b) => 1\nf(series int a, simple int b) => 2\n";
    assert_eq!(
        last(&format!(
            "{crossed}plot(f(1, bar_index))\nplot(f(bar_index, 1))"
        )),
        [1.0, 2.0]
    );
    assert_error(
        &format!("{crossed}plot(f(1, 1))"),
        "cannot tell which overload",
    );
    assert_error(
        &format!("{crossed}plot(f(bar_index, bar_index))"),
        "no overload of `f`",
    );
}

#[test]
fn the_type_decides_before_the_qualifier() {
    let second = "f(simple int a, string b) => 1\nf(series int a, int b) => 2\nplot(f(5, 3))";
    assert_eq!(last(second), [2.0]);
    let three = "f(simple int x) => 1\nf(series int x) => 2\nf(float x) => 3\n\
        plot(f(bar_index))\nplot(f(close))\nplot(f(ta.sma(close, 2)))\nplot(f(4))";
    assert_eq!(last(three), [2.0, 3.0, 3.0, 1.0]);
    // The type of the second argument is not known when the first one ties.
    let later = "g() => \"a\"\nf(simple int a, int b) => 1\nf(series int a, int b) => 2\n\
        f(float a, string b) => 3\nplot(f(bar_index, g()))";
    assert_eq!(last(later), [3.0]);
    // It does not fall back to a wider type.
    let fallback = "f(simple int x) => 1\nf(series float x) => 2\nplot(f(bar_index))";
    assert_error(fallback, "E0206");
    // Nor to a parameter without a type, which matches less closely.
    let untyped = "f(simple int x) => 1\nf(x) => 2\n";
    assert_eq!(
        last(&format!("{untyped}plot(f(1))\nplot(f(close))")),
        [1.0, 2.0]
    );
    assert_error(&format!("{untyped}plot(f(bar_index))"), "E0206");
}

#[test]
fn methods_and_library_functions_choose_by_qualifier() {
    let object = "type P\n    int a = 0\np = P.new()\n\
        method m(P p, simple int x) => 1\nmethod m(P p, series int x) => 2\n\
        plot(p.m(1))\nplot(p.m(bar_index))\nplot(m(p, input.int(3)))\nplot(m(p, bar_index))";
    assert_eq!(last(object), [1.0, 2.0, 1.0, 2.0]);
    let receiver =
        "method m(simple int s) => 1\nmethod m(series int s) => 2\nk = 5\nv = bar_index\n\
        plot(k.m())\nplot(v.m())\nplot(m(k))\nplot(m(v))\nplot(m(5))\nplot(m(bar_index))";
    assert_eq!(last(receiver), [1.0, 2.0, 1.0, 2.0, 1.0, 2.0]);
    let lib = library(
        "export f(simple int x) => 1\nexport f(series int x) => 2\n\
         export method m(simple int s) => 1\nexport method m(series int s) => 2\n\
         export g(int x) => f(x)",
    );
    let importer = "import me/Lib/1 as lib\nk = 5\nv = bar_index\nn = 1\n\
        plot(lib.f(1))\nplot(lib.f(bar_index))\nplot(k.m())\nplot(v.m())\nplot(lib.m(k))\nplot(lib.m(v))\n\
        plot(lib.f(n))\nplot(lib.g(n))\nplot(lib.g(1))\nn := bar_index";
    assert_eq!(
        last_with(importer, &lib),
        [1.0, 2.0, 1.0, 2.0, 1.0, 2.0, 2.0, 2.0, 1.0]
    );
}

/// The body of a method chooses like that of a function with the same parameter.
#[test]
fn a_method_receiver_passes_on_its_written_qualifier() {
    let three = "f(const int x) => 1\nf(simple int x) => 2\nf(series int x) => 3\n";
    for (written, reassigned, chosen) in [
        ("const", false, 1.0),
        ("simple", false, 2.0),
        ("series", false, 3.0),
        ("simple", true, 2.0),
        ("series", true, 3.0),
    ] {
        for body in ["f(t)", "f(t + 1)", "\n    m = t\n    f(m)"] {
            let end = if reassigned { "\nq := 2" } else { "" };
            let script = format!(
                "{three}method g({written} int t) => {body}\nh({written} int t) => {body}\n\
                 q = 1\nplot(q.g())\nplot(g(q))\nplot(h(q)){end}"
            );
            assert_eq!(last(&script), [chosen; 3], "{script}");
            if written == "const" {
                continue; // An exported method cannot have such a receiver.
            }
            let lib = library(&format!(
                "{three}export method g({written} int t) => {body}"
            ));
            let importer =
                format!("import me/Lib/1 as lib\nq = 1\nplot(q.g())\nplot(lib.g(q)){end}");
            assert_eq!(last_with(&importer, &lib), [chosen; 2], "{script}");
        }
    }
    let result = format!("{three}method g(series int t) => t\nq = 1\nplot(f(q.g()))");
    assert_eq!(last(&result), [3.0]);
    // Without a keyword, the receiver is at least simple, like any parameter.
    let plain =
        format!("{three}method g(int t) => f(t)\nq = 1\nv = bar_index\nplot(q.g())\nplot(v.g())");
    assert_eq!(last(&plain), [2.0, 3.0]);
    // A single method checks its receiver against the keyword.
    let single = "method e(series int n) => ta.sma(close, n)\nmethod g(simple int t) => t + 1\n\
        v = bar_index\nw = bar_index + 1\nplot((1).e())\nplot(w.e())\nplot((1).g())";
    assert_eq!(last(single), [14.0, 12.0, 2.0]);
    assert_error(&format!("{single}\nplot(v.g())"), "E0206");
}

/// The advice in the message leads to a call that compiles.
#[test]
fn a_tie_has_its_own_advice() {
    let label = |body: &str| {
        let out = compile(&script(body), CompileOptions::default());
        let error = out.diagnostics.iter().find(|d| d.is_error()).unwrap();
        assert_eq!(error.code.as_deref(), Some("E0224"), "{body}");
        format!("{error:?}")
    };
    let crossed = "f(simple int a, series int b) => 1\nf(series int a, simple int b) => 2\n";
    let typed = label(&format!("{crossed}int x = 1\nplot(f(x, 1))"));
    assert!(typed.contains("`series` variable first"), "{typed}");
    let advice = format!("{crossed}series int x = 1\nplot(f(x, 1))\nplot(f(1, x))");
    assert_eq!(last(&advice), [2.0, 1.0]);

    let same = "g(float x, float y = 1.0) => 1\ng(float x) => 2\n";
    let typed = label(&format!("{same}float v = close\nplot(g(v))"));
    assert!(typed.contains("only one of them takes"), "{typed}");
    assert_eq!(last(&format!("{same}plot(g(close, 1.0))")), [1.0]);

    let untyped = label("f(int x) => 1\nf(string x) => 2\nplot(f(na))");
    assert!(untyped.contains("an explicit type"), "{untyped}");
}

#[test]
fn some_qualifiers_do_not_make_another_overload() {
    let defined = "`f` is already defined";
    let e = "enum E\n    a\n";
    let p = "type P\n    int a\n";
    for body in [
        "f(int x, simple int y = 1) => 1\nf(int x, series int y = 1) => 2".to_string(),
        "f(simple array<int> x) => 1\nf(series array<int> x) => 2".to_string(),
        format!("{e}f(simple E x) => 1\nf(series E x) => 2"),
        format!("{p}f(simple P x) => 1\nf(series P x) => 2"),
        "f(simple int x) => 1\nf(simple int y) => 2".to_string(),
    ] {
        assert_error(&format!("{body}\nplot(close)"), defined);
        // A library's signatures follow the same rule.
        let exported = library(&body.replace("\nf(", "\nexport f("));
        assert_library_error("import me/Lib/1 as lib\nplot(close)", &exported, defined);
    }
    assert_error(
        "f(int x, int y) => 1\nf(int x, int y = 5) => 2\nplot(close)",
        defined,
    );
    // One of the two parameters has a default, so only the other counts.
    assert_error(
        "f(int x, simple int y) => 1\nf(int x, series int y = 1) => 2\nplot(close)",
        defined,
    );
}

/// Overloads that differ only in optional parameters are accepted as before.
#[test]
fn overloads_that_differ_in_an_optional_parameter_still_compile() {
    let body = "f(int x, int y = 1) => 1\nf(int x, float z = 1.0) => 2\nplot(f(1, 2.5))";
    assert_eq!(last(body), [2.0]);
    assert!(compile(&script(body), CompileOptions::default()).success);
}

// ===== An `int` receiver, and a built-in value as the receiver. =====

#[test]
fn a_calculated_argument_chooses_between_an_int_and_a_float_method() {
    let methods = "method k(int x, int y) => 1\nmethod k(float x, float y) => 2\n\
        method q(int x, string s) => 1\nmethod q(float x, float y) => 2\n\
        method r(int x, simple int y) => 1\nmethod r(int x, series int y) => 2\n\
        method r(float x, float y) => 3\n\
        g() => 2.5\nh() => 2\nword() => \"a\"\nn = 5\n";
    for (call, chosen) in [
        ("k(n, ta.sma(close, 1))", 2.0),
        ("k(n, math.round(close))", 1.0),
        ("n.k(math.round(close))", 1.0),
        ("k(n, y = g())", 2.0),
        ("k(bar_index, g())", 2.0),
        ("k(bar_index, h())", 1.0),
        ("k(n + 1, g())", 2.0),
        ("k(3, h())", 1.0),
        ("q(n, g())", 2.0),
        ("q(n, word())", 1.0),
        ("r(n, g())", 3.0),
        ("r(n, math.round(close))", 2.0),
        ("r(n, 2)", 1.0),
    ] {
        assert_eq!(last(&format!("{methods}plot({call})")), [chosen], "{call}");
    }
    // Also between two namespaces, and each argument still runs once.
    let libs = library("export method k(int x, int y) => 1");
    let body = "import me/Lib/1 as lib\nmethod k(float x, float y) => x * 10 + y\n\
        xs = array.from(1.0, 2.0)\nn = 5\nplot(k(n, xs.pop()))\nplot(xs.size())\nplot(k(n, xs.size()))";
    assert_eq!(last_with(body, &libs), [52.0, 1.0, 1.0]);
}

#[test]
fn an_input_in_a_call_on_an_int_receiver_keeps_its_number() {
    let body = "method k(int x, int y, float z) => x + y + z\n\
        method k(float x, int y, int z) => 0.0\nn = 5\n\
        plot(n.k(int(input.int(3)), input.float(0.5)))";
    let options = RunOptions {
        inputs: [(0, InputValue::Int(7))].into_iter().collect(),
        ..RunOptions::default()
    };
    assert_eq!(run_with(body, &[], &options)[0][2], Some(12.5));
}

#[test]
fn a_built_in_receiver_chooses_by_its_qualifier() {
    let methods = "method m(simple float x) => 1\nmethod m(series float x) => 2\n\
        method m(float x, int k) => 3\n";
    for (call, chosen) in [
        ("close.m()", 2.0),
        ("ta.tr.m()", 2.0),
        ("math.pi.m()", 1.0),
        ("syminfo.mintick.m()", 1.0),
        ("m(close)", 2.0),
        ("m(1.5)", 1.0),
        ("close.m(2)", 3.0),
        // An `int` receiver of the `float` methods has its own qualifier.
        ("m(bar_index)", 2.0),
        ("m(4)", 1.0),
    ] {
        assert_eq!(last(&format!("{methods}plot({call})")), [chosen], "{call}");
    }
}
