//! Rules about where calls may appear and what a script may declare,
//! checked by these tests:
//!
//! - a UDT cannot reuse a fundamental type name;
//! - an enum may not take the name of a built-in type or namespace;
//! - a variable of a UDT cannot obscure a built-in namespace;
//! - a library must export at least one definition, and `library()` binds
//!   `title`, `overlay` and `dynamic_requests` by name;
//! - when any declaration sets `dynamic_requests = false`, a `request.*()`
//!   call may not run in a local scope;
//! - `alertcondition()` is global-only, and global-only calls may not be
//!   ternary operands or operands of `and` and `or`;
//! - `na()` takes no plot or hline ID;
//! - `timeframe_gaps` needs a `timeframe` argument;
//! - a function may not reassign its parameters;
//! - a field default is a literal, a built-in variable or constant, or an
//!   enum member;
//! - a script uses at most 64 plot counts, and a scope declares at most
//!   1,200 variables;
//! - `syminfo.current_contract` exists.

use pinewasm_compiler::{
    compile, compile_and_run, compile_with_libraries, CompileOptions, CompileResult, MarketData,
    RunOptions, Severity, SymInfo,
};

fn compile_src(src: &str) -> CompileResult {
    compile(&format!("//@version=6\n{src}\n"), CompileOptions::default())
}

fn assert_compiles(src: &str) {
    let result = compile_src(src);
    assert!(result.success, "{src}\n{:?}", result.diagnostics);
}

fn assert_rejected(src: &str, code: &str) -> CompileResult {
    let result = compile_src(src);
    assert!(
        !result.success
            && result
                .diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some(code)),
        "{src}\nexpected {code}, got {:?}",
        result.diagnostics
    );
    result
}

fn has_message(result: &CompileResult, text: &str) -> bool {
    result.diagnostics.iter().any(|d| d.message.contains(text))
}

fn repeat(n: usize, line: &str) -> String {
    (0..n).map(|_| format!("{line}\n")).collect()
}

#[test]
fn udt_variables_cannot_obscure_namespaces() {
    let prefix = "indicator(\"Objects\")\ntype T\n    int n\n";
    for body in [
        "T ta = T.new(3)\nplot(ta.n)",
        "ta = T.new(3)\nplot(ta.sma(close, 1))",
        "T syminfo = T.new(3)\nplot(close)",
        "var T barstate = na\nplot(close)",
        "if bar_index == 0\n    T line = T.new(3)\nplot(close)",
        "f() => [T.new(1), 2]\n[math, x] = f()\nplot(x)",
        "for request in array.from(T.new(1))\n    log.info(str.tostring(request.n))\nplot(close)",
    ] {
        let rejected = assert_rejected(&format!("{prefix}{body}"), "E0211");
        assert!(has_message(&rejected, "namespace"), "{body}");
    }
    for body in [
        "T Ta = T.new(3)\nplot(Ta.n)",
        "barstate = 1\nplot(barstate.isfirst ? barstate : 0)",
        "line ta = line.new(0, 1., 1, 1.)\nplot(ta.sma(close, 1))",
        "ta = array.new<T>()\nplot(ta.sma(close, 1))",
        "type U\n    int ta\nx = U.new(1)\nplot(x.ta)",
    ] {
        assert_compiles(&format!("{prefix}{body}"));
    }
    let library = "//@version=6\nlibrary(\"Types\")\nexport type T\n    int n\n";
    for (name, success) in [("ta", false), ("Ta", true)] {
        let main = format!("//@version=6\nindicator(\"Caller\")\nimport me/Types/1 as t\n{name} = t.T.new(1)\nplot(close)\n");
        let result = compile_with_libraries(
            &main,
            &[("me/Types/1".to_string(), library.to_string())],
            CompileOptions::default(),
        );
        assert_eq!(result.success, success, "{name}: {:?}", result.diagnostics);
        if !success {
            assert!(result
                .diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some("E0211")));
        }
    }
}

#[test]
fn udt_names_cannot_reuse_fundamental_types_even_in_libraries() {
    for name in ["int", "float", "bool", "string", "color"] {
        let local = format!("indicator(\"Types\")\ntype {name}\n    float x\nplot(close)");
        assert_rejected(&local, "E0236");
        let body = format!("library(\"Types\")\nexport type {name}\n    float x");
        assert_rejected(&body, "E0236");

        let library = format!("//@version=6\n{body}\nexport f() => 3\n");
        let main = "//@version=6\nindicator(\"Caller\")\nimport me/Types/1 as t\nplot(t.f())\n";
        let result = compile_with_libraries(
            main,
            &[("me/Types/1".to_string(), library.clone())],
            CompileOptions::default(),
        );
        assert!(!result.success);
        assert!(
            result.diagnostics.iter().any(|d| {
                d.code.as_deref() == Some("E0236")
                    && d.labels.iter().any(|label| {
                        let span = label.span;
                        span.source == pinewasm_span::SourceId(1)
                            && library.get(span.start as usize..span.end as usize) == Some(name)
                    })
            }),
            "{name}: {:?}",
            result.diagnostics
        );
    }
    for name in ["Color", "Int", "ta", "math"] {
        assert_compiles(&format!(
            "indicator(\"Types\")\ntype {name}\n    float x\nv = {name}.new(3.0)\nplot(v.x)"
        ));
    }
}

#[test]
fn an_enum_may_not_take_a_built_in_namespace_name() {
    for name in [
        "ta",
        "math",
        "syminfo",
        "strategy",
        "str",
        "request",
        "timeframe",
        "barstate",
        "input",
        "log",
    ] {
        assert_rejected(
            &format!("indicator(\"E\")\nenum {name}\n    a\n    b\nplot(close)"),
            "E0239",
        );
    }
    for name in ["array", "line", "table"] {
        let source = format!("indicator(\"E\")\nenum {name}\n    a\n    b\nplot(close)");
        assert!(!compile_src(&source).success, "{source}");
    }
    assert_compiles(
        "indicator(\"E\")\nenum Signal\n    buy\n    sell\nSignal s = Signal.buy\nplot(s == Signal.buy ? 1 : 0)",
    );
}

#[test]
fn an_imported_enum_with_a_namespace_name_is_reported_not_a_crash() {
    let library = "//@version=6\nlibrary(\"L\")\nexport enum ta\n    a\n    b\nexport f() => 1\n";
    let main =
        "//@version=6\nindicator(\"I\")\nimport user/L/1 as lib\nx = lib.ta.a\nplot(lib.f())\n";
    let result = compile_with_libraries(
        main,
        &[("user/L/1".to_string(), library.to_string())],
        CompileOptions::default(),
    );
    assert!(
        !result.success
            && result
                .diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some("E0239")),
        "{:?}",
        result.diagnostics
    );
}

#[test]
fn a_library_must_export_something_and_binds_its_arguments_by_name() {
    assert_rejected("library(\"Empty\")\nf() => 1", "E0243");
    assert_compiles("library(\"Lib\")\nexport f() => 1");
    assert_compiles(
        "library(title = \"Lib\", overlay = true, dynamic_requests = false)\nexport f() => 1",
    );
    assert_rejected(
        "library(\"Lib\", dynamic_requests = 1)\nexport f() => 1",
        "E0205",
    );
    assert_rejected("library(\"Lib\", scale = 1)\nexport f() => 1", "E0228");
}

#[test]
fn requests_stay_global_when_a_declaration_turns_dynamic_requests_off() {
    let request = "request.security(syminfo.tickerid, \"1D\", close)";
    for decl in [
        "indicator(\"R\", dynamic_requests = false)",
        "strategy(\"R\", dynamic_requests = false)",
    ] {
        assert_rejected(
            &format!("{decl}\nx = 0.0\nif close > open\n    x := {request}\nplot(x)"),
            "E0242",
        );
        // A request wrapped in a function is still a request in that scope.
        assert_rejected(
            &format!("{decl}\nf() => {request}\nx = 0.0\nif close > open\n    x := f()\nplot(x)"),
            "E0242",
        );
        assert_compiles(&format!("{decl}\nplot({request})"));
    }
    assert_compiles(&format!(
        "indicator(\"R\")\nx = 0.0\nif close > open\n    x := {request}\nplot(x)"
    ));
}

#[test]
fn global_only_calls_stay_out_of_local_scopes_and_ternaries() {
    assert_rejected(
        "indicator(\"A\")\nif close > open\n    alertcondition(close > open, \"Up\")\nplot(close)",
        "E0254",
    );
    assert_rejected(
        "indicator(\"A\")\nx = 0\nif close > open\n    alertcondition(close > open, \"Up\")\n    x := 1\nplot(x)",
        "E0254",
    );
    assert_rejected(
        "indicator(\"A\")\nf() =>\n    alertcondition(close > open, \"Up\")\nf()\nplot(close)",
        "E0254",
    );
    assert_compiles("indicator(\"A\")\nalertcondition(close > open, \"Up\")\nplot(close)");
    assert_rejected(
        "indicator(\"A\")\np = close > open ? plot(close) : plot(open)\nplot(close)",
        "E0254",
    );
    assert_rejected(
        "indicator(\"A\")\nh = true ? hline(1) : hline(2)\nplot(close)",
        "E0254",
    );
}

/// The code and message of each error of a script, in order.
fn errors(body: &str) -> Vec<(String, String)> {
    compile_src(body)
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| (d.code.clone().unwrap_or_default(), d.message.clone()))
        .collect()
}

#[test]
fn plot_and_hline_calls_stay_out_of_and_or_operands() {
    // `f` ignores its argument, so only the place of the call is wrong.
    let head = "indicator(\"A\")\nf(p) => close > open\n";
    for (name, call) in [("plot", "plot(high)"), ("hline", "hline(1)")] {
        let expected = [(
            "E0254".to_string(),
            format!("Cannot use \"{name}\" in an operand of `and` or `or`"),
        )];
        for body in [
            format!("x = close > 10 and f({call})"),
            format!("x = close > 10 or f({call})"),
            format!("x = f({call}) and close > 10"),
            format!("x = f({call}) or close > 10"),
            format!("x = close > 10 and f(p = {call})"),
            format!("x = close > 10 and not f({call})"),
            format!("x = close > 10 and (close > 11 == f({call}))"),
            format!("x = close > 10 and close > 11 and f({call})"),
            format!("x = false and f({call})"),
            format!("x = true or f({call})"),
            format!("var x = close > 10 and f({call})"),
            format!("x = false\nx := close > 10 and f({call})"),
            format!("x = 0\nif close > 10 and f({call})\n    x := 1"),
            format!("x = 0\nwhile x < 2 and f({call})\n    x += 1"),
            format!("plotshape(close > 10 and f({call}))"),
            format!("x = close > 10 and array.from({call}).size() == 1"),
        ] {
            let source = format!("{head}{body}\nplot(close)");
            assert_eq!(errors(&source), expected, "{source}");
        }
    }
    // The IDs of calls at the top level, and `and` or `or` inside an argument, stay valid.
    assert_compiles(&format!(
        "{head}p = plot(close > 10 and close > 11 ? high : low)\nx = close > 10 and f(p)\n\
         y = f(plot(close > 10 or x ? 1 : 0))\nplotshape(x and y)"
    ));
}

#[test]
fn a_refused_plot_call_is_labelled_with_what_to_change() {
    let own_line = "make this call on a line of its own, outside this expression";
    let global = "plot-family calls are only allowed in global scope";
    for (body, expected) in [
        ("x = close > 10 and f(plot(high))", own_line),
        ("x = f(hline(1)) or close > 10", own_line),
        ("x = close > 10 ? f(plot(high)) : false", own_line),
        // A local scope comes first: a line of its own there does not help.
        ("x = false\nif close > 10\n    x := f(plot(high))", global),
        (
            "x = false\nif close > 10\n    x := close > 11 and f(plot(high))",
            global,
        ),
    ] {
        let result = compile_src(&format!("indicator(\"A\")\nf(p) => close > open\n{body}"));
        let labels: Vec<_> = result
            .diagnostics
            .iter()
            .filter(|d| d.code.as_deref() == Some("E0254"))
            .flat_map(|d| &d.labels)
            .map(|label| label.message.as_str())
            .collect();
        assert_eq!(labels, [expected], "{body}");
    }
    // The advice works for both kinds of operand.
    assert_compiles(
        "indicator(\"A\")\nf(p) => close > open\np = plot(high)\nh = hline(1)\n\
         x = close > 10 and f(p)\ny = close > 10 ? f(h) : false\nplotshape(x and y)",
    );
}

#[test]
fn output_calls_without_a_value_stay_out_of_and_or_operands() {
    for call in [
        "plotshape(true)",
        "plotchar(true)",
        "plotarrow(close)",
        "plotcandle(open, high, low, close)",
        "plotbar(open, high, low, close)",
        "bgcolor(color.red)",
        "barcolor(color.red)",
        "fill(a, b)",
        "alertcondition(true)",
    ] {
        for body in [
            format!("close > 10 and {call}"),
            format!("{call} or close > 10"),
            format!("close > 10 and na({call})"),
        ] {
            assert_rejected(
                &format!("indicator(\"A\")\na = plot(high)\nb = plot(low)\nx = {body}"),
                "E0212",
            );
        }
    }
}

#[test]
fn a_library_plot_is_not_in_the_operand_that_first_calls_the_library() {
    let library = "//@version=6\nlibrary(\"L\")\nk(p) => close > 1\np = plot(close)\ng = k(p)\n\
                   export f(float x) =>\n    g and x > 1\n";
    for value in [
        "L.f(close)",
        "close > 10 and L.f(close)",
        "L.f(close) or close > 10",
        "close > 10 ? L.f(close) : false",
    ] {
        let result = compile_with_libraries(
            &format!(
                "//@version=6\nindicator(\"A\")\nimport user/L/1 as L\nx = {value}\nplotshape(x)\n"
            ),
            &[("user/L/1".to_string(), library.to_string())],
            CompileOptions::default(),
        );
        assert!(result.success, "{value}: {:?}", result.diagnostics);
    }
}

#[test]
fn na_takes_no_plot_or_hline_id() {
    for (ty, call) in [("plot", "plot(high)"), ("hline", "hline(1)")] {
        let expected = [(
            "E0205".to_string(),
            format!(
                "`na` argument `x` must be a non-boolean value other than a plot or hline ID, found {ty}"
            ),
        )];
        for body in [
            format!("x = na({call})"),
            format!("x = na(x = {call})"),
            format!("p = {call}\nx = na(p)"),
            format!("p = {call}\nq = p\nx = close > 10 and na(q)"),
            format!("p = {call}\nx = na(p) ? 1 : 0"),
            format!("p = {call}\nx = false\nif close > 10\n    x := na(p)"),
            format!("f(p) => na(p)\nx = f({call})"),
            format!(
                "method missing(float v, p) => na(v) or na(p)\np = {call}\nv = close\nx = v.missing(p)"
            ),
        ] {
            let source = format!("indicator(\"N\")\n{body}\nplot(close)");
            assert_eq!(errors(&source), expected, "{source}");
        }
    }
    // Drawing IDs and the other values that can be missing are still fine.
    for value in [
        "close[1]",
        "bar_index",
        "syminfo.ticker",
        "color.red",
        "label.new(bar_index, high)",
        "line.new(bar_index, low, bar_index, high)",
        "array.new_float()",
        "map.new<string, float>()",
    ] {
        assert_compiles(&format!(
            "indicator(\"N\")\nx = close > 10 and na({value})\nplotshape(x)"
        ));
    }
}

#[test]
fn timeframe_gaps_needs_a_timeframe() {
    assert_rejected(
        "indicator(\"G\", timeframe_gaps = false)\nplot(close)",
        "E0204",
    );
    assert_compiles("indicator(\"G\", timeframe = \"1D\", timeframe_gaps = false)\nplot(close)");
}

#[test]
fn a_function_may_not_reassign_its_parameters() {
    assert_rejected(
        "indicator(\"P\")\nf(x) =>\n    x := x + 1\n    x\nplot(f(close))",
        "E0217",
    );
    assert_rejected(
        "indicator(\"P\")\nf(x) =>\n    x += 1\n    x\nplot(f(close))",
        "E0217",
    );
    assert_compiles("indicator(\"P\")\nf(x) =>\n    y = x\n    y := y + 1\n    y\nplot(f(close))");
}

#[test]
fn a_field_default_is_a_literal_a_built_in_or_an_enum_member() {
    assert_compiles(
        "indicator(\"F\")\n\
         enum Mode\n    fast\n    slow\n\
         type T\n    int a = 1\n    float b = -1.5\n    color c = color.red\n    string s = \"x\"\n    Mode m = Mode.fast\n    float d = na\n    bool e = true\n    color h = #ff0000\n\
         t = T.new()\nplot(t.a + t.b)",
    );
    for default in [
        "float f = math.abs(-1)",
        "int g = 1 + 2",
        "color c = color.new(color.red, 50)",
    ] {
        assert_rejected(
            &format!("indicator(\"F\")\ntype T\n    {default}\nplot(close)"),
            "E0236",
        );
    }
}

/// A block-form `if`, `switch` or loop as a field default is another
/// expression, so it is the one `E0236`: the field after it parses and
/// adds no error of its own.
#[test]
fn a_block_form_field_default_is_the_one_default_error() {
    for default in [
        "if close > open\n        1\n    else\n        2",
        "switch\n        close > open => 1\n        => 2",
        "for i = 0 to 1\n        i",
        "while false\n        1",
    ] {
        let source = format!(
            "indicator(\"F\")\ntype T\n    int f = {default}\n    int g = 0\nplot(T.new().g)"
        );
        let result = compile_src(&source);
        let [diagnostic] = result.diagnostics.as_slice() else {
            panic!("one diagnostic for {source:?}: {:?}", result.diagnostics);
        };
        assert!(!result.success);
        assert_eq!(
            diagnostic.code.as_deref(),
            Some(pinewasm_span::codes::E0236),
            "{source:?}"
        );
        assert_eq!(
            diagnostic.message,
            "a field default must be a literal, a built-in variable or constant, or an enum member"
        );
        // It points at the default of `f`, not at the field `g` after it.
        // `compile_src` puts `//@version=6\n` before the source.
        let start = "//@version=6\n".len() + source.find(default).expect("the default");
        let span = diagnostic.primary_span().expect("a labelled span");
        assert_eq!(
            (span.start as usize, span.end as usize),
            (start, start + default.len()),
            "{source:?}"
        );
    }
}

#[test]
fn a_script_uses_at_most_64_plot_counts() {
    assert_compiles(&format!("indicator(\"C\")\n{}", repeat(64, "plot(close)")));
    let result = assert_rejected(
        &format!("indicator(\"C\")\n{}", repeat(65, "plot(close)")),
        "E0253",
    );
    assert!(
        has_message(&result, "65 plot counts"),
        "{:?}",
        result.diagnostics
    );

    // A color argument in the series form adds a count.
    let series = "c = close > open ? color.green : color.red\n";
    assert_compiles(&format!(
        "indicator(\"C\")\n{series}{}",
        repeat(32, "plot(close, color = c)")
    ));
    let result = assert_rejected(
        &format!(
            "indicator(\"C\")\n{series}{}",
            repeat(33, "plot(close, color = c)")
        ),
        "E0253",
    );
    assert!(
        has_message(&result, "66 plot counts"),
        "{:?}",
        result.diagnostics
    );

    // 8 * 7 (plotcandle with three series colors) + 1 (bgcolor) + 1
    // (alertcondition) + 2 (plots) + 0 (fill with a fixed color) + 0 (hline)
    // + 3 (plotshape with two series colors) + 1 (plotarrow with its default
    // colors) = 64.
    let mixed = format!(
        "indicator(\"C\")\n{series}{}bgcolor(c)\nalertcondition(close > open, \"Up\")\np1 = plot(open)\np2 = plot(close)\nhline(1)\nplotshape(close > open, color = c, textcolor = c)\nplotarrow(close - open)\n",
        repeat(
            8,
            "plotcandle(open, high, low, close, color = c, wickcolor = c, bordercolor = c)"
        )
    );
    assert_compiles(&format!("{mixed}fill(p1, p2, color = color.gray)"));
    let result = assert_rejected(&format!("{mixed}fill(p1, p2, color = c)"), "E0253");
    assert!(
        has_message(&result, "65 plot counts"),
        "{:?}",
        result.diagnostics
    );
    let result = assert_rejected(&format!("{mixed}barcolor(color.gray)"), "E0253");
    assert!(
        has_message(&result, "65 plot counts"),
        "{:?}",
        result.diagnostics
    );
}

/// `count` declarations, one per line behind `indent`.
fn variables(count: usize, indent: &str) -> String {
    (0..count)
        .map(|i| format!("{indent}v{i} = {i}\n"))
        .collect()
}

#[test]
fn a_scope_declares_at_most_1200_variables() {
    let scopes = [
        ("global scope", "", ""),
        ("if", "if close > open\n", "    "),
        ("else", "if close > open\n    1\nelse\n", "    "),
        ("switch", "switch\n    close > open =>\n", "        "),
        ("while", "while false\n", "    "),
        ("function", "f() =>\n", "    "),
    ];
    for (what, head, indent) in scopes {
        let source = |count| {
            let call = if what == "function" { "f()\n" } else { "" };
            format!(
                "indicator(\"V\")\n{head}{}{call}plot(close)",
                variables(count, indent)
            )
        };
        assert_compiles(&source(1200));
        let result = assert_rejected(&source(1201), "E0253");
        let errors: Vec<_> = result.diagnostics.iter().filter(|d| d.is_error()).collect();
        assert_eq!(errors.len(), 1, "{what}: {errors:?}");
        assert_eq!(
            errors[0].message, "a scope may declare at most 1200 variables",
            "{what}"
        );
    }
    // The compiler's own `for...in` temporaries are not script variables:
    // 1,197 + `a` + `m` + `last` is exactly 1,200.
    assert_compiles(&format!(
        "indicator(\"V\")\n{}a = array.from(1)\nm = map.new<int, int>()\nfor x in a\n    x\nfor [k, v] in m\n    k\nlast = 0\nplot(close)",
        variables(1197, "")
    ));
}

/// The variables in a loop header use up the count of the loop body, unless
/// they are `_`. The parameters of a function do not use up the count of its
/// body.
#[test]
fn loop_header_variables_count_and_function_parameters_do_not() {
    let array = "a = array.from(1)\n";
    let map = "m = map.new<int, int>()\n";
    for (before, head, after, most) in [
        ("", "for i = 0 to 1", "", 1199),
        ("", "for _ = 0 to 1", "", 1200),
        (array, "for x in a", "", 1199),
        (array, "for _ in a", "", 1200),
        (array, "for [i, x] in a", "", 1198),
        (array, "for [_, x] in a", "", 1199),
        (map, "for [k, x] in m", "", 1198),
        ("", "f(p, q) =>", "f(1, 2)\n", 1200),
    ] {
        let source = |count| {
            format!(
                "indicator(\"V\")\n{before}{head}\n{}{after}plot(close)",
                variables(count, "    ")
            )
        };
        assert_compiles(&source(most));
        assert_rejected(&source(most + 1), "E0253");
    }
}

#[test]
fn each_scope_counts_its_own_variables() {
    assert_compiles(&format!(
        "indicator(\"V\")\n{}if close > open\n{}else\n{}plot(close)",
        variables(1200, ""),
        variables(1200, "    "),
        variables(1200, "    ")
    ));
}

#[test]
fn a_scope_with_1200_variables_keeps_every_value() {
    // Each variable adds its own number to the one before it: 0 + 1 + ... + 1,199.
    let chain: String = (1..1200)
        .map(|i| format!("v{i} = v{} + {i}\n", i - 1))
        .collect();
    let source =
        format!("//@version=6\nindicator(\"V\")\nv0 = close\n{chain}plot(v1199)\nplot(v600[1])\n");
    let closes = vec![1.0, 2.0, 3.0];
    let data = MarketData {
        open: closes.clone(),
        high: closes.clone(),
        low: closes.clone(),
        volume: vec![1.0; closes.len()],
        close: closes,
        ..MarketData::default()
    };
    let result = compile_and_run(
        &source,
        &data,
        CompileOptions::default(),
        &RunOptions::default(),
    );
    let compiled = result.compile.as_ref().expect("compile result");
    assert!(compiled.success, "{:?}", compiled.diagnostics);
    assert!(
        result.runtime_errors.is_empty(),
        "{:?}",
        result.runtime_errors
    );
    assert_eq!(
        serde_json::to_value(&result.plots[0].values).unwrap(),
        serde_json::json!([719_401.0, 719_402.0, 719_403.0])
    );
    assert_eq!(
        serde_json::to_value(&result.plots[1].values).unwrap(),
        serde_json::json!([null, 180_301.0, 180_302.0])
    );
}

#[test]
fn syminfo_current_contract_is_the_hosts_contract_or_na() {
    let source = "//@version=6\nindicator(\"S\")\nstring contract = syminfo.current_contract\n\
                  int length = na(contract) ? 0 : str.length(contract)\n\
                  if barstate.islast and length != {length}\n\
                  \x20   runtime.error(\"unexpected contract\")\n\
                  plot(na(contract) ? 0 : 1)\n";
    let closes = [101.0, 99.0, 102.5];
    let market = |contract: &str| MarketData {
        open: vec![100.0; closes.len()],
        high: closes.iter().map(|c| c + 1.0).collect(),
        low: closes.iter().map(|c| c - 2.0).collect(),
        close: closes.to_vec(),
        volume: vec![1000.0; closes.len()],
        time: (0..closes.len() as i64)
            .map(|bar| 1_700_000_000_000 + bar * 86_400_000)
            .collect(),
        syminfo: SymInfo {
            current_contract: contract.to_string(),
            ..SymInfo::default()
        },
        ..MarketData::default()
    };
    for (contract, present) in [("", 0.0), ("CME_MINI:ESZ2026", 1.0)] {
        let source = source.replace("{length}", &contract.len().to_string());
        let result = compile_and_run(
            &source,
            &market(contract),
            CompileOptions::default(),
            &RunOptions::default(),
        );
        let compiled = result.compile.clone().expect("compile result");
        assert!(compiled.success, "{:?}", result.diagnostics);
        assert!(
            result.runtime_errors.is_empty(),
            "{contract}: {:?}",
            result.runtime_errors
        );
        assert_eq!(
            serde_json::to_value(&result.plots[0].values).unwrap(),
            serde_json::json!([present, present, present]),
            "{contract}"
        );
    }
}
