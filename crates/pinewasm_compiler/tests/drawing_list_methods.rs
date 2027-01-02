//! Methods called directly on the lists of drawings, such as
//! `line.all.size()`: built-in and user methods, name precedence, and equality
//! with the form in parentheses.

use pinewasm_compiler::{
    compile_and_run_with_libraries, compile_with_libraries, CompileOptions, MarketData, RunOptions,
    Value,
};

const HEADER: &str = "//@version=6\nindicator(\"Lists\", overlay = true)\n";

/// The values of every plot on four bars with a price of 1.
fn plots(body: &str, libs: &[(String, String)]) -> Vec<Vec<f64>> {
    let ones = vec![1.0; 4];
    let data = MarketData {
        open: ones.clone(),
        high: ones.clone(),
        low: ones.clone(),
        close: ones.clone(),
        volume: ones,
        ..MarketData::default()
    };
    let run = compile_and_run_with_libraries(
        &format!("{HEADER}{body}"),
        libs,
        &data,
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        run.compile.as_ref().is_some_and(|c| c.success),
        "{body}: {:?}",
        run.diagnostics
    );
    assert!(
        run.runtime_errors.is_empty(),
        "{body}: {:?}",
        run.runtime_errors
    );
    let number = |value: &Value| match value {
        Value::Float(x) => *x,
        other => panic!("{body}: {other:?}"),
    };
    run.plots
        .iter()
        .map(|plot| plot.values.iter().map(number).collect())
        .collect()
}

fn errors(body: &str, libs: &[(String, String)]) -> Vec<String> {
    compile_with_libraries(&format!("{HEADER}{body}"), libs, CompileOptions::default())
        .diagnostics
        .into_iter()
        .filter_map(|d| if d.is_error() { d.code } else { None })
        .collect()
}

#[test]
fn every_drawing_list_takes_built_in_and_user_methods() {
    let points = "array.from(chart.point.from_index(0, 1), chart.point.from_index(1, 2))";
    for (kind, create) in [
        (
            "line",
            "line.new(bar_index, 1, bar_index + 1, 2)".to_owned(),
        ),
        ("label", "label.new(bar_index, 1)".to_owned()),
        ("box", "box.new(bar_index, 2, bar_index + 1, 1)".to_owned()),
        ("polyline", format!("polyline.new({points})")),
        (
            "linefill",
            "linefill.new(line.new(0, 1, 1, 1), line.new(0, 2, 1, 2), color.red)".to_owned(),
        ),
    ] {
        let body = format!(
            "method count(array<{kind}> self, int extra) => self.size() + extra\n\
             {create}\n\
             plot({kind}.all.size())\n\
             plot({kind}.all.count(extra = 10))\n\
             {kind} newest = {kind}.all.last()\n\
             plot({kind}.all.indexof(newest))\n\
             if {kind}.all.size() > 2\n    {kind}.all.first().delete()\n\
             plot(array.size({kind}.all))\n"
        );
        // One drawing is added per bar, and the third one is always deleted.
        assert_eq!(
            plots(&body, &[]),
            [
                [1., 2., 3., 3.],
                [11., 12., 13., 13.],
                [0., 1., 2., 2.],
                [1., 2., 2., 2.]
            ],
            "{kind}"
        );
    }
    // The chart keeps one table per position.
    let body = "method count(array<table> self) => self.size() + 10\n\
                if barstate.isfirst\n    table.new(position.top_left, 1, 1)\n\
                plot(table.all.size())\nplot(table.all.count())\n\
                if bar_index == 2\n    table.all.last().delete()\n";
    assert_eq!(plots(body, &[]), [[1., 1., 1., 0.], [11., 11., 11., 10.]]);
}

#[test]
fn a_direct_receiver_lowers_like_the_one_in_parentheses() {
    // The debug text of a program names no source positions once the
    // comments after `;` are gone.
    let csil = |body: &str| {
        let compiled =
            compile_with_libraries(&format!("{HEADER}{body}"), &[], CompileOptions::all());
        assert!(compiled.success, "{body}: {:?}", compiled.diagnostics);
        let text = compiled.csil_text.unwrap();
        text.lines()
            .map(|line| line.split(';').next().unwrap().trim_end())
            .collect::<Vec<_>>()
            .join("\n")
    };
    for body in [
        "plot(LIST.size())",
        "if LIST.size() > 3\n    LIST.first().delete()\nplot(close)",
        "LIST.last().set_color(color.red)\nplot(close)",
        "LIST.clear()\nplot(LIST.size()[1])",
        "plot(close > 1 ? LIST.get(index = 0).get_x1() : -1)",
        "for l in LIST.copy()\n    l.delete()\nplot(close)",
        "for i = 0 to LIST.size() - 1\n    LIST.get(i).delete()\nplot(close)",
        "method size(array<line> self) => 7\nplot(LIST.size())",
        "method n(array<line> self) =>\n    var int c = 0\n    c += self.size()\n    c\nplot(LIST.n() + LIST.n())",
        "method pair(array<line> self) => [self.size(), 5]\n[a, b] = LIST.pair()\nplot(a + b)",
        "f() => LIST.size()\nplot(f())",
    ] {
        assert_eq!(
            csil(&body.replace("LIST", "line.all")),
            csil(&body.replace("LIST", "(line.all)")),
            "{body}"
        );
    }
}

#[test]
fn arguments_and_operands_run_in_source_order() {
    let body = "\
method pack(array<line> self, int a, int b) => self.size() * 100 + a * 10 + b
add() =>
    line.new(0, 1, 1, 2)
    line.all.size()
if barstate.isfirst
    line.new(0, 1, 1, 2)
plot(barstate.isfirst ? line.all.size() * 10 + add() : 0)
plot(barstate.isfirst ? line.all.pack(add(), line.all.size()) : 0)
plot(false ? line.all.pack(add(), add()) : line.all.size())
";
    let first: Vec<f64> = plots(body, &[]).iter().map(|plot| plot[0]).collect();
    // 1 line, then 2 after `add`. The receiver is the list before the arguments run.
    assert_eq!(first, [12., 233., 3.]);
}

#[test]
fn a_variable_or_an_import_with_the_name_of_the_namespace() {
    // A field of the user's own object wins. Only a parameter can hold such an
    // object under this name.
    let field = "type Rows\n    array<float> all\n\
                 f(Rows line) => line.all.size() * 10 + line.all.last()\n\
                 plot(f(Rows.new(array.from(4., 5.))))\n";
    assert_eq!(plots(field, &[]), [[25.; 4]]);
    // Its missing field is an error, not the list.
    let missing = "type Rows\n    float x\nf(Rows box) => box.all.size()\n\
                   plot(f(Rows.new(1)))\n";
    assert_eq!(errors(missing, &[]), ["E0237"]);
    // A variable that holds a drawing has no such field either.
    let drawing = "line = line.new(0, 1, 1, 2)\nplot(line.all.size())\n";
    assert_eq!(errors(drawing, &[]), ["E0237"]);
    // A number has no fields, so `line.all` stays the list.
    let number = "line = 5\nline.new(0, 1, 1, 2)\nplot(line.all.size() + line)\n";
    assert_eq!(plots(number, &[]), [[6., 7., 8., 9.]]);
    // Exported names have no dot, so an import does not hide the list. An
    // exported enum called `all` keeps its members.
    let library = "//@version=6\nlibrary(\"L\", overlay = true)\n\
                   export enum all\n    up\n    down\n\
                   export method count(array<line> self) => self.size() + 20\n\
                   export method pair(array<line> self) => [self.size(), 7]\n\
                   export method named(all self) => [1, 2]\n\
                   export lines() => line.all.count() + line.all.size()\n";
    let libs = [("me/L/1".to_owned(), library.to_owned())];
    let import = "import me/L/1 as line\nline.new(0, 1, 1, 2)\nplot(line.all.size())\n\
                  plot(line.all.count())\nplot(line.all.up == line.all.down ? 1 : 0)\n";
    assert_eq!(
        plots(import, &libs),
        [[1., 2., 3., 4.], [21., 22., 23., 24.], [0.; 4]]
    );
    // The same holds on the right of a tuple declaration, and for a field of
    // an object with the name of the import.
    let tuples = "import me/L/1 as line\nmethod two(array<line> self) => [self.size(), 5]\n\
                  method two(array<float> self) => [self.first(), 6]\n\
                  type Rows\n    array<float> all\n\
                  f(Rows line) =>\n    [a, b] = line.all.two()\n    a * 10 + b\n\
                  line.new(0, 1, 1, 2)\n\
                  [a, b] = line.all.two()\nplot(a * 10 + b)\n\
                  [c, d] = line.all.pair()\nplot(c * 10 + d)\n\
                  [e, g] = line.all.up.named()\nplot(e * 10 + g)\n\
                  plot(f(Rows.new(array.from(4.))))\n";
    assert_eq!(
        plots(tuples, &libs),
        [
            [15., 25., 35., 45.],
            [17., 27., 37., 47.],
            [12.; 4],
            [46.; 4]
        ]
    );
    assert_eq!(
        errors(
            "import me/L/1 as line\n[a, b] = line.up.pair()\nplot(a + b)\n",
            &libs
        ),
        ["E0243"]
    );
    let lib = "import me/L/1 as lib\nline.new(0, 1, 1, 2)\nplot(lib.lines())\n";
    assert_eq!(plots(lib, &libs), [[22., 24., 26., 28.]]);
}

#[test]
fn unknown_methods_and_wrong_arguments_are_errors() {
    for (body, code) in [
        ("plot(line.all.sise())", "E0237"),
        ("plot(line.all.size(1))", "E0204"),
        ("plot(line.all.get(\"a\").get_x1())", "E0234"),
        ("line.all.first().set_text(\"a\")\nplot(close)", "E0237"),
        ("plot(line.all.any.size())", "E0202"),
        ("plot(point.all.size())", "E0202"),
        ("plot(ta.ema(close, line.all.size()))", "E0219"),
        (
            "plot(request.security(syminfo.tickerid, \"D\", line.all.size()))",
            "E0244",
        ),
    ] {
        assert_eq!(errors(body, &[]), [code], "{body}");
    }
    // The form in parentheses gives the same help.
    for receiver in ["line.all", "(line.all)"] {
        let source = format!("{HEADER}plot({receiver}.sise())");
        let compiled = compile_with_libraries(&source, &[], CompileOptions::default());
        assert_eq!(
            compiled.diagnostics[0].notes,
            ["did you mean `array.size`?"],
            "{receiver}"
        );
    }
}
