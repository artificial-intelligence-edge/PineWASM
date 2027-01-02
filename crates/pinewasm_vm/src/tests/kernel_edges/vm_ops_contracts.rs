//! Absolute contracts of the logic, offset, input, integer, array-growth and
//! GC-root kernels, and the interpreter paths that reach them, that no other
//! test states exactly: the Kleene truth tables over `na`, the `u64` edge of
//! a float history offset, mismatch-before-budget precedence of array growth,
//! the past-the-end read of a short external lane, and the table-cell root
//! walk with unset attributes.

use super::super::{compile, data_from_close, floats, run, RunOptions};
use crate::vm_gc_roots;
use crate::vm_heap_ops::{self, HeapOpError};
use crate::vm_int::{self, IntBinOp};
use crate::vm_ops::{self, InputScalar, IntArithOp};
use crate::TableCell;
use pinewasm_hir::{ExternalSourceRef, InputValue};
use pinewasm_mir::{ElemType, HandleId, Heap, HeapLimitError, HeapLimitKind, HeapObj, Value};

const TRI: [Option<bool>; 3] = [None, Some(false), Some(true)];

fn text(s: &str) -> Value {
    Value::String(s.to_string())
}

fn items(heap: &Heap, h: HandleId) -> Vec<Value> {
    match heap.get(h) {
        Some(HeapObj::Array { items, .. }) => items.clone(),
        other => panic!("expected an array, got {other:?}"),
    }
}

/// `and`/`or`/`not` follow Kleene's three-valued logic: a `false` operand
/// decides `and`, a `true` one decides `or`, and otherwise any `na` operand
/// makes the result `na`.
#[test]
fn bool_kernels_follow_the_kleene_truth_tables() {
    let na = Value::Na;
    let f = Value::Bool(false);
    let t = Value::Bool(true);
    // Rows and columns in TRI order: na, false, true.
    let and_table = [
        [na.clone(), f.clone(), na.clone()],
        [f.clone(), f.clone(), f.clone()],
        [na.clone(), f.clone(), t.clone()],
    ];
    let or_table = [
        [na.clone(), na.clone(), t.clone()],
        [na.clone(), f.clone(), t.clone()],
        [t.clone(), t.clone(), t.clone()],
    ];
    for (i, lhs) in TRI.into_iter().enumerate() {
        for (j, rhs) in TRI.into_iter().enumerate() {
            assert_eq!(
                vm_ops::bool_and(lhs, rhs),
                and_table[i][j],
                "{lhs:?} and {rhs:?}"
            );
            assert_eq!(
                vm_ops::bool_or(lhs, rhs),
                or_table[i][j],
                "{lhs:?} or {rhs:?}"
            );
        }
    }
    assert_eq!(vm_ops::bool_not(None), na);
    assert_eq!(vm_ops::bool_not(Some(false)), t);
    assert_eq!(vm_ops::bool_not(Some(true)), f);
}

/// `Select` and `JumpIfFalse` treat an `na` condition as false: the else
/// value is selected and the jump past the then-branch is taken.
/// `JumpIfExact` jumps only on the exact tested value, never on `na`.
#[test]
fn select_and_jumps_treat_an_na_condition_as_false() {
    assert_eq!(vm_ops::select_value(None, "then", "else"), "else");
    assert_eq!(vm_ops::select_value(Some(false), "then", "else"), "else");
    assert_eq!(vm_ops::select_value(Some(true), "then", "else"), "then");

    assert!(vm_ops::jump_if_false_taken(None));
    assert!(vm_ops::jump_if_false_taken(Some(false)));
    assert!(!vm_ops::jump_if_false_taken(Some(true)));

    for (cond, on, taken) in [
        (None, false, false),
        (None, true, false),
        (Some(false), false, true),
        (Some(false), true, false),
        (Some(true), false, false),
        (Some(true), true, true),
    ] {
        assert_eq!(
            vm_ops::jump_if_exact_taken(cond, on),
            taken,
            "{cond:?} on {on}"
        );
    }
}

/// A float offset is an offset only below `2^64` (`u64::MAX as f64`), so
/// the largest float under it converts exactly and `2^64` itself is `na`.
#[test]
fn a_float_history_offset_stops_below_two_to_the_64() {
    let two_pow_64 = 18_446_744_073_709_551_616.0_f64;
    let below = 18_446_744_073_709_549_568.0_f64; // 2^64 - 2^11
    assert_eq!(vm_ops::history_offset(&Value::Float(two_pow_64)), None);
    assert_eq!(
        vm_ops::history_offset(&Value::Float(below)),
        Some(18_446_744_073_709_549_568)
    );
    assert_eq!(
        vm_ops::history_offset(&Value::Float(1e19)),
        Some(10_000_000_000_000_000_000)
    );
    // Below the edge a float rounds down; a negative result, a
    // non-finite float, a negative int and a non-number are `na`.
    for (v, expected) in [
        (Value::Float(0.0), Some(0)),
        (Value::Float(-0.0), Some(0)),
        (Value::Float(-0.5), None),
        (Value::Float(-f64::MIN_POSITIVE), None),
        (Value::Float(2.9), Some(2)),
        (Value::Float(-1.0), None),
        (Value::Float(f64::NAN), None),
        (Value::Float(f64::INFINITY), None),
        (Value::Int(0), Some(0)),
        (Value::Int(i64::MAX), Some(9_223_372_036_854_775_807)),
        (Value::Int(-1), None),
        (Value::Na, None),
        (Value::Bool(true), None),
    ] {
        assert_eq!(vm_ops::history_offset(&v), expected, "{v:?}");
    }
    // An offset one past the `u32` range is too deep for any limit, rather
    // than truncating to 0.
    assert_eq!(
        vm_ops::dynamic_offset_limit(u64::from(u32::MAX) + 1, u32::MAX),
        None
    );
    assert_eq!(
        vm_ops::dynamic_offset_limit(u64::from(u32::MAX), u32::MAX),
        Some(u32::MAX)
    );
}

/// A float input is normalized (a non-finite one is `na`) and a bool input
/// keeps its value, whatever the input's kind.
#[test]
fn input_scalar_value_normalizes_floats_and_keeps_bools() {
    for float_kind in [false, true] {
        assert_eq!(
            vm_ops::input_scalar_value(InputScalar::Float(f64::NAN), float_kind),
            Value::Na
        );
        assert_eq!(
            vm_ops::input_scalar_value(InputScalar::Float(f64::INFINITY), float_kind),
            Value::Na
        );
        assert_eq!(
            vm_ops::input_scalar_value(InputScalar::Float(1.5), float_kind),
            Value::Float(1.5)
        );
        assert_eq!(
            vm_ops::input_scalar_value(InputScalar::Bool(true), float_kind),
            Value::Bool(true)
        );
        assert_eq!(
            vm_ops::input_scalar_value(InputScalar::Bool(false), float_kind),
            Value::Bool(false)
        );
    }
}

/// `i64::MIN / -1` overflows, so integer division gives `na` in both the
/// `IntDiv` kernel and Pine's int division.
#[test]
fn the_overflowing_integer_division_is_na() {
    assert_eq!(
        vm_int::int_binop(IntBinOp::Div, Some(i64::MIN), Some(-1)),
        None
    );
    assert_eq!(
        vm_int::int_binop(IntBinOp::Div, Some(i64::MIN), Some(1)),
        Some(i64::MIN)
    );
    assert_eq!(
        vm_ops::int_arith(IntArithOp::PineDiv, &Value::Int(i64::MIN), &Value::Int(-1)),
        Ok(Value::Na)
    );
}

/// `push`/`unshift`/`insert`/`set` coerce the element before charging the
/// heap or the string budget, so a mismatching value reports `ElemMismatch`
/// even when the array is at the element cap or the string budget is spent,
/// and the failure changes neither the heap nor the counter.
#[test]
fn an_element_mismatch_wins_over_a_spent_budget_without_side_effects() {
    // Two live elements under a cap of two: no room for another cell.
    let mut heap = Heap::with_limits(2, 16);
    let h = heap
        .alloc(HeapObj::Array {
            elem_ty: ElemType::Float,
            items: vec![Value::Float(1.0), Value::Float(2.0)],
        })
        .expect("room for the array");
    assert_eq!(heap.live_elements(), 2);
    let recv = Value::Ref(h);
    let before = heap.clone();
    // `allocated == max_string`: a one-byte clone would also be refused.
    let max_string = 10;
    let mismatch = text("x");
    let mut allocated = max_string;
    let results = [
        vm_heap_ops::array_push(&mut heap, &mut allocated, max_string, &recv, &mismatch),
        vm_heap_ops::array_unshift(&mut heap, &mut allocated, max_string, &recv, &mismatch),
        vm_heap_ops::array_insert(
            &mut heap,
            &mut allocated,
            max_string,
            &recv,
            &Value::Int(1),
            &mismatch,
        ),
        vm_heap_ops::array_set(
            &mut heap,
            &mut allocated,
            max_string,
            &recv,
            &Value::Int(0),
            &mismatch,
        ),
    ];
    for result in results {
        assert_eq!(result, Err(HeapOpError::ElemMismatch(ElemType::Float)));
    }
    assert_eq!(allocated, max_string);
    assert_eq!(heap, before);

    // A conforming value at the cap fails on the cell charge instead, again
    // atomically; `set` charges no cell and succeeds.
    let mut allocated = 0;
    assert_eq!(
        vm_heap_ops::array_push(&mut heap, &mut allocated, max_string, &recv, &Value::Int(3)),
        Err(HeapOpError::Heap(HeapLimitError {
            kind: HeapLimitKind::Elements,
            limit: 2,
            attempted: 1,
        }))
    );
    assert_eq!(heap, before);
    vm_heap_ops::array_set(
        &mut heap,
        &mut allocated,
        max_string,
        &recv,
        &Value::Int(-1),
        &Value::Int(3),
    )
    .unwrap();
    assert_eq!(items(&heap, h), vec![Value::Float(1.0), Value::Float(3.0)]);
    assert_eq!(heap.live_elements(), 2);
    assert_eq!(allocated, 0);
}

/// A string clone over the budget fails after the cell charge, so the cell
/// is given back: the heap, its element count and the counter are unchanged.
/// A clone that exactly fills the budget succeeds and charges both.
#[test]
fn a_string_budget_failure_gives_the_cell_back() {
    let mut heap = Heap::with_limits(8, 16);
    let h = heap
        .alloc(HeapObj::Array {
            elem_ty: ElemType::String,
            items: vec![text("a")],
        })
        .expect("room for the array");
    let recv = Value::Ref(h);
    let before = heap.clone();
    let max_string = 5;
    let mut allocated = 4;
    // Two bytes on top of four: the attempted total is 6 > 5.
    let two = text("xy");
    let over = Err(HeapOpError::StringLimit { attempted: 6 });
    assert_eq!(
        vm_heap_ops::array_push(&mut heap, &mut allocated, max_string, &recv, &two),
        over
    );
    assert_eq!(
        vm_heap_ops::array_unshift(&mut heap, &mut allocated, max_string, &recv, &two),
        over
    );
    for index in [1, -1] {
        assert_eq!(
            vm_heap_ops::array_insert(
                &mut heap,
                &mut allocated,
                max_string,
                &recv,
                &Value::Int(index),
                &two
            ),
            over
        );
    }
    assert_eq!(
        vm_heap_ops::array_set(
            &mut heap,
            &mut allocated,
            max_string,
            &recv,
            &Value::Int(0),
            &two
        ),
        over
    );
    assert_eq!(heap.live_elements(), 1);
    assert_eq!(allocated, 4);
    assert_eq!(heap, before);

    // One byte reaches the budget exactly.
    vm_heap_ops::array_push(&mut heap, &mut allocated, max_string, &recv, &text("x")).unwrap();
    assert_eq!(items(&heap, h), vec![text("a"), text("x")]);
    assert_eq!(heap.live_elements(), 2);
    assert_eq!(allocated, 5);
}

/// `insert` at `len` appends, `unshift` prepends, and `set` at `-len` writes
/// the first element.
#[test]
fn insert_at_len_appends_and_set_at_minus_len_writes_the_first_element() {
    let mut heap = Heap::with_limits(16, 16);
    let h = heap
        .alloc(HeapObj::Array {
            elem_ty: ElemType::Float,
            items: vec![Value::Float(1.0), Value::Float(2.0)],
        })
        .expect("room for the array");
    let recv = Value::Ref(h);
    let mut allocated = 0;
    vm_heap_ops::array_insert(
        &mut heap,
        &mut allocated,
        0,
        &recv,
        &Value::Int(2),
        &Value::Float(3.0),
    )
    .unwrap();
    vm_heap_ops::array_unshift(&mut heap, &mut allocated, 0, &recv, &Value::Int(0)).unwrap();
    vm_heap_ops::array_insert(
        &mut heap,
        &mut allocated,
        0,
        &recv,
        &Value::Int(1),
        &Value::Float(0.5),
    )
    .unwrap();
    vm_heap_ops::array_set(
        &mut heap,
        &mut allocated,
        0,
        &recv,
        &Value::Int(-5),
        &Value::Float(-1.0),
    )
    .unwrap();
    assert_eq!(
        items(&heap, h),
        vec![
            Value::Float(-1.0),
            Value::Float(0.5),
            Value::Float(1.0),
            Value::Float(2.0),
            Value::Float(3.0),
        ]
    );
    assert_eq!(heap.live_elements(), 5);
    assert_eq!(allocated, 0);
}

/// `insert` accepts `[-len, len]` and `set` accepts `[-len, len)`; an index
/// outside, or an `na` index, fails before any charge or write.
#[test]
fn bad_insert_and_set_indices_fail_without_side_effects() {
    let mut heap = Heap::with_limits(16, 16);
    let h = heap
        .alloc(HeapObj::Array {
            elem_ty: ElemType::Int,
            items: vec![Value::Int(1), Value::Int(2)],
        })
        .expect("room for the array");
    let recv = Value::Ref(h);
    let before = heap.clone();
    let mut allocated = 4;
    let value = Value::Int(9);
    for index in [3, -3, i64::MIN, -(1_i64 << 32) - 1, i64::MAX] {
        assert_eq!(
            vm_heap_ops::array_insert(
                &mut heap,
                &mut allocated,
                100,
                &recv,
                &Value::Int(index),
                &value
            ),
            Err(HeapOpError::OutOfBounds { index, len: 2 })
        );
        assert_eq!(heap, before);
        assert_eq!(allocated, 4);
    }
    assert_eq!(
        vm_heap_ops::array_insert(&mut heap, &mut allocated, 100, &recv, &Value::Na, &value),
        Err(HeapOpError::IndexNa)
    );
    assert_eq!(
        vm_heap_ops::array_set(
            &mut heap,
            &mut allocated,
            100,
            &recv,
            &Value::Int(-3),
            &value
        ),
        Err(HeapOpError::OutOfBounds { index: -3, len: 2 })
    );
    assert_eq!(
        vm_heap_ops::array_set(
            &mut heap,
            &mut allocated,
            100,
            &recv,
            &Value::Int(2),
            &value
        ),
        Err(HeapOpError::OutOfBounds { index: 2, len: 2 })
    );
    assert_eq!(
        vm_heap_ops::array_set(&mut heap, &mut allocated, 100, &recv, &Value::Na, &value),
        Err(HeapOpError::IndexNa)
    );
    assert_eq!(allocated, 4);
    assert_eq!(heap, before);
}

/// The table-cell root walk pushes each `Ref` attribute in field order and
/// skips an unset attribute or a scalar one.
#[test]
fn cell_roots_skip_unset_and_scalar_attributes() {
    let r = |n| Some(Value::Ref(HandleId(n)));
    let mut roots = vec![HandleId(99)];
    vm_gc_roots::push_cell_roots(&mut roots, &TableCell::default());
    assert_eq!(roots, vec![HandleId(99)]);

    let mixed = TableCell {
        text: r(3),
        height: Some(Value::Int(5)),
        text_color: r(1),
        bgcolor: Some(Value::Na),
        tooltip: r(2),
        text_formatting: Some(text("bold")),
        ..TableCell::default()
    };
    let mut roots = Vec::new();
    vm_gc_roots::push_cell_roots(&mut roots, &mixed);
    assert_eq!(roots, vec![HandleId(3), HandleId(1), HandleId(2)]);

    let every = TableCell {
        text: r(1),
        width: r(2),
        height: r(3),
        text_color: r(4),
        text_halign: r(5),
        text_valign: r(6),
        text_size: r(7),
        bgcolor: r(8),
        tooltip: r(9),
        text_font_family: r(10),
        text_formatting: r(11),
        merged: true,
        merge: Some([0, 0, 1, 1]),
    };
    let mut roots = Vec::new();
    vm_gc_roots::push_cell_roots(&mut roots, &every);
    assert_eq!(roots, (1..=11).map(HandleId).collect::<Vec<_>>());
}

/// A collection after a run with a table cell that sets only its text (every
/// other attribute unset) keeps the table, its cells, a `var` array and an
/// array referenced from a cell attribute, and frees an unreachable per-bar
/// temporary.
#[test]
fn a_collection_keeps_a_table_with_unset_cell_attributes() {
    let source = "indicator(\"G\")\n\
                  var table t = table.new(position.top_left, 2, 1)\n\
                  var keep = array.new_float(7, 1.5)\n\
                  tmp = array.new_float(3, 0.0)\n\
                  if barstate.isfirst\n\
                  \x20   table.cell(t, 0, 0, \"a\")\n\
                  \x20   table.cell_set_text(t, 1, 0, \"b\")\n\
                  plot(array.size(keep) + array.size(tmp))\n";
    let program = compile(source);
    let data = data_from_close(&[1.0, 2.0, 3.0]);
    let mut vm = crate::Vm::new(&program, &data, &RunOptions::default()).unwrap();
    let (_, errors) = vm.run_history();
    assert!(errors.is_empty(), "errors: {errors:?}");

    let arrays_of_len = |vm: &crate::Vm, len: usize| -> Vec<HandleId> {
        (0..vm.heap.arena_len())
            .map(|index| HandleId(index as u32))
            .filter(|&handle| {
                matches!(vm.heap.get(handle),
                    Some(HeapObj::Array { items, .. }) if items.len() == len)
            })
            .collect()
    };
    let keep = arrays_of_len(&vm, 7);
    assert_eq!(keep.len(), 1);
    let temps = arrays_of_len(&vm, 3);
    assert_eq!(temps.len(), 3, "one temporary per bar before collection");
    assert_eq!(vm.drawings.table_cells.len(), 1);
    let (&table, grid) = vm.drawings.table_cells.iter().next().expect("one table");
    assert_eq!(grid.cells.len(), 2);
    assert_eq!(grid.cells[&(0, 0)].text, Some(text("a")));
    // `cell_set_text` on an untouched cell sets `text` and nothing else.
    assert_eq!(
        grid.cells[&(1, 0)],
        TableCell {
            text: Some(text("b")),
            ..TableCell::default()
        }
    );

    let roots = vm.gc_roots();
    assert!(roots.contains(&HandleId(table)));
    assert!(roots.contains(&keep[0]));
    assert!(
        !roots.contains(&temps[0]),
        "bar 0's temporary is unreachable"
    );
    // No script can store a `Ref` in a cell today, but the walk keeps one
    // alive if it is there: hang bar 1's temporary on cell (1, 0).
    vm.drawings
        .table_cells
        .get_mut(&table)
        .expect("the table's grid")
        .cells
        .get_mut(&(1, 0))
        .expect("cell (1, 0)")
        .tooltip = Some(Value::Ref(temps[1]));
    assert!(vm.gc_roots().contains(&temps[1]));
    vm.gc_due = crate::GcThresholds {
        arena: 0,
        elements: 0,
        objects: 0,
    };
    vm.maybe_collect_heap();
    assert!(vm.heap.get(temps[0]).is_none());
    assert_eq!(items(&vm.heap, temps[1]), vec![Value::Float(0.0); 3]);
    assert_eq!(items(&vm.heap, keep[0]), vec![Value::Float(1.5); 7]);
    assert!(vm.heap.get(HandleId(table)).is_some());
    assert_eq!(vm.drawings.table_cells[&table].cells.len(), 2);
}

/// A lane shorter than the feed reads its samples, then `na` past its end,
/// without a runtime error.
#[test]
fn a_short_external_lane_reads_na_past_its_end() {
    let program = compile("indicator(\"I\")\nsrc = input.source(close)\nplot(src)\n");
    let source = ExternalSourceRef {
        script_id: "upstream".to_string(),
        plot_slot: 1,
        plot_label: "Signal".to_string(),
    };
    let mut options = RunOptions::default();
    options
        .inputs
        .insert(0, InputValue::ExternalSource(source.clone()));
    options.external_sources.insert(
        0,
        crate::ExternalSourceLane {
            source,
            values: vec![Some(7.0), Some(8.0)],
        },
    );
    let outcome = run(&program, &data_from_close(&[1.0, 2.0, 3.0]), &options);
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(
        floats(&outcome.plots[0].values),
        vec![Some(7.0), Some(8.0), None]
    );
}
