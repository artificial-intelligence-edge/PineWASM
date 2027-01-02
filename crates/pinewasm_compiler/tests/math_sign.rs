//! The numeric result of math.sign is float for every qualifier.
use pinewasm_compiler::{compile, CompileOptions};

#[test]
fn integer_sign_needs_an_explicit_cast_to_return_to_int() {
    for argument in [
        "-3",
        "input.int(2)",
        "timeframe.in_seconds()",
        "bar_index",
        "int(na)",
    ] {
        let check = |binding: &str| {
            let source = format!("//@version=6\nindicator(\"sign\")\n{binding}\nplot(value)\n");
            compile(&source, CompileOptions::default())
        };
        let implicit = check(&format!("int value = math.sign({argument})"));
        assert!(
            !implicit.success
                && implicit
                    .diagnostics
                    .iter()
                    .any(|d| d.code.as_deref() == Some("E0226")),
            "{argument}: {:?}",
            implicit.diagnostics
        );
        for binding in [
            format!("float value = math.sign({argument})"),
            format!("int value = int(math.sign({argument}))"),
        ] {
            let valid = check(&binding);
            assert!(valid.success, "{binding}: {:?}", valid.diagnostics);
        }
    }
}
