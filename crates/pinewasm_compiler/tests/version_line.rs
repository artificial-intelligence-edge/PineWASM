//! Which version a source declares, and what a script is told when its
//! version line is spelled another way or missing.

use pinewasm_compiler::{compile, compile_with_libraries, CompileOptions, CompileResult};

const BODY: &str = "indicator(\"T\")\nplot(5 / 2)\n";

fn codes(result: &CompileResult) -> Vec<&str> {
    result
        .diagnostics
        .iter()
        .filter_map(|diagnostic| diagnostic.code.as_deref())
        .collect()
}

fn compile_after(line: &str) -> CompileResult {
    // One width, so that the positions in the programs agree too.
    compile(&format!("{line:<32}\n{BODY}"), CompileOptions::default())
}

#[test]
fn every_spelling_of_an_older_version_is_rejected() {
    // `5 / 2` is 2 in version 5 and 2.5 in version 6.
    for version in 1..=5 {
        for line in [
            format!("//@version={version}"),
            format!("// @version={version}"),
            format!("//@version = {version}"),
            format!("//@Version={version}"),
            format!("    //\t@VERSION\t=\t{version}  "),
        ] {
            let result = compile_after(&line);
            assert!(!result.success, "{line:?}");
            assert_eq!(codes(&result), ["E0249"], "{line:?}");
            let label = &result.diagnostics[0].labels[0];
            assert_eq!(label.span.start as usize, line.find("//").unwrap());
            // Another spelling can be the release number of the script.
            let notes = &result.diagnostics[0].notes;
            let exact = line.starts_with("//@version=");
            assert_eq!(notes.is_empty(), exact, "{line:?}: {notes:?}");
            assert!(notes.iter().all(|note| note.contains("add `//@version=6`")));
        }
    }
}

#[test]
fn every_spelling_of_version_6_gives_the_same_program() {
    let exact = compile_after("//@version=6");
    assert!(exact.success && exact.diagnostics.is_empty());
    for line in ["// @version=6", "//@version =6", "//@Version=6"] {
        let result = compile_after(line);
        assert!(result.success, "{line:?}: {:?}", result.diagnostics);
        assert!(result.diagnostics.is_empty(), "{line:?}");
        assert_eq!(result.program, exact.program, "{line:?}");
    }
    assert_eq!(codes(&compile_after("// @version=7")), ["W0003"]);
}

#[test]
fn a_source_without_a_version_line_runs_as_version_6_with_a_warning() {
    let exact = compile_after("//@version=6");
    for line in [
        "// a comment",
        "// @version 5",
        "// @version = 1.2",
        "// @version = 20261231123456",
        "// for @version=5",
    ] {
        let result = compile_after(line);
        assert!(result.success, "{line:?}: {:?}", result.diagnostics);
        assert_eq!(codes(&result), ["W0013"], "{line:?}");
        assert!(!result.diagnostics[0].is_error());
        assert_eq!(result.program, exact.program, "{line:?}");
    }
    // Old code often stops on another error. The warning explains it.
    let old = compile("study(\"T\")\nplot(close)\n", CompileOptions::default());
    assert!(!old.success);
    assert!(codes(&old).contains(&"W0013"), "{:?}", old.diagnostics);
}

#[test]
fn the_warning_is_about_the_script_and_not_its_libraries() {
    let library = "library(\"L\")\nexport half(float x) => x / 2\n".to_string();
    let result = compile_with_libraries(
        "//@version=6\nimport a/L/1 as l\nindicator(\"T\")\nplot(l.half(close))\n",
        &[("a/L/1".to_string(), library)],
        CompileOptions::default(),
    );
    assert!(result.success, "{:?}", result.diagnostics);
    assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
}

/// Only an exact `//@version=` line states the version of a library, so a comment
/// about its release does not refuse it, also where it uses `once`.
#[test]
fn a_release_number_does_not_refuse_an_imported_library() {
    let main = "//@version=6\nimport a/L/1 as l\nindicator(\"T\")\nplot(l.half(5))\n";
    let body = "library(\"L\")\nexport half(float x) =>\n    var y = 0.0\n    once\n        y := x / 2\n    y\n";
    let compile_library = |line: &str| {
        compile_with_libraries(
            main,
            &[("a/L/1".to_string(), format!("{line:<32}\n{body}"))],
            CompileOptions::default(),
        )
    };
    let plain = compile_library("// a comment");
    assert!(plain.success, "{:?}", plain.diagnostics);
    for line in [
        "// @version = 2",
        "// @version=5",
        "// @version = 7",
        "// @version = 2\n// @version = 3",
        "// @version = 20261231123456",
    ] {
        let result = compile_library(line);
        assert!(result.success, "{line:?}: {:?}", result.diagnostics);
        assert!(result.diagnostics.is_empty(), "{line:?}");
        assert_eq!(result.program, plain.program, "{line:?}");
    }
    // In the script itself the version decides, not the block.
    let script = compile(
        "// @version = 2\nindicator(\"T\")\nonce\n    x = 1\nplot(5)\n",
        CompileOptions::default(),
    );
    assert_eq!(codes(&script), ["E0249"], "{:?}", script.diagnostics);
}
