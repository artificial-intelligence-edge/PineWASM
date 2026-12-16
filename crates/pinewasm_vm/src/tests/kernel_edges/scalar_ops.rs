use crate::vm_ops::{self, BarState, BarstateSeries, CmpOp, InputScalar, IntArithOp, OpMismatch};
use pinewasm_hir::InputKind;
use pinewasm_mir::{HandleId, Value};

fn text(s: &str) -> Value {
    Value::String(s.to_string())
}

fn color() -> Value {
    Value::Color {
        r: 1,
        g: 2,
        b: 3,
        t: 0.0,
        input_origin: None,
    }
}

/// A non-finite float offset is not an offset (`na`), as is a negative or
/// non-numeric one; a fractional one truncates toward zero.
#[test]
fn history_offset_rejects_non_finite_and_non_numeric_values() {
    for bad in [f64::INFINITY, f64::NEG_INFINITY, f64::NAN, -1.0, 1e30] {
        assert_eq!(vm_ops::history_offset(&Value::Float(bad)), None, "{bad}");
    }
    assert_eq!(vm_ops::history_offset(&Value::Float(-0.5)), Some(0));
    assert_eq!(vm_ops::history_offset(&Value::Float(2.9)), Some(2));
    assert_eq!(vm_ops::history_offset(&Value::Int(-1)), None);
    assert_eq!(vm_ops::history_offset(&Value::Int(4)), Some(4));
    assert_eq!(vm_ops::history_offset(&Value::Na), None);
    assert_eq!(vm_ops::history_offset(&text("1")), None);
}

/// The integer opcodes accept only numbers and `na`; every other operand is
/// a mismatch the arm reports. `i64::MIN % -1` is `na`.
#[test]
fn int_opcodes_reject_non_numeric_operands() {
    for op in [
        IntArithOp::Add,
        IntArithOp::Sub,
        IntArithOp::Mul,
        IntArithOp::Rem,
        IntArithOp::PineDiv,
    ] {
        for bad in [
            Value::Bool(true),
            text("1"),
            color(),
            Value::Ref(HandleId(0)),
        ] {
            assert_eq!(vm_ops::int_arith(op, &bad, &Value::Int(1)), Err(OpMismatch));
            assert_eq!(
                vm_ops::int_arith(op, &Value::Float(1.0), &bad),
                Err(OpMismatch)
            );
            // `na` is checked first and wins over a mismatch.
            assert_eq!(vm_ops::int_arith(op, &Value::Na, &bad), Ok(Value::Na));
        }
    }
    assert_eq!(
        vm_ops::int_arith(IntArithOp::Rem, &Value::Int(i64::MIN), &Value::Int(-1)),
        Ok(Value::Na)
    );
    for bad in [Value::Bool(false), text("x"), color()] {
        assert_eq!(vm_ops::int_neg(&bad), Err(OpMismatch));
        assert_eq!(vm_ops::int_to_f64(&bad), Err(OpMismatch));
    }
    assert_eq!(vm_ops::int_neg(&Value::Int(i64::MIN)), Ok(Value::Na));
    assert_eq!(vm_ops::int_neg(&Value::Float(2.5)), Ok(Value::Float(-2.5)));
    assert_eq!(vm_ops::int_to_f64(&Value::Int(3)), Ok(Value::Float(3.0)));
    assert_eq!(vm_ops::int_to_f64(&Value::Na), Ok(Value::Na));
}

/// Two references compare by handle; mixed variants (other than int/float)
/// are a mismatch for `==`, `!=` and the ordered comparisons.
#[test]
fn equality_compares_references_by_handle_and_rejects_mixed_variants() {
    let a = Value::Ref(HandleId(4));
    let b = Value::Ref(HandleId(5));
    assert_eq!(vm_ops::cmp_eq(false, &a, &a.clone()), Ok(Value::Bool(true)));
    assert_eq!(vm_ops::cmp_eq(false, &a, &b), Ok(Value::Bool(false)));
    assert_eq!(vm_ops::cmp_eq(true, &a, &b), Ok(Value::Bool(true)));
    for (lhs, rhs) in [
        (a.clone(), Value::Int(4)),
        (text("1"), Value::Int(1)),
        (Value::Bool(true), Value::Float(1.0)),
        (color(), text("c")),
    ] {
        for negate in [false, true] {
            assert_eq!(
                vm_ops::cmp_eq(negate, &lhs, &rhs),
                Err(OpMismatch),
                "{lhs:?} {rhs:?}"
            );
        }
        assert_eq!(vm_ops::cmp_values(CmpOp::Lt, &lhs, &rhs), Err(OpMismatch));
    }
}

/// `JumpIfExact` never jumps on an `na` condition, whichever value it tests.
#[test]
fn jump_if_exact_never_jumps_on_na() {
    assert!(!vm_ops::jump_if_exact_taken(None, true));
    assert!(!vm_ops::jump_if_exact_taken(None, false));
    assert!(vm_ops::jump_if_exact_taken(Some(false), false));
    assert!(!vm_ops::jump_if_exact_taken(Some(true), false));
}

/// A dynamic read through a slot whose ring is not a power of two keeps the
/// program-wide cell, so a cell past that ring reads `na`; an unknown slot
/// reads `na` too.
#[test]
fn user_slot_dynamic_reads_na_outside_the_slot() {
    let slots = vec![vec![Value::Int(10), Value::Int(11), Value::Int(12)]];
    // bar 5, mask 7: offset 0 is cell 5, beyond the 3-cell ring.
    assert_eq!(
        vm_ops::user_slot_dynamic(&slots, &Value::Int(0), 10, 5, 7, 0),
        Ok(None)
    );
    // offset 3 is cell 2, inside it.
    assert_eq!(
        vm_ops::user_slot_dynamic(&slots, &Value::Int(3), 10, 5, 7, 0),
        Ok(Some(Value::Int(12)))
    );
    assert_eq!(
        vm_ops::user_slot_dynamic(&slots, &Value::Int(3), 10, 5, 7, 1),
        Ok(None)
    );
    assert_eq!(
        vm_ops::user_slot_dynamic(&slots, &Value::Int(11), 10, 5, 7, 1),
        Err(11)
    );
}

/// A color input scalar becomes a color with no input origin (the caller
/// attaches it); the other scalars keep their value, an int widening only on
/// a float input.
#[test]
fn input_scalar_value_of_each_kind() {
    assert_eq!(
        vm_ops::input_scalar_value(
            InputScalar::Color {
                r: 9,
                g: 8,
                b: 7,
                t: 40.0
            },
            false
        ),
        Value::Color {
            r: 9,
            g: 8,
            b: 7,
            t: 40.0,
            input_origin: None
        }
    );
    assert_eq!(
        vm_ops::input_scalar_value(InputScalar::Int(3), true),
        Value::Float(3.0)
    );
    assert_eq!(
        vm_ops::input_scalar_value(InputScalar::Int(3), false),
        Value::Int(3)
    );
    assert_eq!(
        vm_ops::input_scalar_value(InputScalar::Enum(2), false),
        Value::Int(2)
    );
}

/// An int override fits `int`, `float`, `price` and `time` inputs only; a
/// color fits only a color input; an enum scalar never matches here (enum
/// overrides are checked by name).
#[test]
fn input_scalar_matches_int_color_and_enum() {
    for (kind, fits) in [
        (InputKind::Int, true),
        (InputKind::Float, true),
        (InputKind::Price, true),
        (InputKind::Time, true),
        (InputKind::Bool, false),
        (InputKind::String, false),
        (InputKind::Color, false),
        (InputKind::Source, false),
        (InputKind::Enum, false),
    ] {
        assert_eq!(
            vm_ops::input_scalar_matches(InputScalar::Int(1), kind),
            fits,
            "{kind:?}"
        );
        assert!(
            !vm_ops::input_scalar_matches(InputScalar::Enum(0), kind),
            "{kind:?}"
        );
        let opaque = InputScalar::Color {
            r: 1,
            g: 2,
            b: 3,
            t: 0.0,
        };
        assert_eq!(
            vm_ops::input_scalar_matches(opaque, kind),
            kind == InputKind::Color,
            "{kind:?}"
        );
    }
}

/// While realtime ticks replay but no realtime bar is open, every bar is a
/// committed bar: new and confirmed whatever the tick flags say.
#[test]
fn barstate_without_an_open_realtime_bar_is_committed() {
    let st = BarState {
        realtime_bar: None,
        realtime_active: true,
        has_realtime: true,
        bar_is_new: false,
        bar_is_confirmed: false,
        bars: 4,
    };
    assert_eq!(
        vm_ops::barstate_value(BarstateSeries::Isnew, 3, &st),
        Value::Bool(true)
    );
    assert_eq!(
        vm_ops::barstate_value(BarstateSeries::Isconfirmed, 3, &st),
        Value::Bool(true)
    );
    assert_eq!(
        vm_ops::barstate_value(BarstateSeries::Isrealtime, 3, &st),
        Value::Bool(false)
    );
    // With the realtime bar open, its tick flags decide.
    let open = BarState {
        realtime_bar: Some(3),
        ..st
    };
    assert_eq!(
        vm_ops::barstate_value(BarstateSeries::Isnew, 3, &open),
        Value::Bool(false)
    );
    assert_eq!(
        vm_ops::barstate_value(BarstateSeries::Isconfirmed, 3, &open),
        Value::Bool(false)
    );
}
