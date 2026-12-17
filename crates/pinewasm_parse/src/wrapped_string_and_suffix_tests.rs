//! Tab indentation in a wrapped string literal, an unclosed destructuring
//! pattern, and a `.` suffix without a member name: the exact diagnostics,
//! and the statements the parser recovers.

use crate::{lex, parse};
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

/// The value of the single string assignment `source` parses to.
fn assigned_string(source: &str) -> String {
    let result = parse(source);
    assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
    let [Item::Stmt(Stmt::Assign {
        value: Expr::Str { value, .. },
        ..
    })] = result.program.items.as_slice()
    else {
        panic!("one string assignment: {:?}", result.program.items);
    };
    value.clone()
}

/// A tab counts as one block width of continuation indentation. Outside
/// parentheses a tab alone is a statement indent and ends the string; a tab
/// with a space before or after it is not a block multiple and continues it.
#[test]
fn a_tab_indents_a_wrapped_string_line_by_one_block_width() {
    assert_eq!(
        assigned_string("m = 'first\n\t continued'\n"),
        "first continued"
    );
    assert_eq!(
        assigned_string("m = 'first\n \tcontinued'\n"),
        "first continued"
    );

    let result = lex("s = 'oops\n\tx = 1\n");
    assert_eq!(
        reported(&result.diagnostics),
        [(Some(codes::E0102), "unterminated string literal", (4, 9))]
    );

    // Inside parentheses any indentation continues the string, a tab too.
    let result = parse("indicator(\"a\n\tb\")\n");
    assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
    let [Item::Indicator(decl)] = result.program.items.as_slice() else {
        panic!("one indicator declaration");
    };
    let Expr::Str { value, .. } = &decl.args[0].value else {
        panic!("a string title");
    };
    assert_eq!(value, "a b");
}

/// A destructuring pattern whose targets are not followed by its `]` is
/// reported where the bracket was expected, and the parser resumes at the
/// next statement.
#[test]
fn an_unclosed_destructuring_pattern_is_reported_at_the_missing_bracket() {
    let result = parse("[a b] = f()\nx = 1\n");
    assert_eq!(
        reported(&result.diagnostics),
        [(Some(codes::E0110), "expected `]`, found identifier", (3, 4))]
    );
    let [Item::Stmt(Stmt::Assign { name, .. })] = result.program.items.as_slice() else {
        panic!("only the next statement: {:?}", result.program.items);
    };
    assert_eq!(name.name, "x");

    for (source, message, span) in [
        ("[a, b + 1] = f()\n", "expected `]`, found `+`", (6, 7)),
        ("[a, b[1]] = f()\n", "expected `]`, found `[`", (5, 6)),
    ] {
        let result = parse(source);
        assert_eq!(
            reported(&result.diagnostics),
            [(Some(codes::E0110), message, span)],
            "{source:?}"
        );
        assert!(result.program.items.is_empty(), "{source:?}");
    }

    // Without `] =` on the line it is an array expression, not a pattern.
    let result = parse("[a, b = f()\nx = 1\n");
    assert_eq!(
        reported(&result.diagnostics),
        [(Some(codes::E0110), "expected `]`, found `=`", (6, 7))]
    );
}

/// A `.` after a call or history result must name a member. What follows
/// it instead is reported, and the statement after the line still parses.
#[test]
fn a_suffix_dot_without_a_member_name_is_reported_at_what_follows_it() {
    for (source, message, span) in [
        (
            "x = f().1\n",
            "expected an identifier after `.`, found number",
            (8, 9),
        ),
        (
            "x = close[1].(\n",
            "expected an identifier after `.`, found `(`",
            (13, 14),
        ),
        (
            "x = f().\ny = 2\n",
            "expected an identifier after `.`, found end of line",
            (8, 9),
        ),
    ] {
        let result = parse(source);
        assert_eq!(
            reported(&result.diagnostics),
            [(Some(codes::E0110), message, span)],
            "{source:?}"
        );
    }
    let result = parse("x = f().\ny = 2\n");
    let [Item::Stmt(Stmt::Assign { name, .. })] = result.program.items.as_slice() else {
        panic!("only the next statement: {:?}", result.program.items);
    };
    assert_eq!(name.name, "y");
}
