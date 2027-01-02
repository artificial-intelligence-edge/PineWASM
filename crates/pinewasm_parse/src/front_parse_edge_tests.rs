//! Operator precedence through the real parser, and five recovery and
//! line-ending paths: a `break` or `continue` after or in a `switch` arm
//! whose label is a block-form `if`, a `map<K, V` field type without its
//! `>`, a qualified `var`
//! declaration and a type-name declaration that reassign with `:=`, and a
//! wrapped string continued after a bare carriage return.

use crate::parse;
use pinewasm_span::{codes, Diagnostic};
use pinewasm_syntax::{BinaryOp, Expr, Item, Stmt, UnaryOp};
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

fn binary(op: BinaryOp) -> &'static str {
    match op {
        BinaryOp::Or => "or",
        BinaryOp::And => "and",
        BinaryOp::Eq => "==",
        BinaryOp::Ne => "!=",
        BinaryOp::Lt => "<",
        BinaryOp::Le => "<=",
        BinaryOp::Gt => ">",
        BinaryOp::Ge => ">=",
        BinaryOp::Add => "+",
        BinaryOp::Sub => "-",
        BinaryOp::Mul => "*",
        BinaryOp::Div => "/",
        BinaryOp::Rem => "%",
    }
}

/// `expr` fully parenthesised.
fn grouped(expr: &Expr) -> String {
    match expr {
        Expr::Ident(ident) => ident.name.clone(),
        Expr::Binary { op, lhs, rhs, .. } => {
            format!("({} {} {})", grouped(lhs), binary(*op), grouped(rhs))
        }
        Expr::Unary { op, operand, .. } => {
            let op = match op {
                UnaryOp::Neg => "-",
                UnaryOp::Pos => "+",
                UnaryOp::Not => "not ",
            };
            format!("({op}{})", grouped(operand))
        }
        other => panic!("not in the test fragment: {other:?}"),
    }
}

/// The right-hand side of `x = <source>`, fully parenthesised.
fn parsed(source: &str) -> String {
    let result = parse(&format!("x = {source}\n"));
    assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
    let [Item::Stmt(Stmt::Assign { value, .. })] = result.program.items.as_slice() else {
        panic!("one assignment: {:?}", result.program.items);
    };
    grouped(value)
}

/// Equality binds looser than comparison, which binds looser than
/// arithmetic; prefix `+` binds tighter than `*`, and `not` takes a whole
/// comparison.
#[test]
fn equality_binds_looser_than_comparison() {
    assert_eq!(parsed("a == b < c"), "(a == (b < c))");
    assert_eq!(parsed("a < b == c"), "((a < b) == c)");
    assert_eq!(parsed("a != b >= c"), "(a != (b >= c))");
    assert_eq!(parsed("a <= b != c > d"), "((a <= b) != (c > d))");
    assert_eq!(parsed("a == b + c"), "(a == (b + c))");
    assert_eq!(parsed("a or b == c and d"), "(a or ((b == c) and d))");
    assert_eq!(parsed("+a * b"), "((+a) * b)");
    assert_eq!(parsed("not a == b < c"), "((not a) == (b < c))");
    assert_eq!(parsed("not not a != b"), "((not (not a)) != b)");
    assert_eq!(parsed("not a and b"), "((not a) and b)");
    assert_eq!(parsed("a == b == c"), "((a == b) == c)");
}

/// A `switch` arm label that is a block-form `if` with no `=>` after it is
/// reported once, at the label (bytes 11..25); the arm is kept with an
/// empty body, and its block ends the `switch`. The `break` on the next
/// line is still parsed and checks its own line end: the trailing `x`
/// (bytes 32..33) is reported and skipped, as it is after a well-formed
/// `switch`. Reporting the label uses up the mark that its block ended the
/// line, so nothing is left for the `break` to clear here; a `break` that
/// does find that mark left, right after a label with its `=>`, is checked
/// by `a_break_in_an_arm_after_a_block_form_if_label_checks_its_line_end`.
#[test]
fn a_break_after_a_broken_switch_still_checks_its_line_end() {
    let source = "switch\n    if c\n        1\nbreak x\n";
    let result = parse(source);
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
                "expected end of line, found identifier",
                (32, 33)
            ),
        ]
    );
    let [Item::Stmt(Stmt::Switch(switch)), Item::Stmt(Stmt::Break { span })] =
        result.program.items.as_slice()
    else {
        panic!("a switch and a break: {:?}", result.program.items);
    };
    assert!(switch.subject.is_none());
    let [arm] = switch.arms.as_slice() else {
        panic!("one arm: {:?}", switch.arms);
    };
    assert!(matches!(arm.label, Some(Expr::If(_))));
    assert!(arm.body.is_empty());
    assert_eq!((arm.span.start, arm.span.end), (11, 25));
    assert_eq!((span.start, span.end), (26, 31));
}

/// Inside a loop, an arm whose label is a block-form `if` and whose `=>`
/// follows that block opens its body with `continue, x = 1`. That is two
/// statements joined by `,`, as it is after any other label: the
/// assignment is kept and the `,` is not reported.
#[test]
fn a_continue_after_a_block_form_if_label_keeps_the_statement_after_its_comma() {
    let source = "for i = 0 to 1\n    switch\n        if c\n            1\n        =>\n            continue, x = 1\n";
    let result = parse(source);
    assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
    let [Item::Stmt(Stmt::For(for_stmt))] = result.program.items.as_slice() else {
        panic!("one for loop: {:?}", result.program.items);
    };
    let [Stmt::Switch(switch)] = for_stmt.body.as_slice() else {
        panic!("one switch: {:?}", for_stmt.body);
    };
    let [arm] = switch.arms.as_slice() else {
        panic!("one arm: {:?}", switch.arms);
    };
    assert!(matches!(arm.label, Some(Expr::If(_))));
    let [Stmt::Continue { span }, Stmt::Assign { name, .. }] = arm.body.as_slice() else {
        panic!("a continue and an assignment: {:?}", arm.body);
    };
    assert_eq!((span.start, span.end), (76, 84));
    assert_eq!((name.name.as_str(), name.span.start), ("x", 86));
}

/// An arm whose label is a block-form `if` and whose `=>` follows that block
/// parses. A `break` that opens the arm's body still checks its own line end,
/// so the trailing `x` (bytes 47..48) is reported and the body is only the
/// `break`.
#[test]
fn a_break_in_an_arm_after_a_block_form_if_label_checks_its_line_end() {
    let source = "switch\n    if c\n        1\n    =>\n        break x\n";
    let result = parse(source);
    assert_eq!(
        reported(&result.diagnostics),
        [(
            Some(codes::E0110),
            "expected end of line, found identifier",
            (47, 48)
        )]
    );
    let [Item::Stmt(Stmt::Switch(switch))] = result.program.items.as_slice() else {
        panic!("one switch: {:?}", result.program.items);
    };
    let [arm] = switch.arms.as_slice() else {
        panic!("one arm: {:?}", switch.arms);
    };
    assert!(matches!(arm.label, Some(Expr::If(_))));
    let [Stmt::Break { span }] = arm.body.as_slice() else {
        panic!("a body of one break: {:?}", arm.body);
    };
    assert_eq!((span.start, span.end), (41, 46));
}

/// A `map<K, V` field type that is not closed reports the missing `>` at
/// the field name (bytes 26..27). The broken field is dropped: the name it
/// would have had is then missing at the line end (27..28), and `T` (5..6)
/// is left with no field.
#[test]
fn an_unclosed_map_field_type_reports_the_missing_angle_bracket() {
    let result = parse("type T\n    map<int, float m\nx = 1\n");
    assert_eq!(
        reported(&result.diagnostics),
        [
            (
                Some(codes::E0110),
                "expected `>`, found identifier",
                (26, 27)
            ),
            (
                Some(codes::E0110),
                "expected identifier, found end of line",
                (27, 28)
            ),
            (
                Some(codes::E0110),
                "a `type` must declare at least one field",
                (5, 6)
            ),
        ]
    );
}

/// A qualified `var`/`varip` declaration that reassigns with `:=` is
/// reported at the `:=`, dropped, and parsing resumes at the next line.
#[test]
fn a_qualified_var_declaration_with_colon_eq_resumes_at_the_next_line() {
    for source in [
        "var series float y := 1\nx = 1\n",
        "varip simple int y := 1\nx = 1\n",
    ] {
        let result = parse(source);
        // Both prefixes are 19 bytes long, so `:=` is bytes 19..21.
        assert_eq!(
            reported(&result.diagnostics),
            [(
                Some(codes::E0110),
                "a type-annotated declaration uses `=`, not `:=`",
                (19, 21)
            )],
            "{source:?}"
        );
        let [Item::Stmt(Stmt::Assign { name, .. })] = result.program.items.as_slice() else {
            panic!("only `x = 1`: {:?}", result.program.items);
        };
        assert_eq!(name.name, "x");
    }
}

/// A bare `\r` ends a physical line like `\n` and `\r\n` do, so a string
/// wrapped after one continues on the next line with one space.
#[test]
fn a_wrapped_string_continues_after_a_bare_carriage_return() {
    for source in [
        "m = 'first\r  continued'\n",
        "m = 'first\r\n  continued'\n",
        "m = 'first\n  continued'\n",
    ] {
        let result = parse(source);
        assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
        let [Item::Stmt(Stmt::Assign {
            value: Expr::Str { value, .. },
            ..
        })] = result.program.items.as_slice()
        else {
            panic!("one string assignment: {:?}", result.program.items);
        };
        assert_eq!(value, "first continued", "{source:?}");
    }
}

/// A declaration annotated with a type name rather than a type keyword
/// (`color`, a drawing type, `array<T>`), with or without `var`, that
/// reassigns with `:=` is reported at the `:=` and dropped, and parsing
/// resumes at the next line like the qualified form above.
#[test]
fn a_type_name_declaration_with_colon_eq_resumes_at_the_next_line() {
    for (source, colon_eq) in [
        ("color c := na\nx = 1\n", (8, 10)),
        ("line l := na\nx = 1\n", (7, 9)),
        ("var line l := na\nx = 1\n", (11, 13)),
        ("array<int> a := na\nx = 1\n", (13, 15)),
    ] {
        let result = parse(source);
        assert_eq!(
            reported(&result.diagnostics),
            [(
                Some(codes::E0110),
                "a type-annotated declaration uses `=`, not `:=`",
                colon_eq
            )],
            "{source:?}"
        );
        let [Item::Stmt(Stmt::Assign { name, .. })] = result.program.items.as_slice() else {
            panic!("only `x = 1`: {:?}", result.program.items);
        };
        assert_eq!(name.name, "x", "{source:?}");
    }
}
