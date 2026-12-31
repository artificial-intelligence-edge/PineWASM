//! Calculated compile-time-fixed `ta.*` arguments: lengths of `ta.wma`,
//! `ta.hma` and `ta.rma`, the `ta.alma` offset and sigma, pivot widths,
//! band multipliers, the `ta.supertrend` factor and `ta.sar` parameters.
//!
//! A value built from literals, constant variables, parameters bound to such
//! values, variables that hold a numeric input, `+ - * / %` and a short list
//! of pure built-ins folds to the number it computes. A number that is not a
//! length is read on each call instead (`runtime_ta_parameters.rs`). Any other
//! length keeps reporting `E0219`, except a `ta.wma` length, which takes the run-time
//! length form when it has no compile-time value. The refusal tests below
//! therefore check `ta.rma` and that the same `ta.wma` length is read
//! at run time.

use pinewasm_compiler::{
    compile_and_run_with_libraries, compile_with_libraries, CompileOptions, CompileResult,
    Diagnostic, MarketData, RunOptions, RunResult, Value,
};

/// Marks a `ta.wma` call site that reads its length at run time.
const RUNTIME_WMA: &str = "WINDOW_TA.WMA_DYNAMIC";

const LIB_PATH: &str = "user/Calc/1";

fn market() -> MarketData {
    let close: Vec<f64> = (0..60)
        .map(|i| 100.0 + ((i * 7) % 13) as f64 + i as f64 * 0.5)
        .collect();
    MarketData {
        open: close.iter().map(|c| c - 0.5).collect(),
        high: close.iter().map(|c| c + 1.5).collect(),
        low: close.iter().map(|c| c - 1.75).collect(),
        volume: vec![1.0; close.len()],
        close,
        ..MarketData::default()
    }
}

fn script(body: &str) -> String {
    format!("//@version=6\nindicator(\"t\")\n{body}")
}

fn importer(body: &str) -> String {
    format!("//@version=6\nindicator(\"t\")\nimport {LIB_PATH} as c\n{body}")
}

fn libraries(library_body: Option<&str>) -> Vec<(String, String)> {
    library_body
        .map(|body| {
            vec![(
                LIB_PATH.to_string(),
                format!("//@version=6\nlibrary(\"Calc\")\n{body}"),
            )]
        })
        .unwrap_or_default()
}

fn compile(main: &str, library: Option<&str>) -> CompileResult {
    compile_with_libraries(main, &libraries(library), CompileOptions::default())
}

fn run(main: &str, library: Option<&str>) -> RunResult {
    compile_and_run_with_libraries(
        main,
        &libraries(library),
        &market(),
        CompileOptions::default(),
        &RunOptions::default(),
    )
}

fn errors(diagnostics: &[Diagnostic]) -> Vec<&Diagnostic> {
    diagnostics.iter().filter(|d| d.is_error()).collect()
}

fn warnings_with_code<'a>(diagnostics: &'a [Diagnostic], code: &str) -> Vec<&'a Diagnostic> {
    diagnostics
        .iter()
        .filter(|d| !d.is_error() && d.code.as_deref() == Some(code))
        .collect()
}

/// Compiles with no errors, and every `ta.wma` call site reads its length at
/// run time: the length has no compile-time value to fold.
fn assert_runtime_wma(main: &str, library: Option<&str>) {
    let compiled = compile_with_libraries(
        main,
        &libraries(library),
        CompileOptions {
            emit_csil: true,
            ..CompileOptions::default()
        },
    );
    assert!(
        compiled.success && errors(&compiled.diagnostics).is_empty(),
        "expected a run-time wma length:\n{main}\n{:?}",
        compiled.diagnostics
    );
    let csil = compiled.csil_text.as_deref().expect("CSIL requested");
    assert!(csil.contains(RUNTIME_WMA), "{main}\n{csil}");
}

/// Compiles with no diagnostics at all, and every `ta.wma` length folded to
/// a fixed length: none is read at run time.
fn assert_clean(main: &str, library: Option<&str>) {
    let compiled = compile_with_libraries(
        main,
        &libraries(library),
        CompileOptions {
            emit_csil: true,
            ..CompileOptions::default()
        },
    );
    assert!(
        compiled.success && compiled.diagnostics.is_empty(),
        "expected a clean compile:\n{main}\n{library:?}\n{:?}",
        compiled.diagnostics
    );
    let csil = compiled.csil_text.as_deref().expect("CSIL requested");
    assert!(!csil.contains(RUNTIME_WMA), "{main}\n{csil}");
}

/// Runs with no diagnostics and checks that plot `2i` equals plot `2i + 1`.
fn assert_pairs_equal(main: &str, library: Option<&str>) {
    let result = run(main, library);
    assert!(
        result.diagnostics.is_empty(),
        "expected no diagnostics:\n{main}\n{:?}",
        result.diagnostics
    );
    assert!(
        result.runtime_errors.is_empty(),
        "{:?}",
        result.runtime_errors
    );
    assert!(
        !result.plots.is_empty() && result.plots.len() % 2 == 0,
        "{main}"
    );
    for pair in result.plots.chunks(2) {
        assert_eq!(pair[0].values, pair[1].values, "{main}");
        assert!(
            pair[0].values.iter().any(|v| !v.is_na()),
            "the compared plot is all na:\n{main}"
        );
    }
}

/// Fails to compile with exactly one error, of `code`, whose message contains
/// every needle.
fn assert_single_error(main: &str, library: Option<&str>, code: &str, needles: &[&str]) {
    let compiled = compile(main, library);
    let errors = errors(&compiled.diagnostics);
    assert!(!compiled.success, "expected a failed compile:\n{main}");
    assert_eq!(errors.len(), 1, "{main}\n{errors:?}");
    assert_eq!(errors[0].code.as_deref(), Some(code), "{main}\n{errors:?}");
    for needle in needles {
        assert!(
            errors[0].message.contains(needle),
            "{main}\nmissing {needle:?} in {errors:?}"
        );
    }
}

/// Compiles with exactly one `W0010` that names `value`, and no other
/// diagnostic.
fn assert_single_input_default_warning(main: &str, library: Option<&str>, value: &str) {
    let compiled = compile(main, library);
    assert!(compiled.success, "{main}\n{:?}", compiled.diagnostics);
    let warnings = warnings_with_code(&compiled.diagnostics, "W0010");
    assert_eq!(warnings.len(), 1, "{main}\n{:?}", compiled.diagnostics);
    assert_eq!(compiled.diagnostics.len(), 1, "{:?}", compiled.diagnostics);
    assert!(
        warnings[0].message.contains(&format!("({value})")),
        "{main}\n{warnings:?}"
    );
}

const LENGTH_EXPRESSIONS: [&str; 7] = [
    "n / 2",
    "int(n / 2)",
    "math.round(n / 2)",
    "math.floor(n / 2)",
    "math.floor(math.sqrt(n))",
    "math.round(math.sqrt(n))",
    "math.max(n, 2)",
];

/// The body of a length calculation: each expression directly, and a local
/// variable that holds `n / 2`.
fn length_bodies(func: &str, source: &str) -> Vec<String> {
    let mut bodies: Vec<String> = LENGTH_EXPRESSIONS
        .iter()
        .map(|expr| format!("ta.{func}({source}, {expr})"))
        .collect();
    bodies.push(format!("h = n / 2\n    ta.{func}({source}, h)"));
    bodies
}

#[test]
fn calculated_lengths_compile_for_library_and_script_forms() {
    for func in ["wma", "hma", "rma"] {
        for body in length_bodies(func, "s") {
            for qualifier in ["simple int", "int"] {
                let library = format!("export f(series float s, {qualifier} n) =>\n    {body}\n");
                assert_clean(&importer("plot(c.f(close, 20))"), Some(&library));
            }
            let helper = format!("f(series float s) =>\n    n = 20\n    {body}\nplot(f(close))");
            assert_clean(&script(&helper), None);
        }
        for expr in LENGTH_EXPRESSIONS {
            assert_clean(
                &script(&format!("n = 20\nplot(ta.{func}(close, {expr}))")),
                None,
            );
        }
        assert_clean(
            &script(&format!("n = 20\nh = n / 2\nplot(ta.{func}(close, h))")),
            None,
        );
    }
}

#[test]
fn calculated_lengths_equal_their_literal_lengths() {
    assert_pairs_equal(
        &importer("plot(c.f(close, 20))\nplot(ta.wma(close, 10))"),
        Some("export f(series float s, simple int n) =>\n    ta.wma(s, n / 2)\n"),
    );
    // `7 / 2` keeps its fraction; a length reads the whole part, and
    // rounding follows the value, not the int type of `n / 2`.
    assert_pairs_equal(
        &script(
            "n = 7\n\
             plot(ta.wma(close, n / 2))\nplot(ta.wma(close, 3))\n\
             plot(ta.wma(close, math.round(n / 2)))\nplot(ta.wma(close, 4))\n\
             plot(ta.wma(close, math.ceil(n / 2)))\nplot(ta.wma(close, 4))\n\
             plot(ta.wma(close, math.floor(n / 2)))\nplot(ta.wma(close, 3))\n\
             plot(ta.rma(close, math.floor(math.sqrt(20))))\nplot(ta.rma(close, 4))",
        ),
        None,
    );
}

#[test]
fn calculated_parameter_defaults_fold() {
    assert_pairs_equal(
        &script(
            "f(series float s, simple int n = 20 / 2) =>\n    ta.wma(s, n)\n\
             g(series float s, simple int n = math.round(math.sqrt(20))) =>\n    ta.wma(s, n)\n\
             plot(f(close))\nplot(ta.wma(close, 10))\n\
             plot(g(close))\nplot(ta.wma(close, 4))",
        ),
        None,
    );
    let library = "export f(series float s, simple int n = 20 / 2) =>\n    ta.wma(s, n)\n\
                   export g(series float s, simple int n = math.round(math.sqrt(20))) =>\n    ta.wma(s, n)\n";
    assert_pairs_equal(
        &importer(
            "plot(c.f(close))\nplot(ta.wma(close, 10))\nplot(c.g(close))\nplot(ta.wma(close, 4))",
        ),
        Some(library),
    );
    // The default resolves `math` where it was written, not in the importer.
    assert_pairs_equal(
        &importer("math = 3\nplot(c.g(close))\nplot(ta.wma(close, 4))\nplot(math)\nplot(3)"),
        Some(library),
    );
}

#[test]
fn hull_moving_average_in_a_library() {
    assert_pairs_equal(
        &importer(
            "plot(c.hull(close, 20))\n\
             plot(ta.wma(2 * ta.wma(close, 10) - ta.wma(close, 20), 4))\n\
             plot(c.half_rma(close, 20))\nplot(ta.rma(close, 10))\n\
             plot(c.alma(close, 9))\nplot(ta.alma(close, 9, 0.85, 6))",
        ),
        Some(
            "export hull(series float src, simple int len) =>\n    \
             ta.wma(2 * ta.wma(src, len / 2) - ta.wma(src, len), math.round(math.sqrt(len)))\n\
             export half_rma(series float src, int len) =>\n    ta.rma(src, int(len / 2))\n\
             export alma(series float src, int len) =>\n    offset = 0.85\n    sigma = 6.0\n    \
             ta.alma(src, len, offset, sigma)\n",
        ),
    );
}

#[test]
fn calculated_alma_arguments_equal_their_literal_form() {
    let library = "export locals(series float s) =>\n    o = 0.85\n    g = 6.0\n    ta.alma(s, 9, o, g)\n\
                   export alias(series float s, simple float o) =>\n    a = o\n    ta.alma(s, 9, a, 6)\n\
                   export arith(series float s, simple float o, simple float g) =>\n    ta.alma(s, 9, o * 1.0, g + 0)\n\
                   export half(series float s, simple float o, simple float g) =>\n    ta.alma(s, 9, o / 2, g * 2)\n\
                   export plain(series float s, float o, float g) =>\n    ta.alma(s, 9, o, g)\n";
    assert_pairs_equal(
        &importer(
            "oc = 0.85\ngc = 6.0\n\
             plot(c.locals(close))\nplot(ta.alma(close, 9, 0.85, 6))\n\
             plot(c.alias(close, 0.85))\nplot(ta.alma(close, 9, 0.85, 6))\n\
             plot(c.arith(close, 0.85, 6))\nplot(ta.alma(close, 9, 0.85, 6))\n\
             plot(c.half(close, 1.7, 3))\nplot(ta.alma(close, 9, 0.85, 6))\n\
             plot(c.plain(close, oc, gc))\nplot(ta.alma(close, 9, 0.85, 6))\n\
             plot(ta.alma(close, 9, 1.7 / 2, 2 * 3))\nplot(ta.alma(close, 9, 0.85, 6))",
        ),
        Some(library),
    );
}

#[test]
fn other_fixed_parameters_accept_calculated_values() {
    assert_pairs_equal(
        &script(
            "n = 10\nm = 1.0\na = 0.2\nf = 2.5\n\
             plot(ta.pivothigh(close, n / 2, n / 2))\nplot(ta.pivothigh(close, 5, 5))\n\
             [b1, u1, l1] = ta.bb(close, 20, m * 2)\n[b2, u2, l2] = ta.bb(close, 20, 2.0)\n\
             plot(u1)\nplot(u2)\n\
             [k1, ku1, kl1] = ta.kc(close, 20, m * 2)\n[k2, ku2, kl2] = ta.kc(close, 20, 2.0)\n\
             plot(ku1)\nplot(ku2)\n\
             plot(ta.sar(a / 10, 0.02, 0.2))\nplot(ta.sar(0.02, 0.02, 0.2))\n\
             [st1, d1] = ta.supertrend(f + 0.5, 10)\n[st2, d2] = ta.supertrend(3.0, 10)\n\
             plot(st1)\nplot(st2)",
        ),
        None,
    );
}

#[test]
fn calculated_values_keep_their_range_and_sign_checks() {
    let cases: &[(&str, &[&str])] = &[
        (
            "n = 10\nplot(ta.pivothigh(close, n - 11, 2))",
            &["leftbars", "must be at least"],
        ),
        (
            "n = 10\nplot(ta.pivothigh(close, -(n / 2), 2))",
            &["leftbars", "must be at least 0, found -5"],
        ),
        (
            "g = 3.0\nplot(ta.alma(close, 9, 0.85, -(g * 2)))",
            &["sigma", "must be greater than zero, found -6"],
        ),
        (
            "g = 3.0\nplot(ta.alma(close, 9, 0.85, g - 3.0))",
            &["sigma", "must be greater than zero"],
        ),
        (
            "a = 0.2\nplot(ta.sar(a - 0.2, 0.02, 0.2))",
            &["start", "must be greater than zero"],
        ),
        (
            "[b, u, l] = ta.bb(close, 20, close * 0 + 2)\nplot(u)",
            &["mult"],
        ),
    ];
    for (body, needles) in cases {
        assert_single_error(&script(body), None, "E0219", needles);
    }
    // A negated int calculation is left to the call, which reads the value.
    assert_pairs_equal(
        &script("n = 10\nplot(ta.alma(close, 9, -(n / 2), 6))\nplot(ta.alma(close, 9, -5, 6))"),
        None,
    );
    assert_pairs_equal(
        &importer("plot(c.f(close, 10))\nplot(ta.alma(close, 9, -5, 6))"),
        Some("export f(series float s, simple int n) =>\n    ta.alma(s, 9, -(n / 2), 6)\n"),
    );
}

/// `ta.bb` and `ta.kc` multipliers and the `ta.supertrend` factor accept any
/// finite number, so a negated calculation is checked by its value: the sign
/// is applied exactly once.
#[test]
fn negated_calculations_keep_their_sign() {
    assert_pairs_equal(
        &script(
            "m = 1.0\nf = 2.5\n\
             [b1, u1, l1] = ta.bb(close, 20, -(m * 2))\n[b2, u2, l2] = ta.bb(close, 20, -2.0)\n\
             plot(u1)\nplot(u2)\n\
             [b3, u3, l3] = ta.bb(close, 20, m - 1.0)\n[b4, u4, l4] = ta.bb(close, 20, 0.0)\n\
             plot(u3)\nplot(u4)\n\
             [st1, d1] = ta.supertrend(f * 0 + 1, 10)\n[st2, d2] = ta.supertrend(1.0, 10)\n\
             plot(st1)\nplot(st2)",
        ),
        None,
    );
    let negated = run(
        &script("m = 1.0\n[b1, u1, l1] = ta.bb(close, 20, -(m * 2))\n[b2, u2, l2] = ta.bb(close, 20, 2.0)\nplot(u1)\nplot(u2)"),
        None,
    );
    assert!(negated.diagnostics.is_empty(), "{:?}", negated.diagnostics);
    assert_ne!(negated.plots[0].values, negated.plots[1].values);
}

const EFFECTS: &str = "var values = array.from(1, 2, 3)\n\
                       effect_int() =>\n    array.pop(values)\n    10\n\
                       effect() =>\n    array.pop(values)\n    0.85\n";

const PUSHES: &str = "var values = array.new<int>()\n\
                      effect() =>\n    array.push(values, 1)\n    0.85\n";

#[test]
fn calls_with_side_effects_are_never_folded() {
    assert_runtime_wma(
        &script(&format!("{EFFECTS}plot(ta.wma(close, effect_int()))")),
        None,
    );
    assert_runtime_wma(
        &script(&format!(
            "{EFFECTS}h = effect_int()\nplot(ta.wma(close, h))"
        )),
        None,
    );
    assert_runtime_wma(
        &script(&format!("{EFFECTS}plot(ta.wma(close, effect_int() / 2))")),
        None,
    );
    for func in ["hma", "rma"] {
        assert_single_error(
            &script(&format!("{EFFECTS}plot(ta.{func}(close, effect_int()))")),
            None,
            "E0219",
            &["length"],
        );
        assert_single_error(
            &script(&format!(
                "{EFFECTS}h = effect_int()\nplot(ta.{func}(close, h))"
            )),
            None,
            "E0219",
            &["length"],
        );
    }
    assert_single_error(
        &script(&format!("{EFFECTS}plot(ta.rma(close, effect_int() / 2))")),
        None,
        "E0219",
        &["length"],
    );
    // A number that is not a length is read by the call, after its effects.
    assert_pairs_equal(
        &script(&format!(
            "{PUSHES}o = effect()\nplot(ta.alma(close, 9, o, 6))\nplot(ta.alma(close, 9, 0.85, 6))\n\
             plot(array.size(values))\nplot(bar_index + 1)"
        )),
        None,
    );
}

#[test]
fn calls_with_side_effects_are_not_folded_through_parameters() {
    let helper = "export f(series float s, simple int n) =>\n    ta.rma(s, n / 2)\n\
                  export g(series float s, simple float o) =>\n    ta.alma(s, 9, o / 2, 6)\n\
                  export w(series float s, int n) =>\n    ta.wma(s, n / 2)\n";
    for argument in ["effect_int()", "effect_int() * 2"] {
        assert_runtime_wma(
            &importer(&format!("{EFFECTS}plot(c.w(close, {argument}))")),
            Some(helper),
        );
        let main = importer(&format!("{EFFECTS}plot(c.f(close, {argument}))"));
        let compiled = compile(&main, Some(helper));
        assert!(!compiled.success, "{main}");
        let found = errors(&compiled.diagnostics);
        assert!(
            found.iter().all(|e| e.code.as_deref() == Some("E0219"))
                && found.iter().any(|e| e.message.contains("`length`")),
            "{main}\n{found:?}"
        );
        let local = script(&format!(
            "{EFFECTS}f(series float s, simple int n) =>\n    ta.rma(s, n / 2)\n\
             plot(f(close, {argument}))"
        ));
        let compiled = compile(&local, None);
        assert!(!compiled.success, "{local}");
        let found = errors(&compiled.diagnostics);
        assert!(
            found.iter().all(|e| e.code.as_deref() == Some("E0219"))
                && found.iter().any(|e| e.message.contains("`length`")),
            "{local}\n{found:?}"
        );
    }
    assert_pairs_equal(
        &importer(&format!(
            "{PUSHES}plot(c.g(close, effect()))\nplot(ta.alma(close, 9, 0.425, 6))\n\
             plot(array.size(values))\nplot(bar_index + 1)"
        )),
        Some(helper),
    );
}

#[test]
fn series_float_parameters_never_fold_into_fixed_float_arguments() {
    let library = "export direct(series float d, series float c) =>\n    ta.alma(d, 3, c, 6)\n\
                   export half(series float d, series float c) =>\n    ta.alma(d, 3, c / 2, 6)\n\
                   export alias(series float d, series float c) =>\n    cc = c\n    ta.alma(d, 3, cc, 6)\n";
    for call in [
        "c.direct(close, 0.85)",
        "c.half(close, 0.85)",
        "c.alias(close, 0.85)",
    ] {
        assert_single_error(
            &importer(&format!("plot({call})")),
            Some(library),
            "E0219",
            &["offset"],
        );
    }
    assert_single_error(
        &importer("o = input.float(1.7)\nplot(c.half(close, o))"),
        Some(library),
        "E0219",
        &["offset"],
    );
}

#[test]
fn values_calculated_from_an_input_variable_keep_the_default_with_w0010() {
    assert_single_input_default_warning(
        &script("x = input.int(20)\nplot(ta.rma(close, x / 2))"),
        None,
        "10",
    );
    assert_single_input_default_warning(
        &importer("x = input.int(20)\nplot(c.g(close, x))"),
        Some("export g(series float s, simple int n) =>\n    ta.rma(s, n / 2)\n"),
        "10",
    );
    assert_single_input_default_warning(
        &script("x = input.int(20)\nh = x / 2\nplot(ta.hma(close, h))"),
        None,
        "10",
    );
}

/// A number that is not a length follows the selected input instead.
#[test]
fn a_calculated_float_parameter_follows_its_input() {
    for kind in ["float", "price"] {
        let input = format!("o = input.{kind}(1.7)\n");
        for (body, library) in [
            ("plot(ta.alma(close, 9, o / 2, 6))", None),
            ("h = o / 2\nplot(ta.alma(close, 9, h, 6))", None),
            (
                "plot(c.a(close, o))",
                Some("export a(series float s, simple float o) =>\n    ta.alma(s, 9, o / 2, 6)\n"),
            ),
        ] {
            let write = |body: &str| {
                if library.is_some() {
                    importer(body)
                } else {
                    script(body)
                }
            };
            let main = write(&format!("{input}{body}"));
            assert_clean(&main, library);
            for selected in [1.7, 0.6] {
                let options = RunOptions {
                    inputs: [(0, pinewasm_compiler::InputValue::Float(selected))].into(),
                    ..RunOptions::default()
                };
                let selected_run = compile_and_run_with_libraries(
                    &main,
                    &libraries(library),
                    &market(),
                    CompileOptions::default(),
                    &options,
                );
                let literal = run(
                    &script(&format!("plot(ta.alma(close, 9, {selected} / 2, 6))")),
                    None,
                );
                assert!(selected_run.runtime_errors.is_empty());
                assert_eq!(
                    selected_run.plots[0].values, literal.plots[0].values,
                    "{main} {selected}"
                );
            }
        }
    }
}

#[test]
fn direct_inputs_and_inline_input_calls_are_unchanged() {
    assert_clean(&script("x = input.int(20)\nplot(ta.wma(close, x))"), None);
    assert_clean(
        &script("o = input.float(0.85)\nplot(ta.alma(close, 9, o, 6))"),
        None,
    );
    for length in ["input.int(20) / 2", "input.int(20) + 1"] {
        assert_runtime_wma(&script(&format!("plot(ta.wma(close, {length}))")), None);
    }
    for body in [
        "plot(ta.rma(close, input.int(20) / 2))",
        "plot(ta.rma(close, input.int(20) + 1))",
    ] {
        let compiled = compile(&script(body), None);
        let errors = errors(&compiled.diagnostics);
        assert_eq!(errors.len(), 1, "{body}\n{errors:?}");
        assert_eq!(errors[0].code.as_deref(), Some("E0219"), "{body}");
    }
    assert_pairs_equal(
        &script(
            "o = input.bool(true)\n\
             plot(ta.alma(close, 9, input.float(1.7) / 2, 6))\nplot(ta.alma(close, 9, 0.85, 6))\n\
             plot(ta.alma(close, 9, o ? 1 : 0, 6))\nplot(ta.alma(close, 9, 1, 6))",
        ),
        None,
    );
}

#[test]
fn folded_lengths_keep_type_and_range_checks() {
    let cases: &[(&str, &[&str])] = &[
        (
            "n = 3\nplot(ta.hma(close, n / 2))",
            &["must be at least 2, found 1"],
        ),
        ("n = 3\nplot(ta.wma(close, n / 0))", &["length"]),
        ("n = 3\nplot(ta.wma(close, n % 0))", &["length"]),
        ("n = 3\nplot(ta.wma(close, n * 0.5))", &["length"]),
        ("n = 3\nplot(ta.wma(close, math.sqrt(n)))", &["length"]),
        ("n = 3\nplot(ta.wma(close, math.sin(n)))", &["length"]),
        ("n = 3\nplot(ta.wma(close, math.pow(n, 1)))", &["length"]),
    ];
    for (body, needles) in cases {
        let compiled = compile(&script(body), None);
        let errors = errors(&compiled.diagnostics);
        assert!(!errors.is_empty(), "{body}");
        assert!(
            errors.iter().any(|e| e.code.as_deref() == Some("E0219")
                && needles.iter().all(|n| e.message.contains(n))),
            "{body}\n{errors:?}"
        );
    }
}

/// Every reassignment form that clears a stamped value, for an int length
/// and a float parameter.
fn reassignment_forms(name: &str, replacement: &str) -> Vec<String> {
    vec![
        format!("{name} := {replacement}\n"),
        format!("{name} += 1\n"),
        format!("{name} -= 1\n"),
        format!("{name} *= 2\n"),
        format!("{name} /= 2\n"),
        format!("for i = 0 to 2\n    {name} := {replacement}\n"),
        format!("for i = 0 to 2\n    {name} += 1\n"),
        format!("k = 0\nwhile k < 2\n    {name} += 1\n    k += 1\n"),
        format!(
            "if close > open\n    {name} := {replacement}\nelse\n    {name} := {replacement}\n"
        ),
        format!("if close > open\n    0\nelse\n    {name} := {replacement}\n"),
        format!("if close > open\n    0\nelse\n    {name} += 1\n"),
        format!("switch\n    close > open => {name} := {replacement}\n"),
    ]
}

#[test]
fn reassignment_before_the_call_clears_a_folded_value() {
    for form in reassignment_forms("n", "20") {
        assert_runtime_wma(
            &script(&format!("n = 20 / 2\n{form}plot(ta.wma(close, n))")),
            None,
        );
        let main = script(&format!("n = 20 / 2\n{form}plot(ta.rma(close, n))"));
        let compiled = compile(&main, None);
        assert!(!compiled.success, "{main}");
        assert!(
            errors(&compiled.diagnostics)
                .iter()
                .any(|e| e.code.as_deref() == Some("E0219") && e.message.contains("`length`")),
            "{main}\n{:?}",
            compiled.diagnostics
        );
    }
    // The first five forms write a value that is the same on every bar, which
    // the call reads. The others write in a loop or under a condition that
    // changes, so the variable is `series`.
    let written = [
        "2.0",
        "1.7 / 2 + 1",
        "1.7 / 2 - 1",
        "1.7 / 2 * 2",
        "1.7 / 2 / 2",
    ];
    for (index, form) in reassignment_forms("o", "2.0").iter().enumerate() {
        let main = script(&format!(
            "o = 1.7 / 2\n{form}plot(ta.alma(close, 9, o, 6))\n"
        ));
        if let Some(value) = written.get(index) {
            assert_pairs_equal(&format!("{main}plot(ta.alma(close, 9, {value}, 6))"), None);
            continue;
        }
        let compiled = compile(&main, None);
        assert!(!compiled.success, "{main}");
        assert!(
            errors(&compiled.diagnostics)
                .iter()
                .any(|e| e.code.as_deref() == Some("E0219") && e.message.contains("`offset`")),
            "{main}\n{:?}",
            compiled.diagnostics
        );
    }
    assert_pairs_equal(
        &script(
            "o = input.float(1.7)\no := 2.0\n\
             plot(ta.alma(close, 9, o / 2, 6))\nplot(ta.alma(close, 9, 1, 6))",
        ),
        None,
    );
}

/// A persistent source written after the call cannot be proved fixed. Passed
/// to a `simple` parameter, the written `var` is series (`E0206`).
fn assert_not_fixed(main: &str) {
    let compiled = compile(main, None);
    assert!(!compiled.success, "{main}");
    assert!(
        errors(&compiled.diagnostics)
            .iter()
            .any(|e| matches!(e.code.as_deref(), Some("E0206" | "E0219" | "E0252"))),
        "{main}\n{:?}",
        compiled.diagnostics
    );
}

#[test]
fn persistent_and_alias_sources() {
    for after in [
        "n := 20\n",
        "n += 1\n",
        "for i = 0 to 2\n    n += 1\n",
        "if close > open\n    0\nelse\n    n := 3\n",
    ] {
        assert_not_fixed(&script(&format!(
            "var n = 20 / 2\nplot(ta.rma(close, n / 2))\n{after}"
        )));
        assert_runtime_wma(
            &script(&format!(
                "var n = 20 / 2\nplot(ta.wma(close, n / 2))\n{after}"
            )),
            None,
        );
    }
    // An alias taken after a reassignment is not fixed.
    assert_not_fixed(&script("n = 20 / 2\nn := 4\nh = n\nplot(ta.rma(close, h))"));
    assert_runtime_wma(
        &script("n = 20 / 2\nn := 4\nh = n\nplot(ta.wma(close, h))"),
        None,
    );
    // An alias taken before a later reassignment keeps the earlier value.
    assert_pairs_equal(
        &script("n = 20 / 2\nh = n\nplot(ta.wma(close, h))\nplot(ta.wma(close, 10))\nn := 4"),
        None,
    );
    // A per-bar alias of a `var` that is written later.
    assert_not_fixed(&script(
        "var n = 20 / 2\nh = n\nplot(ta.rma(close, h))\nn := 4",
    ));
    assert_runtime_wma(
        &script("var n = 20 / 2\nh = n\nplot(ta.wma(close, h))\nn := 4"),
        None,
    );
    // Through a helper parameter.
    assert_not_fixed(&script(
        "f(simple int n) =>\n    ta.rma(close, n / 2)\nvar k = 20\nplot(f(k))\nk := 30",
    ));
}

#[test]
fn loop_bodies_reject_stateful_calls_for_int_and_float_sources() {
    let sources = [
        "n = 10\ns = 0.0\nfor i = 0 to 2\n    s += ta.rma(close, n)\n    n := 20\nplot(s)",
        "n = 10\ns = 0.0\nfor i = 0 to 2\n    s += ta.rma(close, n / 2)\n    n := 20\nplot(s)",
        "n = 10\ns = 0.0\nk = 0\nwhile k < 2\n    s += ta.rma(close, n / 2)\n    n += 1\n    k += 1\nplot(s)",
        "f(int k) =>\n    ta.rma(close, k)\nn = 10\ns = 0.0\nfor i = 0 to 2\n    s += f(n / 2)\n    n := 20\nplot(s)",
        "o = 0.85\ns = 0.0\nfor i = 0 to 2\n    s += ta.alma(close, 9, o, 6)\n    o := 0.5\nplot(s)",
        "o = 0.85\ns = 0.0\nfor i = 0 to 2\n    s += ta.alma(close, 9, o / 2, 6)\n    o := 0.5\nplot(s)",
        "o = 0.85\ns = 0.0\nk = 0\nwhile k < 2\n    s += ta.alma(close, 9, o / 2, 6)\n    o += 1\n    k += 1\nplot(s)",
        "g(float k) =>\n    ta.alma(close, 9, k, 6)\no = 0.85\ns = 0.0\nfor i = 0 to 2\n    s += g(o / 2)\n    o := 0.5\nplot(s)",
    ];
    let mut codes = Vec::new();
    for source in sources {
        let compiled = compile(&script(source), None);
        assert!(!compiled.success, "{source}");
        let found: Vec<_> = errors(&compiled.diagnostics)
            .iter()
            .filter_map(|e| e.code.clone())
            .collect();
        assert!(found.iter().any(|c| c == "E0222"), "{source}\n{found:?}");
        codes.push(found);
    }
    // The int and float forms report the same codes.
    for (int, float) in codes[..4].iter().zip(&codes[4..]) {
        assert_eq!(int, float);
    }
}

#[test]
fn tuple_destructuring_does_not_fold() {
    let prefix = "f() =>\n    [20 / 2, 0.85]\n[n, o] = f()\n";
    assert_single_error(
        &script(&format!("{prefix}plot(ta.rma(close, n))")),
        None,
        "E0219",
        &["length"],
    );
    assert_runtime_wma(&script(&format!("{prefix}plot(ta.wma(close, n))")), None);
    assert_pairs_equal(
        &script(&format!(
            "{prefix}plot(ta.alma(close, 9, o, 6))\nplot(ta.alma(close, 9, 0.85, 6))"
        )),
        None,
    );
}

#[test]
fn helper_locals_that_change_do_not_fold() {
    for change in [
        "m += 1",
        "for i = 0 to 2\n        m := m + 1",
        "if close > open\n        0\n    else\n        m := 3",
    ] {
        assert_runtime_wma(
            &script(&format!(
                "f(series float s, simple int n) =>\n    m = n / 2\n    {change}\n    ta.wma(s, m)\nplot(f(close, 20))"
            )),
            None,
        );
        let main = script(&format!(
            "f(series float s, simple int n) =>\n    m = n / 2\n    {change}\n    ta.rma(s, m)\nplot(f(close, 20))"
        ));
        let compiled = compile(&main, None);
        assert!(!compiled.success, "{main}");
        assert!(
            errors(&compiled.diagnostics)
                .iter()
                .any(|e| e.code.as_deref() == Some("E0219")),
            "{main}\n{:?}",
            compiled.diagnostics
        );
    }
    let compiled = compile(
        &script(
            "f(series float s, simple int n) =>\n    n := 3\n    ta.wma(s, n)\nplot(f(close, 20))",
        ),
        None,
    );
    assert!(errors(&compiled.diagnostics)
        .iter()
        .any(|e| e.code.as_deref() == Some("E0217")));
}

#[test]
fn negative_values_round_half_away_from_zero() {
    assert_pairs_equal(
        &script(
            "m = 1.0\no = -5 / 2\n\
             plot(ta.alma(close, 9, math.round(-5 / 2), 6))\nplot(ta.alma(close, 9, -3, 6))\n\
             plot(math.round(-5 / 2))\nplot(-3)\n\
             plot(ta.alma(close, 9, o, 6))\nplot(ta.alma(close, 9, -2.5, 6))\n\
             plot(ta.alma(close, 9, -1 + m * 2, 6))\nplot(ta.alma(close, 9, 1.0, 6))\n\
             plot(ta.alma(close, 9, -(5 / 2), 6))\nplot(ta.alma(close, 9, -2.5, 6))\n\
             plot(ta.alma(close, 9, 0 - 5 / 2, 6))\nplot(ta.alma(close, 9, -2.5, 6))\n\
             plot(ta.alma(close, 9, -math.round(5 / 2), 6))\nplot(ta.alma(close, 9, -3, 6))",
        ),
        None,
    );
    assert_single_error(
        &script("plot(ta.alma(close, 9, -(0 - 9223372036854775807 - 1), 6))"),
        None,
        "E0219",
        &["offset", "must be a finite number, found na"],
    );
    assert_pairs_equal(
        &script(
            "n = 5\nplot(ta.alma(close, 9, -math.round(n / 2), 6))\nplot(ta.alma(close, 9, -3, 6))",
        ),
        None,
    );
}

#[test]
fn folded_values_match_the_run_time_range_of_ints() {
    for (body, param) in [
        ("plot(ta.alma(close, 9, math.round(1e300), 6))", "offset"),
        ("plot(ta.alma(close, 9, int(1e19), 6))", "offset"),
        // An exact int quotient stays an int, so the subtraction overflows.
        (
            "plot(ta.alma(close, 9, 9223372036854775807 - 20 / (2 - 7), 6))",
            "offset",
        ),
        (
            "[b, u, l] = ta.bb(close, 20, math.round(7 / 2) * 4611686018427387904)\nplot(u)",
            "mult",
        ),
    ] {
        assert_single_error(&script(body), None, "E0219", &[param]);
    }
    assert_pairs_equal(
        &script("plot(ta.alma(close, 9, math.round(7 / 2) * 1, 6))\nplot(ta.alma(close, 9, 4, 6))"),
        None,
    );
}

#[test]
fn input_free_lengths_whose_fold_fails_report_e0219() {
    for length in ["n / 0", "math.round(1e300)", "n / 40", "n - 20"] {
        assert_single_error(
            &script(&format!("n = 20\nplot(ta.wma(close, {length}))")),
            None,
            "E0219",
            &["`ta.wma`", "`length`"],
        );
    }
}

/// Fold versus run time: a generated literal-only expression either folds to
/// the value the program computes for it, or reports `E0219`.
mod fold_matches_run_time {
    use super::*;
    use proptest::prelude::*;

    #[derive(Debug, Clone)]
    enum Tree {
        Int(i64),
        Float(f64),
        Neg(Box<Tree>),
        Binary(&'static str, Box<Tree>, Box<Tree>),
        Call(&'static str, Vec<Tree>),
    }

    impl Tree {
        fn source(&self) -> String {
            match self {
                Tree::Int(value) => value.to_string(),
                Tree::Float(value) => format!("{value:?}"),
                Tree::Neg(inner) => format!("-({})", inner.source()),
                Tree::Binary(op, lhs, rhs) => {
                    format!("({} {op} {})", lhs.source(), rhs.source())
                }
                Tree::Call(name, args) => format!(
                    "{name}({})",
                    args.iter().map(Tree::source).collect::<Vec<_>>().join(", ")
                ),
            }
        }

        /// Whether the analyzer types the tree `int`. `int / int` is typed
        /// int although its quotient may keep a fraction; a length reads its
        /// whole part.
        fn is_int(&self) -> bool {
            match self {
                Tree::Int(_) => true,
                Tree::Float(_) => false,
                Tree::Neg(inner) => inner.is_int(),
                Tree::Binary(_, lhs, rhs) => lhs.is_int() && rhs.is_int(),
                Tree::Call("int" | "math.floor" | "math.ceil" | "math.round", _) => true,
                Tree::Call("float" | "math.sqrt", _) => false,
                Tree::Call("math.abs", args) => args[0].is_int(),
                Tree::Call(_, args) => args.iter().all(Tree::is_int),
            }
        }
    }

    fn tree() -> impl Strategy<Value = Tree> {
        let leaf = prop_oneof![
            prop::sample::select(vec![
                0_i64,
                1,
                2,
                5,
                7,
                20,
                4_611_686_018_427_387_904,
                9_223_372_036_854_775_807,
            ])
            .prop_map(Tree::Int),
            prop::sample::select(vec![0.5_f64, 1.7, 2.5, 1e300]).prop_map(Tree::Float),
        ];
        leaf.prop_recursive(3, 16, 2, |inner| {
            prop_oneof![
                inner.clone().prop_map(|t| Tree::Neg(Box::new(t))),
                (
                    prop::sample::select(vec!["+", "-", "*", "/", "%"]),
                    inner.clone(),
                    inner.clone()
                )
                    .prop_map(|(op, l, r)| Tree::Binary(
                        op,
                        Box::new(l),
                        Box::new(r)
                    )),
                (
                    prop::sample::select(vec![
                        "int",
                        "float",
                        "math.floor",
                        "math.ceil",
                        "math.round",
                        "math.abs",
                        "math.sqrt",
                    ]),
                    inner.clone()
                )
                    .prop_map(|(name, arg)| Tree::Call(name, vec![arg])),
                (
                    prop::sample::select(vec!["math.min", "math.max"]),
                    inner.clone(),
                    inner
                )
                    .prop_map(|(name, a, b)| Tree::Call(name, vec![a, b])),
            ]
        })
    }

    fn number(value: &Value) -> Option<f64> {
        match value {
            Value::Int(v) => Some(*v as f64),
            Value::Float(v) if v.is_finite() => Some(*v),
            _ => None,
        }
    }

    fn plots(body: &str) -> RunResult {
        run(&script(body), None)
    }

    /// `expr` as the argument either folds to `expected` (or the
    /// equivalent literal) or reports exactly one `E0219`.
    fn check(call: &str, expected: Option<String>) -> Result<(), TestCaseError> {
        let folded = plots(&format!("plot({call})"));
        match expected {
            Some(literal_call) => {
                prop_assert!(
                    folded.diagnostics.is_empty(),
                    "{call}: {:?}",
                    folded.diagnostics
                );
                let literal = plots(&format!("plot({literal_call})"));
                prop_assert!(literal.diagnostics.is_empty(), "{literal_call}");
                prop_assert_eq!(
                    &folded.plots[0].values,
                    &literal.plots[0].values,
                    "{}",
                    call
                );
            }
            None => {
                let errors = errors(&folded.diagnostics);
                prop_assert_eq!(errors.len(), 1, "{}: {:?}", call, errors);
                prop_assert_eq!(errors[0].code.as_deref(), Some("E0219"), "{}", call);
            }
        }
        Ok(())
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn literal_only_calculations(tree in tree()) {
            let expr = tree.source();
            let at_run_time = plots(&format!("plot({expr})"));
            prop_assume!(errors(&at_run_time.diagnostics).is_empty());
            let value = at_run_time.plots[0].values.first().and_then(number);

            check(
                &format!("ta.alma(close, 9, {expr}, 6)"),
                value.map(|v| format!("ta.alma(close, 9, {v:?}, 6)")),
            )?;
            check(
                &format!("ta.alma(close, 9, 0.85, {expr})"),
                value
                    .filter(|v| *v > 0.0)
                    .map(|v| format!("ta.alma(close, 9, 0.85, {v:?})")),
            )?;
            if tree.is_int() {
                let length = value
                    .map(f64::trunc)
                    .filter(|v| (1.0..=100_000.0).contains(v));
                check(
                    &format!("ta.rma(close, {expr})"),
                    length.map(|v| format!("ta.rma(close, {})", v as i64)),
                )?;
            }
        }
    }
}

/// A calculated `ta.wma` length that reads no input keeps the fixed engine
/// call, through a library too, so it never needs a run-time length.
#[test]
fn library_hull_keeps_fixed_wma_calls() {
    let compiled = compile_with_libraries(
        &importer("plot(c.hull(close, 20))"),
        &libraries(Some(
            "export hull(series float src, simple int len) =>\n    \
             ta.wma(2 * ta.wma(src, len / 2) - ta.wma(src, len), math.round(math.sqrt(len)))\n",
        )),
        CompileOptions {
            emit_hir: true,
            ..CompileOptions::default()
        },
    );
    assert!(
        compiled.diagnostics.is_empty(),
        "{:?}",
        compiled.diagnostics
    );
    let hir = compiled.hir_debug.expect("the HIR dump");
    assert_eq!(hir.matches("CallTaState ta.wma").count(), 3, "{hir}");
    assert!(!hir.contains("TaCallDynamic"), "{hir}");
}

#[test]
fn float_parameters_fold_their_int_arguments_as_floats() {
    // 9007199254740993 widens to 9007199254740992.0 in a `float` parameter,
    // so the run-time remainder is 2, not the int remainder 3.
    assert_pairs_equal(
        &script(
            "f(simple float n) => ta.alma(close, 9, math.round(n) % 10, 6)\n\
             g(simple float n) => ta.rma(close, int(math.round(n) % 10) + 1)\n\
             h(simple float n) => ta.alma(close, 9, n / 2, 6)\n\
             plot(f(9007199254740993))\nplot(ta.alma(close, 9, 2, 6))\n\
             plot(g(9007199254740993))\nplot(ta.rma(close, 3))\n\
             plot(h(7))\nplot(ta.alma(close, 9, 3.5, 6))\n\
             float o = 9007199254740993\n\
             plot(ta.alma(close, 9, math.round(o) % 10, 6))\nplot(ta.alma(close, 9, 2, 6))",
        ),
        None,
    );
}

#[test]
fn max_bars_back_accepts_a_calculated_length() {
    let main = script("max_bars_back(close, 1201 / 2)\nplot(close)");
    assert_clean(&main, None);
    let compiled = compile(&main, None);
    assert_eq!(compiled.program.unwrap().metadata.max_bars_back, 600);
    let input_length = script("n = input.int(10)\nmax_bars_back(close, n / 2)\nplot(close)");
    let compiled = compile(&input_length, None);
    assert!(!compiled.success, "{:?}", compiled.diagnostics);
    let errors = errors(&compiled.diagnostics);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code.as_deref(), Some("E0206"), "{errors:?}");
}

#[test]
fn a_series_parameter_cannot_freeze_the_previous_bars_length() {
    for inner in ["g(v)", "h(v)"] {
        for name in [
            "highest", "lowest", "median", "mode", "range", "wma", "sma", "vwma", "ema", "rsi",
            "stdev",
        ] {
            let source = format!(
                "g(series int q) => ta.{name}(close, q)\nh(series int r) => g(r)\n\
                 f() =>\n    var int v = 3\n    x = {inner}\n    if bar_index == 9\n        v := 6\n    x\nplot(f())\n"
            );
            if matches!(name, "ema" | "rsi" | "stdev") {
                assert_single_error(&script(&source), None, "E0252", &[name, "length"]);
            } else {
                assert_pairs_equal(
                    &script(&format!(
                        "{source}plot(ta.{name}(close, bar_index < 10 ? 3 : 6))"
                    )),
                    None,
                );
            }
        }
    }
}

#[test]
fn a_simple_annotation_preserves_a_known_numeric_initializer() {
    for (extra, factor, mult, start, offset) in [
        ("", "3.0", "1.5", "0.02", "0.85"),
        (" / 2", "1.5", "0.75", "0.01", "0.425"),
    ] {
        assert_pairs_equal(
            &script(&format!(
                "simple float k = 3.0\nsimple float m = 1.5\nsimple float a = 0.02\nsimple float o = 0.85\n\
                 [st1, d1] = ta.supertrend(k{extra}, 10)\n[st2, d2] = ta.supertrend({factor}, 10)\n\
                 plot(st1)\nplot(st2)\nplot(d1)\nplot(d2)\n\
                 [_, u1, _] = ta.kc(close, 10, m{extra})\n[_, u2, _] = ta.kc(close, 10, {mult})\n\
                 plot(u1)\nplot(u2)\nplot(ta.sar(a{extra}, 0.02, 0.2))\nplot(ta.sar({start}, 0.02, 0.2))\n\
                 plot(ta.alma(close, 9, o{extra}, 6))\nplot(ta.alma(close, 9, {offset}, 6))"
            )),
            None,
        );
    }
}

#[test]
fn a_skipped_reset_does_not_make_a_persistent_length_fixed() {
    for (activation, changes_at) in [
        ("    once\n        first := true", 2),
        ("    var float started = if true\n        first := true\n        1.0\n    else\n        0.0", 2),
        ("    for i = 0 to 1\n        first := false\n        break\n        first := true", 1),
        ("    for i = 0 to 1\n        first := false\n        continue\n        first := true", 1),
    ] {
        for name in ["sma", "wma", "rsi", "ema", "stdev"] {
            let source = format!(
                "f() =>\n    var int n = 2\n    x = ta.{name}(close, n)\n    first = false\n{activation}\n    if not first\n        n := 5\n    x\nplot(f())\n"
            );
            if matches!(name, "sma" | "wma") {
                let reference = format!("plot(ta.{name}(close, bar_index < {changes_at} ? 2 : 5))");
                assert_pairs_equal(&script(&format!("{source}{reference}")), None);
            } else {
                assert_single_error(&script(&source), None, "E0252", &[name, "length"]);
            }
        }
    }
}

#[test]
fn a_library_global_length_uses_the_value_on_the_current_bar() {
    let library = |name: &str| {
        format!(
            "var int n = 3\nx = ta.{name}(close, n)\nif bar_index == 9\n    n := 6\nexport read() => x"
        )
    };
    let plot = "plot(c.read())";
    assert_pairs_equal(
        &importer(&format!(
            "{plot}\nplot(ta.wma(close, bar_index < 10 ? 3 : 6))"
        )),
        Some(&library("wma")),
    );
    assert_single_error(
        &importer(plot),
        Some(&library("ema")),
        "E0252",
        &["ema", "length"],
    );
    assert_pairs_equal(
        &script("f(change) =>\n    var int n = 3\n    x = ta.ema(close, n)\n    if change\n        n := 6\n    x\nplot(f(false))\nplot(ta.ema(close, 3))"),
        None,
    );
}

#[test]
fn simple_numeric_initializers_keep_their_helper_scope() {
    assert_pairs_equal(
        &script(
            "f(simple float k) =>\n    simple float x = k\n    ta.alma(close, 9, x / 2, 6)\n\
             simple float x = 0.85\nplot(f(x))\nplot(ta.alma(close, 9, 0.425, 6))\n\
             plot(f(0.4))\nplot(ta.alma(close, 9, 0.2, 6))\n\
             plot(ta.alma(close, 9, x, 6))\nplot(ta.alma(close, 9, 0.85, 6))",
        ),
        None,
    );
    assert_pairs_equal(
        &importer("simple float o = 0.85\nplot(c.smooth(close, o))\nplot(ta.alma(close, 9, 0.425, 6))"),
        Some("export smooth(series float s, simple float k) =>\n    simple float o = k\n    ta.alma(s, 9, o / 2, 6)\n"),
    );
}

#[test]
fn simple_numeric_initializers_do_not_survive_mutation() {
    // The value written is the same on every bar, and the call reads it.
    for (body, value) in [
        ("simple float o = 0.85\no := 0.4\nplot(ta.alma(close, 9, o, 6))", "0.4"),
        ("simple float o = 0.85\no /= 2\nplot(ta.alma(close, 9, o, 6))", "0.425"),
        (
            "f() =>\n    simple float o = 0.85\n    o := 0.4\n    ta.alma(close, 9, o, 6)\nplot(f())",
            "0.4",
        ),
        (
            "simple float o = syminfo.mintick\nplot(ta.alma(close, 9, o, 6))",
            "syminfo.mintick",
        ),
        ("simple float o = syminfo.mintick\nplot(ta.alma(close, 9, o, 6))", "0.01"),
        // Nothing changes this variable.
        ("varip simple float o = 0.85\nplot(ta.alma(close, 9, o, 6))", "0.85"),
    ] {
        assert_pairs_equal(
            &script(&format!("{body}\nplot(ta.alma(close, 9, {value}, 6))")),
            None,
        );
    }
    for body in [
        "var simple float o = 0.85\nplot(ta.alma(close, 9, o, 6))\no := 0.4",
        "f() =>\n    var simple float o = 0.85\n    v = ta.alma(close, 9, o, 6)\n    o := 0.4\n    v\nplot(f())",
        "varip simple float o = 0.85\nplot(ta.alma(close, 9, o, 6))\no := 0.4",
        "var simple float o = 0.85\nf() => ta.alma(close, 9, o, 6)\nplot(f())\no := 0.4",
        "series float o = 0.85\nplot(ta.alma(close, 9, o, 6))",
    ] {
        assert_not_fixed(&script(body));
    }
    assert_single_error(
        &script("simple float k = 0.0\nplot(ta.sar(k, 0.02, 0.2))"),
        None,
        "E0219",
        &["start", "must be greater than zero"],
    );
}

#[test]
fn a_simple_numeric_initializer_does_not_change_qualifiers_or_input_selection() {
    assert_single_error(
        &script("simple float o = 0.85\nconst float c = o\nplot(close)"),
        None,
        "E0226",
        &["const", "simple"],
    );
    assert_pairs_equal(
        &script("simple float o = 0.85\nbefore = o\no := 0.4\nplot(ta.alma(close, 9, before, 6))\nplot(ta.alma(close, 9, 0.85, 6))"),
        None,
    );
    let source = script(
        "simple float k = input.float(0.85)\nplot(ta.alma(close, 9, k, 6))\nplot(ta.alma(close, 9, 0.4, 6))",
    );
    let mut options = RunOptions::default();
    options
        .inputs
        .insert(0, pinewasm_hir::InputValue::Float(0.4));
    let result = compile_and_run_with_libraries(
        &source,
        &[],
        &market(),
        CompileOptions::default(),
        &options,
    );
    assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
    assert!(
        result.runtime_errors.is_empty(),
        "{:?}",
        result.runtime_errors
    );
    assert_eq!(result.plots[0].values, result.plots[1].values);
    assert!(result.plots[0].values.iter().any(|v| !v.is_na()));
}
