//! Invariant tests for the aot-analysis tables: `NativeCollOp::linear_cost`
//! parity, the `Elem` semilattice laws, and `pure_plan` arity behavior.

use super::{native_coll_op, pure_plan, Elem, MapValue, VTy};
use pinewasm_hir::{CollectionFunc, PureFunc};

/// Every unit variant name (as a JSON string) of `pub enum <name>` in `pinewasm_hir`'s builtins
/// source; callers decode them through serde so a renamed or added variant
/// cannot be silently skipped.
fn variant_names(name: &str) -> Vec<String> {
    let src = include_str!("../../../pinewasm_hir/src/builtins.rs");
    let head = format!("pub enum {name} {{");
    let start = src.find(&head).expect("enum present") + head.len();
    let body = &src[start..start + src[start..].find("\n}\n").expect("enum end")];
    let out: Vec<String> = body
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with(|c: char| c.is_ascii_uppercase()))
        // Data-carrying variants (`StrategyClosedTrade(..)`) are not unit
        // variants; `pure_plan` sends them to its `_ => None` arm.
        .filter(|l| !l.contains(['(', '{']))
        .map(|l| format!("\"{}\"", l.split([',', ' ']).next().unwrap_or(l)))
        .collect();
    assert!(out.len() > 20, "{name}: parsed only {} variants", out.len());
    out
}

fn all_collection_funcs() -> Vec<CollectionFunc> {
    variant_names("CollectionFunc")
        .iter()
        .map(|v| serde_json::from_str(v).expect("variant decodes"))
        .collect()
}

fn all_pure_funcs() -> Vec<PureFunc> {
    variant_names("PureFunc")
        .iter()
        .map(|v| serde_json::from_str(v).expect("variant decodes"))
        .collect()
}

#[test]
fn native_linear_cost_is_collection_func_parity() {
    for func in all_collection_funcs() {
        for argc in 0..=u8::MAX {
            for default_tail in [false, true] {
                if let Some(op) = native_coll_op(func, argc, default_tail) {
                    assert_eq!(
                        op.linear_cost(),
                        func.is_linear_cost(),
                        "{func:?} -> {op:?}"
                    );
                }
            }
        }
    }
}

fn elem_carrier() -> Vec<Elem> {
    let mut v = vec![Elem::Unset, Elem::AnyLane, Elem::Opaque, Elem::Mixed];
    v.extend(
        [
            VTy::F64,
            VTy::I64,
            VTy::Bool3,
            VTy::Color,
            VTy::Str,
            VTy::Ref,
        ]
        .map(Elem::Known),
    );
    v.extend([0, 1, 7, u32::MAX].map(Elem::Obj));
    v.extend([
        Elem::Map(VTy::I64, MapValue::Lane(VTy::F64)),
        Elem::Map(VTy::Str, MapValue::Lane(VTy::F64)),
        Elem::Map(VTy::Str, MapValue::Lane(VTy::Str)),
        Elem::Map(VTy::Str, MapValue::Obj(0)),
        Elem::Map(VTy::Str, MapValue::Obj(1)),
    ]);
    v
}

#[test]
fn elem_join_is_a_join_semilattice_with_unset_bottom_mixed_top() {
    let c = elem_carrier();
    for &a in &c {
        assert_eq!(a.join(a), a);
        assert_eq!(a.join(Elem::Unset), a);
        assert_eq!(Elem::Unset.join(a), a);
        assert_eq!(a.join(Elem::Mixed), Elem::Mixed);
        for &b in &c {
            assert_eq!(a.join(b), b.join(a), "{a:?} {b:?}");
            // Distinct non-bottom cells always go to top.
            if a != b && a != Elem::Unset && b != Elem::Unset {
                assert_eq!(a.join(b), Elem::Mixed, "{a:?} {b:?}");
            }
            assert_eq!(
                a.join(b).maybe_native(),
                a.maybe_native() || b.maybe_native(),
                "{a:?} {b:?}"
            );
            for &d in &c {
                assert_eq!(a.join(b).join(d), a.join(b.join(d)), "{a:?} {b:?} {d:?}");
            }
        }
    }
    let native: Vec<Elem> = c.into_iter().filter(|e| !e.maybe_native()).collect();
    assert_eq!(native, vec![Elem::Unset, Elem::Opaque]);
}

#[test]
fn pure_plan_depends_on_argc_only_for_math_round() {
    for func in all_pure_funcs() {
        let base = pure_plan(func, 1);
        for argc in 0..=u8::MAX {
            let got = pure_plan(func, argc);
            if func == PureFunc::MathRound && argc == 2 {
                assert_eq!(got, Some(super::PurePlan::Round2));
            } else {
                assert_eq!(got, base, "{func:?} argc={argc}");
            }
        }
    }
}
