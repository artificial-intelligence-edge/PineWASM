//! Which `(CollectionFunc, argc)` shapes the native heap lowers, as an
//! absolute table.
//!
//! A shape that wrongly became native (or stopped being native) would
//! otherwise only change emitted bytes for corpus programs that happen to
//! use it.

use super::{native_coll_op, NativeCollOp};
use pinewasm_hir::{ArrayFromType as A, CollectionFunc as F};

/// Every unit variant of `pinewasm_hir`'s `CollectionFunc`, decoded through
/// serde so an added variant cannot be skipped.
pub(super) fn all_collection_funcs() -> Vec<F> {
    let src = include_str!("../../../pinewasm_hir/src/builtins.rs");
    let head = "pub enum CollectionFunc {";
    let start = src.find(head).expect("enum present") + head.len();
    let body = &src[start..start + src[start..].find("\n}\n").expect("enum end")];
    let mut funcs: Vec<F> = body
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with(|c: char| c.is_ascii_uppercase()))
        .filter(|l| !l.contains(['(', '{']))
        .map(|l| {
            let name = l.split([',', ' ']).next().unwrap_or(l);
            serde_json::from_str(&format!("\"{name}\"")).expect("variant decodes")
        })
        .collect();
    assert!(funcs.len() > 20, "parsed only {} variants", funcs.len());
    // Include every storage category of the data-bearing variant.
    for storage in [A::Float, A::Int, A::String, A::Bool, A::Color, A::Object(1)] {
        let f = F::ArrayFromTyped(storage);
        let bytes = serde_json::to_vec(&f).unwrap();
        assert_eq!(serde_json::from_slice::<F>(&bytes).unwrap(), f);
        funcs.push(f);
    }
    let head = "pub enum IntAggregate {";
    let start = src.find(head).expect("integer overloads") + head.len();
    let body = &src[start..start + src[start..].find("\n}\n").expect("enum end")];
    for name in body
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with(|c: char| c.is_ascii_uppercase()))
        .filter_map(|line| line.strip_suffix(','))
    {
        let kind = serde_json::from_str(&format!("\"{name}\"")).expect("integer overload");
        funcs.push(F::IntAggregate(kind));
    }
    funcs
}

#[test]
fn native_collection_shapes_table() {
    use NativeCollOp as Op;
    // (func, argc, default_tail, lowering)
    let cases = [
        (F::ArrayNewFloat, 2, false, Some(Op::NewArray)),
        (F::ArrayNewInt, 2, false, Some(Op::NewArray)),
        (F::ArrayNewBool, 2, false, Some(Op::NewArray)),
        (F::ArrayNewColor, 2, false, Some(Op::NewArray)),
        (F::ArrayNewString, 2, false, None),
        (F::ArrayNewFloat, 1, false, None),
        (F::ArrayFrom, 0, false, None),
        (F::ArrayFrom, 1, false, Some(Op::FromArgs)),
        (F::ArrayFrom, 255, true, Some(Op::FromArgs)),
        (F::ArrayFromTyped(A::Int), 0, false, None),
        (F::ArrayFromTyped(A::Color), 255, false, Some(Op::FromArgs)),
        (F::ArrayFromTyped(A::String), 2, false, None),
        (F::ArrayFromTyped(A::Object(1)), 1, false, None),
        (F::ArrayPush, 2, false, Some(Op::Push)),
        (F::ArrayPush, 3, false, None),
        (F::ArrayGet, 2, false, Some(Op::Get)),
        (F::ArraySet, 3, false, Some(Op::Set)),
        (F::ArraySet, 2, false, None),
        (F::ArraySize, 1, false, Some(Op::Size)),
        (F::ArrayShift, 1, false, Some(Op::Shift)),
        (F::ArrayPop, 1, false, Some(Op::PopLast)),
        (F::ArrayFirst, 1, false, Some(Op::First)),
        (F::ArrayLast, 1, false, Some(Op::Last)),
        (F::ArrayClear, 1, false, Some(Op::Clear)),
        (F::ArraySum, 1, false, Some(Op::Sum)),
        (F::ArrayAvg, 1, false, Some(Op::Avg)),
        (F::ArrayMin, 1, false, Some(Op::Min)),
        (F::ArrayMax, 1, true, Some(Op::Max)),
        // `nth` is native only as the materialized default.
        (F::ArrayMin, 2, true, Some(Op::Min)),
        (F::ArrayMax, 2, true, Some(Op::Max)),
        (F::ArrayMin, 2, false, None),
        (F::ArrayMax, 2, false, None),
        (
            F::IntAggregate(pinewasm_hir::IntAggregate::ArraySum),
            1,
            false,
            Some(Op::Sum),
        ),
        (
            F::IntAggregate(pinewasm_hir::IntAggregate::ArrayAvg),
            1,
            false,
            Some(Op::Avg),
        ),
        (
            F::IntAggregate(pinewasm_hir::IntAggregate::ArrayMin),
            2,
            true,
            Some(Op::Min),
        ),
        (
            F::IntAggregate(pinewasm_hir::IntAggregate::ArrayMax),
            2,
            true,
            Some(Op::Max),
        ),
        (
            F::IntAggregate(pinewasm_hir::IntAggregate::ArrayMin),
            2,
            false,
            None,
        ),
        (
            F::IntAggregate(pinewasm_hir::IntAggregate::ArrayMax),
            2,
            false,
            None,
        ),
        // `biased` is always materialized.
        (F::ArrayStdev, 2, false, Some(Op::Stdev)),
        (F::ArrayVariance, 2, false, Some(Op::Variance)),
        (F::ArrayStdev, 1, false, None),
        (
            F::IntAggregate(pinewasm_hir::IntAggregate::ArrayStdev),
            2,
            false,
            Some(Op::Stdev),
        ),
        (
            F::IntAggregate(pinewasm_hir::IntAggregate::ArrayVariance),
            2,
            false,
            Some(Op::Variance),
        ),
        (
            F::IntAggregate(pinewasm_hir::IntAggregate::ArrayStdev),
            1,
            false,
            None,
        ),
        (
            F::IntAggregate(pinewasm_hir::IntAggregate::ArrayVariance),
            3,
            false,
            None,
        ),
        (F::ArraySum, 2, true, None),
    ];
    for (func, argc, default_tail, expected) in cases {
        assert_eq!(
            native_coll_op(func, argc, default_tail),
            expected,
            "{func:?} argc={argc} default_tail={default_tail}"
        );
    }
}

/// Five forms of `array.from` (legacy and four native scalar lanes) at
/// every argc from 1 (5 * 255 shapes), four constructors, thirteen fixed
/// receiver shapes, the two `biased` aggregates and the four integer
/// overloads of the sum, the average and the two spreads are native either
/// way (1298). With a materialized tail, `array.min`/`array.max` with `nth`
/// add two, and so do their integer overloads.
#[test]
fn the_native_shape_count_is_exact() {
    let funcs = all_collection_funcs();
    for (default_tail, expected) in [(false, 1298usize), (true, 1302)] {
        let native = funcs
            .iter()
            .flat_map(|&func| (0..=u8::MAX).map(move |argc| (func, argc)))
            .filter(|&(func, argc)| native_coll_op(func, argc, default_tail).is_some())
            .count();
        assert_eq!(native, expected, "default_tail={default_tail}");
    }
}
