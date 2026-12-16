//! The binding-power tables as absolute values.
//!
//! The expected tables are the literal values of the inline match and the
//! prefix dispatch the tables replaced. The shape model in `pratt_shape`
//! calls the same functions, so its agreement with the parser cannot catch a
//! changed power; these tables can.

use super::super::{infix_binding_power, prefix_binding_power};
use super::ALL_KINDS;
use pinewasm_syntax::{BinaryOp, TokenKind, UnaryOp};

/// The binary operators, loosest to tightest, with `(left, right)` powers.
fn expected_infix(kind: TokenKind) -> Option<(BinaryOp, u8, u8)> {
    Some(match kind {
        TokenKind::KwOr => (BinaryOp::Or, 1, 2),
        TokenKind::KwAnd => (BinaryOp::And, 3, 4),
        TokenKind::EqEq => (BinaryOp::Eq, 5, 6),
        TokenKind::BangEq => (BinaryOp::Ne, 5, 6),
        TokenKind::Lt => (BinaryOp::Lt, 7, 8),
        TokenKind::Le => (BinaryOp::Le, 7, 8),
        TokenKind::Gt => (BinaryOp::Gt, 7, 8),
        TokenKind::Ge => (BinaryOp::Ge, 7, 8),
        TokenKind::Plus => (BinaryOp::Add, 9, 10),
        TokenKind::Minus => (BinaryOp::Sub, 9, 10),
        TokenKind::Star => (BinaryOp::Mul, 11, 12),
        TokenKind::Slash => (BinaryOp::Div, 11, 12),
        TokenKind::Percent => (BinaryOp::Rem, 11, 12),
        _ => return None,
    })
}

/// `-` and `+` at 13, `not` at 5; anything else is not a prefix operator.
fn expected_prefix(kind: TokenKind) -> Option<(UnaryOp, u8)> {
    match kind {
        TokenKind::Minus => Some((UnaryOp::Neg, 13)),
        TokenKind::Plus => Some((UnaryOp::Pos, 13)),
        TokenKind::KwNot => Some((UnaryOp::Not, 5)),
        _ => None,
    }
}

#[test]
fn infix_binding_power_table_is_pinned() {
    let mut operators = 0;
    for &kind in ALL_KINDS {
        assert_eq!(infix_binding_power(kind), expected_infix(kind), "{kind:?}");
        operators += usize::from(expected_infix(kind).is_some());
    }
    assert_eq!(operators, 13);
}

#[test]
fn prefix_binding_power_table_is_pinned() {
    let mut operators = 0;
    for &kind in ALL_KINDS {
        assert_eq!(
            prefix_binding_power(kind),
            expected_prefix(kind),
            "{kind:?}"
        );
        operators += usize::from(expected_prefix(kind).is_some());
    }
    assert_eq!(operators, 3);
}
