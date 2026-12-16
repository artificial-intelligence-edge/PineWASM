//! An int literal widened to float is still literal-only, so the int
//! calculation around it may fold into a float argument; a widened variable
//! read is not.

use super::*;

#[test]
fn a_widened_int_literal_is_literal_only() {
    let mut analyzer = analyzer();
    let temp = declare(&mut analyzer, "t", Type::Int);
    analyzer.known_numbers.insert(
        temp,
        KnownNumber {
            value: InputValue::Int(4),
            uses_input_default: false,
            float_ok: true,
        },
    );

    assert!(Analyzer::hir_is_literal_only(&widen(int(3))));
    assert!(!Analyzer::hir_is_literal_only(&widen(read(
        temp,
        Type::Int
    ))));

    // `math.round(1.5 * 4)`: an int built from a float product whose int
    // operand is widened. With a literal 4 the negation folds and stays
    // usable as a float argument; with `t` (also 4) it is a run-time
    // negation and does not.
    let rounded = |operand: HirExpr| {
        call(
            PureFunc::MathRound,
            vec![binary(BinOp::Mul, float(1.5), widen(operand))],
            Type::Int,
        )
    };
    let literal = rounded(int(4));
    assert!(Analyzer::hir_is_literal_only(&literal));
    let known = analyzer.ta_known_number(&neg(literal)).unwrap();
    assert_eq!(known.value, InputValue::Int(-6));
    assert!(known.float_ok);

    let variable = rounded(read(temp, Type::Int));
    assert!(!Analyzer::hir_is_literal_only(&variable));
    let known = analyzer.ta_known_number(&neg(variable)).unwrap();
    assert_eq!(known.value, InputValue::Int(-6));
    assert!(!known.float_ok);
}
