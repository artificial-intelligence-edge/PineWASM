//! The compiler checks the names in a function or method that no call reaches.
//!
//! A call expands a function and reads its body with the types of the
//! arguments. A body that no call reaches is read once for its names alone:
//! what it reassigns, the global-only calls in it, the names it uses, and
//! recursion. The [manual](https://www.tradingview.com/pine-script-docs/language/user-defined-functions/)
//! gives these limits as properties of the function body.
//!
//! In the scripts here `«` and `»` mark where an error belongs; the compiler
//! does not see them.

use pinewasm_compiler::{
    compile, compile_and_run, compile_with_libraries, CompileOptions, Diagnostic, MarketData,
    RunOptions,
};
use std::time::{Duration, Instant};

/// Where an error is: the source, the first byte and the byte after the last.
type Place = (u32, u32, u32);
/// The code, the message and the place of an error.
type Reported = (String, String, Place);

/// `text` without its marks, and the places they mark, by their start.
fn marked(source: u32, text: &str) -> (String, Vec<Place>) {
    let (mut plain, mut open, mut places) = (String::new(), Vec::new(), Vec::new());
    for c in text.chars() {
        match c {
            '«' => {
                open.push(places.len());
                places.push((source, plain.len() as u32, 0));
            }
            '»' => places[open.pop().expect("an open mark")].2 = plain.len() as u32,
            c => plain.push(c),
        }
    }
    assert!(open.is_empty(), "{text}");
    (plain, places)
}

fn errors(diagnostics: &[Diagnostic]) -> Vec<Reported> {
    let errors = diagnostics.iter().filter(|d| d.is_error());
    errors
        .map(|d| {
            let at = d.labels[0].span;
            let code = d.code.clone().expect("an error has a code");
            (code, d.message.clone(), (at.source.0, at.start, at.end))
        })
        .collect()
}

fn script(body: &str) -> String {
    format!("//@version=6\nindicator(\"t\")\n{body}\n")
}

fn diagnostics(body: &str) -> Vec<Diagnostic> {
    compile(&script(body), CompileOptions::default()).diagnostics
}

fn at_places(expected: &[(&str, &str)], places: &[Place], case: &str) -> Vec<Reported> {
    assert_eq!(expected.len(), places.len(), "{case}");
    let expected = expected.iter().zip(places);
    expected
        .map(|((code, message), place)| (code.to_string(), message.to_string(), *place))
        .collect()
}

/// `definitions` give exactly the `expected` errors, one at each mark, when
/// nothing calls the functions in them.
#[track_caller]
fn refused(definitions: &str, expected: &[(&str, &str)]) {
    let (plain, _) = marked(0, definitions);
    let (_, places) = marked(0, &script(definitions));
    let expected = at_places(expected, &places, definitions);
    let found = diagnostics(&format!("{plain}\nplot(close)"));
    assert_eq!(errors(&found), expected, "{definitions}");
}

/// [`refused`], and the statement `call` gives the same errors and no others.
#[track_caller]
fn refused_like_called(definitions: &str, call: &str, expected: &[(&str, &str)]) {
    refused(definitions, expected);
    let (plain, _) = marked(0, definitions);
    let uncalled = diagnostics(&format!("{plain}\nplot(close)"));
    let called = diagnostics(&format!("{plain}\n{call}\nplot(close)"));
    assert_eq!(errors(&called), errors(&uncalled), "{definitions}\n{call}");
    let details = |found: &[Diagnostic]| -> Vec<(String, Vec<String>)> {
        let errors = found.iter().filter(|d| d.is_error());
        errors
            .map(|d| (d.labels[0].message.clone(), d.notes.clone()))
            .collect()
    };
    assert_eq!(
        details(&called),
        details(&uncalled),
        "{definitions}\n{call}"
    );
}

/// Nothing is reported for `definitions` when no call reaches them.
#[track_caller]
fn silent(definitions: &str) {
    let found = diagnostics(&format!("{definitions}\nplot(close)"));
    assert_eq!(found, [], "{definitions}");
}

const PARAMETER_A: (&str, &str) = ("E0217", "cannot reassign function parameter `a`");
const PARAMETER_P: (&str, &str) = ("E0217", "cannot reassign function parameter `p`");
const GLOBAL_G: (&str, &str) = (
    "E0217",
    "cannot reassign global variable `g` inside a function",
);
const NOSUCH: (&str, &str) = ("E0201", "unknown identifier `nosuch`");

#[test]
fn a_parameter_reassigned_in_an_uncalled_function_is_an_error() {
    refused_like_called("f(int a) =>\n    «a» := 1\n    a", "f(1)", &[PARAMETER_A]);
    for op in [":=", "+=", "-=", "*=", "/=", "%="] {
        let body = format!("f(a) =>\n    «a» {op} 1\n    a");
        refused_like_called(&body, "f(1.5)", &[PARAMETER_A]);
    }
    refused_like_called(
        "method m(int p) =>\n    «p» := 1\n    p",
        "m(1)",
        &[PARAMETER_P],
    );
    // A shadowing local belongs to its own block.
    refused_like_called(
        "f(a) =>\n    if true\n        a = 2\n        a := 3\n    «a» := 1\n    a",
        "f(1)",
        &[PARAMETER_A],
    );
}

#[test]
fn a_global_reassigned_in_an_uncalled_function_is_an_error() {
    for body in [
        "«g» := 1",
        "«g» += 1",
        "if close > 1\n        «g» := 1",
        "if close > 1\n        1\n    else\n        «g» := 1",
        "for i = 0 to 1\n        «g» := 1",
        "for i in array.from(1)\n        «g» := 1",
        "while false\n        «g» := 1",
        "switch\n        close > 1 => «g» := 1",
        "once\n        «g» := 1",
        "x = if close > 1\n        «g» := 1\n        1\n    else\n        2",
        "x = switch\n        close > 1 =>\n            «g» := 1\n            1\n        => 2",
    ] {
        let definition = format!("var g = 0\nf() =>\n    {body}\n    1");
        refused_like_called(&definition, "f()", &[GLOBAL_G]);
    }
    // A tuple declares globals too.
    refused_like_called(
        "[g, h] = ta.supertrend(3, 10)\nf() =>\n    «g» := h\n    1",
        "f()",
        &[GLOBAL_G],
    );
}

#[test]
fn a_global_below_the_function_is_named_in_the_note() {
    let found = diagnostics("f() =>\n    g := 1\n    1\ng = 0\nplot(g)");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].message, GLOBAL_G.1);
    let note = "the global `g` is declared below this function; a function can read only the globals declared above its definition";
    assert_eq!(found[0].notes, [note]);
    refused_like_called("f() =>\n    «g» := 1\n    1\ng = 0", "f()", &[GLOBAL_G]);
    let unknown = ("E0201", "unknown identifier `g`");
    refused_like_called("f() => «g» + 1\ng = 0", "f()", &[unknown]);
    // A built-in of that name is what the body reads.
    let found = diagnostics("f() => close + 1\nclose = 5\nplot(close)");
    assert!(errors(&found).is_empty(), "{found:?}");
}

#[test]
fn other_targets_that_cannot_be_assigned_are_errors() {
    let undeclared = (
        "E0217",
        "cannot reassign undeclared variable `g`; declare it first with `=`",
    );
    for (body, expected) in [
        ("«g» := 1", vec![undeclared]),
        (
            "«close» := 1",
            vec![("E0217", "cannot reassign built-in series `close`")],
        ),
        (
            "«plot» := 1",
            vec![(
                "E0217",
                "cannot reassign `plot`: it is a built-in function, not a variable",
            )],
        ),
        (
            "«_» := 1",
            vec![(
                "E0217",
                "cannot reassign `_`: a variable named `_` is unused by definition",
            )],
        ),
        (
            "for i = 0 to 3\n        «i» := 2",
            vec![("E0217", "cannot reassign the loop counter `i`")],
        ),
        (
            "const int k = 1\n    «k» := 2",
            vec![("E0217", "cannot reassign const variable `k`")],
        ),
        (
            "«zz.v» := 2",
            vec![(
                "E0217",
                "cannot reassign undeclared variable `zz.v`; declare it first with `=`",
            )],
        ),
    ] {
        refused_like_called(&format!("f() =>\n    {body}\n    1"), "f()", &expected);
    }
    // `g += 1` reads `g` first. The parser gives both errors the place of the target.
    refused_like_called(
        "f() =>\n    ««g»» += 1\n    1",
        "f()",
        &[("E0201", "unknown identifier `g`"), undeclared],
    );
    // The counter lives in the scope of the body, where `=` cannot declare it again.
    refused(
        "f() =>\n    for i = 0 to 2\n        i = 5\n        «i» := 6\n    1",
        &[("E0217", "cannot reassign the loop counter `i`")],
    );
}

#[test]
fn legal_writes_in_an_uncalled_function_stay_legal() {
    for body in [
        // A local in place of a global or a parameter.
        "g = 0\nf() =>\n    g = 1\n    g := 2\n    g",
        "f(a) =>\n    a = 3\n    a := 4\n    a",
        "f(a) =>\n    if close > 1\n        a = 3\n        a := 4\n    a",
        "f() =>\n    [x, y] = [1, 2]\n    x := y\n    x",
        "f() =>\n    var x = 1\n    x := x + 1\n    x",
        "f() =>\n    x = 0\n    for i = 0 to 3\n        x += i\n    x",
        // What `for ... in` declares is no counter.
        "f(array<int> a) =>\n    for [i, v] in a\n        v := 5\n        i := 4\n    1",
        // Contents, not the variable.
        "type P\n    int v\nf(P p) =>\n    p.v := 2\n    p.v",
        "f(p) =>\n    p.v := 2\n    p.v.w := 3\n    1",
        "type P\n    int v\nvar g = P.new(1)\nf() =>\n    g.v := 3\n    g.v",
        "f(array<float> a) =>\n    a.push(1.0)\n    array.push(a, 1.0)\n    a.size()",
    ] {
        silent(body);
    }
}

#[test]
fn a_global_only_call_in_an_uncalled_function_is_an_error() {
    for call in [
        "plot(close)",
        "hline(1)",
        "fill(a, b)",
        "bgcolor(color.red)",
        "barcolor(color.red)",
        "plotshape(true)",
        "plotchar(true)",
        "plotarrow(close)",
        "plotbar(open, high, low, close)",
        "plotcandle(open, high, low, close)",
        "alertcondition(true, 't', 'm')",
    ] {
        let name = call.split('(').next().unwrap();
        let message = format!("Cannot use \"{name}\" in local scope");
        let expected = [("E0254", message.as_str())];
        for body in [
            format!("«{call}»\n    1"),
            format!("«{call}»"),
            format!("x = «{call}»\n    1"),
            format!("if close > 1\n        «{call}»\n    1"),
            format!("na(«{call}»)"),
            format!("close > 1 ? «{call}» : na"),
        ] {
            refused(&format!("f(a, b) =>\n    {body}"), &expected);
        }
        let body = format!("f(a, b) =>\n    «{call}»\n    1");
        refused_like_called(&body, "f(1, 2)", &expected);
        refused(
            &format!("method m(int a, int b) =>\n    «{call}»\n    1"),
            &expected,
        );
    }
    // The arguments have names too.
    refused_like_called(
        "f() =>\n    «plot(«nosuch»)»\n    1",
        "f()",
        &[("E0254", "Cannot use \"plot\" in local scope"), NOSUCH],
    );
}

#[test]
fn a_declaration_call_in_an_uncalled_function_is_an_error() {
    let indicator = (
        "E0214",
        "`indicator(...)` must appear at the top level of the script",
    );
    refused_like_called(
        "f() =>\n    «indicator(nosuch)»\n    1",
        "f()",
        &[indicator],
    );
    // A value was asked for, so a call reports `E0212` here.
    refused("f() =>\n    x = «indicator('x')»\n    1", &[indicator]);
    for name in ["strategy", "library"] {
        let message = format!("unknown function `{name}`");
        refused_like_called(
            &format!("f() =>\n    «{name}»('x')\n    1"),
            "f()",
            &[("E0202", &message)],
        );
    }
}

#[test]
fn a_user_name_like_a_global_only_call_is_fine() {
    silent("f(plot) => plot + 1");
    silent("type P\n    int v\nmethod plot(P p) => p.v\ng(P p) => p.plot()");
}

#[test]
fn an_unknown_value_in_an_uncalled_function_is_an_error() {
    for body in [
        "«nosuch» + 1",
        "close[«nosuch»]",
        "ta.sma(source = close, length = «nosuch»)",
        "false ? «nosuch» : 1",
        "(-«nosuch»)",
        "[1, «nosuch»]",
        "x = «nosuch»\n    x",
        "[x, y] = «nosuch»\n    x",
        "if «nosuch»\n        1",
        "if true\n        1\n    else if «nosuch»\n        2",
        "while «nosuch»\n        1",
        "for i = 0 to 1 by «nosuch»\n        1",
        "for i in «nosuch»\n        1",
        "once «nosuch»\n        1",
        "switch «nosuch»\n        1 => 2",
        "switch close\n        «nosuch» => 2",
        "f1(«nosuch»)",
        "array.new<P>(«nosuch»)",
        "array.from(1).get(«nosuch»)",
        "(array.from(«nosuch»)).size()",
    ] {
        let types = "type P\n    int v\nf1(x) => x\n";
        refused(&format!("{types}f() =>\n    {body}"), &[NOSUCH]);
    }
    refused_like_called("f() => «nosuch» + «nosuch»", "f()", &[NOSUCH, NOSUCH]);
    for (body, name) in [
        ("«color.nope»", "color.nope"),
        ("«clos» + 1", "clos"),
        ("x = «x» + 1\n    x", "x"),
        ("if true\n        b = 1\n    «b»", "b"),
        ("for i = «i» to 3\n        1\n    1", "i"),
        ("for i = 0 to 3\n        1\n    «i»", "i"),
        ("«line.nope»", "line.nope"),
        ("«P»", "P"),
    ] {
        let message = format!("unknown identifier `{name}`");
        let definitions = format!("type P\n    int v\nf() =>\n    {body}");
        refused_like_called(&definitions, "f()", &[("E0201", &message)]);
    }
    refused_like_called(
        "f(_) =>\n    _ = 1\n    «_»",
        "f(1)",
        &[("E0201", "a variable named `_` cannot be read")],
    );
    let found = diagnostics("f() => clos + 1\nplot(close)");
    assert_eq!(found[0].notes, ["did you mean `close`?"]);
}

#[test]
fn an_unknown_function_in_an_uncalled_function_is_an_error() {
    for name in [
        "nope",
        "ta.nope",
        "Foo.new",
        "input.integer",
        "time.nope",
        "alert.nope",
        // No method has the name `m`.
        "close.m",
        "ta.tr.m",
        "math.pi.m",
        "syminfo.tickerid.contains",
        "close.push",
        "f0.m",
        "color.red.m",
    ] {
        let message = format!("unknown function `{name}`");
        let body = format!("f0() => 1\nf() => «{name}»(1)");
        refused_like_called(&body, "f()", &[("E0202", &message)]);
    }
    // A list of drawings is a receiver of its own type.
    refused_like_called(
        "f() => «line.all.m»(1)",
        "f()",
        &[("E0237", "type `array<line>` has no method `m`")],
    );
    // An import with the name of the namespace does not hide the list.
    let source = library("export m(int x) => x");
    let main = "import P/L1/1 as line\nf() => line.all.m(1)\ng() => line.all.size()\nplot(close)";
    let found = errors(&linked(main, &[&source]));
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].0, "E0237");
    refused_like_called(
        "f() => «nope»(«nosuch»)",
        "f()",
        &[("E0202", "unknown function `nope`"), NOSUCH],
    );
    let below = "f() => «g»(1)\ng = 0";
    refused_like_called(below, "f()", &[("E0202", "unknown function `g`")]);
}

#[test]
fn an_unknown_member_of_a_known_name_is_an_error() {
    let types = "enum E\n    a\ntype P\n    int v\n";
    for (body, code, message) in [
        ("«E.b»", "E0239", "enum `E` has no member `b`"),
        ("«E.b.m»(1)", "E0239", "enum `E` has no member `b`"),
        (
            "«label.set_txt»(1, 2)",
            "E0238",
            "`label` has no member `set_txt`",
        ),
        (
            "«chart.point.nope»(1)",
            "E0238",
            "`chart.point` has no member `nope`",
        ),
        ("«table.nope»(1)", "E0238", "`table` has no member `nope`"),
        ("«P.nope»(1)", "E0237", "type `P` has no method `nope`"),
        (
            "«footprint.nope»(1)",
            "E0237",
            "type `footprint` has no method `nope`",
        ),
    ] {
        let body = format!("{types}f() =>\n    {body}\n    1");
        refused_like_called(&body, "f()", &[(code, message)]);
    }
}

#[test]
fn what_depends_on_a_type_is_left_to_a_call() {
    let shared = "enum E\n    a\ntype P\n    int v\nmethod m(P p) => p.v\nh(int x) => x\n";
    for body in [
        "p.x",
        "p.x.y",
        "p.nope()",
        "p.x.nope(1)",
        "h(1).nope()",
        "h(1).x",
        "m(p)",
        "E.a.m()",
        "E.a",
        "P.new().v",
        "P.copy(p)",
        "array.new<P>()",
        "array.new<Nope>()",
        "map.new<string, P>()",
        "array.new_line()",
        "line.new(p, p)",
        "chart.point.now(close)",
        "footprint.delta(p)",
        "footprint.get_row_by_price(p, 1)",
        "volume_row.delta(p)",
        "request.footprint(1)",
        "int(p)",
        "line(na)",
        "ta.tr + ta.obv + ta.vwap",
        "line.all",
        "h + 1",
        "h('a', 2, 3)",
        "below(p)",
        "close(1)",
        "strategy.equity",
        "p(1)",
        "max_bars_back(close, 5)",
        "x = for i = 0 to 1\n        i\n    x",
    ] {
        silent(&format!(
            "{shared}f(p) =>\n    {body}\nbelow(x) => x\nvar g = 0"
        ));
    }
    silent("f() =>\n    int z = 'a'\n    Nope y = na\n    1");
    // A name in a default is read by a call that omits the argument.
    silent("f(int a = nosuch) => a");
}

#[test]
fn recursion_among_uncalled_functions_is_an_error() {
    let recursive = |name: &str| format!("function `{name}` is recursive");
    let (f, a) = (recursive("f"), recursive("a"));
    refused_like_called("f(x) => «f(x)»", "f(1)", &[("E0224", &f)]);
    refused_like_called(
        "f(x) => «f(x)» + «f(x)»",
        "f(1)",
        &[("E0224", f.as_str()); 2],
    );
    refused_like_called("a(x) => b(x)\nb(x) => «a(x)»", "a(1)", &[("E0224", &a)]);
    refused(
        "a(x) => b(x)\nb(x) => «a(x)»\nc(x) => a(x)",
        &[("E0224", &a)],
    );
    refused_like_called(
        "a(x) => b(x)\nb(x) => c(x)\nc(x) => «a(x)»",
        "a(1)",
        &[("E0224", &a)],
    );
    // One of the functions is called, so the call reports the cycle.
    let called = "a(x) => b(x)\nb(x) => «a(x)»\nc(x) => a(x)\nplot(a(1))";
    refused(called, &[("E0224", &a)]);
    // A second path to a function is no cycle.
    silent("a(x) => b(x) + c(x)\nb(x) => d(x)\nc(x) => d(x)\nd(x) => x");
    // Which overload this means needs types; it is the other one here.
    silent("f(int a) => a\nf(int a, int b) => f(a) + b");
}

#[test]
fn recursion_through_methods_is_an_error() {
    let types = "type P\n    int v\n";
    for (definitions, call, name) in [
        ("method m(P p) => «p.m()»", "P.new(1).m()", "P.m"),
        ("method m(P p) => «m(p)»", "P.new(1).m()", "P.m"),
        (
            "method a(P p) => p.b()\nmethod b(P p) => «p.a()»",
            "P.new(1).a()",
            "P.a",
        ),
        (
            "f(P p) => p.m()\nmethod m(P p) => «f(p)»",
            "f(P.new(1))",
            "f",
        ),
    ] {
        let definitions = format!("{types}{definitions}");
        let message = format!("function `{name}` is recursive");
        refused_like_called(&definitions, call, &[("E0224", &message)]);
    }
    for definitions in [
        // The name is another variable here.
        "method m(P p) =>\n    p = 1\n    p.m()",
        // A method of another type, and one that is a built-in.
        "type Q\n    P p\nmethod m(P p) => p.v\nmethod m(Q q) => q.p.m()",
        "method last2(array<float> a) => a.last()",
        "method m(P p) => p.v\nmethod m(P p, int x) => p.m() + x",
    ] {
        silent(&format!("{types}{definitions}"));
    }
}

/// In the function form an `int` receiver calls a `float` method where no `int` one
/// takes the call. With both, names alone do not show which one is meant. The dot form
/// calls an `int` method only.
#[test]
fn recursion_through_a_widened_receiver_is_an_error() {
    refused_like_called(
        "f(int n) => half(n)\nmethod half(float x) => «f(int(x))»",
        "f(1)",
        &[("E0224", "function `f` is recursive")],
    );
    silent("f(int n) => n.half()\nmethod half(float x) => f(int(x))");
    let both = "method sc(int x, int y) => x * y + sc(x)\nmethod sc(float x) => x / 2";
    silent(both);
    let market = MarketData {
        open: vec![1.0],
        high: vec![1.0],
        low: vec![1.0],
        close: vec![1.0],
        volume: vec![1.0],
        ..MarketData::default()
    };
    let run = compile_and_run(
        &script(&format!("{both}\nplot(sc(5, 2))")),
        &market,
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert_eq!(run.diagnostics, []);
    let plotted = serde_json::to_string(&run.plots[0].values).unwrap();
    assert_eq!(plotted, "[12.5]");
    // The dot form calls the library's function here.
    let source = library("export zero() => 0");
    let main = "import P/L1/1 as l\nh(int l) => l.zero()\nmethod zero(float x) => h(int(x))";
    for call in ["close", "h(1)"] {
        assert_eq!(linked(&format!("{main}\nplot({call})"), &[&source]), []);
    }
}

/// A method can replace the built-in one of its name. A call of that name in its
/// body can mean the built-in, so it is no recursion that names alone show.
#[test]
fn a_method_that_calls_the_built_in_method_of_its_name_is_left_to_a_call() {
    for (receiver, call) in [
        ("P", "copy()"),
        ("array<float>", "sum()"),
        ("array<P>", "push(x)"),
        ("matrix<float>", "rows()"),
        ("map<string, float>", "get(x)"),
        ("line", "delete()"),
        ("label", "set_text(x)"),
        ("chart.point", "copy()"),
        ("footprint", "delta()"),
        ("volume_row", "delta()"),
    ] {
        let name = call.split('(').next().unwrap();
        let types = "type P\n    int v\n";
        let method =
            format!("method {name}({receiver} this, float x) =>\n    n = this.{call}\n    n");
        silent(&format!("{types}{method}"));
        let source = library(&format!("{types}export {method}\nexport ok(int x) => x"));
        let found = linked("import P/L1/1 as l\nplot(l.ok(1))", &[&source]);
        assert_eq!(found, [], "{method}");
    }
    // The built-in of an array is none of a type of the script.
    refused(
        "type P\n    int v\nmethod sum(P p) => «p.sum()»",
        &[("E0224", "function `P.sum` is recursive")],
    );
    // A method of an imported library can be replaced too.
    let source = library("export type Q\n    int v\nexport method twice(Q q) => q.v * 2");
    let main = "import P/L1/1 as l\nmethod twice(l.Q q) => q.twice()\nplot(close)";
    assert_eq!(linked(main, &[&source]), []);
}

/// A method can be called like a function. A function or an output of the same
/// name is then not the only thing that the call can mean.
#[test]
fn a_call_that_can_mean_a_method_of_the_script_is_left_to_a_call() {
    let methods = "type P\n    int v\nmethod tw(float x) => x * 2\n";
    let mut cases: Vec<String> = [
        "tw(float x, int n) => tw(x) * n",
        "tw(string s) => tw(str.tonumber(s))",
        "g(float x) => tw(x)\ntw(float x, int n) => g(x) * n",
    ]
    .map(String::from)
    .into();
    for name in [
        "plot",
        "hline",
        "fill",
        "bgcolor",
        "barcolor",
        "plotshape",
        "plotchar",
        "plotarrow",
        "plotbar",
        "plotcandle",
        "alertcondition",
        "indicator",
        "strategy",
        "library",
    ] {
        cases.push(format!("method {name}(P p) => p.v\ng(P p) => {name}(p)"));
    }
    for case in cases {
        let definitions = format!("{methods}{case}");
        silent(&definitions);
        let source = library(&format!("{definitions}\nexport ok(int x) => x"));
        let main = "import P/L1/1 as l\nplot(l.ok(1))";
        assert_eq!(linked(main, &[&source]), [], "{case}");
    }
    // The arguments are still read.
    refused(
        "type P\n    int v\nmethod fill(P p, int x) => p.v + x\ng(P p) => fill(p, «nosuch»)",
        &[NOSUCH],
    );
    // A method of another name changes nothing, and neither does one of a
    // library, which is called through the alias.
    let output = ("E0254", "Cannot use \"fill\" in local scope");
    refused(&format!("{methods}g(P p) => «fill(p)»"), &[output]);
    let source = library("export type Q\n    int v\nexport method fill(Q q) => q.v");
    let body = "import P/L1/1 as l\ng(l.Q q) => «fill(q)»";
    let (_, places) = marked(0, &script(body));
    let (plain, _) = marked(0, body);
    let found = linked(&plain, &[&source]);
    assert_eq!(errors(&found), at_places(&[output], &places, body));
}

/// Whether `close.m()` finds a method depends on the types. A method `m` exists,
/// so its name is no unknown one.
#[test]
fn a_method_of_a_built_in_value_is_left_to_a_call() {
    for (receiver, value) in [
        ("array<line>", "line.all"),
        ("float", "close"),
        ("float", "ta.tr"),
        ("float", "ta.obv"),
        ("float", "math.pi"),
        ("string", "syminfo.ticker"),
        ("color", "color.red"),
    ] {
        let method = format!("method m({receiver} this) => na(this)");
        silent(&format!("{method}\nf() => {value}.m()"));
        let body = format!("export f() => {value}.m()\nexport ok(int x) => x");
        let main = "import P/L1/1 as l\nplot(l.ok(1))";
        assert_eq!(linked(main, &[&library(&format!("{method}\n{body}"))]), []);
        // The method of an imported library.
        let main = format!("import P/L1/1 as l\nf() => {value}.m()\nplot(close)");
        let source = library(&format!("export {method}"));
        assert_eq!(linked(&main, &[&source]), [], "{value}");
    }
    silent("f() => line.all.size()");
    // A function has no methods.
    refused(
        "method m(float this) => this\nf() => «ta.sma.m»()",
        &[("E0202", "unknown function `ta.sma.m`")],
    );
}

/// A body can have a variable with the name of a type or a drawing namespace.
#[test]
fn a_member_of_a_variable_named_like_a_type_is_left_to_a_call() {
    let types = "type P\n    int v\nenum E\n    a\n";
    for body in [
        "f(array<float> line) => line.size()",
        "f(array<float> P) => P.size()",
        "f(P E) => E.v",
        "label = array.new<float>()\nf() => label.size()",
    ] {
        silent(&format!("{types}{body}"));
    }
    // So can an import.
    let source = library("export size(int x) => x");
    let main = "import P/L1/1 as line\nf() => line.size(1)\nplot(close)";
    assert_eq!(linked(main, &[&source]), []);
}

#[test]
fn nothing_is_reported_twice() {
    let bad = "f(a) =>\n    «a» := 1\n    a\n";
    refused(&format!("{bad}plot(f(1))"), &[PARAMETER_A]);
    refused(&format!("{bad}g() => f(1)"), &[PARAMETER_A]);
    refused(&format!("{bad}g() => f(1)\nplot(g())"), &[PARAMETER_A]);
    // Each call reads the body, as before.
    let twice = diagnostics("f(a) =>\n    a := 1\n    a\nplot(f(1) + f(2))");
    assert_eq!(errors(&twice).len(), 2);
    // The argument is refused before the body is read, so the body is still checked.
    let refused_call = "f(int a) =>\n    a := 1\n    a\nplot(f('x'))";
    let found: Vec<String> = errors(&diagnostics(refused_call))
        .into_iter()
        .map(|(_, message, _)| message)
        .collect();
    let argument = "`f` argument `a` must be int, found string";
    assert_eq!(found, [argument, PARAMETER_A.1]);
}

// -- libraries ----------------------------------------------------------------

/// The errors that `main` gives with the libraries `sources`, at `P/L<n>/1`.
fn linked(main: &str, sources: &[&str]) -> Vec<Diagnostic> {
    let libraries: Vec<(String, String)> = sources
        .iter()
        .enumerate()
        .map(|(i, source)| (format!("P/L{}/1", i + 1), source.to_string()))
        .collect();
    compile_with_libraries(&script(main), &libraries, CompileOptions::default()).diagnostics
}

fn library(body: &str) -> String {
    format!("//@version=6\nlibrary(\"L\")\n{body}\n")
}

const UNUSED: &str = "type P\n    int v\nvar int g = 0\n\
    export ok(int x) => x\n\
    export f(int a) =>\n    «a» := 1\n    a\n\
    hid() => «nosuch»\n\
    export method mm(P p) =>\n    «p» := P.new(1)\n    p.v\n\
    export w(int a) =>\n    «g» := a\n    a";

#[test]
fn a_library_is_checked_whether_or_not_its_functions_are_used() {
    let expected = [PARAMETER_A, NOSUCH, PARAMETER_P, GLOBAL_G];
    let (source, places) = marked(1, &library(UNUSED));
    let expected_at = at_places(&expected, &places, UNUSED);
    for main in [
        "import P/L1/1 as l\nplot(l.ok(1))",
        "import P/L1/1 as l\nplot(close)",
    ] {
        assert_eq!(errors(&linked(main, &[&source])), expected_at, "{main}");
    }
    let (_, places) = marked(0, &library(UNUSED));
    let alone = compile(&source, CompileOptions::default());
    let expected_at = at_places(&expected, &places, UNUSED);
    assert_eq!(errors(&alone.diagnostics), expected_at);
}

#[test]
fn a_library_that_two_others_import_is_checked_once() {
    let (bad, places) = marked(3, &library("export f(int a) =>\n    «a» := 1\n    a"));
    let user = |name: &str| library(&format!("import P/L3/1 as b\nexport {name}(int x) => x"));
    // The number of a source is its place in the order of the imports.
    let main = "import P/L1/1 as l\nimport P/L2/1 as m\nplot(l.u(1) + m.v(1))";
    let found = errors(&linked(main, &[&user("u"), &user("v"), &bad]));
    assert_eq!(found.len(), 1, "{found:?}");
    let (code, message, at) = &found[0];
    assert_eq!((code.as_str(), message.as_str()), PARAMETER_A);
    assert_eq!((at.1, at.2), (places[0].1, places[0].2));
}

#[test]
fn an_import_without_that_function_is_an_error_in_an_uncalled_function() {
    let source = library("type P\n    int v\nexport type Q\n    int v\nexport ok(int x) => x\nhid() => 1\nmethod own(Q q) => q.v\nexport method shown(Q q) => q.v");
    for (call, code, message) in [
        (
            "«l.zz»(1)",
            "E0243",
            "library `l` has no exported function `zz`",
        ),
        ("«l.hid»()", "E0243", "`hid` is not exported by library `l`"),
        (
            "«l.own»(1)",
            "E0243",
            "`own` is not exported by library `l`",
        ),
        ("«l.zz»", "E0201", "unknown identifier `l.zz`"),
        (
            "«l.P.new»(1)",
            "E0243",
            "library `l` has no exported function `P.new`",
        ),
        (
            "«l.Q.nope»(1)",
            "E0237",
            "type `@lib0.Q` has no method `nope`",
        ),
    ] {
        let definition = format!("import P/L1/1 as l\nh() => {call}");
        let (_, places) = marked(0, &script(&definition));
        let (plain, _) = marked(0, &definition);
        let expected = at_places(&[(code, message)], &places, call);
        for end in ["plot(close)", "h()\nplot(close)"] {
            let found = errors(&linked(&format!("{plain}\n{end}"), &[&source]));
            assert_eq!(found, expected, "{call} {end}");
        }
    }
    let good = "import P/L1/1 as l\nh(x) =>\n    q = l.Q.new(1)\n    l.ok(1) + l.shown(q) + q.shown() + x.nope()\nplot(close)";
    assert_eq!(linked(good, &[&source]), []);
}

/// What a library holds that was not supplied is not known, so the names under
/// its alias are not reported.
#[test]
fn the_names_of_a_library_that_was_not_supplied_are_not_reported() {
    let uses = "import P/Missing/1 as k\n\
        f() => k.kf(2)\n\
        g(int z) => k.KT.new(1).v + z\n\
        h() => k.E.a\n\
        i() => close.km()\n";
    let missing = "unresolved import `P/Missing/1`";
    for main in [
        script(&format!("{uses}plot(close)")),
        library(&format!("{uses}export ok(int x) => x")),
    ] {
        let found = errors(&compile(&main, CompileOptions::default()).diagnostics);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].1, missing);
    }
    // The other names are still checked.
    let main = script(&format!("{uses}j() => nosuch\nplot(close)"));
    let found = errors(&compile(&main, CompileOptions::default()).diagnostics);
    let messages: Vec<_> = found.iter().map(|error| error.1.as_str()).collect();
    assert_eq!(messages, [missing, NOSUCH.1]);
    // Inside a linked library, the import alone stops the compile.
    let source = library(&format!("{uses}export ok(int x) => nosuch"));
    let found = errors(&linked("import P/L1/1 as l\nplot(l.ok(1))", &[&source]));
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].1, missing);
}

/// Recursion that leads through an import is left to a call.
#[test]
fn recursion_through_an_import_is_left_to_a_call() {
    let source = library("import P/L1/1 as me\nexport f(int x) => me.f(x)");
    let main = "import P/L1/1 as l\nplot(close)";
    assert_eq!(linked(main, &[&source]), []);
    let found = errors(&linked("import P/L1/1 as l\nplot(l.f(1))", &[&source]));
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].0, "E0224");
}

#[test]
fn the_names_of_a_library_mean_what_they_mean_in_it() {
    let inner = library("export one() => 1");
    let outer = library(
        "import P/L2/1 as b\ntype P\n    int v\nenum E\n    a\nvar int g = 2\n[t, u] = [1, 2]\n\
         helper(int x) => x + g\n\
         export f(int x) =>\n    p = P.new(x)\n    e = E.a\n    helper(p.v) + b.one() + t + u",
    );
    let main = "import P/L1/1 as l\nmine = 1\nplot(close)";
    assert_eq!(linked(main, &[&outer, &inner]), []);
    let (reads_main, places) = marked(1, &library("export f() => «mine» + «m.one»()"));
    let main = "import P/L1/1 as l\nimport P/L2/1 as m\nmine = 1\nplot(mine)";
    let expected = [
        ("E0201", "unknown identifier `mine`"),
        ("E0202", "unknown function `m.one`"),
    ];
    let expected = at_places(&expected, &places, "names of the importer");
    assert_eq!(errors(&linked(main, &[&reads_main, &inner])), expected);
}

// -- cost and output ------------------------------------------------------------

/// Run `work` on a stack of 2 MiB.
fn on_a_short_stack(work: impl FnOnce() + Send + 'static) {
    let thread = std::thread::Builder::new().stack_size(2 << 20);
    thread.spawn(work).unwrap().join().unwrap();
}

#[test]
fn a_long_chain_of_uncalled_functions_does_not_overflow_the_stack() {
    on_a_short_stack(|| {
        let mut chain: String = (0..4_999)
            .map(|i| format!("f{i}(x) => f{}(x)\n", i + 1))
            .collect();
        let last = format!("{chain}f4999(x) => x\nplot(close)");
        assert_eq!(diagnostics(&last), []);
        chain.push_str("f4999(x) => f0(x)\nplot(close)");
        let found = errors(&diagnostics(&chain));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].1, "function `f0` is recursive");
    });
}

#[test]
fn a_deep_uncalled_body_does_not_overflow_the_stack() {
    on_a_short_stack(|| {
        // The parser takes 200 levels of blocks and 200 of an expression.
        let sum = vec!["close"; 190].join(" + ");
        let mut body = String::from("f() =>\n");
        for depth in 1..=190 {
            body += &format!("{}if {sum} > 0\n", "    ".repeat(depth));
        }
        body += &format!("{}{sum} + nosuch\n    1\nplot(close)", "    ".repeat(191));
        let found = errors(&diagnostics(&body));
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].1, NOSUCH.1);
    });
}

#[test]
fn the_check_is_linear_in_the_size_of_the_source() {
    let mut source = String::from("type P\n    int v\n");
    for i in 0..15_000 {
        source += &format!("method m{i}(P p) => 1\n");
    }
    source += "f(p) =>\n";
    for _ in 0..50_000 {
        source += "    m1(p)\n";
    }
    source += "    1\nplot(close)";
    let start = Instant::now();
    assert_eq!(diagnostics(&source), []);
    // Thirty times what it takes without optimization. A look at every method for
    // every call is 750,000,000 steps, and takes longer than this.
    let taken = start.elapsed();
    assert!(taken < Duration::from_secs(8), "{taken:?}");
}

#[test]
fn an_uncalled_function_changes_no_output() {
    let main = "x = input.int(3)\nvar c = 0\nc += 1\nplot(ta.sma(close, x) + c)\n";
    let unused = "f(p) =>\n    var k = 0\n    k += 1\n    y = ta.ema(close, 5) + input.int(1)\n    label.new(bar_index, p)\n    k + y[1] + x\n";
    let market = MarketData {
        open: vec![1.0; 6],
        high: vec![9.0; 6],
        low: vec![0.5; 6],
        close: vec![1.0, 2.0, 4.0, 8.0, 5.0, 3.0],
        volume: vec![1.0; 6],
        ..MarketData::default()
    };
    let run = |body: &str| {
        let options = CompileOptions::default();
        let source = script(body);
        let run = compile_and_run(&source, &market, options, &RunOptions::default());
        assert_eq!(run.diagnostics, [], "{body}");
        let program = compile(&source, CompileOptions::default()).program;
        (run.plots, program.expect("a program"))
    };
    let (plots, program) = run(main);
    let (unused_plots, unused_program) = run(&format!("{main}{unused}"));
    assert_eq!(unused_plots, plots);
    assert_eq!(unused_program, program);
}
