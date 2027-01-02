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

/// The errors of a script, as code and message.
fn errors(body: &str, libraries: &[(String, String)]) -> Vec<(String, String)> {
    let source = format!("//@version=6\n{body}");
    let result = compile_with_libraries(&source, libraries, CompileOptions::default());
    result
        .diagnostics
        .iter()
        .filter(|d| d.severity == pinewasm_span::Severity::Error)
        .map(|d| (d.code.clone().unwrap_or_default(), d.message.clone()))
        .collect()
}

/// The accessors of a built-in object say which of two types with one name they got.
#[test]
fn an_accessor_tells_a_record_from_a_drawing_of_the_same_name() {
    for (name, call, code) in [
        ("line", "line.delete(a)", "E0238"),
        ("line", "line.set_x1(a, 1)", "E0238"),
        ("label", "label.get_x(a)", "E0238"),
        ("footprint", "footprint.total_volume(a)", "E0245"),
    ] {
        let body = format!(
            "indicator('T')\ntype {name}\n    float n\na = {name}.new(2)\n{call}\nplot(a.n)"
        );
        let member = call.split('(').next().unwrap();
        let message =
            format!("`{member}` expects a built-in {name} object, found user-defined {name}");
        assert_eq!(errors(&body, &[]), [(code.to_owned(), message)], "{call}");
    }
    let found = errors("indicator('T')\nline.delete(5)\nplot(close)", &[]);
    let message = "`line.delete` expects a line object, found int".to_owned();
    assert_eq!(found, [("E0238".to_owned(), message)]);
}

/// The types in a library's signature are those of the library, whatever the
/// caller declares under the same name.
#[test]
fn a_library_signature_keeps_its_drawing_types_in_every_caller() {
    let library = r#"//@version=6
library("L")
export mk() => line.new(0, 5, 1, 6)
export tag() => label.new(0, 7, "a")
export one(line x) => x.get_y1()
export many(array<line> xs) => xs.size() + xs.get(0).get_y1()
export grid(matrix<line> m) => m.get(0, 0).get_y1() + 20
export named(map<string, line> m) => m.get("a").get_y1() + 30
export maybe(float y, line x = na) => na(x) ? y : x.get_y1()
export name(label x) => x.get_y()
export ov(line x) => x.get_y1() + 100
export ov(int x) => x + 200
export method two(line x) => x.get_y1() * 2
"#;
    let calls = r#"import me/L/1 as l
indicator("Types")
type line
    float n
type label
    float n
a = l.mk()
xs = array.from(a)
plot(l.one(a))
plot(l.one(l.mk()))
plot(l.many(xs))
plot(l.grid(l.square(a)))
ms = l.table_(a)
plot(l.named(ms))
plot(l.maybe(3))
plot(l.maybe(3, a))
plot(l.name(l.tag()))
plot(l.ov(a))
plot(l.ov(1))
plot(a.two())
plot(l.two(a))
plot(line.new(4).n + label.new(5).n)"#;
    let table =
        "export square(line x) => matrix.new<line>(1, 1, x)\nexport table_(line x) =>\n    m = map.new<string, line>()\n    m.put(\"a\", x)\n    m\n";
    let libraries = [("me/L/1".to_owned(), format!("{library}{table}"))];
    let expected = [5., 5., 6., 25., 35., 3., 5., 7., 105., 201., 10., 10., 9.];
    check(calls, &libraries, &expected);
    // The same calls without the records.
    let plain = calls
        .replace("type line\n    float n\ntype label\n    float n\n", "")
        .replace("line.new(4).n + label.new(5).n", "9");
    check(&plain, &libraries, &expected);
}

/// The same holds between two libraries.
#[test]
fn a_library_may_declare_a_type_that_another_one_uses_as_a_drawing() {
    let k = "//@version=6\nlibrary(\"K\")\nexport mk() => line.new(0, 5, 1, 6)\nexport one(line x) => x.get_y1()\n";
    let l = "//@version=6\nlibrary(\"L\")\nimport me/K/1 as k\nexport type line\n    float n\nexport own(line x) => x.n\nexport f() => k.one(k.mk()) + own(line.new(40))\n";
    let libraries = [
        ("me/K/1".to_owned(), k.to_owned()),
        ("me/L/1".to_owned(), l.to_owned()),
    ];
    let script = "import me/L/1 as l\nindicator(\"Nested\")\nplot(l.f())\nplot(l.own(l.line.new(3)))\nplot(line.new(0, 8, 1, 8).get_y1())";
    check(script, &libraries, &[45., 3., 8.]);
}

/// A loop over the rows of a matrix declares an array of its element type.
#[test]
fn rows_of_drawings_keep_their_type_beside_a_record() {
    let library =
        "//@version=6\nlibrary(\"L\")\nexport mk() => matrix.new<line>(2, 1, line.new(0, 5, 1, 6))\n";
    let script = "import me/L/1 as l\nindicator(\"Rows\")\ntype line\n    float n\nfloat s = 0\nfor row in l.mk()\n    s += row.get(0).get_y1()\nplot(s)";
    let libraries = [("me/L/1".to_owned(), library.to_owned())];
    check(script, &libraries, &[10.]);
}

/// A drawing and a record of the same name are different types, and the error
/// tells which is which.
#[test]
fn a_record_is_not_a_drawing_in_a_library_signature() {
    let library = "//@version=6\nlibrary(\"L\")\nexport mk() => line.new(0, 5, 1, 6)\nexport same(line x) => x\nexport all(array<line> x) => x.size()\n";
    let libraries = [("me/L/1".to_owned(), library.to_owned())];
    let head =
        "import me/L/1 as l\nindicator(\"Mixed\")\ntype line\n    float n\nx = line.new(3)\n";
    for (code, body, message) in [
        (
            "E0205",
            "plot(l.same(x).n)",
            "`l.same` argument `x` must be built-in line, found user-defined line",
        ),
        (
            "E0205",
            "plot(l.all(array.from(x)))",
            "`l.all` argument `x` must be array<built-in line>, found array<user-defined line>",
        ),
        (
            "E0205",
            "f(line y) => y.n\nplot(f(l.mk()))",
            "`f` argument `y` must be user-defined line, found built-in line",
        ),
        (
            "E0226",
            "line y = l.mk()\nplot(close)",
            "declared type user-defined line does not match initializer type built-in line",
        ),
        (
            "E0207",
            "y = bar_index > 0 ? x : l.mk()\nplot(close)",
            "`?:` branches have mismatched types: user-defined line and built-in line",
        ),
    ] {
        assert_eq!(
            errors(&format!("{head}{body}"), &libraries),
            [(code.to_owned(), message.to_owned())],
            "{body}"
        );
    }
}

/// A function that nothing calls is checked with the same names.
#[test]
fn an_uncalled_function_may_use_a_record_named_like_a_drawing() {
    for ty in [
        "line",
        "label",
        "table",
        "box",
        "polyline",
        "linefill",
        "footprint",
        "volume_row",
    ] {
        check(
            &format!("indicator(\"Unused\")\ntype {ty}\n    float n\nf(x) => {ty}.copy({ty}.new(x)).n\nplot(1)"),
            &[],
            &[1.],
        );
    }
}
