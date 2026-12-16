use crate::vm_gc_roots;
use crate::vm_heap_ops::{self, HeapOpError};
use crate::vm_int::{self, IntBinOp};
use crate::vm_offset::{self, DynamicRead};
use crate::vm_window::{self, MeanOut};
use pinewasm_mir::{ElemType, HandleId, Heap, HeapLimitKind, HeapObj, Value};

fn array(heap: &mut Heap, elem_ty: ElemType, items: Vec<Value>) -> HandleId {
    heap.alloc(HeapObj::Array { elem_ty, items })
        .expect("the test heap has room")
}

fn items(heap: &Heap, h: HandleId) -> Vec<Value> {
    match heap.get(h) {
        Some(HeapObj::Array { items, .. }) => items.clone(),
        other => panic!("expected an array, got {other:?}"),
    }
}

fn text(s: &str) -> Value {
    Value::String(s.to_string())
}

/// Every receiver-taking kernel rejects an `na` receiver, a non-collection
/// receiver and a handle that is not a live array, before touching the heap
/// or the string budget.
#[test]
fn array_kernels_reject_bad_receivers_without_side_effects() {
    let mut heap = Heap::with_limits(16, 16);
    let matrix = heap
        .alloc(HeapObj::Matrix {
            elem_ty: ElemType::Float,
            rows: 1,
            cols: 1,
            items: vec![Value::Float(1.0)],
        })
        .expect("room for the matrix");
    let before = heap.clone();
    let cases = [
        (Value::Na, HeapOpError::NaReceiver),
        (Value::Int(3), HeapOpError::NotCollection),
        (text("s"), HeapOpError::NotCollection),
        (Value::Ref(matrix), HeapOpError::NotArray),
        (Value::Ref(HandleId(999)), HeapOpError::NotArray),
    ];
    for (recv, expected) in cases {
        let mut allocated = 7;
        let value = Value::Float(1.0);
        let index = Value::Int(0);
        let results = [
            vm_heap_ops::array_push(&mut heap, &mut allocated, 100, &recv, &value),
            vm_heap_ops::array_unshift(&mut heap, &mut allocated, 100, &recv, &value),
            vm_heap_ops::array_insert(&mut heap, &mut allocated, 100, &recv, &index, &value),
            vm_heap_ops::array_set(&mut heap, &mut allocated, 100, &recv, &index, &value),
        ];
        for result in results {
            assert_eq!(result, Err(expected.clone()), "{recv:?}");
        }
        assert_eq!(allocated, 7, "{recv:?}");
        assert_eq!(heap, before, "{recv:?}");
    }
}

/// `push`/`unshift`/`insert` charge one cell before the string clone. When
/// the clone exceeds the cumulative string budget, the cell is given back:
/// the live element count, the array and the counter are all unchanged.
#[test]
fn growth_past_the_string_budget_refunds_the_cell() {
    let mut heap = Heap::with_limits(16, 16);
    let h = array(&mut heap, ElemType::String, vec![text("a")]);
    let recv = Value::Ref(h);
    let value = text("xyz");
    let live = heap.live_elements();
    let mut allocated = 8;
    assert_eq!(
        vm_heap_ops::array_push(&mut heap, &mut allocated, 10, &recv, &value),
        Err(HeapOpError::StringLimit { attempted: 11 })
    );
    assert_eq!(
        vm_heap_ops::array_unshift(&mut heap, &mut allocated, 10, &recv, &value),
        Err(HeapOpError::StringLimit { attempted: 11 })
    );
    assert_eq!(
        vm_heap_ops::array_insert(&mut heap, &mut allocated, 10, &recv, &Value::Int(1), &value),
        Err(HeapOpError::StringLimit { attempted: 11 })
    );
    assert_eq!(allocated, 8);
    assert_eq!(heap.live_elements(), live);
    assert_eq!(items(&heap, h), vec![text("a")]);

    // Within budget the same calls succeed and charge exactly the clone.
    vm_heap_ops::array_push(&mut heap, &mut allocated, 14, &recv, &value).unwrap();
    assert_eq!(allocated, 11);
    vm_heap_ops::array_insert(
        &mut heap,
        &mut allocated,
        14,
        &recv,
        &Value::Int(1),
        &text("b"),
    )
    .unwrap();
    vm_heap_ops::array_unshift(&mut heap, &mut allocated, 14, &recv, &text("c")).unwrap();
    assert_eq!(allocated, 13);
    assert_eq!(heap.live_elements(), live + 3);
    assert_eq!(
        items(&heap, h),
        vec![text("c"), text("a"), text("b"), text("xyz")]
    );
}

/// `set` charges no cell. A string clone past the budget fails with the
/// attempted total and leaves the target cell as it was.
#[test]
fn set_past_the_string_budget_keeps_the_old_cell() {
    let mut heap = Heap::with_limits(16, 16);
    let h = array(&mut heap, ElemType::String, vec![text("old")]);
    let live = heap.live_elements();
    let mut allocated = 3;
    assert_eq!(
        vm_heap_ops::array_set(
            &mut heap,
            &mut allocated,
            5,
            &Value::Ref(h),
            &Value::Int(-1),
            &text("new"),
        ),
        Err(HeapOpError::StringLimit { attempted: 6 })
    );
    assert_eq!(allocated, 3);
    assert_eq!(heap.live_elements(), live);
    assert_eq!(items(&heap, h), vec![text("old")]);
}

/// The matrix element type comes from the tag; an unknown or non-int tag
/// selects `float`.
#[test]
fn matrix_elem_ty_defaults_to_float_for_an_unknown_tag() {
    assert_eq!(vm_heap_ops::matrix_elem_ty(&Value::Int(1)), ElemType::Int);
    assert_eq!(
        vm_heap_ops::matrix_elem_ty(&Value::Int(3)),
        ElemType::String
    );
    assert_eq!(
        vm_heap_ops::matrix_elem_ty(&Value::Int(-1)),
        ElemType::Float
    );
    assert_eq!(
        vm_heap_ops::matrix_elem_ty(&Value::Int(99)),
        ElemType::Float
    );
    assert_eq!(vm_heap_ops::matrix_elem_ty(&Value::Na), ElemType::Float);

    // `matrix.new` with an unknown tag builds a float matrix (an int initial
    // value widens).
    let mut heap = Heap::with_limits(16, 16);
    let mut allocated = 0;
    let h = vm_heap_ops::matrix_new(
        &mut heap,
        &mut allocated,
        0,
        &Value::Int(1),
        &Value::Int(2),
        &Value::Int(5),
        &Value::Int(99),
    )
    .unwrap();
    assert_eq!(
        heap.get(h),
        Some(&HeapObj::Matrix {
            elem_ty: ElemType::Float,
            rows: 1,
            cols: 2,
            items: vec![Value::Float(5.0); 2],
        })
    );
}

/// `rows * cols` overflowing `usize` is `CountOverflow`, checked before the
/// element coercion and before any heap or string charge.
#[test]
fn matrix_new_count_overflow_precedes_coercion() {
    let mut heap = Heap::with_limits(16, 16);
    let mut allocated = 0;
    let big = Value::Int(i64::MAX);
    assert_eq!(
        vm_heap_ops::matrix_new(
            &mut heap,
            &mut allocated,
            100,
            &big,
            &big,
            &text("not a float"),
            &Value::Int(0),
        ),
        Err(HeapOpError::CountOverflow)
    );
    assert_eq!(allocated, 0);
    assert_eq!(heap.len(), 0);
    assert_eq!(heap.live_elements(), 0);
}

/// The repeated string charge of `matrix.new` fails with the attempted total
/// and leaves the heap empty and the counter unchanged.
#[test]
fn matrix_new_past_the_string_budget_is_atomic() {
    let mut heap = Heap::with_limits(16, 16);
    let mut allocated = 4;
    assert_eq!(
        vm_heap_ops::matrix_new(
            &mut heap,
            &mut allocated,
            9,
            &Value::Int(2),
            &Value::Int(2),
            &text("ab"),
            &Value::Int(3),
        ),
        Err(HeapOpError::StringLimit { attempted: 12 })
    );
    assert_eq!(allocated, 4);
    assert_eq!(heap.len(), 0);
    assert_eq!(heap.live_elements(), 0);
}

/// When the object cap rejects the matrix after the string charge, the
/// charge is given back and the heap is unchanged.
#[test]
fn matrix_new_object_cap_failure_refunds_the_string_charge() {
    let mut heap = Heap::with_limits(16, 1);
    array(&mut heap, ElemType::Float, vec![]);
    let before = heap.clone();
    let mut allocated = 1;
    let result = vm_heap_ops::matrix_new(
        &mut heap,
        &mut allocated,
        100,
        &Value::Int(1),
        &Value::Int(3),
        &text("q"),
        &Value::Int(3),
    );
    assert!(
        matches!(
            result,
            Err(HeapOpError::Heap(ref error))
                if error.kind == HeapLimitKind::Objects && error.limit == 1
        ),
        "{result:?}"
    );
    assert_eq!(allocated, 1);
    assert_eq!(heap, before);
}

/// The root walk visits the slots, then the stack, then the call arguments,
/// then the live drawing handles, keeping only `Ref` values and their order.
#[test]
fn gc_roots_core_walks_every_store_in_order() {
    let r = |n| Value::Ref(HandleId(n));
    let slots = vec![
        vec![r(1), Value::Na, Value::Int(5), r(2)],
        vec![],
        vec![text("s"), r(3)],
    ];
    let stack = vec![Value::Float(1.0), r(4)];
    let call_args = vec![r(5), Value::Bool(true), r(6)];
    let live = vec![vec![HandleId(7)], vec![], vec![HandleId(8), HandleId(9)]];
    assert_eq!(
        vm_gc_roots::gc_roots_core(&slots, &stack, &call_args, &live),
        (1..=9).map(HandleId).collect::<Vec<_>>()
    );
    assert_eq!(
        vm_gc_roots::gc_roots_core(&[], &[], &[], &[]),
        Vec::<HandleId>::new()
    );
}

/// `i64::MIN % -1` is `na`, not `0`, and negating an `na` operand is `na`.
#[test]
fn int_kernels_make_the_overflowing_remainder_and_na_negation_na() {
    assert_eq!(
        vm_int::int_binop(IntBinOp::Rem, Some(i64::MIN), Some(-1)),
        None
    );
    assert_eq!(
        vm_int::int_binop(IntBinOp::Rem, Some(i64::MIN), Some(1)),
        Some(0)
    );
    assert_eq!(
        vm_int::int_binop(IntBinOp::Rem, Some(-7), Some(2)),
        Some(-1)
    );
    assert_eq!(vm_int::int_neg(None), None);
    assert_eq!(vm_int::int_neg(Some(i64::MIN)), None);
    assert_eq!(vm_int::int_neg(Some(-4)), Some(4));
}

/// A missing offset decodes to nothing and reads `na`; a negative one too.
#[test]
fn dynamic_read_of_a_missing_offset_is_na() {
    assert_eq!(vm_offset::decode_offset(None), None);
    assert_eq!(vm_offset::decode_offset(Some(-1)), None);
    assert_eq!(vm_offset::decode_offset(Some(3)), Some(3));
    assert_eq!(vm_offset::dynamic_read(None, 10, 5, 7), DynamicRead::Na);
    assert_eq!(vm_offset::dynamic_read(Some(-2), 10, 5, 7), DynamicRead::Na);
    assert_eq!(
        vm_offset::dynamic_read(Some(11), 10, 5, 7),
        DynamicRead::TooDeep(11)
    );
    assert_eq!(
        vm_offset::dynamic_read(Some(2), 10, 5, 7),
        DynamicRead::Cell(3)
    );
}

fn mean(history: &[Value], bar: usize, length: u32) -> Result<Option<f64>, usize> {
    let mask = history.len() - 1;
    match vm_window::window_mean::<f64, Value>(history, bar, length, mask) {
        MeanOut::Mean(v) => Ok(Some(v)),
        MeanOut::Na => Ok(None),
        MeanOut::Mismatch(index) => Err(index),
    }
}

/// The window mean over VM cells: ints widen, `na` (including a displaced
/// table) makes the mean `na`, and a non-numeric cell reports its ring
/// index. Both the segment before the ring wrap and the one after it stop at
/// the first such cell.
#[test]
fn window_mean_over_values_reports_na_and_the_first_mismatch() {
    // Ring of 4; bar 5 with length 3 covers ring cells 3, 0, 1 (wrapping).
    let ring = |cells: [Value; 4]| cells.to_vec();
    let nums = ring([
        Value::Int(1),
        Value::Float(2.0),
        Value::Int(99),
        Value::Float(6.0),
    ]);
    assert_eq!(mean(&nums, 5, 3), Ok(Some(3.0)));
    // Fewer bars than the length.
    assert_eq!(mean(&nums, 1, 3), Ok(None));

    let displaced = Value::DisplacedTable(std::num::NonZeroU64::new(1).unwrap());
    // `na` in the first (pre-wrap) segment.
    let first_na = ring([Value::Int(1), Value::Int(2), Value::Int(3), Value::Na]);
    assert_eq!(mean(&first_na, 5, 3), Ok(None));
    // `na` in the second segment.
    let second_na = ring([displaced, Value::Int(2), Value::Int(3), Value::Int(4)]);
    assert_eq!(mean(&second_na, 5, 3), Ok(None));
    // A mismatch in the first segment reports its ring index.
    let first_bad = ring([
        Value::Int(1),
        Value::Int(2),
        Value::Int(3),
        Value::Bool(true),
    ]);
    assert_eq!(mean(&first_bad, 5, 3), Err(3));
    // A mismatch in the second segment reports its ring index.
    let second_bad = ring([Value::Int(1), text("x"), Value::Int(3), Value::Int(4)]);
    assert_eq!(mean(&second_bad, 5, 3), Err(1));
    // A mismatch after an `na` is not reached: the earlier `na` wins.
    let na_then_bad = ring([Value::Na, text("x"), Value::Int(3), Value::Int(4)]);
    assert_eq!(mean(&na_then_bad, 5, 3), Ok(None));
}
