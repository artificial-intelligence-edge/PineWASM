//! A user-defined type can shadow a drawing namespace. The runtime must
//! still distinguish that type from actual drawings in the same script.
use pinewasm_compiler::{
    compile, compile_with_libraries, run_program, CompileOptions, MarketData, Program, RunOptions,
    Value,
};

fn check(body: &str, libraries: &[(String, String)], expected: &[f64]) {
    let src = format!("//@version=6\n{body}");
    let result = compile_with_libraries(&src, libraries, CompileOptions::default());
    assert!(result.success, "{src}: {:?}", result.diagnostics);
    let p = result.program.unwrap();
    let p = Program::from_json(&p.to_json()).unwrap();
    let data = MarketData {
        open: vec![1.],
        high: vec![1.],
        low: vec![1.],
        close: vec![1.],
        volume: vec![1.],
        ..MarketData::default()
    };
    let out = run_program(&p, &data, &RunOptions::default());
    assert!(
        out.runtime_errors.is_empty(),
        "{src}: {:?}",
        out.runtime_errors
    );
    assert_eq!(out.plots.len(), expected.len());
    for (row, value) in out.plots.iter().zip(expected) {
        assert_eq!(row.values, [Value::Float(*value)], "{src}");
    }
}

#[test]
fn drawing_names_can_declare_independent_records() {
    for ty in ["line", "label", "table", "box", "polyline", "linefill"] {
        check(
            &format!(
                r#"indicator("Records")
type {ty}
    float amount
    {ty} prior
method total({ty} this) => this.amount + this.prior.amount
{ty} oldest = {ty}.new(2)
x = {ty}.new(prior=oldest, amount=3)
y = {ty}.copy(x)
y.amount := 5
z = x.copy()
array<{ty}> xs = array.new<{ty}>()
xs.push(y)
plot(x.total())
plot(xs.get(0).total())
plot(z.amount)
plot(array.size({ty}.all))"#
            ),
            &[],
            &[5., 7., 3., 0.],
        );
    }
}

#[test]
fn drawing_identity_is_lexical_across_library_boundaries() {
    let lib = r#"//@version=6
library("Drawing")
export make(float price) => line.new(0, price, 1, price)
export type label
    float n
export makeLabel(float x) => label.new(x)
"#;
    check(
        r#"import me/Drawing/1 as d
indicator("Both", overlay=true)
type line
    float n
type label
    float n
line custom = line.new(2)
label record = label.new(3)
actual = d.make(close)
copied = actual.copy()
copied.set_y1(8)
d.label remote = d.makeLabel(5)
plot(custom.n)
plot(record.n)
plot(remote.n)
plot(actual.get_y1())
plot(copied.get_y1())
plot(array.size(line.all))
plot(array.size(label.all))"#,
        &[("me/Drawing/1".into(), lib.into())],
        &[2., 3., 5., 1., 8., 2., 0.],
    );
}

#[test]
fn shadowing_keeps_duplicate_and_reserved_type_diagnostics() {
    for def in [
        "type line\n    float x\ntype line\n    float y",
        "type color\n    float x",
    ] {
        let src = format!("//@version=6\nindicator('Bad')\n{def}\nplot(close)");
        let result = compile(&src, CompileOptions::default());
        assert!(!result.success);
        assert!(
            result
                .diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some("E0236")),
            "{:?}",
            result.diagnostics
        );
    }
}

#[test]
fn errors_report_the_spelling_of_the_shadowed_type() {
    for body in [
        "a = line.new(wrong=2)",
        "a = line.new(2, 3)",
        "a = line.copy(1)",
        "a = line.copy()",
        "a = line.copy(id=x, wrong=2)",
        "a = line.unknown(1)",
        "a = x.unknown()",
        "a = x.unknown",
        "x.unknown := 1",
        "float a = x",
        "a = array.new<line>(bad = 1)",
        "a = array.new<line>(1, 3)",
        "a = array.new<line>(1, x, x)",
        "a = array.new<line>(close)",
        "a = map.new<int, line>(0)",
        "a = matrix.new<line>(1, 1, x)\nmatrix.sort(a, 0, order.ascending, 'wrong')",
    ] {
        let src = format!("//@version=6\nindicator('Data')\ntype line\n    float n\nx = line.new(1)\n{body}\nplot(x.n)");
        let result = compile(&src, CompileOptions::default());
        assert!(!result.success, "{body}");
        let errors = format!("{:?}", result.diagnostics);
        assert!(
            !errors.contains("@script") && !errors.contains("{type_name}"),
            "{body}: {errors}"
        );
    }
}

#[test]
fn a_builtin_handle_cannot_be_used_as_a_record_of_the_same_name() {
    let library = "//@version=6\nlibrary(\"Draw\")\nexport make(float x) => line.new(0,x,1,x)";
    for body in [
        "line other = actual",
        "other = line.copy(actual)",
        "x := actual",
        "x.set_y1(2)",
        "line.delete(x)",
        "array<line> a = array.new_line()",
        "array<line> a = line.all",
    ] {
        let src = format!("//@version=6\nimport me/Draw/1 as draw\nindicator('Both')\ntype line\n    float n\nline x = line.new(2)\nactual = draw.make(close)\n{body}\nplot(x.n)");
        let result = compile_with_libraries(
            &src,
            &[("me/Draw/1".into(), library.into())],
            CompileOptions::default(),
        );
        assert!(!result.success, "{body}");
        assert!(
            !format!("{:?}", result.diagnostics).contains("@script"),
            "{body}: {:?}",
            result.diagnostics
        );
    }
}

#[test]
fn order_flow_names_can_also_be_record_names() {
    for name in ["footprint", "volume_row"] {
        check(&format!("indicator('Records')\ntype {name}\n    float n\n{name} value = {name}.new(3.5)\ncopy = {name}.copy(value)\ncopy.n := 6\nplot(value.n)\nplot(copy.n)"), &[], &[3.5, 6.]);
    }
}
