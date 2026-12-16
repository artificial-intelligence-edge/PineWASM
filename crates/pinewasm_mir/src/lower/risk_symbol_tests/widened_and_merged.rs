//! Two paths the other risk tests do not reach: an `int` variable an operand
//! reads through its widening to `float`, and the depth limit applied to the
//! value an `if` merges.

use super::*;

/// A directive operand that widens an `int` variable still follows that
/// variable's definition: the hoisted operand reads the input alone.
#[test]
fn an_int_variable_read_through_its_widening_is_followed() {
    let source = format!(
        "{HEADER}count = input.int(3)\nlots = count * 2\nstrategy.risk.max_drawdown(lots, strategy.percent_of_equity)\n"
    );
    let hir = must_analyze(&source);
    let [.., HirStmt::Order { operands, .. }] = hir.body.as_slice() else {
        panic!("the directive is the last statement");
    };
    assert!(
        matches!(operands[0].kind, HirExprKind::IntToFloat(_)),
        "the operand widens `lots`: {:?}",
        operands[0].kind
    );
    // `count` is input 2; the inputs before it are `seed` and `flag`.
    let three = [SEED_ON[0], SEED_ON[1], Scalar::Float(3.0)];
    assert_eq!(hoisted_value(&source, &three), Scalar::Float(6.0));
    let five = [SEED_ON[0], SEED_ON[1], Scalar::Float(5.0)];
    assert_eq!(hoisted_value(&source, &five), Scalar::Float(10.0));
}

/// `cap` reassigned to the end of a chain of `links` additions under
/// `if flag` merges into `flag ? v<links> : 0.5`, one level deeper than
/// `v<links>` (which has `links + 1`), so the directive reads `links + 2`
/// levels.
fn merged(links: usize) -> String {
    let chain = chain(links);
    let (definitions, _) = chain
        .rsplit_once("strategy.risk")
        .expect("the chain ends with its directive");
    format!(
        "{definitions}cap = 0.5\nif flag\n    cap := v{links}\nstrategy.risk.max_position_size(cap)\n"
    )
}

#[test]
fn a_merged_value_at_the_depth_limit_fits_and_one_past_it_is_reported() {
    let fits = must_analyze(&merged(MAX_RISK_OPERAND_DEPTH - 2));
    assert!(lower_with_diagnostics(&fits).1.is_empty());
    let deep = must_analyze(&merged(MAX_RISK_OPERAND_DEPTH - 1));
    assert_eq!(codes_of(&lower_with_diagnostics(&deep).1), [codes::E0251]);
}
