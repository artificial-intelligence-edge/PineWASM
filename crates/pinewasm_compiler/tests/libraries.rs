//! End-to-end library/import/export tests.
//!
//! A library source `export`s a function; a main script imports it and calls it
//! through the alias; the plotted value is asserted concretely, proving the
//! exported function is inlined at the call site exactly like a local function.

use pinewasm_compiler::{
    compile, compile_and_run_with_libraries, compile_with_libraries, CompileOptions, MarketData,
    RunOptions, Value,
};

/// The library source imported by the tests below. It exports `dbl` (doubles
/// its argument) and keeps `half` private (non-exported).
const MATH_LIB: &str = r#"//@version=6
library("MathLib")

export dbl(float x) =>
    x * 2

half(x) =>
    x / 2
"#;

fn libs() -> Vec<(String, String)> {
    vec![("me/MathLib/1".to_string(), MATH_LIB.to_string())]
}

/// Four flat bars so a constant plotted value is unambiguous.
fn flat_data() -> MarketData {
    MarketData {
        open: vec![1.0, 1.0, 1.0, 1.0],
        high: vec![1.0, 1.0, 1.0, 1.0],
        low: vec![1.0, 1.0, 1.0, 1.0],
        close: vec![1.0, 1.0, 1.0, 1.0],
        volume: vec![1.0, 1.0, 1.0, 1.0],
        ..MarketData::default()
    }
}

#[test]
fn statements_may_follow_the_library_declaration_on_its_line() {
    let library =
        "//@version=6\nlibrary(\"L\"), FACTOR = 3, export triple(float x) => x * FACTOR\n";
    let main = "//@version=6\nindicator(\"Importer\"), import me/L/1 as l\nplot(l.triple(14))\n";
    let run = compile_and_run_with_libraries(
        main,
        &[("me/L/1".to_string(), library.to_string())],
        &flat_data(),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(run.diagnostics.is_empty(), "{:?}", run.diagnostics);
    assert_eq!(run.plots[0].values, vec![Value::Float(42.0); 4]);
}

#[test]
fn exported_function_is_inlined_and_plots_42() {
    let main = r#"//@version=6
indicator("Importer")
import me/MathLib/1 as math
plot(math.dbl(21))
"#;
    let run = compile_and_run_with_libraries(
        main,
        &libs(),
        &flat_data(),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        run.compile.as_ref().unwrap().success,
        "compile failed: {:?}",
        run.diagnostics
    );
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    // 21 * 2 = 42 on every bar.
    for (bar, v) in run.plots[0].values.iter().enumerate() {
        assert_eq!(*v, Value::Float(42.0), "bar {bar} plotted wrong value");
    }
}

#[test]
fn default_alias_is_the_library_name() {
    // Omitting `as alias` defaults the alias to the library name.
    let main = r#"//@version=6
indicator("Importer")
import me/MathLib/1
plot(MathLib.dbl(5))
"#;
    let run = compile_and_run_with_libraries(
        main,
        &libs(),
        &flat_data(),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        run.compile.as_ref().unwrap().success,
        "{:?}",
        run.diagnostics
    );
    assert_eq!(run.plots[0].values[0], Value::Float(10.0));
}

#[test]
fn imported_function_uses_a_series_argument() {
    // The exported function inlines with a *series* argument (close), so it must
    // recompute per bar — proving the inline is per-call-site, not a constant.
    let main = r#"//@version=6
indicator("Importer")
import me/MathLib/1 as math
plot(math.dbl(close))
"#;
    let data = MarketData {
        open: vec![1.0, 2.0, 3.0, 4.0],
        high: vec![1.0, 2.0, 3.0, 4.0],
        low: vec![1.0, 2.0, 3.0, 4.0],
        close: vec![1.0, 2.0, 3.0, 4.0],
        volume: vec![1.0, 1.0, 1.0, 1.0],
        ..MarketData::default()
    };
    let run = compile_and_run_with_libraries(
        main,
        &libs(),
        &data,
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        run.compile.as_ref().unwrap().success,
        "{:?}",
        run.diagnostics
    );
    let vals = &run.plots[0].values;
    assert_eq!(vals[0], Value::Float(2.0));
    assert_eq!(vals[1], Value::Float(4.0));
    assert_eq!(vals[2], Value::Float(6.0));
    assert_eq!(vals[3], Value::Float(8.0));
}

#[test]
fn unresolved_import_is_e0243() {
    let main = r#"//@version=6
indicator("Importer")
import you/Missing/1 as m
plot(m.dbl(1))
"#;
    // The library is not in the provided map (empty), so the import is
    // unresolved.
    let compiled = compile_with_libraries(main, &[], CompileOptions::default());
    assert!(!compiled.success);
    assert!(
        compiled
            .diagnostics
            .iter()
            .any(|d| d.code.as_deref() == Some("E0243")),
        "expected E0243, got {:?}",
        compiled.diagnostics
    );
}

#[test]
fn export_in_an_indicator_is_e0243() {
    let src = r#"//@version=6
indicator("NotALibrary")
export dbl(float x) =>
    x * 2
plot(close)
"#;
    let compiled = compile(src, CompileOptions::default());
    assert!(!compiled.success);
    assert!(
        compiled
            .diagnostics
            .iter()
            .any(|d| d.code.as_deref() == Some("E0243")),
        "expected E0243, got {:?}",
        compiled.diagnostics
    );
}

#[test]
fn calling_a_private_function_via_alias_is_e0243() {
    let main = r#"//@version=6
indicator("Importer")
import me/MathLib/1 as math
plot(math.half(10))
"#;
    let compiled = compile_with_libraries(main, &libs(), CompileOptions::default());
    assert!(!compiled.success);
    assert!(
        compiled
            .diagnostics
            .iter()
            .any(|d| d.code.as_deref() == Some("E0243")),
        "expected E0243 (not exported), got {:?}",
        compiled.diagnostics
    );
}

#[test]
fn omitted_required_argument_of_an_exported_function_is_e0224() {
    // `b` has no default but follows `a`, which has one: `lib.g(5.0)` is
    // within the argument count yet leaves `b` without a value. This is a
    // diagnostic, not an inliner panic.
    let lib = r#"//@version=6
library("DefLib")

export g(float a = 1.0, float b) =>
    a + b
"#;
    let libs = vec![("me/DefLib/1".to_string(), lib.to_string())];
    let main = r#"//@version=6
indicator("Importer")
import me/DefLib/1 as lib
plot(lib.g(5.0))
"#;
    let compiled = compile_with_libraries(main, &libs, CompileOptions::default());
    assert!(!compiled.success);
    let errors: Vec<_> = compiled
        .diagnostics
        .iter()
        .filter(|d| d.is_error())
        .collect();
    assert_eq!(errors.len(), 1, "{:?}", compiled.diagnostics);
    assert_eq!(errors[0].code.as_deref(), Some("E0224"));
    assert_eq!(errors[0].message, "`g` is missing required argument `b`");
    // Supplying `b` compiles.
    let main_ok = main.replace("lib.g(5.0)", "lib.g(5.0, 2.0)");
    let compiled = compile_with_libraries(&main_ok, &libs, CompileOptions::default());
    assert!(compiled.success, "{:?}", compiled.diagnostics);
}

#[test]
fn a_library_script_compiles_standalone() {
    // The library itself is a valid standalone script (no importer needed).
    let compiled = compile(MATH_LIB, CompileOptions::all());
    assert!(
        compiled.success,
        "library failed to compile standalone: {:?}",
        compiled.diagnostics
    );
}

// ===== Independent-compilation semantics (library linking): a library's exported
// function resolves its free names (sibling calls, private helpers, top-level
// globals, its own imports) against the LIBRARY namespace, so an importer can
// never hijack a library-internal name, and a library-internal name never leaks
// into the importer. =====

/// Compile+run `main` with `libs`, asserting success, and return the first
/// plot's first-bar value.
fn first_plot(main: &str, libs: &[(String, String)]) -> Value {
    let run = compile_and_run_with_libraries(
        main,
        libs,
        &flat_data(),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        run.compile.as_ref().unwrap().success,
        "compile failed: {:?}",
        run.diagnostics
    );
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    run.plots[0].values[0].clone()
}

/// An exported function takes a source input like any other series.
#[test]
fn an_exported_function_reads_a_volume_source() {
    let lib = "//@version=6\nlibrary(\"Lib\")\nexport twice(series float source) => source * 2 + nz(source[1])\n";
    let main = "//@version=6\nindicator(\"t\")\nimport audit/Lib/1 as lib\nsrc = input.source(volume)\nplot(lib.twice(src))\n";
    assert_eq!(
        first_plot(main, &[("audit/Lib/1".into(), lib.into())]),
        Value::Float(flat_data().volume[0] * 2.0)
    );
}

/// A library whose exported `foo` calls a PRIVATE helper `bar`.
const PRIVATE_SIBLING_LIB: &str = r#"//@version=6
library("SibLib")
bar(x) =>
    x + 100
export foo(float x) =>
    bar(x)
"#;

#[test]
fn exported_calls_private_helper_uses_library_helper() {
    // The library helper adds 100; the importer defines a same-named `bar` that
    // multiplies by 1000. The exported function must call the LIBRARY's `bar`.
    let main = r#"//@version=6
indicator("Importer")
import me/SibLib/1 as sib
bar(x) =>
    x * 1000
plot(sib.foo(5))
"#;
    let libs = vec![("me/SibLib/1".to_string(), PRIVATE_SIBLING_LIB.to_string())];
    assert_eq!(first_plot(main, &libs), Value::Float(105.0));
}

#[test]
fn importer_same_named_function_still_works_for_the_importer() {
    // The importer's own `bar` is unaffected by the library's `bar`.
    let main = r#"//@version=6
indicator("Importer")
import me/SibLib/1 as sib
bar(x) =>
    x * 1000
plot(bar(5))
"#;
    let libs = vec![("me/SibLib/1".to_string(), PRIVATE_SIBLING_LIB.to_string())];
    assert_eq!(first_plot(main, &libs), Value::Float(5000.0));
}

#[test]
fn exported_calls_private_helper_without_importer_defining_it() {
    // With no same-named importer function, the private helper still resolves
    // (it must NOT surface as E0202 "unknown function" in the importer).
    let main = r#"//@version=6
indicator("Importer")
import me/SibLib/1 as sib
plot(sib.foo(5))
"#;
    let libs = vec![("me/SibLib/1".to_string(), PRIVATE_SIBLING_LIB.to_string())];
    assert_eq!(first_plot(main, &libs), Value::Float(105.0));
}

/// A library whose exported `outer` calls an exported sibling `inner`.
const EXPORTED_SIBLING_LIB: &str = r#"//@version=6
library("PairLib")
export inner(float x) =>
    x + 7
export outer(float x) =>
    inner(x) * 2
"#;

#[test]
fn exported_calls_exported_sibling() {
    let main = r#"//@version=6
indicator("Importer")
import me/PairLib/1 as p
plot(p.outer(3))
"#;
    let libs = vec![("me/PairLib/1".to_string(), EXPORTED_SIBLING_LIB.to_string())];
    // (3 + 7) * 2 = 20.
    assert_eq!(first_plot(main, &libs), Value::Float(20.0));
}

/// A library whose exported `foo` reads a top-level global `MULT`.
const GLOBAL_LIB: &str = r#"//@version=6
library("GlobLib")
MULT = 3
export foo(float x) =>
    x * MULT
"#;

#[test]
fn exported_uses_library_global_not_importer_global() {
    // The importer defines its own `MULT = 1000`; the exported function must use
    // the LIBRARY's `MULT = 3`.
    let main = r#"//@version=6
indicator("Importer")
import me/GlobLib/1 as g
MULT = 1000
plot(g.foo(5))
"#;
    let libs = vec![("me/GlobLib/1".to_string(), GLOBAL_LIB.to_string())];
    assert_eq!(first_plot(main, &libs), Value::Float(15.0));
}

#[test]
fn importer_same_named_global_still_works_for_the_importer() {
    let main = r#"//@version=6
indicator("Importer")
import me/GlobLib/1 as g
MULT = 1000
plot(MULT)
"#;
    let libs = vec![("me/GlobLib/1".to_string(), GLOBAL_LIB.to_string())];
    assert_eq!(first_plot(main, &libs), Value::Float(1000.0));
}

#[test]
fn exported_uses_library_global_when_importer_lacks_it() {
    // No importer `MULT` at all: the library global must still resolve (not
    // E0201 "unknown variable").
    let main = r#"//@version=6
indicator("Importer")
import me/GlobLib/1 as g
plot(g.foo(5))
"#;
    let libs = vec![("me/GlobLib/1".to_string(), GLOBAL_LIB.to_string())];
    assert_eq!(first_plot(main, &libs), Value::Float(15.0));
}

#[test]
fn library_inputs_in_unused_exports_fail_at_declaration_in_both_source_kinds() {
    use pinewasm_span::SourceId;

    let main = "//@version=6\nindicator(\"Importer\")\nimport me/L/1 as lib\nplot(lib.good())\n";
    for (signature, callee) in [
        ("bad(int a) => a + input.int(11)", "input.int"),
        ("bad(int a) => input(2) + a", "input"),
        ("bad(int a = input.int(1)) => a", "input.int"),
        ("method bad(float v) => v + input.source(close)", "input.source"),
        ("bad(float a) =>\n    n = if close > 0\n        input.float(2.0)\n    else\n        a\n    n", "input.float"),
    ] {
        let library = format!("//@version=6\nlibrary(\"L\")\nexport good() => 42\nexport {signature}\n");
        let libraries = [("me/L/1".to_owned(), library.clone())];
        for (source, result) in [
            (SourceId::MAIN, compile(&library, CompileOptions::default())),
            (SourceId(1), compile_with_libraries(main, &libraries, CompileOptions::default())),
        ] {
            assert!(!result.success && result.program.is_none(), "{signature}");
            let error = result.diagnostics.iter().find(|d| d.code.as_deref() == Some("E0243") && d.message.contains("library input")).unwrap_or_else(|| panic!("{signature}: {:?}", result.diagnostics));
            assert!(error.message.contains("`bad`"));
            let reports = result.diagnostics.iter().filter(|d| d.code.as_deref() == Some("E0243"));
            assert_eq!(reports.count(), 1, "{signature}: {:?}", result.diagnostics);
            for name in [callee, "bad"] {
                assert!(error.labels.iter().any(|label| {
                    let span = label.span;
                    span.source == source && &library[usize::try_from(span.start).unwrap()..usize::try_from(span.end).unwrap()] == name
                }), "{signature}: {error:?}");
            }
        }
    }
}

#[test]
fn exported_inputs_follow_resolved_library_reads_and_private_calls() {
    let main = "//@version=6\nindicator(\"Importer\")\nimport me/L/1 as lib\nplot(lib.work(3))\n";
    for body in [
        "export work(int a) => a + input.int(11)",
        "n = input.int(2)\nexport work(int a) => a + n",
        "n = input.source(close)\nexport work(int a) => a + n",
        "n = input.int(2)\nm = n * 2\nexport work(int a) => a + m",
        "n = input.int(2)\nexport work(int a, int b = n) => a + b",
        "n = 0\nn := input.int(2)\nexport work(int a) => a + n",
        "n = 0\nif input.bool(true)\n    n := 1\nexport work(int a) => a + n",
        "enabled = input.bool(true)\nn = 0\nif enabled\n    n := 1\nexport work(int a) => a + n",
        "n = 1\nfor i = 0 to input.int(2)\n    n += i\nexport work(int a) => a + n",
        "n = 1\nfor i = 0 to 3\n    if input.bool(true)\n        break\n    n += i\nexport work(int a) => a + n",
        "n = 0\nm = input.int(2)\nn := m\nm := n + 1\nexport work(int a) => a + n",
        "hidden() => input.int(2)\nn = hidden()\nexport work(int a) => a + n",
        "hidden() => input.int(2)\nexport work(int a) => a + hidden()",
        "n = input.int(2)\nexport method work(int a) => a + n",
    ] {
        let library = format!("//@version=6\nlibrary(\"L\")\n{body}\n");
        let libraries = [("me/L/1".to_owned(), library)];
        let result = compile_with_libraries(main, &libraries, CompileOptions::default());
        assert!(!result.success && result.program.is_none(), "{body}");
        let error = result
            .diagnostics
            .iter()
            .find(|d| d.code.as_deref() == Some("E0243") && d.message.contains("library input"))
            .unwrap_or_else(|| panic!("{body}: {:?}", result.diagnostics));
        assert!(error.message.contains("`work`"));
        assert!(
            error
                .labels
                .iter()
                .filter(|label| label.span.source == pinewasm_span::SourceId(1))
                .count()
                >= 2
        );
        if !body.contains("a + input.int") {
            assert!(error
                .labels
                .iter()
                .any(|label| label.span.source == pinewasm_span::SourceId::MAIN));
        }
    }
}

#[test]
fn caller_inputs_and_unrelated_library_inputs_leave_an_export_valid() {
    let library = r#"//@version=6
library("L")
n = input.int(100)
hidden() => input.int(8)
privateDemo() => n + hidden()
export first(int n) => n + 1
export second(int input) =>
    n = input + 2
    n
export method third(int n) => n + 3
"#;
    let main = r#"//@version=6
indicator("Importer")
import me/L/1 as lib
n = input.int(10)
plot(lib.first(input.int(20)))
plot(lib.second(n))
plot(n.third())
"#;
    let libraries = [("me/L/1".to_owned(), library.to_owned())];
    assert_eq!(
        first_bar_values(main, &libraries),
        [Value::Float(21.0), Value::Float(12.0), Value::Float(13.0)]
    );
}

#[test]
fn initializing_a_nested_import_does_not_attribute_its_demo_inputs_to_the_caller() {
    let inner = r#"//@version=6
library("Inner")
demo = input.int(9)
privateDemo() => demo
export double(float value) => value * 2
"#;
    let outer = r#"//@version=6
library("Outer")
import me/Inner/1 as dep
export work(float value) => dep.double(value) + 1
"#;
    let libraries = [
        ("me/Outer/1".to_owned(), outer.to_owned()),
        ("me/Inner/1".to_owned(), inner.to_owned()),
    ];
    let main =
        "indicator(\"Importer\")\nimport me/Outer/1 as lib\nplot(lib.work(input.float(4.0)))\n";
    assert_eq!(first_plot(main, &libraries), Value::Float(9.0));
}

#[test]
fn library_exports_cannot_depend_on_global_reference_values() {
    use pinewasm_span::SourceId;

    let main = "//@version=6\nindicator(\"Importer\")\nimport me/L/1 as lib\nplot(lib.size())\n";
    for body in [
        "var a = array.new<float>()\na.push(1.0)\nexport size() => a.size()",
        "a = array.from(1, 2)\nexport size() => array.size(a)",
        "var a = map.new<string, float>()\na.put(\"x\", 1.0)\nexport size() => a.size()",
        "var a = matrix.new<float>(2, 2)\nexport size() => a.rows()",
        "type P\n    int value\na = P.new(1)\na.value := 5\nexport size() => a.value",
        "a = array.new<int>()\nread() => a.size()\nexport size() => read()",
        "a = array.new<int>()\nadd() =>\n    a.push(1)\n    1\nx = add()\ny = x + 1\nexport size() => y",
        "a = array.new<int>()\nexport size(int n = a.size()) => n",
        "a = array.new<int>()\nn = 0\nif a.size() > 0\n    n := 1\nexport size() => n",
        "a = array.new<int>()\nn = 0\nif true\n    k = a.size()\n    n := k\nexport size() => n",
        "a = array.from(1, 2)\nn = 0\nfor value in a\n    n := 1\nexport size() => n",
        "a = line.new(0, 1.0, 1, 2.0)\nline.set_y1(a, 5.0)\nexport size() => line.get_y1(a)",
        // The object only decides whether a scalar is written: through a
        // `switch` subject and a later arm, an early exit from a loop, a
        // helper with a condition of its own, a branch that gives a value,
        // and a variable that gets its value further down.
        "a = array.new<int>()\nn = 0\nswitch a.size()\n    1 => n := 7\n    => n := 3\nexport size() => n",
        "a = array.new<int>()\nn = 0\nswitch\n    close < 0 => n := 9\n    a.size() > 0 => n := 1\nexport size() => n",
        "a = array.new<int>()\nn = 0\nfor i = 1 to 5\n    if a.size() > 0\n        break\n    n := i\nexport size() => n",
        "a = array.new<int>()\nn = 0\nfor i = 1 to 5\n    if a.size() > 0\n        continue\n    n := i\nexport size() => n",
        "a = array.new<int>()\nhas() =>\n    r = false\n    if a.size() > 0\n        r := true\n    r\nn = 0\nif has()\n    n := 1\nexport size() => n",
        "a = array.new<int>()\nhas() =>\n    r = false\n    if a.size() > 0\n        r := true\n    r\nn = 0\nwhile has() and n < 3\n    n += 1\nexport size() => n",
        "a = array.new<int>()\nn = 0\nx = if a.size() > 0\n    n := 1\n    2\nelse\n    3\nexport size() => n + 0 * x",
        "a = array.new<int>()\nvar m = 0\nn = 0\nif m > 0\n    n := 1\nm := a.size()\nexport size() => n",
    ] {
        let library = format!("//@version=6\nlibrary(\"L\")\n{body}\n");
        let libraries = [("me/L/1".to_owned(), library.clone())];
        let result = compile_with_libraries(main, &libraries, CompileOptions::default());
        assert!(!result.success && result.program.is_none(), "{body}");
        let error = result
            .diagnostics
            .iter()
            .find(|d| d.code.as_deref() == Some("E0243") && d.message.contains("global object"))
            .unwrap_or_else(|| panic!("{body}: {:?}", result.diagnostics));
        assert!(error.message.contains("`size`") && error.message.contains("`a`"));
        for name in ["a", "size"] {
            assert!(
                error.labels.iter().any(|label| {
                    let span = label.span;
                    span.source == SourceId(1)
                        && &library[span.start as usize..span.end as usize] == name
                }),
                "{body}: {error:?}"
            );
        }
        let call = main.find("lib.size()").expect("the call") as u32;
        assert!(
            error.labels.iter().any(|label| {
                label.span.source == SourceId(0)
                    && (label.span.start..label.span.end).contains(&call)
            }),
            "{body}: {error:?}"
        );
    }
}

/// The library's own code can call such an export. Only a call through an
/// import reads the object that the importer never fills.
#[test]
fn an_export_that_the_script_does_not_call_is_not_checked() {
    let library = r#"//@version=6
library("L")
a = array.new<int>()
a.push(1)
export g() => a.size()
n = g()
export f() => n
export other() => 1
"#;
    let libraries = [("me/L/1".to_owned(), library.to_owned())];
    let main = |call| format!("indicator(\"t\")\nimport me/L/1 as lib\nplot(lib.{call}())\n");
    assert_eq!(first_plot(&main("other"), &libraries), Value::Float(1.0));
    for call in ["f", "g"] {
        let result = compile_with_libraries(&main(call), &libraries, CompileOptions::default());
        let errors: Vec<_> = result
            .diagnostics
            .iter()
            .filter(|d| d.code.as_deref() == Some("E0243"))
            .collect();
        assert_eq!(errors.len(), 1, "{call}: {:?}", result.diagnostics);
        assert!(errors[0].message.contains(&format!("`{call}`")));
    }
}

/// Conditions that do not read an object keep a library's scalars usable.
#[test]
fn scalar_library_globals_with_control_flow_stay_accepted() {
    let library = r#"//@version=6
library("L")
threshold = 3
n = 0
switch threshold
    3 => n := 7
    => n := 1
m = 0
for i = 1 to 5
    if i > threshold
        break
    m := i
export both() => n * 10 + m
"#;
    let libraries = [("me/L/1".to_owned(), library.to_owned())];
    let main = "indicator(\"t\")\nimport me/L/1 as lib\nplot(lib.both())\n";
    assert_eq!(first_plot(main, &libraries), Value::Float(73.0));
}

#[test]
fn unread_library_initializers_keep_writes_in_expression_blocks() {
    let library = r#"//@version=6
library("L")
var n = 0
var m = 0
var write_only = 0
unused = if close > 0
    switch
        close > 0 =>
            n += 1
            m += 2
            write_only := 1
            1
        => 0
else
    0
also_unused = switch
    close > 0 =>
        n += 4
        1
    => 0
shadowed_demo = if close > 0
    n = 1
    n := 2
    runtime.error("a local write should not retain demonstration code")
    n
else
    0
if close > 0
    write_only := 2
    runtime.error("a write-only dependency needs only its declaration")
export both() => n * 10 + m
"#;
    let libraries = [("me/L/1".to_owned(), library.to_owned())];
    let main = "indicator(\"t\")\nimport me/L/1 as lib\nplot(lib.both())\n";
    let run = compile_and_run_with_libraries(
        main,
        &libraries,
        &flat_data(),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        run.compile.as_ref().unwrap().success,
        "{:?}",
        run.diagnostics
    );
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    assert_eq!(
        run.plots[0].values,
        [52.0, 104.0, 156.0, 208.0].map(Value::Float)
    );
}

#[test]
fn unread_library_loop_values_keep_their_writes() {
    let library = r#"//@version=6
library("L")
var n = 0
var m = 0
unused = for i = 1 to 2
    n += i
    n
also_unused = while m % 10 < 3
    m += 1
    m
shadowed_demo = for v in array.from(1, 2)
    n = v
    runtime.error("a local value should not retain demonstration code")
    n
export both() => n * 10 + m
"#;
    let libraries = [("me/L/1".to_owned(), library.to_owned())];
    let main = "indicator(\"t\")\nimport me/L/1 as lib\nplot(lib.both())\n";
    assert_eq!(first_plot(main, &libraries), Value::Float(33.0));
}

#[test]
fn a_field_write_in_a_kept_statement_keeps_the_object_assignment() {
    let library = r#"//@version=6
library("L")
type P
    float value
var P p = na
if barstate.isfirst
    p := P.new(0)
var n = 0
unused = if close > 0
    p.value := 5
    n += 1
    1
else
    0
export f() => n
"#;
    let libraries = [("me/L/1".to_owned(), library.to_owned())];
    let main = "//@version=6\nindicator(\"t\")\nimport me/L/1 as lib\nplot(lib.f())\n";
    let run = compile_and_run_with_libraries(
        main,
        &libraries,
        &flat_data(),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(run.diagnostics.is_empty(), "{:?}", run.diagnostics);
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    assert_eq!(run.plots[0].values, [1.0, 2.0, 3.0, 4.0].map(Value::Float));
}

#[test]
fn local_reads_do_not_pull_demo_writers_into_a_retained_initializer() {
    let library = r#"//@version=6
library("L")
scratch = 0
if close > 0
    scratch := 100
    runtime.error("the global scratch is only for the demonstration")
n = 0
unused = if close > 0
    scratch = 3
    scratch += 1
    n := scratch
    1
else
    0
export result() => n
"#;
    let main = "indicator(\"t\")\nimport me/L/1 as lib\nplot(lib.result())\n";
    let libraries = [("me/L/1".to_owned(), library.to_owned())];
    assert_eq!(first_plot(main, &libraries), Value::Float(4.0));
}

#[test]
fn parameters_locals_and_loop_bindings_hide_only_their_own_names() {
    let library = r#"//@version=6
library("L")
base = 2
temp = 0
i = 0
v = 0
if close > 0
    temp := 1
    i := 1
    v := 1
    runtime.error("unrelated demonstration")
export calc(int v) =>
    temp = v + base
    for i = 1 to 2
        temp += i
    temp
"#;
    let main = "indicator(\"t\")\nimport me/L/1 as lib\nplot(lib.calc(7))\n";
    let libraries = [("me/L/1".to_owned(), library.to_owned())];
    assert_eq!(first_plot(main, &libraries), Value::Float(12.0));
}

#[test]
fn a_top_level_iterable_temporary_is_not_a_library_global() {
    let library = r#"//@version=6
library("L")
total = 0
for value in array.from(1, 2)
    total += value
export sum() => total
"#;
    let libraries = [("me/L/1".to_owned(), library.to_owned())];
    let main = "indicator(\"t\")\nimport me/L/1 as lib\nplot(lib.sum())\n";
    assert_eq!(first_plot(main, &libraries), Value::Float(3.0));
}

#[test]
fn a_library_method_cannot_capture_a_global_object() {
    let library =
        "library(\"L\")\na = array.from(1)\nexport method plusSize(int n) => n + a.size()\n";
    let libraries = [("me/L/1".to_owned(), library.to_owned())];
    for call in ["lib.plusSize(1)", "n.plusSize()"] {
        let main = format!("indicator(\"t\")\nimport me/L/1 as lib\nn = 1\nplot({call})\n");
        let result = compile_with_libraries(&main, &libraries, CompileOptions::default());
        assert!(!result.success, "{call}");
        assert!(
            result.diagnostics.iter().any(|d| {
                d.code.as_deref() == Some("E0243") && d.message.contains("global object `a`")
            }),
            "{call}: {:?}",
            result.diagnostics
        );
    }
}

#[test]
fn an_export_can_use_local_and_caller_objects_despite_a_same_named_library_global() {
    let library = r#"//@version=6
library("L")
var a = array.new<int>()
a.push(5)
privateSize() => a.size()
export size(array<int> a) => a.size()
export local() =>
    a = array.from(1, 2)
    a.size()
export method count(array<int> a) => a.size()
"#;
    let main = r#"//@version=6
indicator("Importer")
import me/L/1 as lib
a = array.from(1, 2, 3)
plot(lib.size(a) + lib.local() + a.count())
"#;
    let libraries = [("me/L/1".to_owned(), library.to_owned())];
    assert_eq!(first_plot(main, &libraries), Value::Float(8.0));
}

/// A library that itself imports another library and re-exports through it
/// (transitive linking).
const BASE_LIB: &str = r#"//@version=6
library("BaseLib")
export add10(float x) =>
    x + 10
"#;

const MID_LIB: &str = r#"//@version=6
library("MidLib")
import me/BaseLib/1 as base
export via(float x) =>
    base.add10(x) * 3
"#;

#[test]
fn transitive_library_import_links() {
    let main = r#"//@version=6
indicator("Importer")
import me/MidLib/1 as mid
plot(mid.via(4))
"#;
    let libs = vec![
        ("me/MidLib/1".to_string(), MID_LIB.to_string()),
        ("me/BaseLib/1".to_string(), BASE_LIB.to_string()),
    ];
    // (4 + 10) * 3 = 42.
    assert_eq!(first_plot(main, &libs), Value::Float(42.0));
}

#[test]
fn calling_an_unknown_export_is_e0243_not_e0202() {
    let main = r#"//@version=6
indicator("Importer")
import me/GlobLib/1 as g
plot(g.nope(1))
"#;
    let libs = vec![("me/GlobLib/1".to_string(), GLOBAL_LIB.to_string())];
    let compiled = compile_with_libraries(main, &libs, CompileOptions::default());
    assert!(!compiled.success);
    assert!(
        compiled
            .diagnostics
            .iter()
            .any(|d| d.code.as_deref() == Some("E0243")),
        "expected E0243, got {:?}",
        compiled.diagnostics
    );
    assert!(
        !compiled
            .diagnostics
            .iter()
            .any(|d| d.code.as_deref() == Some("E0202")),
        "a library-internal name must not surface as E0202: {:?}",
        compiled.diagnostics
    );
}

#[test]
fn import_cycle_terminates_and_links() {
    // A imports B, B imports A. Each exports a function the other does not call,
    // so the graph is acyclic at the call level even though the import graph is
    // a cycle: resolution must terminate (no stack overflow) and link.
    let a = r#"//@version=6
library("ALib")
import me/BLib/1 as b
export fa(float x) =>
    x + 1
"#;
    let b = r#"//@version=6
library("BLib")
import me/ALib/1 as a
export fb(float x) =>
    x + 2
"#;
    let main = r#"//@version=6
indicator("Importer")
import me/ALib/1 as a
plot(a.fa(10))
"#;
    let libs = vec![
        ("me/ALib/1".to_string(), a.to_string()),
        ("me/BLib/1".to_string(), b.to_string()),
    ];
    assert_eq!(first_plot(main, &libs), Value::Float(11.0));
}

#[test]
fn duplicate_import_alias_is_e0243() {
    let main = r#"//@version=6
indicator("Importer")
import me/GlobLib/1 as g
import me/SibLib/1 as g
plot(close)
"#;
    let libs = vec![
        ("me/GlobLib/1".to_string(), GLOBAL_LIB.to_string()),
        ("me/SibLib/1".to_string(), PRIVATE_SIBLING_LIB.to_string()),
    ];
    let compiled = compile_with_libraries(main, &libs, CompileOptions::default());
    assert!(!compiled.success);
    assert!(
        compiled
            .diagnostics
            .iter()
            .any(|d| d.code.as_deref() == Some("E0243")),
        "expected E0243 for a duplicate alias, got {:?}",
        compiled.diagnostics
    );
}

#[test]
fn a_library_version_can_be_imported_only_once_per_source() {
    for first in ["import me/MathLib/1 as original", "import me/MathLib/1"] {
        let second = "import me/MathLib/1 as duplicate";
        let imports = format!("{first}\n{second}\n");
        let main = format!("indicator(\"Main\")\n{imports}plot(close)\n");
        let library =
            format!("library(\"Wrapper\")\n{imports}export double(float x) => duplicate.dbl(x)\n");
        let mut libraries = libs();
        libraries.push(("me/Wrapper/1".into(), library.clone()));
        for (source, script, id) in [
            (&main, main.as_str(), 0),
            (
                &library,
                "indicator(\"Main\")\nimport me/Wrapper/1 as w\nplot(w.double(close))\n",
                2,
            ),
        ] {
            let result = compile_with_libraries(script, &libraries, CompileOptions::default());
            assert!(!result.success, "{source}");
            let errors: Vec<_> = result.diagnostics.iter().filter(|d| d.is_error()).collect();
            assert_eq!(errors.len(), 1, "{errors:?}");
            let error = errors[0];
            assert_eq!(error.code.as_deref(), Some("E0243"));
            assert!(error.message.contains("me/MathLib/1"));
            assert_eq!(error.labels.len(), 2);
            for (label, statement) in error.labels.iter().zip([second, first]) {
                assert_eq!(label.span.source, pinewasm_compiler::SourceId(id));
                assert_eq!(label.span.start as usize, source.find(statement).unwrap());
            }
        }
    }
}

#[test]
fn distinct_library_versions_and_publishers_keep_their_aliases() {
    let mut libraries = libs();
    libraries.push(("me/MathLib/2".into(), MATH_LIB.replace("x * 2", "x * 3")));
    libraries.push(("other/MathLib/1".into(), MATH_LIB.replace("x * 2", "x * 4")));
    let main = r#"//@version=6
indicator("Versions")
import me/MathLib/1
import me/MathLib/2 as newer
import other/MathLib/1 as different
plot(MathLib.dbl(1) + newer.dbl(10) + different.dbl(100))
"#;
    assert_eq!(first_plot(main, &libraries), Value::Float(432.0));
}

// ===== Diagnostic attribution (bug 3): a library's own parse/analysis
// diagnostics carry the LIBRARY's source id and byte offsets, so an editor
// marker lands on the library buffer — never clamped onto the main source.
// The compiler assigns `libraries[i]` the source id `i + 1` (main is 0). =====

#[test]
fn library_syntax_error_is_attributed_to_the_library_source() {
    use pinewasm_span::SourceId;

    // The library has a syntax error (a bare `=` with no right-hand side) at a
    // byte offset well past the end of the short main buffer, so a diagnostic
    // clamped onto main would be out of range. The main script is valid.
    let broken_lib = r#"//@version=6
library("BrokenLib")
export foo(float x) =>
    x +
"#;
    let main = r#"//@version=6
indicator("Importer")
import me/BrokenLib/1 as b
plot(b.foo(1))
"#;
    let libs = vec![("me/BrokenLib/1".to_string(), broken_lib.to_string())];
    let compiled = compile_with_libraries(main, &libs, CompileOptions::default());
    assert!(!compiled.success);

    // `libraries[0]` is the first (only) library, so its source id is 1.
    let lib_id = SourceId(1);
    // At least one diagnostic must carry a span attributed to the library's own
    // source id — proving library diagnostics are NOT clamped onto main.
    let attributed = compiled
        .diagnostics
        .iter()
        .flat_map(|d| d.labels.iter().map(|l| l.span))
        .any(|span| span.source == lib_id);
    assert!(
        attributed,
        "expected a diagnostic attributed to the library source id {lib_id:?}, got {:?}",
        compiled.diagnostics
    );

    // No diagnostic may point at an offset past the end of the main buffer under
    // `SourceId::MAIN` (that is the out-of-range-marker bug this guards against).
    let main_len = main.len() as u32;
    for d in &compiled.diagnostics {
        for label in &d.labels {
            if label.span.source == SourceId::MAIN {
                assert!(
                    label.span.end <= main_len,
                    "a main-buffer marker is out of range ({} > {main_len}): {d:?}",
                    label.span.end
                );
            }
        }
    }
}

#[test]
fn duplicate_import_path_in_the_libs_vec_is_e0243() {
    // The same import path is supplied twice in the `libraries` slice. Rather
    // than silently keeping the last one (order-sensitive), the compiler rejects
    // the duplicate up front.
    let main = r#"//@version=6
indicator("Importer")
import me/MathLib/1 as math
plot(math.dbl(1))
"#;
    let libs = vec![
        ("me/MathLib/1".to_string(), MATH_LIB.to_string()),
        ("me/MathLib/1".to_string(), MATH_LIB.to_string()),
    ];
    let compiled = compile_with_libraries(main, &libs, CompileOptions::default());
    assert!(!compiled.success);
    assert!(
        compiled
            .diagnostics
            .iter()
            .any(|d| d.code.as_deref() == Some("E0243")
                && d.message.contains("provided more than once")),
        "expected E0243 for a duplicate library path, got {:?}",
        compiled.diagnostics
    );
}

#[test]
fn arguments_evaluate_in_the_caller_namespace() {
    // The argument `helper(2)` must resolve `helper` in the IMPORTER, even
    // though the call target `p.outer` is a library function. The library also
    // has an `inner` it calls internally; the importer's `helper` is unrelated.
    let main = r#"//@version=6
indicator("Importer")
import me/PairLib/1 as p
helper(x) =>
    x + 100
plot(p.outer(helper(2)))
"#;
    let libs = vec![("me/PairLib/1".to_string(), EXPORTED_SIBLING_LIB.to_string())];
    // helper(2) = 102; outer(102) = (102 + 7) * 2 = 218.
    assert_eq!(first_plot(main, &libs), Value::Float(218.0));
}

// -- library linking patterns --------------------------------------------------

/// A library exporting a typed-parameter function whose `simple int` length
/// flows into a `ta.*` engine call. It also carries top-level DEMONSTRATION
/// code (a demonstration plot) that an importer must NOT run.
const TA_LIB: &str = r#"//@version=6
library("TaLib", true)

// Normalized RSI in [0, 1].
export n_rsi(series float src, simple int n) =>
    ta.rsi(src, n) / 100.0

// Demonstration plot. An importer
// must drop this (it references no exported surface).
demo = n_rsi(close, 14)
plot(demo, "demo", color=color.red)
"#;

#[test]
fn exported_typed_param_flows_a_literal_length_into_ta() {
    // The importer calls `n_rsi(close, 14)`; the `14` literal propagates through
    // the `simple int n` parameter into `ta.rsi(src, n)`, which requires a
    // compile-time length, so the literal length must reach ta.rsi.
    let main = r#"//@version=6
indicator("Importer")
import me/TaLib/1 as t
plot(t.n_rsi(close, 14))
"#;
    // 20 monotonically-rising bars: RSI(14) is defined (and 100, all gains) by
    // the final bar, so the normalized value is a real 1.0 — proving the ta
    // engine ran with the length propagated through the `simple int` parameter.
    let ramp: Vec<f64> = (1..=20).map(|i| i as f64).collect();
    let data = MarketData {
        open: ramp.clone(),
        high: ramp.clone(),
        low: ramp.clone(),
        close: ramp.clone(),
        volume: vec![1.0; ramp.len()],
        ..MarketData::default()
    };
    let run = compile_and_run_with_libraries(
        main,
        &[("me/TaLib/1".to_string(), TA_LIB.to_string())],
        &data,
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        run.compile.as_ref().unwrap().success,
        "typed-param length propagation should compile: {:?}",
        run.diagnostics
    );
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    // All gains → RSI 100 → normalized 1.0 on the final bar.
    assert_eq!(
        *run.plots[0].values.last().unwrap(),
        Value::Float(1.0),
        "normalized rsi of a monotonic ramp should be 1.0"
    );
}

#[test]
fn importer_only_surfaces_its_own_plots_not_library_demo_code() {
    // TA_LIB's top-level `plot(demo, ...)` is demonstration code. When imported,
    // only the importer's own `plot` is surfaced — the library's demo plot is
    // pruned, so it does not run when imported.
    let main = r#"//@version=6
indicator("Importer")
import me/TaLib/1 as t
plot(t.n_rsi(close, 14))
"#;
    let run = compile_and_run_with_libraries(
        main,
        &[("me/TaLib/1".to_string(), TA_LIB.to_string())],
        &flat_data(),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        run.compile.as_ref().unwrap().success,
        "{:?}",
        run.diagnostics
    );
    assert_eq!(
        run.plots.len(),
        1,
        "only the importer's plot should surface, not the library demo plot"
    );
}

#[test]
fn library_demo_globals_do_not_leak_state_into_the_importer() {
    // A library global used only by demo code is dropped, so it neither runs
    // nor collides with an importer global of the same name.
    let lib = r#"//@version=6
library("GLib")
export inc(float x) =>
    x + 1
demo = 999
plot(demo)
"#;
    let main = r#"//@version=6
indicator("Importer")
import me/GLib/1 as g
demo = 5
plot(g.inc(demo))
"#;
    // The importer's own `demo` (5) is used; inc(5) = 6.
    assert_eq!(
        first_plot(main, &[("me/GLib/1".to_string(), lib.to_string())]),
        Value::Float(6.0)
    );
}

#[test]
fn library_using_single_quotes_and_wrapped_lines_links() {
    // Single-quoted strings and wrapped call arguments must parse so the
    // library links.
    let lib = "//@version=6\nlibrary('QLib')\n\
        export pick(simple int n) =>\n    n > 0 ? 'pos' : 'neg'\n";
    let main = "//@version=6\nindicator(\"Importer\")\nimport me/QLib/1 as q\n\
        s = q.pick(1)\nplot(str.length(s))\n";
    // pick(1) = 'pos', length 3.
    assert_eq!(
        first_plot(main, &[("me/QLib/1".to_string(), lib.to_string())]),
        Value::Float(3.0)
    );
}

#[test]
fn library_with_a_line_wrapped_string_links() {
    // A library may wrap one `str.format` string over several indented lines
    // inside the call's parentheses.
    let lib = r#"//@version=6
library("WrapLib")
export label(int n) =>
    str.format(
         "count: {0}
         \nnext: {1}",
         n, n + 1)
"#;
    let main = "//@version=6\nindicator(\"Importer\")\nimport me/WrapLib/1 as w\n\
        plot(str.length(w.label(1)))\n";
    // "count: 1" + " " (the wrapped line break) + "\nnext: 2" = 8 + 1 + 8.
    assert_eq!(
        first_plot(main, &[("me/WrapLib/1".to_string(), lib.to_string())]),
        Value::Float(17.0)
    );
}

#[test]
fn library_global_used_only_as_a_reassignment_target_survives_pruning() {
    // A library global written by an exported function but never *read* by any
    // function (`latch` only assigns `last := v`) must keep its declaration —
    // demo-code pruning walks reassignment targets, not just reads, so the
    // `:=` still has a declared target. The write is illegal across a function
    // boundary, but must report that policy rather than an undeclared target.
    let lib = r#"//@version=6
library("Latch")
var last = 0.0
export latch(float v) =>
    last := v
    v
// Demonstration plot (pruned in an importer).
plot(last)
"#;
    let main = r#"//@version=6
indicator("Importer")
import me/Latch/1 as lt
plot(lt.latch(5.0))
"#;
    let compiled = compile_with_libraries(
        main,
        &[("me/Latch/1".to_string(), lib.to_string())],
        CompileOptions::default(),
    );
    assert!(!compiled.success);
    assert!(
        compiled.diagnostics.iter().any(|d| {
            d.code.as_deref() == Some("E0217")
                && d.message.contains("cannot reassign global variable `last`")
        }),
        "reassign-only library global must remain declared: {:?}",
        compiled.diagnostics
    );
    assert!(!compiled
        .diagnostics
        .iter()
        .any(|d| { d.code.as_deref() == Some("E0217") && d.message.contains("undeclared") }));
}

// ===== Overloads and methods: a name may carry several
// definitions that differ in parameter count or types, and a library's
// methods link into an importer. =====

/// Compile+run `main` with `libs`, asserting success, and return every plot's
/// first-bar value in declaration order.
fn first_bar_values(main: &str, libs: &[(String, String)]) -> Vec<Value> {
    let run = compile_and_run_with_libraries(
        main,
        libs,
        &flat_data(),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        run.compile.as_ref().unwrap().success,
        "compile failed: {:?}",
        run.diagnostics
    );
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    run.plots.iter().map(|p| p.values[0].clone()).collect()
}

/// Whether compiling `main` with `libs` fails with a diagnostic whose message
/// contains `needle`.
fn fails_with(main: &str, libs: &[(String, String)], needle: &str) -> bool {
    let compiled = compile_with_libraries(main, libs, CompileOptions::default());
    !compiled.success
        && compiled
            .diagnostics
            .iter()
            .any(|d| d.message.contains(needle))
}

#[test]
fn local_overloads_resolve_by_argument_count_and_type() {
    let main = r#"//@version=6
indicator("Overloads")
f(float x) => x + 1
f(string s) => str.length(s)
f(float x, float y) => x * y
plot(f(1.5))
plot(f("abc"))
plot(f(2.0, 3.0))
plot(f(4))
"#;
    assert_eq!(
        first_bar_values(main, &[]),
        vec![
            Value::Float(2.5),
            Value::Float(3.0),
            Value::Float(6.0),
            Value::Float(5.0)
        ]
    );
}

#[test]
fn an_overload_may_call_another_overload_of_its_name() {
    let main = r#"//@version=6
indicator("Delegating overload")
f(float x, float y) => x + y
f(float x) => f(x, 10.0)
plot(f(2.0))
"#;
    assert_eq!(first_bar_values(main, &[]), vec![Value::Float(12.0)]);
}

#[test]
fn a_same_signature_redefinition_is_still_an_error() {
    let main = r#"//@version=6
indicator("Duplicate")
f(float x) => x
f(float y) => y * 2
plot(f(1.0))
"#;
    assert!(fails_with(main, &[], "is already defined"));
}

#[test]
fn a_method_may_be_called_as_a_function() {
    let main = r#"//@version=6
indicator("Method as function")
method twice(array<float> a, float k = 1.0) =>
    a.avg() * 2 * k
plot(twice(array.from(1.0, 3.0)))
plot(twice(array.from(1.0, 3.0), 2.0))
"#;
    assert_eq!(
        first_bar_values(main, &[]),
        vec![Value::Float(4.0), Value::Float(8.0)]
    );
}

/// A library with an overloaded export, a private method its exported methods
/// call, and exported methods on `array<float>` with defaulted parameters.
const RATIO_LIB: &str = r#"//@version=6
library("RatioLib")
float scale = 10.0
helper(float x) =>
    x * scale
export total(series float a, simple int n) =>
    a * n
export total(series float a, series float b, simple int n) =>
    (a + b) * n
method spread(array<float> values) =>
    values.max() - values.min()
export method ratio(array<float> values, series float k = 1.0) =>
    helper(values.avg()) * k / values.spread()
"#;

fn ratio_libs() -> Vec<(String, String)> {
    vec![("me/RatioLib/1".to_string(), RATIO_LIB.to_string())]
}

#[test]
fn library_overloads_resolve_through_the_alias() {
    let main = r#"//@version=6
indicator("Importer")
import me/RatioLib/1 as r
plot(r.total(2.0, 3))
plot(r.total(2.0, 1.0, 3))
"#;
    assert_eq!(
        first_bar_values(main, &ratio_libs()),
        vec![Value::Float(6.0), Value::Float(9.0)]
    );
}

#[test]
fn exported_library_methods_link_in_both_call_forms() {
    // ratio: helper(avg) * k / spread = (2 * 10) * k / 2.
    let main = r#"//@version=6
indicator("Importer")
import me/RatioLib/1 as r
// The importer's own names must not leak into the library's bodies.
scale = 1.0
helper(float x) => x
a = array.from(1.0, 3.0)
plot(a.ratio())
plot(r.ratio(a, 2.0))
plot(array.from(1.0, 3.0).ratio(3.0))
"#;
    assert_eq!(
        first_bar_values(main, &ratio_libs()),
        vec![Value::Float(10.0), Value::Float(20.0), Value::Float(30.0)]
    );
}

#[test]
fn a_private_library_method_is_not_callable_from_an_importer() {
    let main = r#"//@version=6
indicator("Importer")
import me/RatioLib/1 as r
a = array.from(1.0, 3.0)
plot(r.spread(a))
"#;
    assert!(fails_with(
        main,
        &ratio_libs(),
        "is not exported by library"
    ));
}

#[test]
fn a_same_signature_redefinition_in_a_library_is_an_error() {
    use pinewasm_span::SourceId;

    // As in a main script, and reported at the library's definitions even
    // though the importer never calls `f`.
    let lib = r#"//@version=6
library("DupLib")
export f(float x) => x
export f(float y) => y * 2
export g(float x) => x + 1
"#;
    let main = r#"//@version=6
indicator("Importer")
import me/DupLib/1 as d
plot(d.g(1.0))
"#;
    let libs = vec![("me/DupLib/1".to_string(), lib.to_string())];
    let compiled = compile_with_libraries(main, &libs, CompileOptions::default());
    assert!(!compiled.success);
    let redefinition = compiled
        .diagnostics
        .iter()
        .find(|d| d.message == "function `f` is already defined")
        .unwrap_or_else(|| panic!("no redefinition error: {:?}", compiled.diagnostics));
    assert_eq!(redefinition.code.as_deref(), Some("E0224"));
    assert!(redefinition
        .labels
        .iter()
        .all(|label| label.span.source == SourceId(1)));
}

#[test]
fn a_repeated_library_method_signature_is_an_error() {
    let lib = r#"//@version=6
library("DupMethods")
export method m(array<float> a) => a.sum()
export method m(array<float> b) => b.sum() * 2
"#;
    let main = r#"//@version=6
indicator("Importer")
import me/DupMethods/1 as d
plot(close)
"#;
    let libs = vec![("me/DupMethods/1".to_string(), lib.to_string())];
    assert!(fails_with(
        main,
        &libs,
        "method `m` is already defined for `array<float>`"
    ));
}

#[test]
fn a_library_method_overloaded_by_its_parameters_links_each_overload() {
    // Pine allows a method on one receiver type to be overloaded by its other
    // parameters; each call picks the overload its arguments match.
    let lib = r#"//@version=6
library("OverloadedMethods")
export method m(array<float> a) => a.sum()
export method m(array<float> a, float k) => a.sum() * k
"#;
    let main = r#"//@version=6
indicator("Importer")
import me/OverloadedMethods/1 as o
a = array.from(1.0, 2.0)
plot(a.m())
plot(a.m(10.0))
plot(o.m(a, 2.0))
"#;
    let libs = vec![("me/OverloadedMethods/1".to_string(), lib.to_string())];
    assert_eq!(
        first_bar_values(main, &libs),
        vec![Value::Float(3.0), Value::Float(30.0), Value::Float(6.0)]
    );
}

#[test]
fn methods_overloaded_by_argument_type_dispatch() {
    // Overloads of one method name on user-defined types are chosen by argument
    // type: the `add` overloads by the type of the object added, the `remove`
    // overloads by an int index or a string tag, and the `lookAt` overloads by
    // three floats or one vector.
    let main = r#"//@version=6
indicator("Object-method overload shape")
type Vec3
    float x = 0.0
    float y = 0.0
    float z = 0.0
type Mesh
    float size = 1.0
type Label3D
    string txt = ""
type Scene
    float total = 0.0
type Camera
    float aim = 0.0
method add(Scene self, Mesh m) =>
    self.total += m.size
    self
method add(Scene self, Label3D lbl) =>
    self.total += 100.0
    self
method remove(Scene self, int i) =>
    self.total -= i
    self
method remove(Scene self, string t) =>
    self.total -= 1000.0
    self
method lookAt(Camera self, float x, float y, float z) =>
    self.aim := x + y + z
    self
method lookAt(Camera self, Vec3 tgt) =>
    self.aim := tgt.x * 10.0
    self
s = Scene.new()
m = Mesh.new(2.0)
lbl = Label3D.new("hi")
s.add(m)
s.add(lbl)
s.remove(1)
s.remove("tag")
c = Camera.new()
c.lookAt(1.0, 2.0, 3.0)
a1 = c.aim
v = Vec3.new(4.0, 0.0, 0.0)
c.lookAt(v)
plot(s.total)
plot(a1)
plot(c.aim)
"#;
    assert_eq!(
        first_bar_values(main, &[]),
        vec![
            Value::Float(2.0 + 100.0 - 1.0 - 1000.0),
            Value::Float(6.0),
            Value::Float(40.0),
        ]
    );
}

#[test]
fn an_overload_is_chosen_by_the_type_of_a_call_argument() {
    // `Mesh.new(...)`, a user function's result and a ternary of objects have
    // a type only once evaluated; each is evaluated once and picks `add`.
    let main = r#"//@version=6
indicator("Call-typed overload arguments")
type Mesh
    float size = 1.0
type Label3D
    string txt = ""
type Scene
    float total = 0.0
    int calls = 0
method add(Scene self, Mesh m) =>
    self.total += m.size
    self
method add(Scene self, Label3D lbl) =>
    self.total += 100.0
    self
s = Scene.new()
mk() =>
    s.calls += 1
    Mesh.new(3.0)
s1 = s.add(Mesh.new(2.0))
s2 = s.add(mk())
s3 = s.add(close > 0 ? Label3D.new("a") : Label3D.new("b"))
plot(s.total)
plot(s.calls)
"#;
    assert_eq!(
        first_bar_values(main, &[]),
        vec![Value::Float(105.0), Value::Float(1.0)]
    );
}

#[test]
fn comma_joined_declarations_compile_like_separate_lines() {
    // Several typed and untyped declarations joined on one line with `,`,
    // including a typed declaration after a comma and a unary minus.
    let joined = r#"//@version=6
indicator("Comma-joined declarations")
type Point3
    float x = 0.0
    float y = 0.0
    float z = 0.0
project(Point3 p, float angle, float sx, float sy, float lift) =>
    float c = math.cos(angle), float s = math.sin(angle)
    float px = p.x * sx, py = p.y * sy
    float rx = px * c - py * s, ry = px * s + py * c, rz = p.z - lift * s
    float ox = rx + lift, oy = ry - lift, oz = -rz
    Point3.new(ox, oy, oz)
v = project(Point3.new(1.5, -2.0, 0.5), 0.4, 2.0, 3.0, 0.75)
plot(v.x)
plot(v.y)
plot(v.z)
"#;
    let separate = r#"//@version=6
indicator("Comma-joined declarations")
type Point3
    float x = 0.0
    float y = 0.0
    float z = 0.0
project(Point3 p, float angle, float sx, float sy, float lift) =>
    float c = math.cos(angle)
    float s = math.sin(angle)
    float px = p.x * sx
    py = p.y * sy
    float rx = px * c - py * s
    ry = px * s + py * c
    rz = p.z - lift * s
    float ox = rx + lift
    oy = ry - lift
    oz = -rz
    Point3.new(ox, oy, oz)
v = project(Point3.new(1.5, -2.0, 0.5), 0.4, 2.0, 3.0, 0.75)
plot(v.x)
plot(v.y)
plot(v.z)
"#;
    let joined_values = first_bar_values(joined, &[]);
    assert_eq!(joined_values.len(), 3);
    assert_eq!(joined_values, first_bar_values(separate, &[]));
}

#[test]
fn a_main_script_method_overloaded_by_its_parameters_dispatches() {
    let main = r#"//@version=6
indicator("Main overloads")
method scale(array<float> a) => a.sum()
method scale(array<float> a, float k) => a.sum() * k
a = array.from(1.0, 2.0)
plot(a.scale())
plot(a.scale(2.0))
plot(scale(a, 3.0))
"#;
    assert_eq!(
        first_bar_values(main, &[]),
        vec![Value::Float(3.0), Value::Float(6.0), Value::Float(9.0)]
    );
}

#[test]
fn a_repeated_main_script_method_signature_is_still_an_error() {
    let main = r#"//@version=6
indicator("Main dup")
method m(array<float> a) => a.sum()
method m(array<float> b) => b.sum() * 2
plot(close)
"#;
    assert!(fails_with(
        main,
        &[],
        "method `m` is already defined for `array<float>`"
    ));
}

#[test]
fn a_method_called_as_a_function_dispatches_on_the_receiver_type() {
    // Two receiver types share a method name; the receiver's type picks it,
    // in function form as in method form.
    let main = r#"//@version=6
indicator("Receiver dispatch")
method m(array<float> a) => 1.0
method m(array<int> a) => 2.0
ai = array.from(1, 2)
af = array.from(1.0, 2.0)
plot(m(ai))
plot(m(af))
plot(ai.m())
"#;
    assert_eq!(
        first_bar_values(main, &[]),
        vec![Value::Float(2.0), Value::Float(1.0), Value::Float(2.0)]
    );
}

#[test]
fn a_method_called_as_a_function_rejects_another_receiver_type() {
    let main = r#"//@version=6
indicator("Wrong receiver")
method onlyFloat(array<float> a) => 1.0
plot(onlyFloat(array.from(1, 2)))
"#;
    assert!(fails_with(main, &[], "has no method `onlyFloat`"));
}

#[test]
fn an_alias_method_call_dispatches_on_the_receiver_type() {
    let lib = r#"//@version=6
library("ReceiverLib")
export method m(array<float> a) => a.sum() + 1000
export method m(array<int> a) => a.sum() + 2000
"#;
    let main = r#"//@version=6
indicator("Importer")
import me/ReceiverLib/1 as la
ai = array.from(1, 2)
af = array.from(1.0, 2.0)
plot(la.m(ai))
plot(la.m(af))
"#;
    assert_eq!(
        first_bar_values(main, &[("me/ReceiverLib/1".to_string(), lib.to_string())]),
        vec![Value::Float(2003.0), Value::Float(1003.0)]
    );
}

#[test]
fn type_only_overloads_follow_built_in_series_and_arithmetic_types() {
    // The float overload is declared first; an int argument still picks the
    // int overload, whatever form the argument takes.
    let main = r#"//@version=6
indicator("Type overloads")
f(float x) => x + 0.5
f(int x) => x * 10
plot(f(bar_index))
plot(f(bar_index + 1))
plot(f(close))
plot(f(close + 1))
plot(f(int(close)))
"#;
    assert_eq!(
        first_bar_values(main, &[]),
        vec![
            Value::Float(0.0),
            Value::Float(10.0),
            Value::Float(1.5),
            Value::Float(2.5),
            Value::Float(10.0)
        ]
    );
}

#[test]
fn type_only_library_overloads_follow_the_argument_type() {
    let lib = r#"//@version=6
library("TypeLib")
export h(series float x) => x + 0.5
export h(series int x) => x * 10
"#;
    let main = r#"//@version=6
indicator("Importer")
import me/TypeLib/1 as lc
plot(lc.h(bar_index + 2))
plot(lc.h(close))
"#;
    assert_eq!(
        first_bar_values(main, &[("me/TypeLib/1".to_string(), lib.to_string())]),
        vec![Value::Float(20.0), Value::Float(1.5)]
    );
}

#[test]
fn an_overload_choice_that_would_be_a_guess_is_an_error() {
    // `ta.sma`'s type is not known before analysis, and the candidates
    // disagree on it.
    let unknown = r#"//@version=6
indicator("Unknown argument type")
f(float x) => x + 0.5
f(int x) => x * 10
plot(f(ta.sma(close, 2)))
"#;
    assert!(fails_with(
        unknown,
        &[],
        "cannot tell which overload of `f`"
    ));
    // Two overloads take the same call equally well.
    let tie = r#"//@version=6
indicator("Tie")
g(float x, float y = 1.0) => x + y
g(float x) => x
plot(g(2.0))
"#;
    assert!(fails_with(tie, &[], "cannot tell which overload of `g`"));
}

#[test]
fn a_tuple_returning_method_called_as_a_function_destructures() {
    let main = r#"//@version=6
indicator("Tuple method")
method bounds(array<float> a) => [a.min(), a.max()]
[lo, hi] = bounds(array.from(1.0, 3.0))
plot(lo)
plot(hi)
"#;
    assert_eq!(
        first_bar_values(main, &[]),
        vec![Value::Float(1.0), Value::Float(3.0)]
    );
}

#[test]
fn imported_object_types_keep_identity_and_exported_methods() {
    let library = r#"//@version=6
library("Canvas")
export type Band
    int value = 21
export type Canvas
    array<Band> bands
export make() =>
    Canvas.new(array.from(Band.new()))
export method drawingLimit(Canvas self, int count) =>
    self.bands.get(0).value + count
"#;
    let main = r#"//@version=6
indicator("Imported objects")
import acme/Canvas/1 as pc
array<pc.Canvas> canvases = array.new<pc.Canvas>()
pc.Canvas cv = pc.make()
canvases.push(cv)
plot(canvases.get(0).drawingLimit(21))
"#;
    let run = compile_and_run_with_libraries(
        main,
        &[("acme/Canvas/1".into(), library.into())],
        &flat_data(),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        run.compile.as_ref().unwrap().success,
        "{:?}",
        run.diagnostics
    );
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    assert_eq!(run.plots[0].values, vec![Value::Float(42.0); 4]);
}

#[test]
fn imported_private_object_types_are_not_exposed() {
    let library = "//@version=6\nlibrary(\"L\")\ntype Hidden\n    int x\nexport value() => 1\n";
    let main = "//@version=6\nindicator(\"T\")\nimport acme/L/1 as lib\nx = lib.Hidden.new()\nplot(lib.value())\n";
    let result = compile_with_libraries(
        main,
        &[("acme/L/1".into(), library.into())],
        CompileOptions::default(),
    );
    assert!(!result.success);
}

#[test]
fn imported_types_and_enums_are_isolated_across_libraries_and_aliases() {
    let library = r#"//@version=6
library("L")
export enum Mode
    first
    second
export type Point
    Mode mode = Mode.second
    int value = 21
export make() => Point.new()
export method read(Point self, Point other) => self.value + other.value
export method read(Point self, int other) => self.value + other
"#;
    let main = r#"//@version=6
indicator("Namespaces")
import acme/L/1 as a
import acme/Factory/1 as factory
import other/L/1 as b
type Point
    string value
a.Point x = factory.make()
b.Point y = b.Point.new(b.Mode.first, 7)
plot(x.read(a.Point.new()) + y.read(1))
"#;
    // The same library version may be shared by two importers. Its type
    // identity must survive the different aliases and the round trip.
    let factory = r#"//@version=6
library("Factory")
import acme/L/1 as same
export make() => same.make()
"#;
    let libraries = vec![
        ("acme/Factory/1".into(), factory.into()),
        ("acme/L/1".into(), library.into()),
        ("other/L/1".into(), library.into()),
    ];
    let run = compile_and_run_with_libraries(
        main,
        &libraries,
        &flat_data(),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        run.compile.as_ref().unwrap().success,
        "{:?}",
        run.diagnostics
    );
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    assert_eq!(run.plots[0].values, vec![Value::Float(50.0); 4]);
    let cross = main.replace("x.read(a.Point.new())", "x.read(y)");
    assert!(!compile_with_libraries(&cross, &libraries, CompileOptions::default()).success);
}

#[test]
fn integer_array_aggregates_remain_integer_through_field_receivers() {
    let main = r#"//@version=6
indicator("Integer arrays")
type Holder
    array<int> values
h = Holder.new(array.from(2, 4, 6))
int smallest = h.values.min()
int largest = h.values.max()
int total = h.values.sum()
plot(smallest + largest + total)
"#;
    let run = compile_and_run_with_libraries(
        main,
        &[],
        &flat_data(),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        run.compile.as_ref().unwrap().success,
        "{:?}",
        run.diagnostics
    );
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    assert_eq!(run.plots[0].values, vec![Value::Float(20.0); 4]);
}

// Library-global initialization is hoisted before caller statements. These
// regressions exercise the existing local retention/cache policy; the export
// returns a literal or reads only Const globals. An unused private reader can
// retain demo state conservatively.
const LIB_CONTEXT_REQUEST: &str = r#"request.security(syminfo.tickerid, "1W", close)"#;

const LIB_CONTEXT_RETAINED: &str = r#"//@version=6
library("ContextInit")
retainedRequest = request.security(syminfo.tickerid, "1W", close)
unusedPrivateReader() => retainedRequest
export get() => 1.0
"#;

const LIB_CONTEXT_PRUNED: &str = r#"//@version=6
library("ContextInit")
retainedRequest = request.security(syminfo.tickerid, "1W", close)
export get() => 1.0
"#;

const LIB_CONTEXT_CONST: &str = r#"//@version=6
library("ContextInit")
const float seed = 1.0
export get() => seed
"#;

fn library_global_context_main(body: &str) -> String {
    format!("//@version=6\nstrategy(\"Hoisted library context\", dynamic_requests=false)\nimport audit/ContextInit/1 as lib\nenabled = input.bool(true)\n{body}\nplot(close)\n")
}

#[test]
fn hoisted_library_initializer_keeps_the_frozen_first_use_and_pruning_controls() {
    use sha2::{Digest, Sha256};
    for (main, library, main_hash, library_hash, rejected) in [
        (
            r#"//@version=6
strategy("Library initializer context", dynamic_requests=false)
import audit/ContextInit/1 as lib
enabled = input.bool(true)
float observedValue = 0.0
if enabled
    observedValue := lib.get()
plot(observedValue)
"#,
            LIB_CONTEXT_RETAINED,
            "20930d5aa388a04cca7a3ef8e9741ca854794a530529b3d84a63427fa0172c9c",
            "389234894595e80e6daba5527c0fef2031b215ab4f246dec5cbb3f38709c4c4c",
            false,
        ),
        (
            r#"//@version=6
strategy("Library initializer context", dynamic_requests=false)
import audit/ContextInit/1 as lib
enabled = input.bool(true)
primedValue = lib.get()
float observedValue = 0.0
if enabled
    observedValue := lib.get()
plot(observedValue)
"#,
            LIB_CONTEXT_RETAINED,
            "28f7cf607e9c71e2cae75f08aba8af35ff2f9dea4d45f5841e0beb57b0eb08e3",
            "389234894595e80e6daba5527c0fef2031b215ab4f246dec5cbb3f38709c4c4c",
            false,
        ),
        (
            r#"//@version=6
strategy("Library initializer context", dynamic_requests=false)
import audit/ContextInit/1 as lib
enabled = input.bool(true)
float observedValue = 0.0
if enabled
    observedValue := lib.get()
plot(observedValue)
"#,
            LIB_CONTEXT_PRUNED,
            "20930d5aa388a04cca7a3ef8e9741ca854794a530529b3d84a63427fa0172c9c",
            "1ed8fb8e20009cfdef3b0740b0b5ffd34ff7aba3710377dc794a64efdfd6a058",
            false,
        ),
        (
            r#"//@version=6
strategy("Library initializer context", dynamic_requests=false)
import audit/ContextInit/1 as lib
enabled = input.bool(true)
float observedValue = 0.0
if enabled
    observedValue := lib.get()
    observedValue := observedValue + request.security(syminfo.tickerid, "1W", close)
plot(observedValue)
"#,
            LIB_CONTEXT_CONST,
            "41602c25f1276c0c265c03185e59cf5e1db51fbd71f08ece7f23901e7712ff9e",
            "31c3730e61b2bac4d3e7a6af2ea5c5f8d4e03fc03965888e7f1cb7e6187c67e6",
            true,
        ),
    ] {
        for (source, expected) in [(main, main_hash), (library, library_hash)] {
            let digest = Sha256::digest(source.as_bytes())
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            assert_eq!(digest, expected);
        }
        let result = compile_with_libraries(
            main,
            &[("audit/ContextInit/1".into(), library.into())],
            CompileOptions::default(),
        );
        let errors: Vec<_> = result
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.is_error())
            .collect();
        assert_eq!(
            result.success, !rejected,
            "{main}\n{:?}",
            result.diagnostics
        );
        assert_eq!(
            errors.len(),
            usize::from(rejected),
            "{:?}",
            result.diagnostics
        );
        if rejected {
            assert_eq!(errors[0].code.as_deref(), Some("E0242"));
            let span = errors[0].primary_span().unwrap();
            assert_eq!(span.source, pinewasm_compiler::SourceId::MAIN);
            assert_eq!((span.start, span.end), (243, 290));
        }
    }
}

#[test]
fn hoisted_library_request_does_not_inherit_caller_scheduling() {
    for body in [
        "if close > open\n    held = lib.get()",
        "held = close > open ? lib.get() : close",
        "held = enabled and lib.get() > 0",
        "for i = 0 to 1\n    held = lib.get()",
        "var held = lib.get()",
        "held = switch\n    enabled => lib.get()\n    => close",
    ] {
        let main = library_global_context_main(body);
        let result = compile_with_libraries(
            &main,
            &[("audit/ContextInit/1".into(), LIB_CONTEXT_RETAINED.into())],
            CompileOptions::default(),
        );
        assert!(result.success, "{main}\n{:?}", result.diagnostics);
    }
}

#[test]
fn library_initializer_restores_caller_requests_in_branches_operands_and_errors() {
    for body in [
        "if close > open\n    primed = lib.get()\n    requested = request.security(syminfo.tickerid, \"1W\", close)",
        "held = close > open ? lib.get() + request.security(syminfo.tickerid, \"1W\", close) : close",
    ] {
        let main = library_global_context_main(body);
        let result = compile_with_libraries(&main, &[("audit/ContextInit/1".into(), LIB_CONTEXT_CONST.into())], CompileOptions::default());
        assert!(!result.success);
        let errors: Vec<_> = result.diagnostics.iter().filter(|diagnostic| diagnostic.is_error()).collect();
        assert_eq!(errors.len(), 1, "{main}\n{:?}", result.diagnostics);
        assert_eq!(errors[0].code.as_deref(), Some("E0242"));
        let span = errors[0].primary_span().unwrap();
        let start = main.find(LIB_CONTEXT_REQUEST).unwrap() as u32;
        assert_eq!(span.source, pinewasm_compiler::SourceId::MAIN);
        assert_eq!((span.start, span.end), (start, start + LIB_CONTEXT_REQUEST.len() as u32));
    }
    let library = r#"//@version=6
library("ContextInit")
retainedRequest = if chart.is_standard
    request.security(syminfo.tickerid, "1W", close)
else
    close
unusedPrivateReader() => retainedRequest
export get() => 1.0
"#;
    let main = library_global_context_main("if enabled\n    primed = lib.get()\n    requested = request.security(syminfo.tickerid, \"1W\", close)");
    let result = compile_with_libraries(
        &main,
        &[("audit/ContextInit/1".into(), library.into())],
        CompileOptions::default(),
    );
    assert!(!result.success);
    let errors: Vec<_> = result
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.is_error())
        .collect();
    assert_eq!(errors.len(), 2, "{:?}", result.diagnostics);
    for (diagnostic, source_id, source) in [(errors[0], 1, library), (errors[1], 0, main.as_str())]
    {
        assert_eq!(diagnostic.code.as_deref(), Some("E0242"));
        let span = diagnostic.primary_span().unwrap();
        let start = source.find(LIB_CONTEXT_REQUEST).unwrap() as u32;
        assert_eq!(span.source, pinewasm_compiler::SourceId(source_id));
        assert_eq!(
            (span.start, span.end),
            (start, start + LIB_CONTEXT_REQUEST.len() as u32)
        );
    }
}

#[test]
fn hoisted_library_initializers_keep_their_own_request_and_loop_controls() {
    // These are importer dynamic-request controls.
    // Own-if uses opaque Simple control; the operand cases exercise the existing
    // Series-only operand guard.
    for initializer in [
        "if chart.is_standard\n    request.security(syminfo.tickerid, \"1W\", close)\nelse\n    close",
        "(close > open) ? request.security(syminfo.tickerid, \"1W\", close) : close",
        "(close > open) and request.security(syminfo.tickerid, \"1W\", close) > 0",
    ] {
        let library = format!("//@version=6\nlibrary(\"ContextInit\")\nretainedRequest = {initializer}\nunusedPrivateReader() => retainedRequest\nexport get() => 1.0\n");
        let main = library_global_context_main("held = lib.get()");
        let result = compile_with_libraries(&main, &[("audit/ContextInit/1".into(), library.clone())], CompileOptions::default());
        assert!(!result.success, "initializer: {initializer}\nlibrary:\n{library}\nmain:\n{main}\ndiagnostics: {:?}", result.diagnostics);
        let errors: Vec<_> = result.diagnostics.iter().filter(|diagnostic| diagnostic.is_error()).collect();
        assert_eq!(errors.len(), 1, "initializer: {initializer}\nlibrary:\n{library}\ndiagnostics: {:?}", result.diagnostics);
        assert_eq!(errors[0].code.as_deref(), Some("E0242"), "initializer: {initializer}\nlibrary:\n{library}\ndiagnostics: {:?}", result.diagnostics);
        let span = errors[0].primary_span().unwrap();
        let start = library.find(LIB_CONTEXT_REQUEST).unwrap() as u32;
        assert_eq!(span.source, pinewasm_compiler::SourceId(1), "initializer: {initializer}\nlibrary:\n{library}\ndiagnostics: {:?}", result.diagnostics);
        assert_eq!((span.start, span.end), (start, start + LIB_CONTEXT_REQUEST.len() as u32), "initializer: {initializer}\nlibrary:\n{library}\ndiagnostics: {:?}", result.diagnostics);
    }
    let library = r#"//@version=6
library("ContextInit")
initialize() =>
    for i = 0 to 1
        held = ta.ema(close, 2)
    close
retainedRequest = initialize()
unusedPrivateReader() => retainedRequest
export get() => 1.0
"#;
    let main = library_global_context_main("held = lib.get()");
    let result = compile_with_libraries(
        &main,
        &[("audit/ContextInit/1".into(), library.into())],
        CompileOptions::default(),
    );
    assert!(
        !result.success,
        "own library loop initializer\nlibrary:\n{library}\nmain:\n{main}\ndiagnostics: {:?}",
        result.diagnostics
    );
    let errors: Vec<_> = result
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.is_error())
        .collect();
    assert_eq!(
        errors.len(),
        1,
        "own library loop initializer\nlibrary:\n{library}\ndiagnostics: {:?}",
        result.diagnostics
    );
    assert_eq!(errors[0].code.as_deref(), Some("E0222"));
    assert_eq!(
        errors[0].primary_span().unwrap().source,
        pinewasm_compiler::SourceId(1)
    );
}

#[test]
fn imported_history_warnings_point_to_the_skipped_call_in_its_own_source() {
    let library = r#"//@version=6
library("History")
previous(float x) => x[1]
export outer(float y) => previous(y)
export same(float y) => y
export branch(float y) => close > open ? previous(y) : 0
"#;
    let libraries = [("me/History/1".into(), library.into())];
    for (expr, expected) in [
        (
            "close > open and h.outer(close) > 0",
            Some(("W0008", 0, "h.outer(close)")),
        ),
        (
            "close > open ? h.outer(close) > 0 : false",
            Some(("W0004", 0, "h.outer(close)")),
        ),
        (
            "close > open or h.branch(close) > 0",
            Some(("W0004", 1, "previous(y)")),
        ),
        ("close > open and h.same(close[1]) > 0", None),
    ] {
        let source = format!(
            "//@version=6\nindicator(\"Caller\")\nimport me/History/1 as h\nplot(({expr}) ? 1 : 0)\n"
        );
        let result = compile_with_libraries(&source, &libraries, CompileOptions::default());
        assert!(result.success, "{source}: {:?}", result.diagnostics);
        assert_eq!(
            result.diagnostics.len(),
            usize::from(expected.is_some()),
            "{source}: {:?}",
            result.diagnostics
        );
        if let Some((code, id, call)) = expected {
            let d = &result.diagnostics[0];
            assert_eq!(d.code.as_deref(), Some(code));
            let span = d.primary_span().unwrap();
            assert_eq!(span.source, pinewasm_compiler::SourceId(id));
            let text = if id == 0 { &source } else { library };
            assert_eq!(&text[span.start as usize..span.end as usize], call);
        }
    }
}

#[test]
fn library_global_scheduling_does_not_erase_caller_or_own_var_warnings() {
    let library = r#"//@version=6
library("ContextInit")
retainedTa = ta.sma(close, 2)
unusedPrivateReader() => retainedTa
export get() => 1.0
"#;
    for body in [
        "if close > open\n    held = lib.get()",
        "held = close > open ? lib.get() : close",
        "for i = 0 to 1\n    held = lib.get()",
    ] {
        let main = library_global_context_main(body);
        let result = compile_with_libraries(
            &main,
            &[("audit/ContextInit/1".into(), library.into())],
            CompileOptions::default(),
        );
        assert!(result.success, "{main}\n{:?}", result.diagnostics);
        assert!(
            result
                .diagnostics
                .iter()
                .all(|diagnostic| diagnostic.code.as_deref() != Some("W0004")),
            "{:?}",
            result.diagnostics
        );
    }
    for (body, library, warning_source) in [
        (
            "var held = lib.get() + ta.sma(close, 2)",
            library.to_string(),
            0,
        ),
        (
            "held = lib.get()",
            library.replace("retainedTa =", "var retainedTa ="),
            1,
        ),
    ] {
        let main = library_global_context_main(body);
        let result = compile_with_libraries(
            &main,
            &[("audit/ContextInit/1".into(), library)],
            CompileOptions::default(),
        );
        assert!(result.success, "{main}\n{:?}", result.diagnostics);
        let warnings: Vec<_> = result
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code.as_deref() == Some("W0004"))
            .collect();
        assert_eq!(warnings.len(), 1, "{:?}", result.diagnostics);
        assert_eq!(
            warnings[0].primary_span().unwrap().source,
            pinewasm_compiler::SourceId(warning_source)
        );
    }
    // The real helper body still executes in the restored caller context.
    // Global initialization is separate from the helper's per-call-site TA.
    let actual_body_library = r#"//@version=6
library("ContextInit")
const float seed = 1.0
export get() => ta.sma(close, 2) + seed
"#;
    for body in [
        "if close > open\n    held = lib.get()",
        "held = close > open ? lib.get() : close",
        "var held = lib.get()",
    ] {
        let main = library_global_context_main(body);
        let result = compile_with_libraries(
            &main,
            &[("audit/ContextInit/1".into(), actual_body_library.into())],
            CompileOptions::default(),
        );
        assert!(result.success, "{main}\n{:?}", result.diagnostics);
        let warnings: Vec<_> = result
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code.as_deref() == Some("W0004"))
            .collect();
        assert_eq!(warnings.len(), 1, "{:?}", result.diagnostics);
        assert_eq!(
            warnings[0].primary_span().unwrap().source,
            pinewasm_compiler::SourceId(1)
        );
    }
}

#[test]
fn library_global_context_keeps_transitive_namespaces_and_shared_init_slots() {
    let main = r#"//@version=6
strategy("Namespace context", dynamic_requests=false)
import audit/Nested/1 as nested
import audit/Base/1 as base
BASE = 99.0
enabled = input.bool(true)
selected = if enabled
    nested.value()
else
    0.0
plot(selected)
plot(nested.value())
plot(base.value())
plot(BASE)
"#;
    let base = r#"//@version=6
library("Base")
BASE = 2.0
export value() => BASE
"#;
    let nested = r#"//@version=6
library("Nested")
import audit/Base/1 as inner
BASE = 40.0
export value() => inner.value() + BASE
"#;
    let run = compile_and_run_with_libraries(
        main,
        &[
            ("audit/Base/1".into(), base.into()),
            ("audit/Nested/1".into(), nested.into()),
        ],
        &flat_data(),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        run.compile.as_ref().unwrap().success,
        "{:?}",
        run.diagnostics
    );
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    assert_eq!(run.bars_executed, 4);
    assert_eq!(run.plots.len(), 4);
    for (plot, expected) in run.plots.iter().zip([42.0, 42.0, 2.0, 99.0]) {
        assert_eq!(plot.values, vec![Value::Float(expected); 4]);
    }
    let program = run.compile.as_ref().unwrap().program.as_ref().unwrap();
    assert_eq!(
        program
            .series_slots
            .iter()
            .filter(|slot| slot.name == "BASE")
            .count(),
        3,
        "one main and one global per library, shared across repeated/transitive calls"
    );
}

#[test]
fn library_global_tuple_missing_type_is_independent_of_first_use_context() {
    use sha2::{Digest, Sha256};
    // Regression for an invalid na tuple component default.
    let library = r#"//@version=6
library("DeferGlobals")
pair() => [na, 1]
[x, y] = pair()
unusedPrivateReader() => x
export get() => 1
"#;
    let library_hash = Sha256::digest(library.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    assert_eq!(
        library_hash,
        "ec3d6091833e6cf687cf4c9a8e13f8a805426a81142ba29ba2db23ec9cf4f72f"
    );
    for (main, main_hash) in [
        (
            r#"//@version=6
indicator("Defer global tuple context")
import local/DeferGlobals/1 as dep
[first, tupleAuditRight] = if input.bool(true)
    [dep.get(), 7]
else
    [0, 7]
plot(first + tupleAuditRight)
"#,
            "6b0249c0ad4df668b47a1e0e0413c3e908e51efff14bd2da4b22a4c6baf8591a",
        ),
        (
            r#"//@version=6
indicator("Defer global tuple context")
import local/DeferGlobals/1 as dep
warmup = dep.get()
[first, tupleAuditRight] = if input.bool(true)
    [dep.get(), 7]
else
    [0, 7]
plot(first + tupleAuditRight)
"#,
            "744b738d59d68dabc81a6fa4c793a6d3baff7739f05040012c7d372315714572",
        ),
    ] {
        let digest = Sha256::digest(main.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        assert_eq!(digest, main_hash);
        let result = compile_with_libraries(
            main,
            &[("local/DeferGlobals/1".into(), library.into())],
            CompileOptions::default(),
        );
        assert!(!result.success, "{main}\n{:?}", result.diagnostics);
        let errors: Vec<_> = result
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.is_error())
            .collect();
        assert_eq!(errors.len(), 1, "{:?}", result.diagnostics);
        assert_eq!(errors[0].code.as_deref(), Some("E0220"));
        let span = errors[0].primary_span().unwrap();
        assert_eq!(span.source, pinewasm_compiler::SourceId(1));
        assert_eq!((span.start, span.end), (48, 50));

        // An explicit float cast supplies a type; it does not depend on the
        // caller's deferred tuple-component inference permission.
        let typed_library = library.replace("pair() => [na, 1]", "pair() => [float(na), 1]");
        let typed = compile_with_libraries(
            main,
            &[("local/DeferGlobals/1".into(), typed_library)],
            CompileOptions::default(),
        );
        assert!(typed.success, "{main}\n{:?}", typed.diagnostics);
    }
}

// ===== `ta.wma` through an exported function =====

const WMA_LIB: &str = r#"//@version=6
library("MaLib")

export plain(float src, int len) =>
    ta.wma(src, len)
"#;

fn wma_libs() -> Vec<(String, String)> {
    vec![("me/MaLib/1".to_string(), WMA_LIB.to_string())]
}

fn wma_data() -> MarketData {
    let close = vec![1.0, 8.5, 5.0, 12.5, 9.0, 5.5];
    MarketData {
        open: vec![2.0, 7.0, 6.0, 11.0, 10.0, 4.0],
        high: close.iter().map(|c| c + 1.0).collect(),
        low: close.iter().map(|c| c - 1.0).collect(),
        close,
        volume: vec![1.0; 6],
        ..MarketData::default()
    }
}

/// Compile and run `calls` (one plot each) against `MaLib`, requiring no
/// error diagnostics and no runtime errors.
fn wma_library_plots(calls: &[&str]) -> Vec<Vec<Option<f64>>> {
    let mut main = "//@version=6\nindicator(\"Importer\")\nimport me/MaLib/1 as m\n".to_string();
    for call in calls {
        main.push_str(&format!("plot({call})\n"));
    }
    let run = compile_and_run_with_libraries(
        &main,
        &wma_libs(),
        &wma_data(),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        run.compile.as_ref().unwrap().success,
        "{main}: {:?}",
        run.diagnostics
    );
    assert!(
        !run.diagnostics
            .iter()
            .any(pinewasm_compiler::Diagnostic::is_error),
        "{:?}",
        run.diagnostics
    );
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    run.plots
        .iter()
        .map(|plot| {
            plot.values
                .iter()
                .map(|value| match value {
                    Value::Float(v) => Some(*v),
                    Value::Na => None,
                    other => panic!("unexpected plot value {other:?}"),
                })
                .collect()
        })
        .collect()
}

fn assert_wma_values(actual: &[Option<f64>], expected: &[Option<f64>]) {
    assert_eq!(actual.len(), expected.len(), "{actual:?}");
    for (bar, (a, e)) in actual.iter().zip(expected).enumerate() {
        match (a, e) {
            (Some(a), Some(e)) => assert!((a - e).abs() < 1e-4, "bar {bar}: {a} vs {e}"),
            (None, None) => {}
            _ => panic!("bar {bar}: {actual:?} vs {expected:?}"),
        }
    }
}

#[test]
fn exported_wma_accepts_a_bar_varying_length() {
    let plots = wma_library_plots(&["m.plain(close, bar_index % 3 + 2)"]);
    assert_wma_values(
        &plots[0],
        &[None, None, None, Some(10.0), Some(9.5), Some(7.9)],
    );
}

#[test]
fn exported_wma_keeps_the_fixed_route_for_compile_time_lengths() {
    let expected = [None, None, Some(5.5), Some(9.3333), Some(9.5), Some(7.8333)];
    for (setup, call, inputs) in [
        ("", "m.plain(close, 3)", 0),
        ("", "m.plain(close, input.int(3))", 1),
        ("len = input.int(3)\n", "m.plain(close, len)", 1),
    ] {
        let main = format!(
            "//@version=6\nindicator(\"Importer\")\nimport me/MaLib/1 as m\n{setup}plot({call})\n"
        );
        let run = compile_and_run_with_libraries(
            &main,
            &wma_libs(),
            &wma_data(),
            CompileOptions::default(),
            &RunOptions::default(),
        );
        assert!(
            run.compile.as_ref().unwrap().success,
            "{:?}",
            run.diagnostics
        );
        let values: Vec<_> = run.plots[0]
            .values
            .iter()
            .map(|value| match value {
                Value::Float(v) => Some(*v),
                _ => None,
            })
            .collect();
        assert_wma_values(&values, &expected);
        let compiled = compile_with_libraries(
            &main,
            &wma_libs(),
            CompileOptions {
                emit_csil: true,
                ..CompileOptions::default()
            },
        );
        assert!(compiled.success, "{:?}", compiled.diagnostics);
        assert!(
            compiled.diagnostics.is_empty(),
            "{:?}",
            compiled.diagnostics
        );
        assert!(!compiled.csil_text.as_deref().unwrap().contains("_DYNAMIC"));
        let program = compiled.program.as_ref().unwrap();
        assert_eq!(program.inputs.len(), inputs, "{call}");
        assert_eq!(program.ta_input_bindings.len(), inputs, "{call}");
    }
}

#[test]
fn exported_wma_with_run_time_lengths_keeps_one_window_per_call_site() {
    let first = "m.plain(close, bar_index % 3 + 2)";
    let second = "m.plain(open, bar_index % 2 + 3)";
    let both = wma_library_plots(&[first, second]);
    let first_alone = wma_library_plots(&[first]);
    let second_alone = wma_library_plots(&[second]);
    assert_eq!(both[0], first_alone[0]);
    assert_eq!(both[1], second_alone[0]);
    assert_ne!(both[0], both[1]);
}

#[test]
fn scalar_input_defaults_track_imports_and_methods_that_return_literals() {
    let libraries = vec![(
        "me/Values/1".to_owned(),
        "//@version=6\nlibrary(\"Values\")\nexport six() => 6\nexport method fixed(int x) => 6\n"
            .to_owned(),
    )];
    let definitions = r#"//@version=6
indicator("Default origins")
import me/Values/1 as lib
method sixFrom(int x) => 6
a = 3
fromLibrary = lib.six()
fromMethod = a.sixFrom()
"#;
    for (expr, rejected) in [
        ("input.int(lib.six())", true),
        ("input.int(fromLibrary)", true),
        ("input(lib.six())", true),
        ("input.int(math.max(lib.six(), 4))", true),
        ("input.int(a.sixFrom())", true),
        ("input.int(fromMethod)", true),
        ("input.int(a.fixed())", true),
        ("input.int(lib.fixed(a))", true),
        ("input.int(true ? lib.six() : 1)", true),
        ("input.int(false ? lib.six() : 1)", false),
        ("input.int(math.max(3, 6))", false),
        ("input.int(6)", false),
        ("lib.six() + a.fixed() + fromMethod", false),
    ] {
        let source = format!("{definitions}v = {expr}\nplot(v)\n");
        let result = compile_with_libraries(&source, &libraries, CompileOptions::default());
        assert_eq!(
            result.success, !rejected,
            "{expr}: {:?}",
            result.diagnostics
        );
        if rejected {
            let errors: Vec<_> = result.diagnostics.iter().filter(|d| d.is_error()).collect();
            assert_eq!(errors.len(), 1, "{expr}: {errors:?}");
            assert_eq!(errors[0].code.as_deref(), Some("E0230"), "{expr}");
            assert!(
                errors[0].message.contains("user-defined function"),
                "{expr}: {errors:?}"
            );
        }
    }
}

#[test]
fn input_defaults_inside_imported_code_track_private_helpers() {
    let source =
        "//@version=6\nindicator(\"Defaults\")\nimport me/Settings/1 as lib\nplot(lib.load())\n";
    for value in ["six()", "saved"] {
        let library = format!(
            "//@version=6\nlibrary(\"Settings\")\nsix() => 6\nsaved = six()\n\
             export load() => input.int({value})\n"
        );
        let result = compile_with_libraries(
            source,
            &[("me/Settings/1".to_owned(), library)],
            CompileOptions::default(),
        );
        assert!(!result.success, "accepted {value}");
        assert!(
            result.diagnostics.iter().any(|d| {
                d.code.as_deref() == Some("E0230") && d.message.contains("user-defined function")
            }),
            "{value}: {:?}",
            result.diagnostics
        );
    }
}

#[test]
fn built_in_values_dispatch_user_methods_without_parentheses() {
    let source = r#"//@version=6
indicator("Receivers")
method twice(float x) => 2 * x
method twice(int x) => x + 7
method point(bool x) => x ? 1 : 0
method characters(string x) => str.length(x)
method red(color x) => color.r(x)
method pair(float x) => [x, x + 1]
[a, b] = close.pair()
plot(close.twice().twice())
plot(bar_index.twice())
plot(barstate.isfirst.point())
plot(timeframe.period.characters() - str.length(timeframe.period))
plot(color.blue.red() - color.r(color.blue))
plot(math.pi.twice() - (math.pi).twice())
plot(10 * a + b)
plot(ta.vwap.twice())
plot(na(ta.tr.twice()) ? 1 : 0)
plot(nz(ta.obv.twice(), -1))
"#;
    assert_eq!(
        first_bar_values(source, &[]),
        [4., 7., 1., 0., 0., 0., 12., 2., 1., -1.].map(Value::Float)
    );
}

/// `ta.vwap` starts again each day in every place that can name it.
#[test]
fn the_ta_vwap_variable_restarts_each_day_wherever_it_is_named() {
    let library = "//@version=6\nlibrary(\"V\")\nexport vwap() => ta.vwap\n\
                   export method twice(float x) => 2 * x\n";
    let main = "//@version=6\nindicator(\"Places\")\nimport me/V/1 as v\n\
                f(float x = ta.vwap) => x\n\
                int n = 0\nfor i = 1 to int(ta.vwap)\n    n += 1\n\
                plot(v.vwap())\nplot(f())\nplot(n)\nplot(ta.vwap.twice() / 2)\n\
                plot((ta.vwap)[bar_index % 2])\n";
    // Two 12-hour bars on each of two days.
    let prices = vec![10.0, 12.0, 20.0, 24.0];
    let data = MarketData {
        open: prices.clone(),
        high: prices.clone(),
        low: prices.clone(),
        close: prices,
        volume: vec![1.0; 4],
        time: (0..4).map(|bar| bar * 43_200_000).collect(),
        timeframe: "720".into(),
        ..MarketData::default()
    };
    let run = compile_and_run_with_libraries(
        main,
        &[("me/V/1".to_string(), library.to_string())],
        &data,
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    assert_eq!(run.plots.len(), 5, "{:?}", run.diagnostics);
    for (plot, series) in run.plots.iter().enumerate() {
        let expected = match plot {
            2 => [10, 11, 20, 22].map(Value::Int),
            4 => [10.0, 10.0, 20.0, 20.0].map(Value::Float),
            _ => [10.0, 11.0, 20.0, 22.0].map(Value::Float),
        };
        let values: Vec<_> = series
            .values
            .iter()
            .map(|value| match (plot, value) {
                (2, Value::Float(count)) => Value::Int(*count as i64),
                _ => value.clone(),
            })
            .collect();
        assert_eq!(values, expected, "plot {plot}");
    }
}

#[test]
fn built_in_receiver_methods_preserve_order_and_lazy_execution() {
    let source = r#"//@version=6
indicator("Order")
xs = array.from(7, 5, 2)
method take(float x) =>
    t = xs.pop()
    t
method forward(float x, int y) => y
plot(xs.pop() * 10 + close.take())
plot(false ? close.take() : xs.size())
plot(xs.pop())
ys = array.from(7, 5, 2)
plot(ys.pop() * 10 + close.forward(ys.pop()))
plot(ys.size())
"#;
    assert_eq!(
        first_bar_values(source, &[]),
        [25., 1., 7., 25., 1.].map(Value::Float)
    );
}

#[test]
fn built_in_receiver_resolution_respects_bindings_and_imports() {
    let library = r#"//@version=6
library("L")
export method twice(float x) => x * 2
export read() => close.twice()
export score() => 42
"#;
    let libs = [("me/L/1".to_owned(), library.to_owned())];
    let importer = r#"//@version=6
indicator("Importer")
import me/L/1 as lib
method twice(int x) => x * 3
f(int close) => close.twice()
plot(close.twice())
plot(lib.read())
plot(f(7))
"#;
    assert_eq!(
        first_bar_values(importer, &libs),
        [2., 2., 21.].map(Value::Float)
    );
    let alias = r#"//@version=6
indicator("Alias")
import me/L/1 as close
method score(float x) => -1
plot(close.score())
"#;
    assert_eq!(first_bar_values(alias, &libs), [42.].map(Value::Float));
}

#[test]
fn built_in_receiver_dispatch_keeps_script_and_namespace_checks() {
    let prefix = "//@version=6\nindicator(\"Bad\")\nmethod twice(float x) => 2*x\n";
    for (body, code) in [
        ("plot(strategy.position_size.twice())", "E0241"),
        ("plot(ta.sma.twice())", "E0202"),
        ("plot(close.unknown())", "E0202"),
        ("plot(close.twice())\nclose = 1.0\nplot(close)", "E0211"),
        (
            "method monday(int x) => x\nplot(dayofweek.monday())",
            "E0203",
        ),
        (
            "method broken(float x) => unknown_value\nplot(close.broken())",
            "E0201",
        ),
    ] {
        let result = compile(&format!("{prefix}{body}"), CompileOptions::default());
        assert!(!result.success, "{body}");
        assert!(
            result
                .diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some(code)),
            "{body}: {:?}",
            result.diagnostics
        );
    }
}

#[test]
fn built_in_receivers_stage_computed_arguments_to_choose_an_overload() {
    let source = r#"//@version=6
indicator("Staged")
method pick(float self, int x, int y) => self * 100 + x * 10 + y
method pick(float self, string x, string y) => -1
xs = array.from(8, 7, 6, 5, 4, 3, 2, 1)
next() => xs.pop()
tag() => "tag"
plot(close.pick(next(), next()))
plot(close.pick(y = next(), x = next()))
plot(close.pick(tag(), tag()))
plot(pick(close, next(), next()))
plot(false ? close.pick(next(), next()) : xs.size())
plot(barstate.isfirst ? ta.vwap.pick(int(xs.pop()), next()) : 0)
plot(xs.size())
"#;
    assert_eq!(
        first_bar_values(source, &[]),
        [112., 134., -1., 156., 2., 178., 0.].map(Value::Float)
    );
}

#[test]
fn collection_methods_overload_the_builtin_by_argument_type_or_count() {
    let source = r#"//@version=6
indicator("Overloads")
method get(array<int> self, string key) => self.size() + 100
method size(array<int> self, int extra) => array.size(self) + extra
a = array.from(4, 3)
plot(a.get("first"))
plot(a.get(0))
plot(a.get(index=1))
plot(a.size())
plot(a.size(8))
plot(array.from(5, 6).get(1))
"#;
    assert_eq!(
        first_bar_values(source, &[]),
        [102., 4., 3., 2., 10., 6.].map(Value::Float)
    );
}

#[test]
fn matching_user_methods_keep_precedence_over_builtins() {
    let source = r#"//@version=6
indicator("Overrides")
method get(array<int> self, int index) => index + 100
method get(array<int> self, string key) => 99
method size(array<int> self) => 25
a = array.from(4, 3)
plot(a.get(1))
plot(a.get("id"))
plot(a.size())
plot(array.get(a, 1))
"#;
    assert_eq!(
        first_bar_values(source, &[]),
        [101., 99., 25., 3.].map(Value::Float)
    );
}

#[test]
fn an_imported_method_leaves_other_builtin_signatures_available() {
    let library = r#"//@version=6
library("More")
export method get(array<int> self, string key) => array.size(self) + 100
"#;
    let source = r#"//@version=6
indicator("Library")
import me/More/1 as lib
a = array.from(8, 11)
indices = array.from(1, 0)
pick() => indices.pop()
plot(a.get("two"))
plot(a.get(pick()))
plot(indices.size())
"#;
    let libs = [("me/More/1".to_owned(), library.to_owned())];
    assert_eq!(
        first_bar_values(source, &libs),
        [102., 8., 1.].map(Value::Float)
    );
}

#[test]
fn a_fitting_imported_method_comes_before_the_builtin() {
    let by_index = r#"//@version=6
library("ByIndex")
export method get(array<int> self, int index) => index + 200
export method size(array<int> self) => 100
export method get_y(label self) => 7
"#;
    let by_name = r#"//@version=6
library("ByName")
export method get(array<int> self, string key) => 300
export method first(array<int> self, int extra) => extra
"#;
    let libs = [
        ("me/ByName/1".to_owned(), by_name.to_owned()),
        ("me/ByIndex/1".to_owned(), by_index.to_owned()),
    ];
    // The script's own methods do not fit these calls.
    let own = r#"//@version=6
indicator("Own and imported")
import me/ByName/1 as named
import me/ByIndex/1 as indexed
method get(array<int> self, bool flag) => flag ? 1 : 0
method size(array<int> self, int extra) => extra
method get_y(label self, int extra) => extra
a = array.from(4, 5)
later = array.from(1, 0)
pick() => later.pop()
lb = label.new(bar_index, 3)
plot(a.get(1))
plot(a.get("key"))
plot(a.get(true))
plot(a.get(pick()))
plot(later.size())
plot(a.size(9))
plot(lb.get_y())
plot(a.first())
plot(a.last())
"#;
    assert_eq!(
        first_bar_values(own, &libs),
        [201., 300., 1., 200., 100., 9., 7., 4., 5.].map(Value::Float)
    );
    // The order of the imports does not matter.
    for imports in [
        "import me/ByName/1 as named\nimport me/ByIndex/1 as indexed",
        "import me/ByIndex/1 as indexed\nimport me/ByName/1 as named",
    ] {
        let source = format!(
            "//@version=6\nindicator(\"Imported\")\n{imports}\na = array.from(4, 5)\n\
             plot(a.get(1))\nplot(a.get(\"key\"))\nplot(a.first())\n"
        );
        assert_eq!(
            first_bar_values(&source, &libs),
            [201., 300., 4.].map(Value::Float)
        );
    }
}

#[test]
fn a_fitting_own_method_does_not_count_the_methods_of_libraries() {
    // Eight libraries with 60 overloads each. None of them is compared with a
    // call that the script's own method can take.
    let types = ["int", "float", "bool", "string"];
    let overloads: String = (0..60)
        .map(|i| {
            let params: Vec<_> = (0..3)
                .map(|digit| format!("{} q{digit}", types[i / 4_usize.pow(digit) % 4]))
                .collect();
            format!(
                "export method get(array<int> self, string p, {}) => 0\n",
                params.join(", ")
            )
        })
        .collect();
    let libs: Vec<_> = (0..8)
        .map(|i| {
            (
                format!("me/L{i}/1"),
                format!("//@version=6\nlibrary(\"L{i}\")\n{overloads}"),
            )
        })
        .collect();
    let imports: String = (0..8)
        .map(|i| format!("import me/L{i}/1 as l{i}\n"))
        .collect();
    let source = format!(
        "//@version=6\nindicator(\"Many\")\n{imports}method get(array<int> self, int k) => 7\n\
         f(array<int> x) =>\n    int s = 0\n{}    s\nx = array.from(4, 5)\nint t = 0\n{}plot(t)\n",
        "    s += x.get(1)\n".repeat(50),
        "t += f(x)\n".repeat(50)
    );
    assert_eq!(first_bar_values(&source, &libs), [Value::Float(17_500.)]);
}

#[test]
fn map_matrix_and_drawing_methods_keep_their_builtin_overloads() {
    let source = r#"//@version=6
indicator("Methods")
method get(map<int, int> self, string key) => 31
method get(matrix<int> self, string key) => 32
method get_y(label self, int extra) => 33 + extra
m = map.new<int, int>()
m.put(7, 1)
rows = matrix.new<int>(1, 1, 2)
lb = label.new(bar_index, 3)
plot(m.get("k") + m.get(7))
plot(rows.get("k") + rows.get(0, 0))
plot(lb.get_y(0) + lb.get_y())
"#;
    assert_eq!(
        first_bar_values(source, &[]),
        [32., 34., 36.].map(Value::Float)
    );
}

#[test]
fn builtin_method_fallback_preserves_argument_order() {
    let source = r#"//@version=6
indicator("Argument order")
method set(array<int> self, string name) => 99
a = array.from(0, 0)
xs = array.from(7, 1)
next() => xs.pop()
a.set(xs.pop(), next())
plot(a.get(0))
plot(a.get(1))
plot(xs.size())
"#;
    assert_eq!(
        first_bar_values(source, &[]),
        [0., 7., 0.].map(Value::Float)
    );
}

#[test]
fn a_matching_method_error_is_not_retried_as_a_builtin() {
    let source = r#"//@version=6
indicator("Invalid body")
method get(array<int> self, int i) => undefined_value
a = array.from(4, 3)
plot(a.get(0))
"#;
    assert!(fails_with(source, &[], "undefined_value"));
}

#[test]
fn computed_method_arguments_choose_the_builtin_or_the_user_override_once() {
    let source = r#"//@version=6
indicator("Method order")
method set(array<int> self, string index, string value) => 91
a = array.from(0, 0)
xs = array.from(7, 1, 8, 0)
next() => xs.pop()
tag() => "name"
a.set(int(xs.pop()), next())
a.set(next(), xs.pop())
plot(a.get(0))
plot(a.get(1))
plot(xs.size())
plot(a.set(tag(), tag()))
"#;
    assert_eq!(
        first_bar_values(source, &[]),
        [8., 7., 0., 91.].map(Value::Float)
    );
}

#[test]
fn computed_method_arguments_follow_bound_order_for_named_calls_and_defaults() {
    let source = r#"//@version=6
indicator("Named calls")
method get(matrix<int> self, string row, string column) => 20
method pick(matrix<int> self, int x, int y, int scale=10) => x*scale + y
method pick(matrix<int> self, string x, string y, int scale=10) => 30
m = matrix.new<int>(2,2,0)
m.set(1,0,8)
xs = array.from(7, 4, 0, 1)
next() => xs.pop()
plot(m.get(column=next(), row=next()))
plot(m.pick(y=next(), x=next()))
plot(xs.size())
"#;
    assert_eq!(
        first_bar_values(source, &[]),
        [8., 47., 0.].map(Value::Float)
    );
}

#[test]
fn computed_method_arguments_keep_nested_receivers_and_imports_in_scope() {
    let lib = r#"//@version=6
library("Tools")
score(int x) => x + 100
export method get(matrix<int> self, string row, string column) => score(matrix.rows(self))
"#;
    let source = r#"//@version=6
indicator("Imports")
import me/Tools/1 as tool
score(int x) => x + 1
coords = array.from(0, 0, 0, 0)
take() => coords.pop()
tag() => "key"
m = matrix.new<int>(1, 1, 0)
get() => m
plot(get().get(take(),m.get(take(),take())))
plot(m.get(tag(),tag()))
plot(tool.get(m, tag(),tag()))
plot(score(take()))
plot(coords.size())
"#;
    let libs = [("me/Tools/1".to_owned(), lib.to_owned())];
    assert_eq!(
        first_bar_values(source, &libs),
        [0., 101., 101., 1., 0.].map(Value::Float)
    );
}

#[test]
fn computed_method_arguments_preserve_history_and_lazy_branches() {
    let source = r#"//@version=6
indicator("History")
method get(matrix<int> self, string row, string column) => 33
m=matrix.new<int>(1,1,12)
tick() =>
    var int count=0
    count += 1
    count
zero() => 0
xs=array.new_int(0)
method set(array<int> self, string index, string value) => 91
a = array.from(0)
a.set(zero(),tick()[1])
plot(m.get(zero(),zero()) + nz(a.first()))
plot(false ? m.get(xs.pop(), zero()) : 10)
"#;
    let run = compile_and_run_with_libraries(
        source,
        &[],
        &flat_data(),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        run.compile.as_ref().unwrap().success,
        "{:?}",
        run.diagnostics
    );
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    assert_eq!(run.plots[0].values, [12., 13., 14., 15.].map(Value::Float));
    assert_eq!(run.plots[1].values, vec![Value::Float(10.); 4]);
}

#[test]
fn computed_method_arguments_on_drawing_and_map_receivers() {
    let source = r#"//@version=6
indicator("Other receivers")
method put(map<int,int> self, string key, string value) => 71
method set_xy(label self, string x, string y) => 72
m=map.new<int,int>()
l=label.new(0,1.0)
position() => 0
amount() => 17
tag() => "tag"
m.put(position(),amount())
l.set_xy(position(),amount())
plot(m.get(0))
plot(l.get_y())
plot(m.put(tag(),tag()))
plot(l.set_xy(tag(),tag()))
"#;
    assert_eq!(
        first_bar_values(source, &[]),
        [17., 17., 71., 72.].map(Value::Float)
    );
}

#[test]
fn computed_method_arguments_never_retry_an_error_or_the_selected_body() {
    // A call with a refused argument does not reach the body, whose own names are
    // then checked once, like those of a method that nothing calls.
    for (signature, first, missing) in [
        (
            "string x, string y",
            "absent()",
            &["unknown function `absent`", "unknown function `badBody`"][..],
        ),
        ("int x, int y", "zero()", &["unknown function `badBody`"]),
    ] {
        let source=format!("//@version=6\nindicator(\"No retry\")\nmethod set(array<int> self, {signature}) => badBody()\na = array.from(0)\nzero() => 0\na.set({first}, zero())\nplot(close)");
        let result = compile(&source, CompileOptions::default());
        assert!(!result.success);
        let messages: Vec<_> = result
            .diagnostics
            .iter()
            .filter(|d| d.is_error())
            .map(|d| d.message.as_str())
            .collect();
        assert_eq!(messages, missing);
    }
}

#[test]
fn computed_method_arguments_keep_grouped_na_context_and_exact_matches() {
    let source = r#"//@version=6
indicator("Context")
method set(array<int> self, string index, int value) => 71
method put(map<int,int> self, int key, int value) => value + 20
method put(map<int,int> self, float key, float value) => 99
a=array.from(3)
m=map.new<int,int>()
zero() => 0
value() => 7
a.set(zero(),(na))
plot(na(a.first()) ? 1 : 0)
plot(m.put(zero(),value()))
plot(m.size())
map.put(m, zero(), value())
plot(m.get(0))
"#;
    assert_eq!(
        first_bar_values(source, &[]),
        [1., 27., 0., 7.].map(Value::Float)
    );
}

#[test]
fn computed_method_arguments_keep_an_earlier_typed_effect_before_an_unknown_call() {
    let source = r#"//@version=6
indicator("Order")
method set(array<int> self, int index, string value) => 92
method pair(array<int> self, int x, string y) => 93
method pair(array<int> self, int x, int y) => 10 * x + y
a = array.from(0, 0)
xs = array.from(4, 5, 7, 1)
next() => xs.pop()
a.set(int(xs.pop()),next())
plot(a.get(1))
plot(a.pair(int(xs.pop()), next()))
plot(xs.size())
"#;
    assert_eq!(
        first_bar_values(source, &[]),
        [7., 54., 0.].map(Value::Float)
    );
}

#[test]
fn computed_method_arguments_keep_qualifiers_and_do_not_erase_diagnostics() {
    let prefix = "//@version=6\nindicator(\"Qualifiers\")\nmethod put(map<int,int> self, simple int key, simple int value) => key+value\nm=map.new<int,int>()\nf() => 1\ng() => bar_index\n";
    let valid = format!("{prefix}plot(m.put(f(),f()))");
    assert_eq!(first_bar_values(&valid, &[]), [Value::Float(2.)]);
    let invalid = format!("{prefix}plot(m.put(f(),g()))");
    let result = compile(&invalid, CompileOptions::default());
    assert!(!result.success);
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code.as_deref() == Some("E0206") && d.message.contains("simple")),
        "{:?}",
        result.diagnostics
    );
}

#[test]
fn computed_method_arguments_keep_unresolved_calls_ambiguous() {
    let source = r#"//@version=6
indicator("Ambiguity")
method pick(array<int> self, int id, int mark) => 1
method pick(array<int> self, int id, string mark) => 2
a=array.from(1)
one() => 1
plot(a.pick(one(), (na)))
"#;
    assert!(fails_with(source, &[], "cannot tell which overload"));
}

#[test]
fn computed_method_arguments_report_a_single_argument_error_once() {
    let source = r#"//@version=6
indicator("Argument error")
method get(array<int> self, string key) => 1
a = array.from(1)
plot(a.get(missingCall()))
"#;
    let out = compile(source, CompileOptions::default());
    assert!(!out.success);
    let errors: Vec<_> = out.diagnostics.iter().filter(|d| d.is_error()).collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code.as_deref(), Some("E0202"));
    assert!(errors[0].message.contains("missingCall"));
}

#[test]
fn method_context_types_both_missing_arms_after_builtin_fallback() {
    let source = r#"//@version=6
indicator("Contextual builtin")
method set(array<int> self, string index, string value) => 42
a = array.from(7, 8)
xs = array.from(0, 1)
next() => xs.pop()
a.set(value=(next() > 0 ? (na) : na), index=next())
plot(a.get(0))
plot(na(a.get(1)) ? 1 : 0)
plot(xs.size())
"#;
    assert_eq!(
        first_bar_values(source, &[]),
        [7., 1., 0.].map(Value::Float)
    );
}

#[test]
fn method_context_preserves_multiple_missing_arguments_and_bound_order() {
    let source = r#"//@version=6
indicator("Contextual pair")
method pick(array<int> self, int x, int y, int z) => na(x) and na(y) ? z : -1
method pick(array<int> self, string x, string y, string z) => 100
a = array.from(7)
xs = array.from(2, 1, 7)
next() => xs.pop()
plot(a.pick(z=next(), y=next() > 0 ? na : (na), x=((next() > 0 ? na : na))))
plot(xs.size())
"#;
    assert_eq!(first_bar_values(source, &[]), [2., 0.].map(Value::Float));
}

#[test]
fn method_context_keeps_imported_overrides_and_typed_ternary_arms_distinct() {
    let library = r#"//@version=6
library("Typed")
export method push(array<int> self, string item) => na(item) ? 41 : 42
"#;
    let source = r#"//@version=6
indicator("Contextual override")
import me/Typed/1 as lib
xs = array.from(1, 2, 3)
cond() => xs.pop() > 0
a = array.from(5)
plot(a.push(cond() ? na : na))
plot(a.push(cond() ? "present" : na))
a.push(cond() ? 12 : na)
plot(a.last())
plot(a.size())
plot(xs.size())
"#;
    assert_eq!(
        first_bar_values(source, &[("me/Typed/1".into(), library.into())]),
        [41., 42., 12., 2., 0.].map(Value::Float)
    );
}

#[test]
fn method_context_cannot_choose_between_conflicting_types_or_hide_errors() {
    let source = r#"//@version=6
indicator("Ambiguous")
method pick(array<int> self, int i, int mark) => 1
method pick(array<int> self, int i, string mark) => 2
a = array.from(1)
one() => 1
plot(a.pick(one(), close > 0 ? na : na))
"#;
    assert!(fails_with(source, &[], "cannot tell which overload"));
    let prefix = "//@version=6\nindicator(\"Check\")\nmethod push(array<int> self, bool flag) => 1\na = array.from(1)\n";
    for (expr, message) in [
        ("true ? na : na", "`na` cannot have type bool"),
        ("absent() ? na : na", "absent"),
    ] {
        assert!(fails_with(&format!("{prefix}a.push({expr})"), &[], message));
    }
}

const TYPES: &str =
    "//@version=6\nlibrary(\"L\")\nexport type T\n    int n\nexport enum Side\n    buy\n    sell\n";

fn with_types() -> [(String, String); 1] {
    [("me/L/1".to_owned(), TYPES.to_owned())]
}

#[test]
fn imported_parameter_types_select_the_user_method_over_the_builtin() {
    let source = r#"//@version=6
indicator("Imported types")
import me/L/1 as l
method push(array<l.T> self, l.T item) =>
    array.push(self, item)
    array.push(self, item)
    self.size()
method get(array<int> self, l.T key) => key.n
method get(array<int> self, l.Side side) => side == l.Side.buy ? 21 : 22
xs = array.new<l.T>()
xs.push(l.T.new(1))
a = array.from(4, 3)
k = l.T.new(7)
side = l.Side.sell
plot(xs.size())
plot(a.get(k))
plot(a.get(side))
plot(a.get(l.T.new(8)))
plot(a.get(1))
"#;
    assert_eq!(
        first_bar_values(source, &with_types()),
        [2., 7., 22., 8., 3.].map(Value::Float)
    );
}

#[test]
fn imported_types_distinguish_function_overloads() {
    let source = r#"//@version=6
indicator("Imported types")
import me/L/1 as l
f(l.T x) => x.n
f(array<l.T> x) => x.size() + 10
f(l.Side x) => x == l.Side.sell ? 30 : 40
f(int x) => x + 50
t = l.T.new(7)
ts = array.from(t, t)
s = l.Side.sell
plot(f(t))
plot(f(ts))
plot(f(s))
plot(f(1))
"#;
    assert_eq!(
        first_bar_values(source, &with_types()),
        [7., 12., 30., 51.].map(Value::Float)
    );
}

#[test]
fn a_method_called_as_a_function_never_selects_a_builtin() {
    let library = "//@version=6\nlibrary(\"More\")\nexport method get(array<int> self, string key) => array.size(self) + 100\n";
    let libraries = [("me/More/1".to_owned(), library.to_owned())];
    for (head, call) in [
        ("method get(array<int> self, string key) => 99", "get(a, 0)"),
        ("import me/More/1 as lib", "lib.get(a, 0)"),
    ] {
        let source = format!(
            "//@version=6\nindicator(\"Form\")\n{head}\na = array.from(4, 3)\nplot({call})\n"
        );
        let result = compile_with_libraries(&source, &libraries, CompileOptions::default());
        assert!(!result.success, "{source}");
        assert!(
            result
                .diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some("E0205")),
            "{:?}",
            result.diagnostics
        );
    }
}

#[test]
fn imported_library_headers_have_the_same_rules_as_standalone_declarations() {
    let main = "indicator(\"M\")\nimport me/L/1 as unused\nplot(close)\n";
    for (library, code) in [
        ("library(\"L\")\nx = 1", "E0243"),
        ("library(\"L\", bogus = true)\nexport f() => 2", "E0228"),
        ("library(3)\nexport f() => 2", "E0205"),
        ("library(\"L\", title = \"K\")\nexport f() => 2", "E0228"),
        (
            "library(\"L\", dynamic_requests = 1)\nexport f() => 2",
            "E0205",
        ),
        (
            "library(\"L\", overlay = close > 1)\nexport f() => 2",
            "E0206",
        ),
        (
            "library(\"L\", true, false, true)\nexport f() => 2",
            "E0204",
        ),
        ("library(\"L\")\nlibrary(\"K\")\nexport f() => 2", "E0213"),
        ("indicator(\"I\")\nlibrary(\"L\")\nexport f() => 2", "E0240"),
    ] {
        let source = format!("//@version=6\n{library}\n");
        let direct = compile(&source, CompileOptions::default());
        assert!(
            direct
                .diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some(code)),
            "{library}: {:?}",
            direct.diagnostics
        );
        let modules = [("me/L/1".to_owned(), source)];
        let imported = compile_with_libraries(main, &modules, CompileOptions::default());
        assert!(!imported.success && imported.program.is_none(), "{library}");
        let problem = imported
            .diagnostics
            .iter()
            .find(|d| d.code.as_deref() == Some(code))
            .unwrap_or_else(|| panic!("{library}: {:?}", imported.diagnostics));
        assert!(
            problem
                .labels
                .iter()
                .any(|l| l.span.source == pinewasm_span::SourceId(1)),
            "{library}: {problem:?}"
        );
    }
}

#[test]
fn imported_library_headers_accept_local_constants_and_independent_flags() {
    let main = "indicator(\"M\")\nimport me/L/1 as lib\nplot(lib.f())\n";
    for header in [
        "library(\"L\")",
        "library(dynamic_requests = false, title = \"L\", overlay = true)",
        "const string title = \"Lib\"\nconst bool on = true\nlibrary(title + \"rary\", on, not on)",
    ] {
        let library = format!("//@version=6\n{header}\nexport f() => 2\n");
        let modules = [("me/L/1".to_owned(), library)];
        let result = compile_with_libraries(main, &modules, CompileOptions::default());
        assert!(result.success, "{header}: {:?}", result.diagnostics);
    }
}

#[test]
fn an_import_needs_a_library_declaration_even_without_an_exported_call() {
    for source in [
        "indicator(\"S\")\nplot(close)\n",
        "x = 1\n",
        "export f() => 1\n",
    ] {
        let result = compile_with_libraries(
            "indicator(\"M\")\nimport me/L/1 as lib\nplot(close)\n",
            &[("me/L/1".to_owned(), source.to_owned())],
            CompileOptions::default(),
        );
        assert!(!result.success && result.program.is_none());
        assert!(
            result
                .diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some("E0243")
                    && d.labels
                        .iter()
                        .any(|l| l.span.source == pinewasm_span::SourceId(1))),
            "{source}: {:?}",
            result.diagnostics
        );
    }
}

#[test]
fn transitive_library_headers_use_their_own_source_and_are_validated_once() {
    let main = "indicator(\"M\")\nimport me/A/1 as a\nimport me/B/1 as b\nplot(a.f() + b.f())\n";
    let libs = [
        (
            "me/A/1".to_owned(),
            "library(\"A\")\nimport me/L/1 as l\nexport f() => 1\n".to_owned(),
        ),
        (
            "me/B/1".to_owned(),
            "library(\"B\")\nimport me/L/1 as l\nexport f() => 1\n".to_owned(),
        ),
        (
            "me/L/1".to_owned(),
            "library(\"L\", extra = true)\nexport f() => 1\n".to_owned(),
        ),
    ];
    let result = compile_with_libraries(main, &libs, CompileOptions::default());
    let errors: Vec<_> = result
        .diagnostics
        .iter()
        .filter(|d| d.code.as_deref() == Some("E0228"))
        .collect();
    assert_eq!(errors.len(), 1, "{:?}", result.diagnostics);
    assert!(errors[0]
        .labels
        .iter()
        .any(|l| l.span.source == pinewasm_span::SourceId(3)));
}

#[test]
fn library_titles_follow_identifier_rules_after_folding() {
    let main = "//@version=6\nindicator(\"Importer\")\nimport me/L/1 as lib\nplot(lib.f())\n";
    for title in [
        "\"\"",
        "\"9L\"",
        "\"two words\"",
        "\"a.b\"",
        "\"café\"",
        "\"a\" + \"-b\"",
    ] {
        let source = format!("//@version=6\nlibrary({title})\nexport f() => 1\n");
        let modules = [("me/L/1".to_owned(), source.clone())];
        for (id, result) in [
            (0, compile(&source, CompileOptions::default())),
            (
                1,
                compile_with_libraries(main, &modules, CompileOptions::default()),
            ),
        ] {
            assert!(!result.success && result.program.is_none(), "{title}");
            let error = result
                .diagnostics
                .iter()
                .find(|d| d.code.as_deref() == Some("E0243"))
                .unwrap();
            let span = error.labels[0].span;
            assert_eq!(span.source, pinewasm_span::SourceId(id));
            assert_eq!(&source[span.start as usize..span.end as usize], title);
        }
    }
}

#[test]
fn a_block_variable_named_like_a_header_constant_stays_demo_code() {
    let caller = "//@version=6\nindicator(\"Main\")\nimport me/L/1 as l\nplot(l.f())\n";
    let lib = r#"//@version=6
const bool on = true
demo() => 1
if close > open
    bool on = false
    on := demo() > 0
sample = if close > open
    bool on = false
    on := demo() > 0
    1
else
    2
library("L", on)
export f() => 2
"#;
    let modules = [("me/L/1".to_owned(), lib.to_owned())];
    let direct = compile(lib, CompileOptions::default());
    assert!(direct.success, "{:?}", direct.diagnostics);
    let result = compile_with_libraries(caller, &modules, CompileOptions::default());
    assert!(result.success, "{:?}", result.diagnostics);
}

#[test]
fn library_header_aliases_use_the_library_scope_and_skip_unrelated_demo_code() {
    let caller = "//@version=6\nindicator(\"Main\")\nimport me/L/1 as l\nplot(l.f())\n";
    let lib = r#"//@version=6
const string name = "_Test"
const string key = name + "2"
const bool requestFlag = false
library(key, dynamic_requests = not requestFlag)
export f() => 2
plot(unresolvedDemoOnly)
"#;
    let modules = [
        ("me/L/1".to_owned(), lib.to_owned()),
        ("me/Unused/1".to_owned(), "library(5)".to_owned()),
    ];
    let result = compile_with_libraries(caller, &modules, CompileOptions::default());
    assert!(result.success, "{:?}", result.diagnostics);

    for bad in [
        "title = input.string(\"Name\")\nlibrary(title)",
        "library(title)\nconst string title = \"Name\"",
        "library(\"L\", dynamic_requests = input.bool(true))",
        "const bool enabled = true\nif close > 0\n    enabled := false\nlibrary(\"L\", enabled)",
        "const bool enabled = true\nenabled := false\nlibrary(\"L\", enabled)",
        // The write is inside the value of another declaration.
        "enabled = true\nx = if close > 0\n    enabled := false\n    1\nelse\n    2\nlibrary(\"L\", enabled)",
        "enabled = true\nx = switch\n    close > 0 =>\n        enabled := false\n        1\n    => 2\nlibrary(\"L\", enabled)",
        "[enabled, x] = f()\nlibrary(\"L\", enabled)",
    ] {
        let source = format!("//@version=6\n{bad}\nexport f() => 1\n");
        let modules = [("me/L/1".to_owned(), source.clone())];
        let direct = compile(&source, CompileOptions::default());
        let imported = compile_with_libraries(caller, &modules, CompileOptions::default());
        assert!(
            !direct.success && !imported.success,
            "{bad}: direct {:?}, imported {:?}",
            direct.diagnostics,
            imported.diagnostics
        );
    }
}

#[test]
fn a_warning_about_a_library_header_does_not_stop_the_importer() {
    for header in [
        "const bool volume = true\nlibrary(\"L\", volume)",
        "const string time = \"L\"\nlibrary(time)",
    ] {
        let library = format!("//@version=6\n{header}\nexport f() => 1\n");
        let alone = compile(&library, CompileOptions::default());
        assert!(alone.success, "{header}: {:?}", alone.diagnostics);
        let run = compile_and_run_with_libraries(
            "//@version=6\nindicator(\"M\")\nimport me/L/1 as l\nplot(l.f())\n",
            &[("me/L/1".to_owned(), library)],
            &flat_data(),
            CompileOptions::default(),
            &RunOptions::default(),
        );
        assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
        assert_eq!(run.plots[0].values, [1.0; 4].map(Value::Float), "{header}");
        // The importer shows the warning once, in the source of the library.
        let found: Vec<_> = run
            .diagnostics
            .iter()
            .map(|d| (d.code.as_deref(), d.labels[0].span.source))
            .collect();
        assert_eq!(found, [(Some("W0006"), pinewasm_span::SourceId(1))]);
    }
}

#[test]
fn a_library_dynamic_requests_flag_controls_its_own_exports() {
    for body in [
        r#"export f() => request.security(syminfo.tickerid, "60", close)"#,
        "export f() => close > 0 ? request.dividends(syminfo.tickerid, dividends.gross) : 0.0",
        r#"export method f(float v) => v + array.size(request.security_lower_tf(syminfo.tickerid, "5", low))"#,
    ] {
        let library = format!("//@version=6\nconst bool disabled = false\nlibrary(\"L\", dynamic_requests = disabled)\n{body}\n");
        let direct = compile(&library, CompileOptions::default());
        let imported = compile_with_libraries(
            "indicator(\"M\", dynamic_requests = true)\nimport me/L/1 as lib\nplot(close)\n",
            &[("me/L/1".to_owned(), library)],
            CompileOptions::default(),
        );
        for (result, id) in [(direct, 0), (imported, 1)] {
            assert!(!result.success && result.program.is_none(), "{body}");
            let error = result
                .diagnostics
                .iter()
                .find(|d| d.code.as_deref() == Some("E0242"))
                .unwrap_or_else(|| panic!("{body}: {:?}", result.diagnostics));
            assert!(error.message.contains("dynamic_requests"));
            assert!(error
                .labels
                .iter()
                .any(|l| l.span.source == pinewasm_span::SourceId(id)));
        }
    }
}

#[test]
fn a_library_dynamic_requests_flag_is_separate_from_the_importer() {
    let main = "indicator(\"M\")\nimport me/L/1 as lib\nplot(lib.f())\n";
    for (flag, succeeds) in [
        ("", true),
        (", dynamic_requests = true", true),
        (", false, false", false),
    ] {
        let library = format!("library(\"L\"{flag})\nexport f() => request.security(syminfo.tickerid, \"60\", close)\n");
        let result = compile_with_libraries(
            main,
            &[("me/L/1".to_owned(), library)],
            CompileOptions::default(),
        );
        assert_eq!(result.success, succeeds, "{flag}: {:?}", result.diagnostics);
    }
    let library = "library(\"L\", dynamic_requests = false)\nx = request.security(syminfo.tickerid, \"60\", close)\nexport f() => 2\n";
    let result = compile_with_libraries(
        main,
        &[("me/L/1".to_owned(), library.to_owned())],
        CompileOptions::default(),
    );
    assert!(result.success, "{:?}", result.diagnostics);
}

#[test]
fn disabled_library_checks_direct_calls_in_defaults_nested_blocks_and_transitive_exports() {
    let main = "//@version=6\nindicator(\"Main\")\nimport me/Outer/1 as lib\nplot(lib.good())\n";
    let outer = "library(\"Outer\")\nimport me/L/1 as dep\nexport good() => 7\n";
    for (declaration, callee) in [
        ("export f() => request.footprint(1)", "request.footprint"),
        ("export f(float n = request.currency_rate(\"USD\", \"EUR\")) => n", "request.currency_rate"),
        ("export f() =>\n    x = if true\n        request.seed(\"s\", \"t\", close)\n    else\n        1\n    x", "request.seed"),
        ("export f() => request.financial(\"Z:A\", \"F\", \"FY\")", "request.financial"),
    ] {
        let source = format!("//@version=6\nconst bool enabled = true\nlibrary(dynamic_requests=not enabled, title=\"L\")\n{declaration}\n");
        let libs = [
            ("me/Outer/1".to_owned(), outer.to_owned()),
            ("me/L/1".to_owned(), source.clone()),
        ];
        let out = compile_with_libraries(main, &libs, CompileOptions::default());
        assert!(!out.success && out.program.is_none());
        let errors: Vec<_> = out.diagnostics.iter().filter(|d| d.code.as_deref() == Some("E0242")).collect();
        assert_eq!(errors.len(), 1, "{declaration}: {:?}", out.diagnostics);
        let span = errors[0].labels[0].span;
        assert_eq!(span.source, pinewasm_span::SourceId(2));
        assert_eq!(&source[span.start as usize..span.end as usize], callee);
    }
}

#[test]
fn the_importer_keeps_its_own_request_policy() {
    let allowed = r#"//@version=6
library("L", dynamic_requests=true)
export f() => request.security(syminfo.tickerid, "60", close)
"#;
    let libs = [("me/L/1".to_owned(), allowed.to_owned())];
    for (enabled, success) in [(true, true), (false, false)] {
        let source = format!("//@version=6\nindicator(\"M\", dynamic_requests={enabled})\nimport me/L/1 as lib\nv = 0.0\nif close > open\n    v := lib.f()\nplot(v)\n");
        let out = compile_with_libraries(&source, &libs, CompileOptions::default());
        assert_eq!(out.success, success, "{:?}", out.diagnostics);
        if !success {
            assert!(out
                .diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some("E0242")));
        }
    }
    let local = r#"//@version=6
library("L", dynamic_requests=false)
privateRead() => request.security(syminfo.tickerid, "60", close)
export f() => "request.security" + " is text"
plot(privateRead())
"#;
    let out = compile(local, CompileOptions::default());
    assert!(out.success, "{:?}", out.diagnostics);
}

const HALF_IMPORTER: &str =
    "//@version=6\nindicator(\"M\")\nimport me/Half/1 as h\nplot(h.half())\n";

fn half_library(version_line: &str) -> Vec<(String, String)> {
    let source = format!("{version_line}library(\"Half\")\nexport half() => 1 / 2\n");
    vec![("me/Half/1".to_owned(), source)]
}

fn codes_of(diagnostics: &[pinewasm_span::Diagnostic]) -> Vec<&str> {
    diagnostics
        .iter()
        .filter_map(|d| d.code.as_deref())
        .collect()
}

/// The source id and text that the first label of a diagnostic points at.
fn pointed_at<'a>(
    diagnostic: &pinewasm_span::Diagnostic,
    main: &'a str,
    libs: &'a [(String, String)],
) -> (u32, &'a str) {
    let span = diagnostic.primary_span().expect("a label");
    let source = match span.source.0 {
        0 => main,
        id => &libs[id as usize - 1].1,
    };
    (
        span.source.0,
        &source[span.start as usize..span.end as usize],
    )
}

#[test]
fn an_imported_library_below_version_6_is_e0249_in_its_own_source() {
    // `1 / 2` is 0 in version 5 and 0.5 in version 6.
    for version in 0..6 {
        let line = format!("//@version={version}");
        let libs = half_library(&format!("{line}\n"));
        for main in [
            HALF_IMPORTER,
            // The version is checked whether or not the script calls the library.
            "//@version=6\nindicator(\"M\")\nimport me/Half/1\nplot(close)\n",
        ] {
            let result = compile_with_libraries(main, &libs, CompileOptions::default());
            assert!(!result.success && result.program.is_none(), "{line}");
            assert_eq!(
                codes_of(&result.diagnostics),
                ["E0243", "E0249"],
                "{line}: {:?}",
                result.diagnostics
            );
            let (summary, old) = (&result.diagnostics[0], &result.diagnostics[1]);
            assert!(summary.message.contains("`me/Half/1`"), "{summary:?}");
            let (source, text) = pointed_at(summary, main, &libs);
            assert!(source == 0 && text.starts_with("import me/Half/1"));
            assert!(old.message.contains("`me/Half/1`"), "{old:?}");
            assert_eq!(pointed_at(old, main, &libs), (1, line.as_str()));
            // The advice is about the library, not about the script that imports it.
            let advice = &old.labels[0].message;
            assert!(
                advice.contains("library") && !advice.contains("script"),
                "{advice}"
            );
        }
    }
}

#[test]
fn the_version_of_a_library_is_found_on_any_line() {
    for source in [
        "library(\"Half\")\n//@version=5\nexport half() => 1 / 2\n",
        "library(\"Half\")\nexport half() =>\n    //@version=5\n    1 / 2\n",
        "library(\"Half\")\nexport half() => 1 / 2\n//@version=5",
        // The first of two directives applies.
        "//@version=5\n//@version=6\nlibrary(\"Half\")\nexport half() => 1 / 2\n",
    ] {
        let libs = [("me/Half/1".to_owned(), source.to_owned())];
        let result = compile_with_libraries(HALF_IMPORTER, &libs, CompileOptions::default());
        assert!(!result.success, "{source}");
        let old: Vec<_> = result
            .diagnostics
            .iter()
            .filter(|d| d.code.as_deref() == Some("E0249"))
            .collect();
        assert_eq!(old.len(), 1, "{source}: {:?}", result.diagnostics);
        assert_eq!(
            pointed_at(old[0], HALF_IMPORTER, &libs),
            (1, "//@version=5")
        );
    }
}

#[test]
fn every_reachable_library_below_version_6_is_reported_once() {
    let main =
        "//@version=6\nindicator(\"M\")\nimport me/A/1 as a\nimport me/B/1 as b\nplot(a.f() + b.f())\n";
    let libs = [
        (
            "me/A/1",
            "library(\"A\")\nimport me/L/1 as l\nexport f() => l.f()\n",
        ),
        (
            "me/B/1",
            "//@version=4\nlibrary(\"B\")\nimport me/L/1 as l\nexport f() => l.f()\n",
        ),
        (
            "me/L/1",
            "//@version=5\nlibrary(\"L\")\nimport me/A/1 as a\nexport f() => 1 / 2\n",
        ),
        // Nothing imports this one.
        (
            "me/Unused/1",
            "//@version=5\nlibrary(\"Unused\")\nexport f() => 1\n",
        ),
    ]
    .map(|(path, source)| (path.to_owned(), source.to_owned()));
    let result = compile_with_libraries(main, &libs, CompileOptions::default());
    assert!(!result.success);
    let pointed: Vec<_> = result
        .diagnostics
        .iter()
        .map(|d| (d.code.as_deref().unwrap(), pointed_at(d, main, &libs)))
        .collect();
    assert_eq!(
        pointed,
        [
            ("E0243", (1, "import me/L/1 as l")),
            ("E0249", (3, "//@version=5")),
            ("E0243", (0, "import me/B/1 as b")),
            ("E0249", (2, "//@version=4")),
        ]
    );
}

#[test]
fn an_imported_library_that_runs_as_version_6_keeps_its_values_and_its_warnings() {
    for (version_line, expected) in [
        ("//@version=6\n", vec![]),
        // No line, or a comment about the release, means version 6.
        ("", vec![]),
        ("// @version=5\n", vec![]),
        ("//@version=7\n", vec![("W0003", (1, "//@version=7"))]),
        (
            "//@version=6\n//@version=5\n",
            vec![("W0005", (1, "//@version=5"))],
        ),
    ] {
        let libs = half_library(version_line);
        let run = compile_and_run_with_libraries(
            HALF_IMPORTER,
            &libs,
            &flat_data(),
            CompileOptions::default(),
            &RunOptions::default(),
        );
        let compiled = run.compile.as_ref().unwrap();
        assert!(compiled.success, "{version_line}: {:?}", run.diagnostics);
        let warnings: Vec<_> = compiled
            .diagnostics
            .iter()
            .map(|d| {
                (
                    d.code.as_deref().unwrap(),
                    pointed_at(d, HALF_IMPORTER, &libs),
                )
            })
            .collect();
        assert_eq!(warnings, expected);
        assert_eq!(run.plots[0].values, vec![Value::Float(0.5); 4]);
    }
}

#[test]
fn a_version_warning_of_a_library_hides_no_error() {
    // The warning is kept beside an error of the library and of the script.
    let bad_library =
        "//@version=7\nlibrary(\"Half\", bogus = true)\nexport half() => 1 / 2\n".to_owned();
    for (main, libs, code) in [
        (
            HALF_IMPORTER.to_owned(),
            vec![("me/Half/1".to_owned(), bad_library)],
            "E0228",
        ),
        (
            format!("{HALF_IMPORTER}plot(h.missing())\n"),
            half_library("//@version=7\n"),
            "E0243",
        ),
    ] {
        let result = compile_with_libraries(&main, &libs, CompileOptions::default());
        assert!(!result.success && result.program.is_none());
        assert_eq!(codes_of(&result.diagnostics), ["W0003", code]);
        assert!(result.diagnostics[0].message.contains("`me/Half/1`"));
    }
}

#[test]
fn a_refused_library_does_not_hide_the_version_diagnostic_of_the_script() {
    let old = half_library("//@version=5\n");
    let broken = vec![(
        "me/Half/1".to_owned(),
        "//@version=6\nlibrary(\"Half\")\nexport half( => 1 / 2\n".to_owned(),
    )];
    for (version, code) in [(4, "E0249"), (5, "E0249"), (7, "W0003")] {
        let line = format!("//@version={version}");
        let main = HALF_IMPORTER.replace("//@version=6", &line);
        for (libs, library_code) in [(&old, "E0249"), (&broken, "E0110")] {
            let result = compile_with_libraries(&main, libs, CompileOptions::default());
            assert!(!result.success && result.program.is_none());
            let pointed: Vec<_> = result
                .diagnostics
                .iter()
                .map(|d| (d.code.as_deref().unwrap(), pointed_at(d, &main, libs)))
                .collect();
            assert_eq!(pointed[0], (code, (0, line.as_str())), "{pointed:?}");
            assert_eq!(pointed[1], ("E0243", (0, "import me/Half/1 as h")));
            assert_eq!((pointed[2].0, pointed[2].1 .0), (library_code, 1));
            let of_script = pointed.iter().filter(|(c, at)| *c == code && at.0 == 0);
            assert_eq!(of_script.count(), 1, "{pointed:?}");
        }
        // A library that is accepted changes nothing: the script is reported once.
        let current = half_library("//@version=6\n");
        let result = compile_with_libraries(&main, &current, CompileOptions::default());
        assert_eq!(codes_of(&result.diagnostics), [code]);
    }
}

/// The error an import without a source gives. Its first label is on the import
/// and, inside a library, its second label is on the script's import.
fn unresolved(
    path: &str,
    source: u32,
    text: &str,
    statement: &str,
    script: Option<(&str, &str)>,
) -> pinewasm_span::Diagnostic {
    use pinewasm_span::{codes, Diagnostic, SourceId, Span};
    let span = |id, text: &str, part: &str| {
        let start = text.find(part).unwrap();
        Span::new(SourceId(id), start as u32, (start + part.len()) as u32)
    };
    let error = Diagnostic::error(codes::E0243, format!("unresolved import `{path}`")).with_label(
        span(source, text, statement),
        "the library is not in the provided source map; imports never reach the network",
    );
    match script {
        Some((text, part)) => error.with_label(span(0, text, part), "reached through this import"),
        None => error,
    }
}

/// The error an import gives when an earlier import in the same source has its alias.
fn repeated_alias(
    alias: &str,
    source: u32,
    text: &str,
    first: &str,
    second: &str,
) -> pinewasm_span::Diagnostic {
    use pinewasm_span::{codes, Diagnostic, SourceId, Span};
    let span = |part: &str| {
        let start = text.find(part).unwrap();
        Span::new(SourceId(source), start as u32, (start + part.len()) as u32)
    };
    Diagnostic::error(
        codes::E0243,
        format!("import alias `{alias}` is already used"),
    )
    .with_label(span(second), "reused here")
    .with_label(span(first), "first bound here")
    .with_note("each import must bind a distinct alias")
}

fn named(libs: &[(&str, &str)]) -> Vec<(String, String)> {
    libs.iter()
        .map(|(path, source)| (path.to_string(), source.to_string()))
        .collect()
}

fn diagnostics(main: &str, libs: &[(&str, &str)]) -> Vec<pinewasm_span::Diagnostic> {
    let compiled = compile_with_libraries(main, &named(libs), CompileOptions::default());
    assert_eq!(
        compiled.success,
        compiled.diagnostics.is_empty(),
        "{:?}",
        compiled.diagnostics
    );
    compiled.diagnostics
}

const IMPORTS_L: &str = "//@version=6\nindicator(\"T\")\nimport me/L/1 as l\nplot(l.g())\n";

#[test]
fn a_missing_import_inside_a_library_is_the_only_error() {
    // The last forms compiled before, although `me/K/1` was missing: a built-in
    // took the place of `ta`, or nothing reached the import.
    for body in [
        "import me/K/1 as k\nexport g() => k.kf()\n",
        "import me/K/1 as k\nexport g() =>\n    k.T t = k.T.new()\n    t.x\n",
        "import me/K/1 as k\nexport g(float x = k.C) => x\n",
        "import me/K/1 as k\nexport method m(float x) => k.kf(x)\nexport g() => 1.0.m()\n",
        "import me/K/1 as ta\nexport g() => ta.sma(close, 2)\n",
        "import me/K/1 as k\nexport g() => 1\nh() => k.kf()\n",
        "import me/K/1 as k\nexport g() => 1\n",
        "import me/K/1\nexport g() => 1\n",
    ] {
        let library = format!("//@version=6\nlibrary(\"L\")\n{body}");
        let statement = body.lines().next().unwrap();
        for main in [
            IMPORTS_L.to_string(),
            IMPORTS_L.replace("indicator", "strategy"),
            IMPORTS_L.replace("plot(l.g())", "plot(1)"),
        ] {
            assert_eq!(
                diagnostics(&main, &[("me/L/1", &library)]),
                [unresolved(
                    "me/K/1",
                    1,
                    &library,
                    statement,
                    Some((&main, "import me/L/1 as l"))
                )],
                "{library}{main}"
            );
        }
    }
}

#[test]
fn a_later_import_does_not_take_the_alias_of_a_missing_one() {
    let library = "//@version=6\nlibrary(\"L\")\nimport me/M/1 as k\nimport me/K/1 as k\nexport g() => k.kf()\n";
    let k = "//@version=6\nlibrary(\"K\")\nexport kf() => 5\n";
    assert_eq!(
        diagnostics(IMPORTS_L, &[("me/L/1", library), ("me/K/1", k)]),
        [
            unresolved(
                "me/M/1",
                1,
                library,
                "import me/M/1 as k",
                Some((IMPORTS_L, "import me/L/1 as l"))
            ),
            repeated_alias("k", 1, library, "import me/M/1 as k", "import me/K/1 as k"),
        ]
    );

    // The same rule in the script itself.
    let main = "//@version=6\nindicator(\"T\")\nimport me/M/1 as k\nimport me/K/1 as k\nplot(1)\n";
    assert_eq!(
        diagnostics(main, &[("me/K/1", k)]),
        [
            unresolved("me/M/1", 0, main, "import me/M/1 as k", None),
            repeated_alias("k", 0, main, "import me/M/1 as k", "import me/K/1 as k"),
        ]
    );
}

#[test]
fn an_alias_used_twice_inside_a_library_is_an_error() {
    // These compiled before, with the first import behind the alias.
    let m = "//@version=6\nlibrary(\"M\")\nexport f() => 1.0\n";
    let n = "//@version=6\nlibrary(\"N\")\nexport f() => 2.0\n";
    for (alias, first, second, body) in [
        ("k", "import me/M/1 as k", "import me/N/1 as k", "k.f()"),
        ("k", "import me/M/1 as k", "import me/N/1 as k", "1.0"),
        ("M", "import me/M/1", "import you/M/1", "M.f()"),
        ("ta", "import me/M/1 as ta", "import me/N/1 as ta", "1.0"),
    ] {
        let library =
            format!("//@version=6\nlibrary(\"L\")\n{first}\n{second}\nexport g() => {body}\n");
        let expected = [repeated_alias(alias, 1, &library, first, second)];
        let through = "//@version=6\nlibrary(\"A\")\nimport me/L/1 as l\nexport g() => l.g()\n";
        let main = IMPORTS_L.replace("me/L/1", "me/A/1");
        let used = [
            ("me/L/1", library.as_str()),
            ("me/M/1", m),
            ("me/N/1", n),
            ("you/M/1", n),
            ("me/A/1", through),
        ];
        assert_eq!(diagnostics(IMPORTS_L, &used), expected, "{library}");
        assert_eq!(diagnostics(&main, &used), expected, "{library}");
        // One error for the statement, also when its own library is missing.
        assert_eq!(diagnostics(IMPORTS_L, &used[..2]), expected, "{library}");

        let distinct = library.replace(second, "import me/N/1 as other");
        let used = [("me/L/1", distinct.as_str()), ("me/M/1", m), ("me/N/1", n)];
        assert_eq!(first_plot(IMPORTS_L, &named(&used)), Value::Float(1.0));
    }
}

#[test]
fn a_missing_import_behind_a_chain_and_a_cycle_names_the_script_import() {
    let main = "//@version=6\nindicator(\"T\")\nimport me/A/1 as a\nplot(a.g())\n";
    let a = "//@version=6\nlibrary(\"A\")\nimport me/B/1 as b\nexport g() => b.g()\n";
    let b =
        "//@version=6\nlibrary(\"B\")\nimport me/A/1 as a\nimport me/K/1 as k\nexport g() => 3\n";
    assert_eq!(
        diagnostics(main, &[("me/A/1", a), ("me/B/1", b)]),
        [unresolved(
            "me/K/1",
            2,
            b,
            "import me/K/1 as k",
            Some((main, "import me/A/1 as a"))
        )]
    );
}

#[test]
fn each_statement_with_a_missing_import_gives_one_error() {
    let main = "//@version=6\nindicator(\"T\")\nimport me/A/1 as a\nimport me/B/1 as b\nplot(a.g() + b.g())\n";
    let through = |name: &str, imported: &str| {
        format!(
            "//@version=6\nlibrary(\"{name}\")\nimport me/{imported}/1 as x\nexport g() => x.g()\n"
        )
    };

    // A and B share D, which is read once: the first script import that led to
    // it is named.
    let (a, b, d) = (through("A", "D"), through("B", "D"), through("D", "K"));
    assert_eq!(
        diagnostics(main, &[("me/A/1", &a), ("me/B/1", &b), ("me/D/1", &d)]),
        [unresolved(
            "me/K/1",
            3,
            &d,
            "import me/K/1 as x",
            Some((main, "import me/A/1 as a"))
        )]
    );

    // A and B each import K themselves.
    let (a, b) = (through("A", "K"), through("B", "K"));
    assert_eq!(
        diagnostics(main, &[("me/A/1", &a), ("me/B/1", &b)]),
        [
            unresolved(
                "me/K/1",
                1,
                &a,
                "import me/K/1 as x",
                Some((main, "import me/A/1 as a"))
            ),
            unresolved(
                "me/K/1",
                2,
                &b,
                "import me/K/1 as x",
                Some((main, "import me/B/1 as b"))
            ),
        ]
    );
}

#[test]
fn a_failed_library_does_not_hide_a_missing_import_of_the_script() {
    let main = "//@version=6\nindicator(\"T\")\nimport me/M/1 as m\nimport me/L/1 as l\nplot(l.g() + m.f())\n";
    let own = unresolved("me/M/1", 0, main, "import me/M/1 as m", None);

    let library = "//@version=6\nlibrary(\"L\")\nimport me/K/1 as k\nexport g() => k.kf()\n";
    assert_eq!(
        diagnostics(main, &[("me/L/1", library)]),
        [
            unresolved(
                "me/K/1",
                1,
                library,
                "import me/K/1 as k",
                Some((main, "import me/L/1 as l"))
            ),
            own.clone()
        ]
    );

    let unparsable = "//@version=6\nlibrary(\"L\")\nexport g() =>\n    1 +\n";
    let found = diagnostics(main, &[("me/L/1", unparsable)]);
    assert_eq!(found[0].message, "library `me/L/1` failed to parse");
    assert_eq!(found.last(), Some(&own));
    assert_eq!(found.iter().filter(|d| **d == own).count(), 1, "{found:?}");

    // The error limit still ends the list.
    let repeated = "export g() => 1\n".repeat(1002);
    let repeated = format!("//@version=6\nlibrary(\"L\")\n{repeated}");
    let found = diagnostics(main, &[("me/L/1", &repeated)]);
    assert_eq!(found.len(), 1001);
    assert_eq!(found[1000].code.as_deref(), Some("E0002"));
}

#[test]
fn a_script_with_only_its_own_missing_import_still_gets_its_other_errors() {
    let main = "//@version=6\nindicator(\"T\")\nimport me/M/1 as m\nplot(m.f())\n";
    let found = diagnostics(main, &[]);
    assert_eq!(
        found[0],
        unresolved("me/M/1", 0, main, "import me/M/1 as m", None)
    );
    assert_eq!(found[1].message, "unknown function `m.f`");
    assert_eq!(found.len(), 2);
}

#[test]
fn a_supplied_chain_links_and_a_library_error_stays_one_compile_error() {
    let library = "//@version=6\nlibrary(\"L\")\nimport me/K/1 as k\nexport g() => k.kf()\n";
    let k = "//@version=6\nlibrary(\"K\")\nexport kf() => 42.0\n";
    assert_eq!(
        first_plot(IMPORTS_L, &named(&[("me/L/1", library), ("me/K/1", k)])),
        Value::Float(42.0)
    );

    // Hosts route each error by its source, so there is no summary for the script.
    let broken = "//@version=6\nlibrary(\"L\")\nexport g() => nosuch(1)\n";
    let found = diagnostics(IMPORTS_L, &[("me/L/1", broken)]);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].message, "unknown function `nosuch`");
    assert_eq!(found[0].primary_span().unwrap().source.0, 1);
}

#[test]
fn methods_and_overloads_accept_records_named_like_drawings() {
    let source = r#"//@version=6
indicator("Dispatch")
type line
    float n
method total(array<line> this) => this.get(0).n
method total(matrix<line> this) => this.get(0, 0).n + 10
method total(map<int, line> this) => this.get(1).n + 20
method size(array<line> this) => 77
f(line x) => x.n + 30
f(array<line> x) => x.get(0).n + 40
f(int x) => x + 50
x = line.new(2)
xs = array.new<line>()
xs.push(x)
grid = matrix.new<line>(1, 1, x)
table_ = map.new<int, line>()
table_.put(1, x)
plot(xs.total())
plot(grid.total())
plot(table_.total())
plot(xs.size())
plot(f(x))
plot(f(xs))
plot(f(1))
"#;
    assert_eq!(
        first_bar_values(source, &[]),
        [2., 12., 22., 77., 32., 42., 51.].map(Value::Float)
    );
}

#[test]
fn a_record_overload_does_not_accept_the_real_drawing() {
    let library = "//@version=6\nlibrary(\"Draw\")\nexport real() => line.new(0, 0, 1, 1)\n";
    let source = r#"//@version=6
indicator("Dispatch")
import me/Draw/1 as draw
type line
    float n
f(line x) => x.n
f(int x) => x + 1.0
real = draw.real()
plot(f(real))
"#;
    let libraries = [("me/Draw/1".to_owned(), library.to_owned())];
    let result = compile_with_libraries(source, &libraries, CompileOptions::default());
    assert!(!result.success);
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code.as_deref() == Some("E0224")),
        "{:?}",
        result.diagnostics
    );
}
