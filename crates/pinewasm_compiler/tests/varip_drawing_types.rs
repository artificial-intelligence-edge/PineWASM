//! Type checks for drawing IDs in intrabar-persistent declarations.
use pinewasm_compiler::{compile, compile_with_libraries, CompileOptions};

fn script(body: &str) -> String {
    format!("//@version=6\nindicator(\"Intrabar\")\n{body}\nplot(close)\n")
}

fn accepts(body: &str) {
    let out = compile(&script(body), CompileOptions::default());
    assert!(out.success, "{body}: {:?}", out.diagnostics);
}

fn rejects(body: &str, kind: &str, underlined: &str) {
    let source = script(body);
    let out = compile(&source, CompileOptions::default());
    assert!(!out.success && out.program.is_none(), "{body}");
    let errors: Vec<_> = out.diagnostics.iter().filter(|d| d.is_error()).collect();
    assert_eq!(errors.len(), 1, "{body}: {errors:?}");
    let error = errors[0];
    assert_eq!(error.code.as_deref(), Some("E0226"), "{body}: {error:?}");
    assert!(
        error.message.contains("varip") && error.message.contains(kind),
        "{body}: {error:?}"
    );
    let span = error.labels[0].span;
    assert_eq!(
        &source[span.start as usize..span.end as usize],
        underlined,
        "{body}"
    );
}

#[test]
fn a_missing_initializer_uses_the_resolved_drawing_type() {
    for kind in ["line", "box", "label", "linefill", "polyline", "table"] {
        for ty in [
            kind.to_string(),
            format!("{kind}[]"),
            format!("array<{kind}>"),
            format!("matrix<{kind}>"),
            format!("map<int, {kind}>"),
        ] {
            rejects(&format!("varip {ty} id = na"), kind, &ty);
            accepts(&format!("var {ty} id = na"));
        }
    }
}

#[test]
fn inferred_ids_and_collections_are_checked_after_resolution() {
    for (kind, body) in [
        ("line", "varip id = line.new(0, 1, 1, 2)"),
        ("line", "varip id = line(na)"),
        ("line", "line d = na\nvarip id = line.copy(d)"),
        ("box", "type Holder\n    box b\nvar Holder src = na\nvarip id = src.b"),
        ("line", "type point\n    line l\nvarip id = array.new<point>()"),
        ("table", "varip id = table.new(position.middle_center, 1, 1)"),
        ("label", "x = label.new(0, high)\nvarip id = x\nlabel.delete(id)"),
        ("line", "line l = na\nvarip id = high > low ? l : na"),
        ("line", "x = array.new_line()\nvarip id = x.get(0)"),
        ("box", "varip id = array.new_box()"),
        ("linefill", "varip id = array.new_linefill()"),
        ("polyline", "varip id = array.new<polyline>()"),
        ("label", "varip id = map.new<int, label>()"),
        ("line", "varip id = matrix.new<line>(1, 1)"),
        ("line", "varip id = line.all"),
        ("table", "f() =>\n    varip id = table.new(position.middle_center, 1, 1)\n    na(id)\nplot(f() ? 0 : 1)"),
    ] {
        rejects(body, kind, "id");
    }
}

#[test]
fn collection_elements_follow_nested_and_recursive_object_fields() {
    let types =
        "type Inner\n    map<int, label> labels\ntype Outer\n    Outer next\n    array<Inner> rows";
    for ty in ["array<Outer>", "matrix<Outer>", "map<int, Outer>"] {
        rejects(&format!("{types}\nvarip {ty} id = na"), "label", ty);
    }
    rejects(
        &format!("{types}\nvarip id = array.new<Outer>()"),
        "label",
        "id",
    );
    // Direct UDT IDs are allowed. The additional field check applies when
    // the UDT is held in a collection.
    accepts(&format!("{types}\nvarip Outer id = na"));
    accepts("type Mark\n    label h\nvarip Mark id = Mark.new(label.new(0, high))");
    accepts("type Node\n    Node next\n    array<float> values\nvarip array<Node> nodes = na");
}

#[test]
fn imported_field_types_are_checked_without_exposing_internal_names() {
    let library = "//@version=6\nlibrary(\"L\")\nexport type Mark\n    line guide";
    let source = script("import me/L/1 as lib\nvarip array<lib.Mark> items = na");
    let result = compile_with_libraries(
        &source,
        &[("me/L/1".into(), library.into())],
        CompileOptions::default(),
    );
    let error = result
        .diagnostics
        .iter()
        .find(|d| d.is_error())
        .expect("drawing field");
    assert_eq!(error.code.as_deref(), Some("E0226"), "{error:?}");
    assert!(error.message.contains("line"));
    assert!(!error.message.contains("@lib"));
}

#[test]
fn permitted_reference_types_and_scalars_stay_legal() {
    for kind in ["chart.point", "footprint", "volume_row", "float", "color"] {
        accepts(&format!("varip {kind} v = na\nvarip array<{kind}> a = na\nvarip matrix<{kind}> m = na\nvarip map<int, {kind}> t = na"));
    }
    accepts("varip p = chart.point.now(close)\nvarip a = array.from(p)");
    accepts("enum Side\n    left\n    right\nvarip side = Side.left");
}

#[test]
fn invalid_initializers_keep_the_original_diagnostic() {
    for (declaration, code) in [
        ("varip line id = missing", "E0201"),
        ("varip line id = 1", "E0226"),
        ("varip simple line id = line.new(0, high, 1, low)", "E0226"),
        ("varip map<line, float> id = na", "E0234"),
    ] {
        let out = compile(&script(declaration), CompileOptions::default());
        let errors: Vec<_> = out.diagnostics.iter().filter(|d| d.is_error()).collect();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].code.as_deref(), Some(code));
        assert!(!errors[0].message.contains("varip"));
    }
}
