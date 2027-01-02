//! `plot.style_*`, `hline.style_*` and `display.*` are values of three types of
//! their own. The rules are those for unique types in the Pine v6 manual:
//! <https://www.tradingview.com/pine-script-docs/language/type-system/#types> and
//! <https://www.tradingview.com/pine-script-docs/migration-guides/to-pine-version-6/>.
use pinewasm_compiler::{
    compile, compile_and_run, CompileOptions, CompileResult, MarketData, PlotLineStyle,
    PlotStyleKind, RunOptions, Value,
};

/// A constant of the family, another one, and a call that takes it.
const FAMILIES: [(&str, &str, &str); 4] = [
    (
        "plot.style_circles",
        "plot.style_area",
        "plot(close, style = VALUE)",
    ),
    (
        "hline.style_dotted",
        "hline.style_solid",
        "hline(1, linestyle = VALUE)",
    ),
    (
        "display.pane",
        "display.data_window",
        "plot(close, display = VALUE)",
    ),
    ("display.none", "display.all", "hline(1, display = VALUE)"),
];

fn compiled(body: &str) -> CompileResult {
    let source = format!(
        "//@version=6\nindicator(\"styles\")\nenabled = input.bool(true)\nplot(1)\n{body}\n"
    );
    compile(&source, CompileOptions::default())
}

fn accepted(body: &str) -> CompileResult {
    let result = compiled(body);
    assert!(result.success, "{body}: {:?}", result.diagnostics);
    result
}

fn rejected(body: &str, code: &str) {
    let result = compiled(body);
    assert!(!result.success, "accepted: {body}");
    let codes: Vec<_> = result
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.code.as_deref().unwrap_or_default())
        .collect();
    assert_eq!(codes, [code], "{body}: {:?}", result.diagnostics);
}

#[test]
fn styles_and_displays_are_not_strings_or_numbers() {
    for (value, _, _) in FAMILIES {
        for (body, code) in [
            ("string x = VALUE", "E0226"),
            ("int x = VALUE", "E0226"),
            ("float x = VALUE", "E0226"),
            ("x = str.tostring(VALUE)", "E0205"),
            ("x = str.format(\"{0}\", VALUE)", "E0205"),
            ("x = str.contains(VALUE, \"s\")", "E0205"),
            ("x = VALUE + \"\"", "E0207"),
            ("x = VALUE == \"VALUE\"", "E0207"),
            ("x = VALUE * 2", "E0207"),
            ("x = enabled ? VALUE : \"a\"", "E0207"),
            ("x = VALUE\nx := \"a\"", "E0218"),
            ("f(string s) => s\nx = f(VALUE)", "E0205"),
            ("type T\n    string s = VALUE\nx = T.new()", "E0236"),
            ("type T\n    string s\nx = T.new(VALUE)", "E0237"),
            ("x = array.from(VALUE)", "E0234"),
            ("x = array.new_string()\narray.push(x, VALUE)", "E0234"),
            ("x = input(VALUE)", "E0230"),
            ("x = input.string(VALUE)", "E0230"),
            ("log.info(VALUE)", "E0205"),
            ("plot(close, VALUE)", "E0205"),
            ("plot(close, linestyle = VALUE)", "E0205"),
            ("line.new(0, 1, 1, 2, style = VALUE)", "E0237"),
            ("x = request.security(VALUE, \"D\", close)", "E0205"),
            ("x = request.financial(\"A\", VALUE, \"FQ\")", "E0205"),
        ] {
            rejected(&body.replace("VALUE", value), code);
        }
    }
}

#[test]
fn a_style_or_display_argument_takes_its_own_family_only() {
    for (family, (value, _, call)) in FAMILIES.iter().enumerate() {
        accepted(&call.replace("VALUE", value));
        for argument in ["1", "true"] {
            rejected(&call.replace("VALUE", argument), "E0205");
        }
        rejected(&call.replace("VALUE", &format!("\"{value}\"")), "E0205");
        rejected(
            &format!(
                "x = input.string(\"{value}\")\n{}",
                call.replace("VALUE", "x")
            ),
            "E0205",
        );
        for (other, (foreign, _, _)) in FAMILIES.iter().enumerate() {
            // `display.none` is accepted wherever a display set is.
            if other != family && !(family == 2 && other == 3) {
                rejected(&call.replace("VALUE", foreign), "E0205");
            }
        }
    }
    for foreign in ["line.style_dashed", "plot.linestyle_dashed"] {
        rejected(&format!("hline(1, linestyle = {foreign})"), "E0205");
    }
    rejected("x = enabled ? plot.style_line : hline.style_solid", "E0207");
    rejected("x = plot.style_line == hline.style_solid", "E0207");
}

#[test]
fn styles_and_displays_keep_their_type_through_untyped_code() {
    for (value, other, call) in FAMILIES {
        for body in [
            "x = VALUE\nUSE",
            "var x = VALUE\nUSE",
            "x = VALUE\nx := OTHER\nUSE",
            "x = enabled ? VALUE : OTHER\nUSE",
            "x = if enabled\n    VALUE\nelse\n    OTHER\nUSE",
            "x = switch\n    enabled => VALUE\n    => OTHER\nUSE",
            "x = switch input.string(\"a\", options = [\"a\", \"b\"])\n    \"a\" => VALUE\n    => OTHER\nUSE",
            "f(s) => s\nx = f(VALUE)\nUSE",
            "f(s = VALUE) => s\nx = f()\nUSE",
            "f() => [VALUE, 1]\n[x, y] = f()\nUSE",
            "x = VALUE\nplot(x == VALUE and x != OTHER ? 1 : 0)\nUSE",
        ] {
            accepted(
                &body
                    .replace("USE", &call.replace("VALUE", "x"))
                    .replace("VALUE", value)
                    .replace("OTHER", other),
            );
        }
    }
}

#[test]
fn na_cannot_stand_for_a_style_or_a_display() {
    for (value, _, call) in FAMILIES {
        rejected(&call.replace("VALUE", "na"), "E0220");
        for (body, code) in [
            ("x = enabled ? VALUE : na", "E0220"),
            ("x = enabled ? na : VALUE", "E0220"),
            ("x = if enabled\n    VALUE", "E0220"),
            ("x = if enabled\n    VALUE\nelse\n    na", "E0220"),
            ("x = switch\n    enabled => VALUE", "E0220"),
            ("x = switch\n    enabled => VALUE\n    => na", "E0220"),
            ("f(c) =>\n    if c\n        VALUE\nx = f(enabled)", "E0220"),
            ("[x, y] = if enabled\n    [VALUE, 1]", "E0220"),
            (
                "[x, y] = if enabled\n    [VALUE, 1]\nelse\n    [na, 2]",
                "E0220",
            ),
            ("x = VALUE\nx := na", "E0220"),
        ] {
            rejected(&body.replace("VALUE", value), code);
        }
    }
}

#[test]
fn a_missing_branch_is_named_in_the_message() {
    for (value, _, _) in FAMILIES {
        for (body, missing) in [
            ("x = if enabled\n    VALUE", "`if` has no `else`"),
            ("[x, y] = if enabled\n    [1, VALUE]", "`if` has no `else`"),
            (
                "x = switch\n    enabled => VALUE",
                "`switch` has no default arm",
            ),
            (
                "[x, y] = switch\n    enabled => [VALUE, 1]",
                "`switch` has no default arm",
            ),
            // The last statement of a function is its value, used or not.
            (
                "f(c) =>\n    if c\n        VALUE\nf(enabled)",
                "`if` has no `else`",
            ),
        ] {
            let body = body.replace("VALUE", value);
            rejected(&body, "E0220");
            let message = &compiled(&body).diagnostics[0].message;
            assert!(message.contains(missing), "{body}: {message}");
            assert!(!message.contains("`na`"), "{body}: {message}");
        }
        // At the top level the same `if` is a statement without a value.
        accepted(&format!("if enabled\n    {value}"));
    }
}

#[test]
fn a_style_has_no_history_and_no_missing_value_to_test() {
    for (value, _, _) in &FAMILIES[..2] {
        for (body, code) in [
            ("x = na(VALUE)", "E0205"),
            ("x = VALUE\ny = x[1]", "E0209"),
            ("x = VALUE\ny = x[bar_index]", "E0209"),
            ("x = (enabled ? VALUE : VALUE)[1]", "E0209"),
        ] {
            rejected(&body.replace("VALUE", value), code);
        }
    }
    // A display set has both: a bar before the first one gives `na`.
    for (value, _, _) in &FAMILIES[2..] {
        accepted(&format!("x = {value}\nplot(na(x[1]) ? 1 : 0)"));
    }
}

#[test]
fn a_style_that_changes_per_bar_is_still_refused() {
    for (value, other, call) in FAMILIES {
        rejected(
            &call.replace("VALUE", &format!("close > open ? {value} : {other}")),
            "E0206",
        );
    }
}

#[test]
fn the_host_receives_the_same_styles_by_name() {
    let program = accepted(
        "plot(close, style = plot.style_circles)\nhline(1, linestyle = hline.style_dotted)",
    )
    .program
    .unwrap();
    assert_eq!(program.plots[1].style.plot_style, PlotStyleKind::Circles);
    assert_eq!(program.plots[2].style.line_style, PlotLineStyle::Dotted);

    // A choice by an input travels under the names of the constants.
    for (value, other, call) in &FAMILIES[..2] {
        let program = accepted(&call.replace("VALUE", &format!("enabled ? {value} : {other}")))
            .program
            .unwrap();
        let bound = serde_json::to_string(&program.plots[1].style.bound_scalars).unwrap();
        for name in [value, other] {
            assert!(bound.contains(&format!("\"{name}\"")), "{bound}");
        }
    }
}

/// Older scripts take the length of the member names, also through a variable.
#[test]
fn the_length_of_a_style_name_stays_available() {
    let source = "//@version=6\nindicator(\"styles\")\nh = hline.style_dotted\n\
                  plot(str.length(plot.style_line))\nplot(str.length(h))\n";
    let market = MarketData {
        open: vec![1.0],
        high: vec![1.0],
        low: vec![1.0],
        close: vec![1.0],
        volume: vec![1.0],
        ..MarketData::default()
    };
    let result = compile_and_run(
        source,
        &market,
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
    assert_eq!(result.plots[0].values, [Value::Float(15.0)]);
    assert_eq!(result.plots[1].values, [Value::Float(18.0)]);
    for display in ["display.pane", "display.all"] {
        rejected(&format!("x = str.length({display})"), "E0205");
    }
}
