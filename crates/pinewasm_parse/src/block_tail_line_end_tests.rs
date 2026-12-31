//! Line ends after an expression that ends in a block-form `if`, `switch`
//! or loop. The block's closing `Dedent` already ends the line, so the
//! parser must not ask for another line end there; and once the expression
//! continues past the block (a closing `]`), the block no longer ends the
//! line. Where a token must follow the expression and does not, that is
//! reported once, at the expression, and the next line is kept. The table
//! in `every_position_after_a_block_form_expression` lists every position
//! an expression can take, crossed with the four block forms; the other
//! tests check single positions in more detail.

use crate::parse;
use pinewasm_span::{codes, Diagnostic};
use pinewasm_syntax::{Expr, Item, Stmt};
use pretty_assertions::assert_eq;

/// Each diagnostic as its code, message and primary span.
fn reported(diagnostics: &[Diagnostic]) -> Vec<(Option<&str>, &str, (u32, u32))> {
    diagnostics
        .iter()
        .map(|diagnostic| {
            let span = diagnostic.primary_span().expect("a labelled span");
            (
                diagnostic.code.as_deref(),
                diagnostic.message.as_str(),
                (span.start, span.end),
            )
        })
        .collect()
}

/// A field default that is a block-form `if`, `switch`, `for` or `while`
/// ends its line with the block. The next field is parsed, with no
/// diagnostic: whether such a default is allowed is the checker's question.
#[test]
fn a_block_form_field_default_leaves_the_next_field_intact() {
    for (default, is_block) in [
        (
            "if c\n        1\n    else\n        2",
            (|e: &Expr| matches!(e, Expr::If(_))) as fn(&Expr) -> bool,
        ),
        ("switch\n        c => 1", |e| matches!(e, Expr::Switch(_))),
        ("for i = 0 to 1\n        i", |e| matches!(e, Expr::Loop(_))),
        ("while c\n        1", |e| matches!(e, Expr::Loop(_))),
    ] {
        for export in ["", "export "] {
            let source = format!("{export}type T\n    int f = {default}\n    int g = 0\n");
            let result = parse(&source);
            assert!(
                result.diagnostics.is_empty(),
                "{source:?}: {:?}",
                result.diagnostics
            );
            let [Item::TypeDef(decl)] = result.program.items.as_slice() else {
                panic!("one type: {:?}", result.program.items);
            };
            let [f, g] = decl.fields.as_slice() else {
                panic!("two fields in {source:?}: {:?}", decl.fields);
            };
            assert_eq!((f.name.name.as_str(), g.name.name.as_str()), ("f", "g"));
            assert!(f.default.as_ref().is_some_and(is_block), "{source:?}");
            assert!(
                matches!(g.default, Some(Expr::Int { value: 0, .. })),
                "{source:?}"
            );
        }
    }
}

/// The same default as the last field still ends the type, and the
/// statement after it is parsed on its own. This already held before the
/// field line-end fix; it pins that the fix keeps it.
#[test]
fn a_block_form_default_on_the_last_field_ends_the_type() {
    let result = parse("type T\n    int f = if c\n        1\n    else\n        2\nx = 1\n");
    assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
    let [Item::TypeDef(decl), Item::Stmt(Stmt::Assign { name, .. })] =
        result.program.items.as_slice()
    else {
        panic!("a type and an assignment: {:?}", result.program.items);
    };
    assert_eq!(decl.fields.len(), 1);
    assert_eq!(name.name, "x");
}

/// A `]` that closes a block-form `if` ends the expression. On its own line
/// it is clean; anything after it on that line is one error there, instead of
/// a second statement that nobody wrote (`+ 1`, `[1]`) or a longer
/// expression. The next line is kept either way.
#[test]
fn a_bracket_that_closes_a_block_ends_the_expression() {
    for open in ["y = x[if c", "[a, b] = [3, if c", "y = x[w[if c"] {
        let close = if open.contains("w[") { "]]" } else { "]" };
        let head = format!("{open}\n    1\nelse\n    2\n{close}");
        let result = parse(&format!("{head}\nz = 1\n"));
        assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
        assert_eq!(result.program.items.len(), 2, "{:?}", result.program.items);
        for (rest, found) in [
            ("+ 1", "`+`"),
            ("- 1", "`-`"),
            ("[1]", "`[`"),
            ("[a, b]", "`[`"),
            (".abs()", "`.`"),
            ("(1)", "`(`"),
            ("? 1 : 2", "`?`"),
            ("and c", "`and`"),
            ("junk", "identifier"),
            (", w = 2", "`,`"),
            (",", "`,`"),
            ("=> 2", "`=>`"),
        ] {
            let source = format!("{head} {rest}\nz = 1\n");
            let at = u32::try_from(head.len()).unwrap() + 1;
            let result = parse(&source);
            let [diagnostic] = result.diagnostics.as_slice() else {
                panic!("one diagnostic for {source:?}: {:?}", result.diagnostics);
            };
            assert_eq!(
                diagnostic.message,
                format!("expected end of line, found {found}"),
                "{source:?}"
            );
            let span = diagnostic.primary_span().expect("a labelled span");
            assert_eq!(span.start, at, "{source:?}");
            assert_eq!(diagnostic.notes.len(), 1, "{source:?}");
            assert!(diagnostic.notes[0].contains("assign the value to a variable first"));
            let [_, Item::Stmt(Stmt::Assign { name, .. })] = result.program.items.as_slice() else {
                panic!("two items for {source:?}: {:?}", result.program.items);
            };
            assert_eq!(name.name, "z", "{source:?}");
        }
    }
}

/// The construct around such an expression still takes the token it needs
/// after the `]`.
#[test]
fn a_bracket_that_closes_a_block_leaves_the_enclosing_construct_open() {
    for source in [
        "y = c ? x[if d\n    1\n] : 3\nafter = 1\n",
        "[p, q] = [x[if d\n    1\n], 3]\nafter = 1\n",
        "if x[if d\n    1\n]\n    y = 1\nafter = 1\n",
        "while x[if d\n    1\n]\n    y = 1\nafter = 1\n",
        "switch x[if d\n    1\n]\n    1 => 2\nafter = 1\n",
        "switch\n    x[if d\n        1\n    ] => 2\n    true => 3\nafter = 1\n",
        "switch\n    x[if d\n        1\n    ] => break, y = 1\nafter = 1\n",
        "for i = x[if d\n    1\n] to x[if d\n    1\n] by x[if d\n    1\n]\n    y = i\nafter = 1\n",
        "f(v) => v[if d\n    1\n]\nafter = 1\n",
        "type T\n    int f = x[if d\n        1\n    ]\n    int g = 0\nafter = 1\n",
        "y = -x[if d\n    1\n]\nafter = 1\n",
        "y = 1 + x[if d\n    1\n]\nafter = 1\n",
    ] {
        let result = parse(source);
        assert!(
            result.diagnostics.is_empty(),
            "{source:?}: {:?}",
            result.diagnostics
        );
        assert_eq!(result.program.items.len(), 2, "{source:?}");
    }
}

/// A block construct whose header ends in a block-form `if` has no line end
/// left for its body. That is reported once, at the header expression; the
/// construct is kept with an empty body, as a statement or as the value of
/// an assignment, and spans from its keyword to the end of the header
/// expression. The statement after it (`y = 1`) is still parsed.
#[test]
fn a_header_that_ends_in_a_block_is_reported_once() {
    const IF: &str = "if c\n    1\nelse\n    2\n";
    let empty_for = |stmt: &Stmt| {
        matches!(stmt, Stmt::For(f)
            if f.body.is_empty() && f.step.is_none() && matches!(f.start, Expr::If(_)))
    };
    let empty_while = |stmt: &Stmt| matches!(stmt, Stmt::While(w) if w.body.is_empty());
    // The value of `x = ...` (or `var x = ...`), when the first item is that
    // assignment.
    fn assigned(item: &Item, is_var: bool) -> Option<&Expr> {
        match item {
            Item::Stmt(Stmt::Assign {
                name,
                value,
                is_var: var,
                ..
            }) if name.name == "x" && *var == is_var => Some(value),
            _ => None,
        }
    }
    type Check = Box<dyn Fn(&Item) -> bool>;
    // The span of the kept construct: the value of `x = ...`, or the
    // statement itself.
    let kept_span = |item: &Item| match item {
        Item::Stmt(Stmt::Assign { value, .. }) => value.span(),
        Item::Stmt(stmt) => stmt.span(),
        other => panic!("a statement: {other:?}"),
    };
    // The diagnostic's span, then the kept construct's span.
    type Case<'a> = (String, &'a str, (u32, u32), (u32, u32), Check);
    let cases: Vec<Case> = vec![
        (
            format!("while {IF}y = 1\n"),
            "a `while` condition",
            (6, 27),
            (0, 27),
            Box::new(move |item| matches!(item, Item::Stmt(s) if empty_while(s))),
        ),
        (
            format!("if {IF}y = 1\n"),
            "an `if` condition",
            (3, 24),
            (0, 24),
            Box::new(|item| {
                matches!(item, Item::Stmt(Stmt::If(i))
                    if i.then_branch.is_empty() && i.else_branch.is_none())
            }),
        ),
        (
            format!("once {IF}y = 1\n"),
            "a `once` condition",
            (5, 26),
            (0, 26),
            Box::new(
                |item| matches!(item, Item::Stmt(Stmt::Once(o)) if o.body.is_empty() && o.cond.is_some()),
            ),
        ),
        (
            format!("switch {IF}y = 1\n"),
            "a `switch` subject",
            (7, 28),
            (0, 28),
            Box::new(
                |item| matches!(item, Item::Stmt(Stmt::Switch(s)) if s.arms.is_empty() && s.subject.is_some()),
            ),
        ),
        (
            format!("for i = {IF}y = 1\n"),
            "a `for` loop bound",
            (8, 29),
            (0, 29),
            Box::new(move |item| matches!(item, Item::Stmt(s) if empty_for(s))),
        ),
        (
            format!("for i = 0 to {IF}y = 1\n"),
            "a `for` loop bound",
            (13, 34),
            (0, 34),
            Box::new(|item| {
                matches!(item, Item::Stmt(Stmt::For(f))
                    if f.body.is_empty() && matches!(f.end, Expr::If(_)))
            }),
        ),
        (
            format!("for i = 0 to 3 by {IF}y = 1\n"),
            "a `for` loop step",
            (18, 39),
            (0, 39),
            Box::new(|item| {
                matches!(item, Item::Stmt(Stmt::For(f))
                    if f.body.is_empty() && matches!(f.step, Some(Expr::If(_))))
            }),
        ),
        (
            format!("for e in {IF}y = 1\n"),
            "a `for ... in` collection",
            (9, 30),
            (0, 30),
            Box::new(|item| matches!(item, Item::Stmt(Stmt::ForIn(f)) if f.body.is_empty())),
        ),
        (
            format!("for [i, e] in {IF}y = 1\n"),
            "a `for ... in` collection",
            (14, 35),
            (0, 35),
            Box::new(|item| matches!(item, Item::Stmt(Stmt::ForIn(f)) if f.body.is_empty())),
        ),
        (
            // The `else if` header is an `if` condition too: the kept
            // `else if` has an empty branch.
            format!("if a\n    x := 1\nelse if {IF}y = 1\n"),
            "an `if` condition",
            (24, 45),
            (0, 45),
            Box::new(|item| {
                let Item::Stmt(Stmt::If(i)) = item else {
                    return false;
                };
                let Some([Stmt::If(inner)]) = i.else_branch.as_deref() else {
                    return false;
                };
                // The inner `if` spans from its own `if` (byte 21).
                i.then_branch.len() == 1
                    && inner.then_branch.is_empty()
                    && inner.else_branch.is_none()
                    && (inner.span.start, inner.span.end) == (21, 45)
            }),
        ),
        (
            format!("x = while {IF}y = 1\n"),
            "a `while` condition",
            (10, 31),
            (4, 31),
            Box::new(
                move |item| matches!(assigned(item, false), Some(Expr::Loop(s)) if empty_while(s)),
            ),
        ),
        (
            format!("x = if {IF}y = 1\n"),
            "an `if` condition",
            (7, 28),
            (4, 28),
            Box::new(|item| {
                matches!(assigned(item, false), Some(Expr::If(i))
                    if i.then_branch.is_empty() && i.else_branch.is_none())
            }),
        ),
        (
            format!("x = switch {IF}y = 1\n"),
            "a `switch` subject",
            (11, 32),
            (4, 32),
            Box::new(
                |item| matches!(assigned(item, false), Some(Expr::Switch(s)) if s.arms.is_empty()),
            ),
        ),
        (
            format!("x = for i = {IF}y = 1\n"),
            "a `for` loop bound",
            (12, 33),
            (4, 33),
            Box::new(
                move |item| matches!(assigned(item, false), Some(Expr::Loop(s)) if empty_for(s)),
            ),
        ),
        (
            format!("var x = for i = {IF}y = 1\n"),
            "a `for` loop bound",
            (16, 37),
            (8, 37),
            Box::new(
                move |item| matches!(assigned(item, true), Some(Expr::Loop(s)) if empty_for(s)),
            ),
        ),
    ];
    for (source, what, span, construct_span, check) in cases {
        let result = parse(&source);
        let message = format!("{what} cannot end in a block-form `if`, `switch` or loop");
        assert_eq!(
            reported(&result.diagnostics),
            [(Some(codes::E0110), message.as_str(), span)],
            "{source:?}"
        );
        let [construct, Item::Stmt(Stmt::Assign { name, .. })] = result.program.items.as_slice()
        else {
            panic!(
                "the construct, then `y = 1`, in {source:?}: {:?}",
                result.program.items
            );
        };
        assert_eq!(name.name, "y", "{source:?}");
        let kept = kept_span(construct);
        assert_eq!((kept.start, kept.end), construct_span, "{source:?}");
        assert!(check(construct), "{source:?}: {construct:?}");
    }
}

/// A `for` bound that ends in a block has used up the header's line end,
/// but a `to` or `by` at the start of the next line goes on with the
/// header, as the parser before these fixes read it: no line can start with
/// those keywords. So `by 2` there is the loop's step and `to 3` its end
/// bound, the indented block after that line is the body, and there is no
/// diagnostic, in the statement form and as the value of an assignment.
/// Without a `to` or `by` there, the bound is reported (see the table).
#[test]
fn a_for_header_goes_on_with_to_or_by_on_the_line_after_a_block_form_bound() {
    const IF: &str = "if c\n    1\nelse\n    2\n";
    for prefix in ["", "x = "] {
        for (header, step) in [
            (format!("for i = 0 to {IF}by 2\n"), true),
            (format!("for i = {IF}to 3\n"), false),
            (format!("for i = {IF}to {IF}by 2\n"), true),
        ] {
            let source = format!("{prefix}{header}    z = 1\ny = 1\n");
            let result = parse(&source);
            assert!(
                result.diagnostics.is_empty(),
                "{source:?}: {:?}",
                result.diagnostics
            );
            let for_stmt = match result.program.items.first() {
                Some(Item::Stmt(stmt @ Stmt::For(_))) => stmt,
                Some(Item::Stmt(Stmt::Assign {
                    value: Expr::Loop(stmt),
                    ..
                })) => stmt.as_ref(),
                other => panic!("a `for` loop first in {source:?}: {other:?}"),
            };
            let Stmt::For(f) = for_stmt else {
                panic!("a counted loop in {source:?}: {for_stmt:?}");
            };
            assert_eq!(f.step.is_some(), step, "{source:?}: {:?}", f.step);
            assert_eq!(f.body.len(), 1, "{source:?}: {:?}", f.body);
            assert_eq!(f.span.end as usize, source.len() - "\ny = 1\n".len());
            let Some(Item::Stmt(Stmt::Assign { name, .. })) = result.program.items.last() else {
                panic!("`y = 1` last in {source:?}: {:?}", result.program.items);
            };
            assert_eq!(name.name, "y", "{source:?}");
        }
    }
}

/// The placeholder end bound of a `for` loop whose start bound ends in a
/// block is an empty `0` at the end of that start bound, so it points at
/// no source text.
#[test]
fn a_for_loop_cut_off_after_its_start_bound_has_an_empty_end_bound() {
    let result = parse("x = for i = if c\n    1\nelse\n    2\ny = 1\n");
    let Some(Item::Stmt(Stmt::Assign {
        value: Expr::Loop(stmt),
        ..
    })) = result.program.items.first()
    else {
        panic!("a loop value: {:?}", result.program.items);
    };
    let Stmt::For(f) = stmt.as_ref() else {
        panic!("a counted loop: {stmt:?}");
    };
    let Expr::Int { value: 0, span } = f.end else {
        panic!("a placeholder end bound: {:?}", f.end);
    };
    assert_eq!((span.start, span.end), (33, 33));
    assert_eq!((f.span.start, f.span.end), (4, 33));
}

/// Inside a block, the statement after such a header stays in that block.
#[test]
fn a_header_that_ends_in_a_block_keeps_the_rest_of_its_block() {
    let source = "if d\n    while if c\n        true\n    else\n        false\n    y = 1\nz = 2\n";
    let result = parse(source);
    assert_eq!(result.diagnostics.len(), 1, "{:?}", result.diagnostics);
    let [Item::Stmt(Stmt::If(outer)), Item::Stmt(Stmt::Assign { name: z, .. })] =
        result.program.items.as_slice()
    else {
        panic!("an if and an assignment: {:?}", result.program.items);
    };
    let [Stmt::While(while_stmt), Stmt::Assign { name: y, .. }] = outer.then_branch.as_slice()
    else {
        panic!("a while and an assignment: {:?}", outer.then_branch);
    };
    assert!(while_stmt.body.is_empty());
    assert_eq!((y.name.as_str(), z.name.as_str()), ("y", "z"));
}

/// After a block-form default the next field's line end is still checked,
/// whether or not that field has a default, and so is the line end of a
/// field after an ordinary default. Each trailing name is reported at its
/// own bytes, and the fields after it are kept.
#[test]
fn a_field_after_a_block_form_default_still_checks_its_line_end() {
    let names = |source: &str| -> Vec<String> {
        let result = parse(source);
        let Some(Item::TypeDef(decl)) = result.program.items.first() else {
            panic!("a type: {:?}", result.program.items);
        };
        decl.fields.iter().map(|f| f.name.name.clone()).collect()
    };

    let source = "type T\n    int f = 1 junk\n    int g = 0\n";
    assert_eq!(
        reported(&parse(source).diagnostics),
        [(
            Some(codes::E0110),
            "expected end of line, found identifier",
            (21, 25)
        )]
    );
    assert_eq!(names(source), ["f", "g"]);

    let source =
        "type T\n    int f = if c\n        1\n    else\n        2\n    int g junk\n    int h = 0\n";
    assert_eq!(
        reported(&parse(source).diagnostics),
        [(
            Some(codes::E0110),
            "expected end of line, found identifier",
            (63, 67)
        )]
    );
    assert_eq!(names(source), ["f", "g", "h"]);

    let source =
        "type T\n    int f = if c\n        1\n    else\n        2\n    int g\n    int h = 0\n";
    assert!(parse(source).diagnostics.is_empty());
    assert_eq!(names(source), ["f", "g", "h"]);
}

/// A `switch` arm label that ends in a block-form `if` and has its `=>`
/// on the next line, but no body after it, leaves the mark that its block
/// ended the line: the body was to use it up. A type after that `switch`
/// must not take the mark as the line end of a field with no default, so
/// `int g float h` is reported (bytes 50..55) instead of becoming two
/// fields. This is the input that exercises the check in
/// `parse_type_field` that only a default just parsed can have ended the
/// line.
#[test]
fn a_mark_left_by_an_arm_with_no_body_does_not_skip_a_field_line_end() {
    let result = parse("switch\n    if c\n        1\n    =>\ntype T\n    int g float h\n");
    assert_eq!(
        reported(&result.diagnostics),
        [
            (
                Some(codes::E0110),
                "expected indented block, found end of block",
                (33, 33)
            ),
            (
                Some(codes::E0110),
                "expected end of line, found `float`",
                (50, 55)
            ),
        ]
    );
    let Some(Item::TypeDef(decl)) = result.program.items.last() else {
        panic!("a type last: {:?}", result.program.items);
    };
    let fields: Vec<&str> = decl.fields.iter().map(|f| f.name.name.as_str()).collect();
    assert_eq!(fields, ["g"]);
}

/// Input before a type that ends in a block-form `if` and is reported for
/// it (a `switch` arm label with no `=>`, a `while` condition) does not
/// change how the type parses: the report uses up the mark that the block
/// ended the line, and the line end of each field is checked as usual.
#[test]
fn a_reported_block_before_a_type_leaves_its_fields_alone() {
    let result = parse("switch\n    if c\n        1\ntype T\n    int g float h\n");
    assert_eq!(
        reported(&result.diagnostics),
        [
            (
                Some(codes::E0110),
                "a `switch` arm label cannot end in a block-form `if`, `switch` or loop",
                (11, 25)
            ),
            (
                Some(codes::E0110),
                "expected end of line, found `float`",
                (43, 48)
            ),
        ]
    );
    let Some(Item::TypeDef(decl)) = result.program.items.last() else {
        panic!("a type last: {:?}", result.program.items);
    };
    let fields: Vec<&str> = decl.fields.iter().map(|f| f.name.name.as_str()).collect();
    assert_eq!(fields, ["g"]);

    let result = parse("while if c\n    1\nelse\n    2\ntype T\n    int g junk\n    int h = 0\n");
    assert_eq!(
        reported(&result.diagnostics),
        [
            (
                Some(codes::E0110),
                "a `while` condition cannot end in a block-form `if`, `switch` or loop",
                (6, 27)
            ),
            (
                Some(codes::E0110),
                "expected end of line, found identifier",
                (45, 49)
            ),
        ]
    );
    let Some(Item::TypeDef(decl)) = result.program.items.last() else {
        panic!("a type last: {:?}", result.program.items);
    };
    let fields: Vec<&str> = decl.fields.iter().map(|f| f.name.name.as_str()).collect();
    assert_eq!(fields, ["g", "h"]);
}

/// Inside a type, a field default that is a history offset ending in a
/// block-form `if`, with no `]` after it, is reported once, at the offset
/// (bytes 21..54). The field is kept with that offset as its default, and
/// the next fields parse as fields: `int g` with no error, and `int k
/// float m` with its trailing type reported.
#[test]
fn a_field_default_cut_off_by_its_block_keeps_the_next_fields() {
    let source = "type T\n    int f = x[if c\n        1\n    else\n        2\n    int g\n    int k float m\n";
    let result = parse(source);
    assert_eq!(
        reported(&result.diagnostics),
        [
            (
                Some(codes::E0110),
                "expected `]` after this block-form `if`, `switch` or loop",
                (21, 54)
            ),
            (
                Some(codes::E0110),
                "expected end of line, found `float`",
                (75, 80)
            ),
        ]
    );
    let [Item::TypeDef(decl)] = result.program.items.as_slice() else {
        panic!("one type: {:?}", result.program.items);
    };
    let fields: Vec<&str> = decl.fields.iter().map(|f| f.name.name.as_str()).collect();
    assert_eq!(fields, ["f", "g", "k"]);
    assert!(matches!(decl.fields[0].default, Some(Expr::History { .. })));
}

/// A `switch` arm label that ends in a block-form `if`, `switch` or loop,
/// with no `=>` after that block, has used up its line end. That is
/// reported once, at the label; the arm is kept with an empty body, and
/// the next arm is parsed whether its body is inline or a block. This
/// holds in the statement form and as the value of an assignment, and the
/// statement after the `switch` (`y = 1`) is still parsed.
#[test]
fn a_switch_arm_label_that_ends_in_a_block_keeps_the_next_arm() {
    let labels = [
        "if c\n        1\n    else\n        2",
        "switch c\n        1 => 2",
        "for i = 0 to 1\n        i",
        "while c\n        1",
    ];
    let next_arms = [
        ("true => 3\n", 1usize),
        ("true =>\n        x := 3\n        x := 4\n", 2),
    ];
    for label in labels {
        for (next_arm, next_len) in next_arms {
            for prefix in ["", "s = "] {
                let source =
                    format!("{prefix}switch\n    {label}\n    {next_arm}    => 5\ny = 1\n");
                let start = u32::try_from(prefix.len() + "switch\n    ".len()).unwrap();
                let end = start + u32::try_from(label.len()).unwrap();
                let result = parse(&source);
                assert_eq!(
                    reported(&result.diagnostics),
                    [(
                        Some(codes::E0110),
                        "a `switch` arm label cannot end in a block-form `if`, `switch` or loop",
                        (start, end)
                    )],
                    "{source:?}"
                );
                assert_eq!(
                    result.diagnostics[0].notes,
                    [
                        "write the arm's `=>` at the start of the line after the block, or use \
                         a one-line label such as `c ? a : b`"
                    ],
                    "{source:?}"
                );
                let [first, Item::Stmt(Stmt::Assign { name, .. })] =
                    result.program.items.as_slice()
                else {
                    panic!(
                        "the switch, then `y = 1`, in {source:?}: {:?}",
                        result.program.items
                    );
                };
                assert_eq!(name.name, "y", "{source:?}");
                let arms = match first {
                    Item::Stmt(Stmt::Switch(switch)) if prefix.is_empty() => &switch.arms,
                    Item::Stmt(Stmt::Assign {
                        value: Expr::Switch(switch),
                        ..
                    }) if !prefix.is_empty() => &switch.arms,
                    other => panic!("a switch in {source:?}: {other:?}"),
                };
                let [broken, next, default] = arms.as_slice() else {
                    panic!("three arms in {source:?}: {arms:?}");
                };
                assert!(broken.label.is_some(), "{source:?}");
                assert!(broken.body.is_empty(), "{source:?}");
                assert_eq!(
                    (broken.span.start, broken.span.end),
                    (start, end),
                    "{source:?}"
                );
                assert!(
                    matches!(next.label, Some(Expr::Bool { value: true, .. })),
                    "{source:?}: {next:?}"
                );
                assert_eq!(next.body.len(), next_len, "{source:?}");
                assert!(default.label.is_none(), "{source:?}");
                assert_eq!(default.body.len(), 1, "{source:?}");
            }
        }
    }
}

/// The line a diagnostic must point at, relative to the block-form
/// expression put in a position.
#[derive(Debug, Clone, Copy)]
enum At {
    /// The line where the block-form expression starts: the diagnostic
    /// points at the expression, or at the header that holds it.
    Block,
    /// The first line of the block's body. Inside parentheses a line break
    /// does not end the line, so the header of the block runs on to there.
    Body,
    /// The first line after the block: that line starts with a token that
    /// cannot start a statement.
    After,
}

/// What parsing one position gives: each diagnostic as its message (or the
/// start of it) and the line it points at, in order.
type Expected = &'static [(&'static str, At)];

const CLEAN: Expected = &[];
const NO_COLON: Expected = &[(
    "expected `:` after this block-form `if`, `switch` or loop",
    At::Block,
)];
const NO_BRACKET: Expected = &[(
    "expected `]` after this block-form `if`, `switch` or loop",
    At::Block,
)];
const IN_PARENS: Expected = &[("expected end of line, found", At::Body)];
const ON_NEXT_LINE: Expected = &[("expected an expression, found", At::After)];

/// Every position where a block-form `if`, `switch`, `for` or `while` can
/// end an expression, with what follows it. `{B}` marks the expression; its
/// block is indented four columns past the line it starts on. Each source
/// has a later line that declares `after`, which must survive in the tree.
///
/// A position that expects no diagnostic accepts the line end the block
/// consumed. A position whose token must follow the expression (`:`, `]`)
/// accepts that token at the start of the next line, and otherwise reports
/// it once, at the expression. A header reports once that it cannot end in
/// a block. Inside parentheses the block cannot start at all. A line after
/// the block that starts with an operator is its own line, and is reported
/// there.
const POSITIONS: &[(&str, &str, Expected)] = &[
    // The tail of a statement or declaration.
    ("assignment", "x = {B}\nafter = 1\n", CLEAN),
    ("var declaration", "var x = {B}\nafter = 1\n", CLEAN),
    ("varip declaration", "varip x = {B}\nafter = 1\n", CLEAN),
    ("typed declaration", "int x = {B}\nafter = 1\n", CLEAN),
    (
        "var typed declaration",
        "var int x = {B}\nafter = 1\n",
        CLEAN,
    ),
    (
        "named-type declaration",
        "color x = {B}\nafter = 1\n",
        CLEAN,
    ),
    (
        "qualified declaration",
        "series int x = {B}\nafter = 1\n",
        CLEAN,
    ),
    ("reassignment", "x := {B}\nafter = 1\n", CLEAN),
    ("compound assignment", "x += {B}\nafter = 1\n", CLEAN),
    ("field reassignment", "a.b := {B}\nafter = 1\n", CLEAN),
    ("tuple destructuring", "[p, q] = {B}\nafter = 1\n", CLEAN),
    ("expression statement", "not {B}\nafter = 1\n", CLEAN),
    (
        "second statement on a line",
        "x = 1, z = {B}\nafter = 1\n",
        CLEAN,
    ),
    ("function body", "f() => {B}\nafter = 1\n", CLEAN),
    (
        "function body operand",
        "f() => 1 + {B}\nafter = 1\n",
        CLEAN,
    ),
    (
        "method body operand",
        "method m(int a) => a + {B}\nafter = 1\n",
        CLEAN,
    ),
    (
        "switch arm body",
        "switch c\n    1 => {B}\n    2 => 3\nafter = 1\n",
        CLEAN,
    ),
    (
        "type field default",
        "type T\n    int f = {B}\n    int after = 0\n",
        CLEAN,
    ),
    (
        "last type field default",
        "type T\n    int f = {B}\nafter = 1\n",
        CLEAN,
    ),
    // Operands.
    ("binary operand", "x = 1 + {B}\nafter = 1\n", CLEAN),
    ("unary minus operand", "x = -{B}\nafter = 1\n", CLEAN),
    ("unary not operand", "x = not {B}\nafter = 1\n", CLEAN),
    // The conditional `c ? a : b`.
    (
        "conditional, second branch",
        "x = c ? 1 : {B}\nafter = 1\n",
        CLEAN,
    ),
    (
        "conditional, `:` on the next line",
        "x = c ? {B}\n: 3\nafter = 1\n",
        CLEAN,
    ),
    ("conditional, no `:`", "x = c ? {B}\nafter = 1\n", NO_COLON),
    (
        "nested conditional, no `:`",
        "x = c ? d ? {B}\nafter = 1\n",
        NO_COLON,
    ),
    (
        "conditional, no `:`, in a type field",
        "type T\n    int f = c ? {B}\n    int after = 0\n",
        NO_COLON,
    ),
    (
        "conditional, no `:`, in a block",
        "if e\n    x = c ? {B}\n    after = 1\n",
        NO_COLON,
    ),
    (
        "conditional, no `:`, in a `while` condition",
        "while c ? {B}\nafter = 1\n",
        NO_COLON,
    ),
    (
        "conditional, no `:`, as a `switch` arm label",
        "switch\n    c ? {B}\n    true => 3\nafter = 1\n",
        NO_COLON,
    ),
    (
        "conditional, no `:`, as an enum member title",
        "enum E\n    a = c ? {B}\n    after\n",
        NO_COLON,
    ),
    // History offsets and tuples.
    (
        "history offset, `]` on the next line",
        "x = a[{B}\n]\nafter = 1\n",
        CLEAN,
    ),
    (
        "history offset, an operator after the `]`",
        "x = a[{B}\n] + 1\nafter = 1\n",
        &[("expected end of line, found `+`", At::After)],
    ),
    (
        "tuple element, a statement after the `]`",
        "[p, q] = [3, {B}\n], y = 2\nafter = 1\n",
        &[("expected end of line, found `,`", At::After)],
    ),
    (
        "history offset, no `]`",
        "x = a[{B}\nafter = 1\n",
        NO_BRACKET,
    ),
    (
        "nested history offset, no `]`",
        "x = a[b[{B}\nafter = 1\n",
        NO_BRACKET,
    ),
    (
        "history offset, no `]`, in a type field",
        "type T\n    int f = a[{B}\n    int after = 0\n",
        NO_BRACKET,
    ),
    (
        "tuple element, `,` on the next line",
        "x = [{B}\n, 3]\nafter = 1\n",
        CLEAN,
    ),
    (
        "tuple element, `]` on the next line",
        "x = [{B}\n]\nafter = 1\n",
        CLEAN,
    ),
    (
        "tuple element, no `]`",
        "[p, q] = [3, {B}\nafter = 1\n",
        NO_BRACKET,
    ),
    (
        "history offset in a tuple, no `]`",
        "x = [a[{B}\nafter = 1\n",
        NO_BRACKET,
    ),
    // Headers.
    (
        "`if` condition",
        "if {B}\nafter = 1\n",
        &[("an `if` condition cannot end", At::Block)],
    ),
    (
        "`else if` condition",
        "if e\n    x := 1\nelse if {B}\nafter = 1\n",
        &[("an `if` condition cannot end", At::Block)],
    ),
    (
        "`while` condition",
        "while {B}\nafter = 1\n",
        &[("a `while` condition cannot end", At::Block)],
    ),
    (
        "`while` condition, as a value",
        "x = while {B}\nafter = 1\n",
        &[("a `while` condition cannot end", At::Block)],
    ),
    (
        "`once` condition",
        "once {B}\nafter = 1\n",
        &[("a `once` condition cannot end", At::Block)],
    ),
    (
        "`switch` subject",
        "switch {B}\nafter = 1\n",
        &[("a `switch` subject cannot end", At::Block)],
    ),
    (
        "`for` start bound",
        "for i = {B}\nafter = 1\n",
        &[("a `for` loop bound cannot end", At::Block)],
    ),
    (
        "`for` end bound",
        "for i = 0 to {B}\nafter = 1\n",
        &[("a `for` loop bound cannot end", At::Block)],
    ),
    (
        "`for` end bound, `by` on the next line",
        "for i = 0 to {B}\nby 2\n    z = 1\nafter = 1\n",
        CLEAN,
    ),
    (
        "`for` step",
        "for i = 0 to 3 by {B}\nafter = 1\n",
        &[("a `for` loop step cannot end", At::Block)],
    ),
    (
        "`for ... in` collection",
        "for e in {B}\nafter = 1\n",
        &[("a `for ... in` collection cannot end", At::Block)],
    ),
    (
        "`for [i, e] in` collection",
        "for [i, e] in {B}\nafter = 1\n",
        &[("a `for ... in` collection cannot end", At::Block)],
    ),
    (
        "`switch` arm label, no `=>`",
        "switch\n    {B}\n    true => 3\nafter = 1\n",
        &[("a `switch` arm label cannot end", At::Block)],
    ),
    (
        "`switch` arm label, `=>` on the next line",
        "switch\n    {B}\n    => 3\nafter = 1\n",
        CLEAN,
    ),
    // An `else` line after an `if` condition that the block cut off is that
    // `if`'s else-branch, and is not reported again. A `to` line after a
    // `for` start bound goes on with the header, as `by` does above.
    (
        "`if` condition, `else` on the next line",
        "if {B}\nelse\n    x := 2\nafter = 1\n",
        &[("an `if` condition cannot end", At::Block)],
    ),
    (
        "`if` condition as a value, `else` on the next line",
        "x = if {B}\nelse\n    2\nafter = 1\n",
        &[("an `if` condition cannot end", At::Block)],
    ),
    (
        "`else if` condition, `else` on the next line",
        "if e\n    x := 1\nelse if {B}\nelse\n    x := 2\nafter = 1\n",
        &[("an `if` condition cannot end", At::Block)],
    ),
    (
        "`for` start bound, `to` on the next line",
        "for i = {B}\nto 3\n    z = 1\nafter = 1\n",
        CLEAN,
    ),
    // A cut-off header inside a construct that the same block cuts off:
    // only the header is reported.
    (
        "cut-off header as a conditional's first branch",
        "x = c ? while {B}\nafter = 1\n",
        &[("a `while` condition cannot end", At::Block)],
    ),
    (
        "cut-off `if` header as a conditional's first branch, with `else`",
        "x = c ? if {B}\nelse\n    2\nafter = 1\n",
        &[("an `if` condition cannot end", At::Block)],
    ),
    (
        "cut-off header in a history offset",
        "x = a[if {B}\nafter = 1\n",
        &[("an `if` condition cannot end", At::Block)],
    ),
    (
        "cut-off header in a tuple",
        "[p, q] = [1, for i = {B}\nafter = 1\n",
        &[("a `for` loop bound cannot end", At::Block)],
    ),
    (
        "cut-off header in a header",
        "while while {B}\nafter = 1\n",
        &[("a `while` condition cannot end", At::Block)],
    ),
    (
        "cut-off header in a `for` bound",
        "for i = 0 to switch {B}\nafter = 1\n",
        &[("a `switch` subject cannot end", At::Block)],
    ),
    (
        "cut-off header as an arm label",
        "switch\n    if {B}\n    true => 3\nafter = 1\n",
        &[("an `if` condition cannot end", At::Block)],
    ),
    (
        "cut-off header as an enum member title",
        "enum E\n    a = while {B}\n    after\n",
        &[("a `while` condition cannot end", At::Block)],
    ),
    // Enum member titles.
    (
        "enum member title",
        "enum E\n    a = {B}\n    after\n",
        &[("an enum member title must be a string literal", At::Block)],
    ),
    // Inside parentheses.
    ("call argument", "x = f({B})\nafter = 1\n", IN_PARENS),
    (
        "named call argument",
        "x = f(a = {B})\nafter = 1\n",
        IN_PARENS,
    ),
    (
        "method call argument",
        "x = a.m({B})\nafter = 1\n",
        IN_PARENS,
    ),
    (
        "generic constructor argument",
        "x = array.new<float>({B})\nafter = 1\n",
        IN_PARENS,
    ),
    (
        "parenthesized expression",
        "x = ({B})\nafter = 1\n",
        IN_PARENS,
    ),
    (
        "parameter default",
        "f(a = {B}) => a\nafter = 1\n",
        IN_PARENS,
    ),
    // A line after the block that would continue an expression on one
    // line is a line of its own.
    (
        "`?` on the next line",
        "x = {B}\n? 1 : 2\nafter = 1\n",
        ON_NEXT_LINE,
    ),
    (
        "`*` on the next line",
        "x = {B}\n* 2\nafter = 1\n",
        ON_NEXT_LINE,
    ),
    (
        "`.` on the next line",
        "x = {B}\n.abs()\nafter = 1\n",
        ON_NEXT_LINE,
    ),
    (
        "`,` on the next line",
        "x = {B}\n, z = 2\nafter = 1\n",
        ON_NEXT_LINE,
    ),
    // `+ 1` starts with a prefix operator, so it is a statement by itself.
    ("`+` on the next line", "x = {B}\n+ 1\nafter = 1\n", CLEAN),
];

/// Pairs of a position and a block form that give something else than the
/// position's row says, with the reason.
const EXCEPTIONS: &[(&str, &str, Expected)] = &[
    // `once` is a keyword only when no `=` follows it on its line, and the
    // `for` header has one; so `once` is a name here, and the `for` after it
    // is trailing text on that line.
    (
        "`once` condition",
        "for",
        &[("expected end of line, found `for`", At::Block)],
    ),
];

/// The four block forms, as `(name, header, body lines)`. Each body line
/// is indented four columns past the header's line, and an `else` line as
/// far as the header's line.
const BLOCK_FORMS: &[(&str, &str, &[&str])] = &[
    ("if", "if d", &["    1", "else", "    2"]),
    ("switch", "switch d", &["    1 => 2"]),
    ("for", "for i = 0 to 1", &["    i"]),
    ("while", "while d", &["    1"]),
];

/// Every position crossed with every block form: the number of diagnostics,
/// their code, their message and the line each points at, and that the
/// line declaring `after` is kept in the tree.
#[test]
fn every_position_after_a_block_form_expression() {
    let mut failures = Vec::new();
    for &(position, template, row) in POSITIONS {
        for &(form, header, body) in BLOCK_FORMS {
            let expected = EXCEPTIONS
                .iter()
                .find(|(p, f, _)| *p == position && *f == form)
                .map_or(row, |(_, _, expected)| expected);
            let at = template.find("{B}").expect("a `{B}` marker");
            let line_start = template[..at].rfind('\n').map_or(0, |i| i + 1);
            let indent: String = template[line_start..]
                .chars()
                .take_while(|c| *c == ' ')
                .collect();
            let block: String = std::iter::once(header.to_string())
                .chain(body.iter().map(|line| format!("\n{indent}{line}")))
                .collect();
            let source = template.replacen("{B}", &block, 1);
            let block_line = template[..at].matches('\n').count() + 1;
            let line_of = |at: At| match at {
                At::Block => block_line,
                At::Body => block_line + 1,
                At::After => block_line + body.len() + 1,
            };
            let result = parse(&source);
            let got: Vec<(Option<&str>, &str, usize)> = result
                .diagnostics
                .iter()
                .map(|d| {
                    let span = d.primary_span().expect("a labelled span");
                    let line = source[..span.start as usize].matches('\n').count() + 1;
                    (d.code.as_deref(), d.message.as_str(), line)
                })
                .collect();
            let matches = got.len() == expected.len()
                && got.iter().zip(expected).all(|(g, e)| {
                    g.0 == Some(codes::E0110) && g.1.starts_with(e.0) && g.2 == line_of(e.1)
                });
            let after_kept = format!("{:?}", result.program)
                .matches("name: \"after\"")
                .count()
                == 1;
            if !matches || !after_kept {
                failures.push(format!(
                    "{position} / {form}: {source:?}\n  expected {:?}\n  got {got:?}\n  `after` kept: {after_kept}",
                    expected
                        .iter()
                        .map(|(m, at)| (*m, line_of(*at)))
                        .collect::<Vec<_>>()
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The first branch of a conditional that ends in a block-form `if`, with
/// no `:` at the start of the next line, is reported once, at that branch
/// (bytes 8..29). The conditional is kept with an empty `na` as its second
/// branch, at the end of the first (byte 29), and `y = 1` is still parsed.
#[test]
fn a_conditional_cut_off_by_its_first_branch_keeps_the_next_line() {
    let result = parse("x = c ? if d\n    1\nelse\n    2\ny = 1\n");
    assert_eq!(
        reported(&result.diagnostics),
        [(
            Some(codes::E0110),
            "expected `:` after this block-form `if`, `switch` or loop",
            (8, 29)
        )]
    );
    let [Item::Stmt(Stmt::Assign { value, .. }), Item::Stmt(Stmt::Assign { name, .. })] =
        result.program.items.as_slice()
    else {
        panic!("two assignments: {:?}", result.program.items);
    };
    assert_eq!(name.name, "y");
    let Expr::Ternary {
        then_e,
        else_e,
        span,
        ..
    } = value
    else {
        panic!("a conditional: {value:?}");
    };
    assert!(matches!(**then_e, Expr::If(_)), "{then_e:?}");
    let Expr::Na { span: na } = **else_e else {
        panic!("an empty `na`: {else_e:?}");
    };
    assert_eq!((na.start, na.end), (29, 29));
    assert_eq!((span.start, span.end), (4, 29));
}

/// An enum member whose title is a block-form `if` is reported once, at
/// that value (bytes 15..48). Its `else` line is part of the value, not a
/// member, and the member after it (`b`) is kept; so is the broken member,
/// with no title. A value that is not a string is reported once too.
#[test]
fn a_block_form_enum_member_title_is_one_diagnostic() {
    let result = parse("enum E\n    a = if c\n        1\n    else\n        2\n    b\n");
    assert_eq!(
        reported(&result.diagnostics),
        [(
            Some(codes::E0110),
            "an enum member title must be a string literal",
            (15, 48)
        )]
    );
    let [Item::EnumDef(decl)] = result.program.items.as_slice() else {
        panic!("one enum: {:?}", result.program.items);
    };
    let members: Vec<(&str, Option<&str>)> = decl
        .variants
        .iter()
        .map(|v| (v.name.name.as_str(), v.title.as_deref()))
        .collect();
    assert_eq!(members, [("a", None), ("b", None)]);

    let result = parse("enum E\n    a = 3\n    b = \"B\"\n");
    assert_eq!(
        reported(&result.diagnostics),
        [(
            Some(codes::E0110),
            "an enum member title must be a string literal",
            (15, 16)
        )]
    );
    let [Item::EnumDef(decl)] = result.program.items.as_slice() else {
        panic!("one enum: {:?}", result.program.items);
    };
    assert_eq!(decl.variants.len(), 2);

    // Trailing text after a title that ends on its line is still checked.
    let result = parse("enum E\n    a = 3 4\n    b\n");
    assert_eq!(
        reported(&result.diagnostics),
        [
            (
                Some(codes::E0110),
                "an enum member title must be a string literal",
                (15, 16)
            ),
            (
                Some(codes::E0110),
                "expected end of line, found number",
                (17, 18)
            ),
        ]
    );
    let [Item::EnumDef(decl)] = result.program.items.as_slice() else {
        panic!("one enum: {:?}", result.program.items);
    };
    assert_eq!(decl.variants.len(), 2);

    // No title at all after `=`: the same error, at the line end, and the
    // member is kept.
    let result = parse("enum E\n    a = \n    b\n");
    assert_eq!(
        reported(&result.diagnostics),
        [(
            Some(codes::E0110),
            "an enum member title must be a string literal",
            (15, 16)
        )]
    );
    let [Item::EnumDef(decl)] = result.program.items.as_slice() else {
        panic!("one enum: {:?}", result.program.items);
    };
    let members: Vec<&str> = decl.variants.iter().map(|v| v.name.name.as_str()).collect();
    assert_eq!(members, ["a", "b"]);
}

/// An `if` whose header is broken is skipped together with its blocks and
/// its `else if` and `else` lines, whether it is a statement or a value,
/// and whether the condition is followed by trailing text or does not parse
/// at all; so is a broken `else` header with the `else` lines after it. The
/// one diagnostic is the header's, no `else` line is reported as a line of
/// its own, and `y = 1` is kept.
#[test]
fn a_broken_if_header_skips_its_else_lines_and_keeps_the_next_line() {
    const TRAILING: &str = "expected end of line, found identifier";
    const NO_CONDITION: &str = "expected an expression, found `)`";
    for (source, message, span) in [
        (
            "if c d\n    1\nelse if e\n    2\nelse\n    3\ny = 1\n",
            TRAILING,
            (5, 6),
        ),
        ("x = if c d\n    1\nelse\n    2\ny = 1\n", TRAILING, (9, 10)),
        ("if )\n    1\nelse\n    2\ny = 1\n", NO_CONDITION, (3, 4)),
        (
            "x = if )\n    1\nelse\n    2\ny = 1\n",
            NO_CONDITION,
            (7, 8),
        ),
        (
            "if c\n    1\nelse junk\n    2\nelse\n    3\ny = 1\n",
            TRAILING,
            (16, 20),
        ),
    ] {
        let result = parse(source);
        assert_eq!(
            reported(&result.diagnostics),
            [(Some(codes::E0110), message, span)],
            "{source:?}"
        );
        let [Item::Stmt(Stmt::Assign { name, .. })] = result.program.items.as_slice() else {
            panic!("only `y = 1` in {source:?}: {:?}", result.program.items);
        };
        assert_eq!(name.name, "y", "{source:?}");
    }
}

/// Inside parentheses a line break does not end the line, so a block-form
/// `if` cannot start there: its header runs on to the `1` (bytes 15..16).
/// That is reported once, with a note that the line goes on, and the line
/// after the statement is kept: the failed `if` already skipped to it, and
/// the call and the assignment around it do not skip again.
#[test]
fn a_block_form_inside_parentheses_keeps_the_next_line() {
    let result = parse("x = f(if d\n    1\nelse\n    2)\ny = 1\n");
    assert_eq!(
        reported(&result.diagnostics),
        [(
            Some(codes::E0110),
            "expected end of line, found number",
            (15, 16)
        )]
    );
    assert!(
        result.diagnostics[0]
            .notes
            .iter()
            .any(|note| note.contains("inside parentheses")),
        "{:?}",
        result.diagnostics[0]
    );
    let [Item::Stmt(Stmt::Assign { name, .. })] = result.program.items.as_slice() else {
        panic!("only `y = 1`: {:?}", result.program.items);
    };
    assert_eq!(name.name, "y");

    // On one line, the same header gets no note.
    let result = parse("if c d\n    1\n");
    assert_eq!(result.diagnostics.len(), 1, "{:?}", result.diagnostics);
    assert!(result.diagnostics[0].notes.is_empty());
}

/// Two diagnostics, each as its message and primary span.
type TwoReports = [(&'static str, (u32, u32)); 2];
/// Every expected diagnostic of one source, as message and byte range.
type Reports = [(&'static str, (u32, u32))];

/// `parse`, in a thread that must finish within a minute: a recovery path
/// that stops making progress fails the test instead of hanging the suite.
fn parse_in_time(source: &str) -> crate::ParseResult {
    let (send, receive) = std::sync::mpsc::channel();
    let owned = source.to_string();
    std::thread::spawn(move || {
        let _ = send.send(parse(&owned));
    });
    receive
        .recv_timeout(std::time::Duration::from_secs(60))
        .unwrap_or_else(|_| panic!("parsing {source:?} did not finish"))
}

/// A failed construct has skipped to the next line (`synced_to`), and
/// `synchronize` does nothing there, so the constructs around it do not skip
/// that line again. If that next line fails at its first token too, the loop
/// that parses it (top-level items, statements in a block, enum members,
/// `switch` arms, type fields) must skip it, or it would parse the same line
/// for ever. In each context the broken construct and the `=` line give one
/// diagnostic each, and the line after them is kept.
#[test]
fn a_failed_line_before_a_line_that_fails_at_once_makes_progress() {
    let cases: [(&str, TwoReports, &str); 5] = [
        (
            "x = f(1, )\n= junk\nafter = 1\n",
            [
                ("expected an expression, found `)`", (9, 10)),
                ("expected an expression, found `=`", (11, 12)),
            ],
            "top-level item",
        ),
        (
            "if e\n    x = f(if d\n        1\n    else\n        2)\n    = junk\n    after = 1\n",
            [
                ("expected end of line, found number", (28, 29)),
                ("expected an expression, found `=`", (54, 55)),
            ],
            "statement",
        ),
        (
            "enum E\n    a = (if c\n        1\n    else\n        2)\n    = b\n    after\n",
            [
                ("expected end of line, found number", (29, 30)),
                ("expected identifier, found `=`", (55, 56)),
            ],
            "enum member",
        ),
        (
            "switch\n    f(if c\n        1\n    else\n        2) => 1\n    = => 2\n    after => 3\n",
            [
                ("expected end of line, found number", (26, 27)),
                ("expected an expression, found `=`", (57, 58)),
            ],
            "switch arm",
        ),
        (
            "type T\n    int f = g(if c\n        1\n    else\n        2)\n    = int z\n    int after = 0\n",
            [
                ("expected end of line, found number", (34, 35)),
                (
                    "expected a field type (int, float, bool, string, color, array<T>, \
                     matrix<T>, map<K, V>, or a type name)",
                    (60, 61),
                ),
            ],
            "type field",
        ),
    ];
    for (source, expected, context) in cases {
        let result = parse_in_time(source);
        let expected: Vec<_> = expected
            .iter()
            .map(|(message, span)| (Some(codes::E0110), *message, *span))
            .collect();
        assert_eq!(
            reported(&result.diagnostics),
            expected,
            "{context}: {source:?}"
        );
        let tree = format!("{:?}", result.program);
        assert_eq!(
            tree.matches("name: \"after\"").count(),
            1,
            "{context}: `after` kept in {tree}"
        );
    }
}

/// Two expressions in one source, each cut off by its block: a conditional
/// with no `:`, or a history offset with no `]`, then a header that ends in
/// a block. Each is reported. The mark that the first was reported must not
/// carry over to the second, which would then be accepted with no error.
#[test]
fn a_second_cut_off_expression_is_reported_too() {
    let cases: [(&str, TwoReports); 3] = [
        (
            "x = c ? if d\n    1\nelse\n    2\nif if e\n    1\nelse\n    2\nafter = 1\n",
            [
                (
                    "expected `:` after this block-form `if`, `switch` or loop",
                    (8, 29),
                ),
                (
                    "an `if` condition cannot end in a block-form `if`, `switch` or loop",
                    (33, 54),
                ),
            ],
        ),
        (
            "x = a[if d\n    1\nelse\n    2\nwhile switch e\n    1 => 2\nafter = 1\n",
            [
                (
                    "expected `]` after this block-form `if`, `switch` or loop",
                    (6, 27),
                ),
                (
                    "a `while` condition cannot end in a block-form `if`, `switch` or loop",
                    (34, 53),
                ),
            ],
        ),
        (
            "x = c ? if d\n    1\nelse\n    2\ny = e ? while f\n    1\nafter = 1\n",
            [
                (
                    "expected `:` after this block-form `if`, `switch` or loop",
                    (8, 29),
                ),
                (
                    "expected `:` after this block-form `if`, `switch` or loop",
                    (38, 51),
                ),
            ],
        ),
    ];
    for (source, expected) in cases {
        let result = parse(source);
        let expected: Vec<_> = expected
            .iter()
            .map(|(message, span)| (Some(codes::E0110), *message, *span))
            .collect();
        assert_eq!(reported(&result.diagnostics), expected, "{source:?}");
        assert_eq!(
            format!("{:?}", result.program)
                .matches("name: \"after\"")
                .count(),
            1,
            "{source:?}"
        );
    }
}

/// A conditional's first branch, a history offset or a tuple element can be
/// a construct whose own header a block cut off. That header is reported,
/// and the `:` or `]` the same block cut off is not reported again. A cut
/// `if` keeps an `else` on the next line as its else-branch (bytes 15..42
/// of the conditional's first branch), so the `else` line is not reported
/// either. `after` is kept in each case.
#[test]
fn a_cut_off_header_inside_a_cut_off_expression_is_reported_once() {
    let cases: [(&str, &str, (u32, u32)); 7] = [
        (
            "x = c ? for i = 0 to if d\n    1\nelse\n    2\nafter = 1\n",
            "a `for` loop bound cannot end",
            (21, 42),
        ),
        (
            "x = c ? for i = 0 to 3 by if d\n    1\nelse\n    2\nafter = 1\n",
            "a `for` loop step cannot end",
            (26, 47),
        ),
        (
            "x = c ? for e in if d\n    1\nelse\n    2\nafter = 1\n",
            "a `for ... in` collection cannot end",
            (17, 38),
        ),
        (
            "x = c ? if if d\n    1\nelse\n    2\nafter = 1\n",
            "an `if` condition cannot end",
            (11, 32),
        ),
        (
            "while while while d\n    1\nafter = 1\n",
            "a `while` condition cannot end",
            (12, 25),
        ),
        (
            "x = a[for i = if d\n    1\nelse\n    2\nafter = 1\n",
            "a `for` loop bound cannot end",
            (14, 35),
        ),
        (
            "x = c ? if while d\n    1\nelse\n    2\nafter = 1\n",
            "an `if` condition cannot end",
            (11, 24),
        ),
    ];
    for (source, message, span) in cases {
        let result = parse(source);
        let [(code, got, at)] = reported(&result.diagnostics)[..] else {
            panic!("one diagnostic for {source:?}: {:?}", result.diagnostics);
        };
        assert_eq!(code, Some(codes::E0110), "{source:?}");
        assert!(got.starts_with(message), "{source:?}: {got}");
        assert_eq!(at, span, "{source:?}");
        assert_eq!(
            format!("{:?}", result.program)
                .matches("name: \"after\"")
                .count(),
            1,
            "{source:?}"
        );
    }
    // The cut `if` with its `else` branch kept, as the conditional's first
    // branch.
    let result = parse("x = c ? if while d\n    1\nelse\n    2\nafter = 1\n");
    let Some(Item::Stmt(Stmt::Assign {
        value: Expr::Ternary { then_e, .. },
        ..
    })) = result.program.items.first()
    else {
        panic!("a conditional: {:?}", result.program.items);
    };
    let Expr::If(if_expr) = then_e.as_ref() else {
        panic!("an `if` first branch: {then_e:?}");
    };
    assert!(if_expr.then_branch.is_empty(), "{if_expr:?}");
    assert_eq!(if_expr.else_branch.as_ref().map(Vec::len), Some(1));
    assert_eq!((if_expr.span.start, if_expr.span.end), (8, 35));
}

/// A history offset or a tuple cut off by its block before the `]` ends at
/// the block: the history spans from its target to the end of the offset
/// (bytes 4..27), and the tuple from its `[` to the end of its last element
/// (bytes 9..34).
#[test]
fn a_history_or_tuple_cut_off_by_its_block_ends_at_the_block() {
    let result = parse("x = a[if d\n    1\nelse\n    2\nafter = 1\n");
    let Some(Item::Stmt(Stmt::Assign {
        value: Expr::History { offset, span, .. },
        ..
    })) = result.program.items.first()
    else {
        panic!("a history: {:?}", result.program.items);
    };
    assert_eq!((span.start, span.end), (4, 27));
    assert_eq!((offset.span().start, offset.span().end), (6, 27));

    let result = parse("[p, q] = [3, if d\n    1\nelse\n    2\nafter = 1\n");
    let Some(Item::Stmt(Stmt::Destructure {
        value: Expr::Tuple { elements, span },
        ..
    })) = result.program.items.first()
    else {
        panic!("a tuple: {:?}", result.program.items);
    };
    assert_eq!((span.start, span.end), (9, 34));
    assert_eq!(elements.len(), 2);
}

/// A header whose line is not followed by an indented block is reported
/// there, once. That next line is not indented, so it is not part of the
/// construct: it is parsed as the next statement instead of being skipped,
/// for a statement or value `if`, a `switch`, a loop, a function, an enum
/// and a type. A `switch` arm with no body keeps the arm after it. The same
/// holds for the line after an `else` or a `by` that goes on with a header
/// cut off by a block: both errors are reported, and `after` is kept.
#[test]
fn a_construct_with_no_indented_block_keeps_the_next_line() {
    const NO_BLOCK: &str = "expected indented block, found identifier";
    let cases: [(&str, &Reports); 10] = [
        ("x = if c\nafter = 1\n", &[(NO_BLOCK, (9, 14))]),
        ("if c\nafter = 1\n", &[(NO_BLOCK, (5, 10))]),
        ("x = switch c\nafter = 1\n", &[(NO_BLOCK, (13, 18))]),
        ("for i = 0 to 9 by 2\nafter = 1\n", &[(NO_BLOCK, (20, 25))]),
        ("f() =>\nafter = 1\n", &[(NO_BLOCK, (7, 12))]),
        ("enum E\nafter = 1\n", &[(NO_BLOCK, (7, 12))]),
        ("type T\nafter = 1\n", &[(NO_BLOCK, (7, 12))]),
        (
            "switch a\n    1 =>\n    2 => 3\nafter = 1\n",
            &[("expected indented block, found number", (22, 23))],
        ),
        (
            "if if while d\n    1\nelse\n    2\nelse\nafter = 1\n",
            &[
                (
                    "an `if` condition cannot end in a block-form `if`, `switch` or loop",
                    (6, 19),
                ),
                (NO_BLOCK, (36, 41)),
            ],
        ),
        (
            "for i = 0 to c ? while d\n    1\nby 2\nafter = 1\n",
            &[
                (
                    "expected `:` after this block-form `if`, `switch` or loop",
                    (17, 30),
                ),
                (NO_BLOCK, (36, 41)),
            ],
        ),
    ];
    for (source, expected) in cases {
        let result = parse(source);
        let expected: Vec<_> = expected
            .iter()
            .map(|(message, span)| (Some(codes::E0110), *message, *span))
            .collect();
        assert_eq!(reported(&result.diagnostics), expected, "{source:?}");
        let Some(Item::Stmt(Stmt::Assign { name, .. })) = result.program.items.last() else {
            panic!("`after = 1` last in {source:?}: {:?}", result.program.items);
        };
        assert_eq!(name.name, "after", "{source:?}");
    }
    // The arm after the one with no body is kept.
    let result = parse("switch a\n    1 =>\n    2 => 3\nafter = 1\n");
    let Some(Item::Stmt(Stmt::Switch(switch))) = result.program.items.first() else {
        panic!("a switch: {:?}", result.program.items);
    };
    assert_eq!(switch.arms.len(), 1, "{:?}", switch.arms);
}

/// How often a declaration or member named `after` is in the tree.
fn after_count(result: &crate::ParseResult) -> usize {
    format!("{:?}", result.program)
        .matches("name: \"after\"")
        .count()
}

/// A missing block is reported once, at the first token of the line that
/// should have been indented. When no line can start with that token, the
/// line is skipped with no second error about the token, and so are its
/// block and any `else` lines after it. `after` is kept in each case.
#[test]
fn a_missing_block_is_reported_once_whatever_the_next_line_starts_with() {
    let cases: [(&str, &str, (u32, u32)); 16] = [
        ("if c\nelse\n    x := 2\nafter = 1\n", "`else`", (5, 9)),
        (
            "if c\n    // todo\nelse\n    x := 2\nafter = 1\n",
            "`else`",
            (17, 21),
        ),
        ("x = if c\nelse\n    2\nafter = 1\n", "`else`", (9, 13)),
        ("if if c\nelse\n    2\nafter = 1\n", "`else`", (8, 12)),
        (
            "if a\n    1\nelse if b\nelse\n    2\nafter = 1\n",
            "`else`",
            (21, 25),
        ),
        (
            "if a\nelse if b\n    1\nelse\n    2\nafter = 1\n",
            "`else`",
            (5, 9),
        ),
        (
            "if a\n    1\nelse\nelse\n    2\nafter = 1\n",
            "`else`",
            (16, 20),
        ),
        ("while c\nelse\n    2\nafter = 1\n", "`else`", (8, 12)),
        ("f() =>\nelse\n    1\nafter = 1\n", "`else`", (7, 11)),
        ("switch a\n=> 2\nafter = 1\n", "`=>`", (9, 11)),
        ("if c\n) junk\nafter = 1\n", "`)`", (5, 6)),
        ("x = c ? if d\n: 3\nafter = 1\n", "`:`", (13, 14)),
        ("x = a[if c\n]\nafter = 1\n", "`]`", (11, 12)),
        (
            "enum E\n    a = if c\n    3\n    after\n",
            "number",
            (24, 25),
        ),
        (
            "type T\n    int f = if c\n    3\n    int after = 0\n",
            "number",
            (28, 29),
        ),
        (
            "switch a\n    1 =>\n    ) => 3\n    after => 4\n",
            "`)`",
            (22, 23),
        ),
    ];
    for (source, found, span) in cases {
        let result = parse_in_time(source);
        let message = format!("expected indented block, found {found}");
        assert_eq!(
            reported(&result.diagnostics),
            [(Some(codes::E0110), message.as_str(), span)],
            "{source:?}"
        );
        assert_eq!(after_count(&result), 1, "{source:?}");
    }
}

/// The line after a header with no block is parsed on its own, so an error
/// of its own is reported too, even at the token named as standing where the
/// block is missing.
#[test]
fn a_missing_block_does_not_hide_another_error_at_the_same_token() {
    for (source, found, second, span) in [
        (
            "if c\nna = 1\nafter = 1\n",
            "`na`",
            "cannot assign to `na`: it is a literal, not a variable",
            (5, 7),
        ),
        (
            "if c\n99999999999999999999\nafter = 1\n",
            "number",
            "integer literal out of range",
            (5, 25),
        ),
        (
            "//@version=5\nif c\nonce d\n    after = 1\n",
            "identifier",
            "`once` blocks require version 6",
            (18, 22),
        ),
    ] {
        let result = parse(source);
        let first = format!("expected indented block, found {found}");
        assert_eq!(
            reported(&result.diagnostics),
            [
                (Some(codes::E0110), first.as_str(), span),
                (Some(codes::E0110), second, span),
            ],
            "{source:?}"
        );
        assert_eq!(after_count(&result), 1, "{source:?}");
    }
}

/// A directive line is not among the tokens, so it never stands where a block
/// is missing: the next line does. The directive's own error is still reported.
#[test]
fn a_missing_block_does_not_hide_a_malformed_directive() {
    let result = parse("if c\n//@version=six\nafter = 1\n");
    assert_eq!(
        reported(&result.diagnostics),
        [
            (
                Some(codes::E0110),
                "expected indented block, found identifier",
                (20, 25)
            ),
            (
                Some(codes::E0110),
                "malformed version directive; expected `//@version=6`",
                (5, 19)
            ),
        ]
    );
    assert_eq!(after_count(&result), 1);
}

/// A part of a statement that fails (a call's arguments, a tuple, a
/// parameter's default) has already skipped the statement. The statement that
/// fails with it must not skip the next line as well. A line that can only go
/// on with the broken statement, after its block, is skipped with it.
#[test]
fn a_statement_that_fails_with_one_of_its_parts_keeps_the_next_line() {
    const NO_VALUE: &str = "expected an expression, found `)`";
    for (source, message, span) in [
        ("x = f(1, )\nafter = 1\n", NO_VALUE, (9, 10)),
        ("x = f(g(1, ))\nafter = 1\n", NO_VALUE, (11, 12)),
        ("x = a.b(1, )\nafter = 1\n", NO_VALUE, (11, 12)),
        (
            "x = f(a = 1, 2)\nafter = 1\n",
            "positional argument cannot follow a named argument",
            (13, 14),
        ),
        ("x = [1, )\nafter = 1\n", NO_VALUE, (8, 9)),
        ("if f(1, )\n    1\nafter = 1\n", NO_VALUE, (8, 9)),
        (
            "if f(1, )\n    1\nelse\n    2\nafter = 1\n",
            NO_VALUE,
            (8, 9),
        ),
        ("f(p = ) => p\nafter = 1\n", NO_VALUE, (6, 7)),
        (
            "x = f(1, ) + if d\n    1\nelse if e\n    2\nelse\n    3\nafter = 1\n",
            NO_VALUE,
            (9, 10),
        ),
        (
            "x = f(1, ) + a[if d\n    1\n]\nafter = 1\n",
            NO_VALUE,
            (9, 10),
        ),
        (
            "x = [f(1, ) + if d\n    1\n, 2]\nafter = 1\n",
            NO_VALUE,
            (10, 11),
        ),
        (
            "x = c ? f(1, ) + if d\n    1\n: 3\nafter = 1\n",
            NO_VALUE,
            (13, 14),
        ),
        (
            "for i = f(1, ) + if d\n    1\nto 3\n    z = 1\nafter = 1\n",
            NO_VALUE,
            (13, 14),
        ),
        (
            "for i = 0 to f(1, ) + if d\n    1\nby 3\n    z = 1\nafter = 1\n",
            NO_VALUE,
            (18, 19),
        ),
    ] {
        let result = parse_in_time(source);
        assert_eq!(
            reported(&result.diagnostics),
            [(Some(codes::E0110), message, span)],
            "{source:?}"
        );
        assert_eq!(after_count(&result), 1, "{source:?}");
    }
}

/// The block after a broken arm label may be the arm's body, or belong to
/// nothing. A `=>` line after it is then the default arm: it is kept, with the
/// errors inside it. The broken arm's own `=>` may stand on a later line of its
/// label.
#[test]
fn a_default_arm_after_a_broken_arm_with_a_block_is_kept() {
    for (source, expected) in [
        (
            "switch s\n    \"a\" + =>\n        p = 1\n    =>\n        after = 2 3\n",
            &[
                ("expected an expression, found `=>`", (19, 21)),
                ("expected end of line, found number", (61, 62)),
            ][..],
        ),
        (
            "switch\n    )\n        p = 1\n    => after = 2\n",
            &[("expected an expression, found `)`", (11, 12))][..],
        ),
        (
            "switch\n    1 + =>\n        if c\n            p = 1\n    => after = 2\n",
            &[("expected an expression, found `=>`", (15, 17))][..],
        ),
        (
            "switch\n    c ? if d e\n        1\n    : 3 =>\n        p = 1\n    =>\n        after = 2 3\n",
            &[
                ("expected end of line, found identifier", (20, 21)),
                ("expected end of line, found number", (82, 83)),
            ][..],
        ),
        (
            "switch\n    a[if d e\n        1\n    ] =>\n        p = 1\n    =>\n        after = 2 3\n",
            &[
                ("expected end of line, found identifier", (18, 19)),
                ("expected end of line, found number", (78, 79)),
            ][..],
        ),
        (
            "switch\n    f(1, ) + a[if d\n        1\n    ] =>\n        p = 1\n    => after = 2\n",
            &[("expected an expression, found `)`", (16, 17))][..],
        ),
        (
            "switch\n    c ? if d\n        1\n    : ) =>\n        p = 1\n    => after = 2\n",
            &[("expected an expression, found `)`", (36, 37))][..],
        ),
        // An `if` with no block of its own ended no label.
        (
            "switch\n    f(1, ) + if d\n    => after = 2\n",
            &[("expected an expression, found `)`", (16, 17))][..],
        ),
    ] {
        let result = parse(source);
        let expected: Vec<_> = expected
            .iter()
            .map(|(message, span)| (Some(codes::E0110), *message, *span))
            .collect();
        assert_eq!(reported(&result.diagnostics), expected, "{source:?}");
        let Some(Item::Stmt(Stmt::Switch(switch))) = result.program.items.first() else {
            panic!("a switch in {source:?}: {:?}", result.program.items);
        };
        let [arm] = switch.arms.as_slice() else {
            panic!("one arm in {source:?}: {:?}", switch.arms);
        };
        assert!(arm.label.is_none(), "{source:?}");
        assert_eq!(after_count(&result), 1, "{source:?}");
    }
}

/// No line starts with `else`, `to`, `by`, `:`, `,`, `)` or `]`, so a line
/// that does goes on with the broken one before it: one mistake, one error.
#[test]
fn a_line_that_only_goes_on_with_a_broken_one_is_not_reported_again() {
    for (source, message) in [
        (
            "x = c ? 1\n: 2\nafter = 1\n",
            "expected `:`, found end of line",
        ),
        (
            "x = for i = 0\nto 3\n    1\nafter = 1\n",
            "expected `to`, found end of line",
        ),
        (
            "x = if c ? d\n: e\n    1\nafter = 1\n",
            "expected `:`, found end of line",
        ),
        (
            "x = 1 2\n, y = 3\nafter = 1\n",
            "expected end of line, found number",
        ),
        (
            "x = 1 2\n)\nafter = 1\n",
            "expected end of line, found number",
        ),
        (
            "x = 1 2\n    3\nelse\n    4\n]\nafter = 1\n",
            "expected end of line, found number",
        ),
        // A header that a block cut off covers such a line too.
        (
            "for i = if c\n    1\nby 2\n    q = 1\nafter = 1\n",
            "a `for` loop bound cannot end in a block-form `if`, `switch` or loop",
        ),
        (
            "for i = 0 to if c\n    1\nto 2\n    q = 1\nafter = 1\n",
            "a `for` loop bound cannot end in a block-form `if`, `switch` or loop",
        ),
        (
            "while if c\n    1\n) q\nafter = 1\n",
            "a `while` condition cannot end in a block-form `if`, `switch` or loop",
        ),
        // So does an expression that a block cut off.
        (
            "x = c ? if d\n    1\n) q\nafter = 1\n",
            "expected `:` after this block-form `if`, `switch` or loop",
        ),
        (
            "x = a[if d\n    1\n: 3\nafter = 1\n",
            "expected `]` after this block-form `if`, `switch` or loop",
        ),
    ] {
        let result = parse_in_time(source);
        let [diagnostic] = result.diagnostics.as_slice() else {
            panic!("one diagnostic for {source:?}: {:?}", result.diagnostics);
        };
        assert_eq!(diagnostic.message, message, "{source:?}");
        assert_eq!(after_count(&result), 1, "{source:?}");
    }
}

#[test]
fn continuations_inside_brackets_keep_the_following_statement() {
    for source in [
        "x = [c ? 1\n: 2]\nafter = 1\n",
        "x = [a, [b\n]]\nafter = 1\n",
    ] {
        let result = parse(source);
        assert!(
            result.diagnostics.is_empty(),
            "{source:?} {:?}",
            result.diagnostics
        );
        assert_eq!(after_count(&result), 1, "{source:?}");
    }
}

/// An inner `for` cut off by its block leaves the `to` or `by` line to the
/// outer loop, which keeps its body.
#[test]
fn a_cut_off_inner_for_leaves_the_outer_header_its_line() {
    for source in [
        "for i = for j = 0 to if c\n    1\nto 5\n    after = 1\n",
        "for i = 0 to for j = if c\n    1\nby 2\n    after = 1\n",
    ] {
        let result = parse(source);
        let [diagnostic] = result.diagnostics.as_slice() else {
            panic!("one diagnostic for {source:?}: {:?}", result.diagnostics);
        };
        assert_eq!(
            diagnostic.message,
            "a `for` loop bound cannot end in a block-form `if`, `switch` or loop",
            "{source:?}"
        );
        let [Item::Stmt(Stmt::For(outer))] = result.program.items.as_slice() else {
            panic!("the outer loop in {source:?}: {:?}", result.program.items);
        };
        assert_eq!(outer.body.len(), 1, "{source:?}");
    }
}

/// An offset that a block cut off, at the expression depth limit: the line
/// after the block is kept although the expression fails.
#[test]
fn a_cut_off_offset_at_the_depth_limit_keeps_the_next_line() {
    let source = format!("x = {}if d\n    1\nafter = 1\n", "a[".repeat(98));
    let result = parse_in_time(&source);
    assert!(!result.diagnostics.is_empty());
    assert_eq!(after_count(&result), 1, "{:?}", result.diagnostics);
}

/// A broken arm label that ended in a block takes a `=>` on the next line
/// with it: that `=>` is the broken arm's, not a default arm. After a broken
/// label on one line, a `=>` line is a default arm and is kept.
#[test]
fn a_broken_arm_label_does_not_turn_into_a_default_arm() {
    for (source, has_label) in [
        (
            "switch\n    f(1, ) + if d\n        1\n    => 3\n    after => 4\n",
            true,
        ),
        // The `=>` of the arms inside the label's own `switch` do not count.
        (
            "switch\n    f(1, ) + switch d\n        1 => 2\n    => 3\n    after => 4\n",
            true,
        ),
        ("switch\n    f(1, )\n    => 3\n", false),
    ] {
        let result = parse(source);
        assert_eq!(
            reported(&result.diagnostics),
            [(
                Some(codes::E0110),
                "expected an expression, found `)`",
                (16, 17)
            )],
            "{source:?}"
        );
        let Some(Item::Stmt(Stmt::Switch(switch))) = result.program.items.first() else {
            panic!("a switch in {source:?}: {:?}", result.program.items);
        };
        let [arm] = switch.arms.as_slice() else {
            panic!("one arm in {source:?}: {:?}", switch.arms);
        };
        assert_eq!(arm.label.is_some(), has_label, "{source:?}");
    }
}

/// An indented block after a line that cannot have one is skipped, and the
/// line after the block is kept: in a block, an enum, a type and a `switch`.
#[test]
fn a_stray_indented_block_keeps_the_line_after_it() {
    for source in [
        "if c\n    x = 1\n        y = 2\n    after = 3\n",
        "enum E\n    a\n        b\n    after\n",
        "type T\n    int a\n        int b\n    int after\n",
        "switch a\n    1 => 2\n        3 => 4\n    after => 5\n",
    ] {
        let result = parse_in_time(source);
        assert_eq!(
            result.diagnostics.len(),
            1,
            "{source:?}: {:?}",
            result.diagnostics
        );
        assert_eq!(after_count(&result), 1, "{source:?}");
    }
}

/// A value whose block is nested too deeply is reported once, and the line
/// after it is kept.
#[test]
fn a_value_past_the_depth_limit_keeps_the_next_line() {
    let depth = 200;
    let mut source = String::new();
    for level in 0..depth {
        source.push_str(&"\t".repeat(level));
        source.push_str("if c\n");
    }
    let indent = "\t".repeat(depth);
    source.push_str(&format!(
        "{indent}x = if d\n{indent}\t1\n{indent}after = 1\n"
    ));
    let result = parse(&source);
    let messages: Vec<&str> = result
        .diagnostics
        .iter()
        .map(|d| d.message.as_str())
        .collect();
    assert_eq!(messages, ["block is nested too deeply"]);
    assert_eq!(after_count(&result), 1);
}

/// An enum member keeps its place whatever is wrong with its title: a title
/// moved to an indented line of its own, a value that does not parse, or an
/// `if` with no block. Each is one diagnostic, and the next member is kept.
#[test]
fn an_enum_member_is_kept_whatever_is_wrong_with_its_title() {
    for (source, message, span) in [
        (
            "enum E\n    a =\n        \"First\"\n    b\nafter = 1\n",
            "an enum member title must be a string literal",
            (14, 15),
        ),
        (
            "enum E\n    a = )\n    b\nafter = 1\n",
            "expected an expression, found `)`",
            (15, 16),
        ),
        (
            "enum E\n    a = if c\n    b\nafter = 1\n",
            "expected indented block, found identifier",
            (24, 25),
        ),
    ] {
        let result = parse(source);
        assert_eq!(
            reported(&result.diagnostics),
            [(Some(codes::E0110), message, span)],
            "{source:?}"
        );
        let Some(Item::EnumDef(decl)) = result.program.items.first() else {
            panic!("an enum first in {source:?}: {:?}", result.program.items);
        };
        let members: Vec<&str> = decl.variants.iter().map(|v| v.name.name.as_str()).collect();
        assert_eq!(members, ["a", "b"], "{source:?}");
        assert_eq!(after_count(&result), 1, "{source:?}");
    }
    // A missing title says how to write one.
    let result = parse("enum E\n    a =\n    b\n");
    assert_eq!(
        result.diagnostics[0].notes,
        ["write the title in quotes, for example `a = \"First\"`"]
    );
}
