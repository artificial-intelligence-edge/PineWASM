//! The heap's object traversals on every shape: value visiting, matrix
//! reference rewriting on restore, collection from a spent root, the
//! rollback graph view of a collected slot, and the object-tag range.

use super::*;

fn float_array(items: Vec<Value>) -> HeapObj {
    HeapObj::Array {
        elem_ty: ElemType::Float,
        items,
    }
}

fn ref_matrix(rows: usize, cols: usize, items: Vec<Value>) -> HeapObj {
    HeapObj::Matrix {
        elem_ty: ElemType::Object(0),
        rows,
        cols,
        items,
    }
}

fn visited(object: &HeapObj) -> Vec<Value> {
    let mut out = Vec::new();
    object.visit_values(&mut |value| out.push(value.clone()));
    out
}

#[test]
fn visit_values_sees_every_value_of_every_shape_in_order() {
    let array = float_array(vec![Value::Float(1.0), Value::Na]);
    assert_eq!(visited(&array), [Value::Float(1.0), Value::Na]);

    let matrix = ref_matrix(2, 1, vec![Value::Ref(HandleId(3)), Value::Ref(HandleId(1))]);
    assert_eq!(
        visited(&matrix),
        [Value::Ref(HandleId(3)), Value::Ref(HandleId(1))]
    );

    // A map key is visited before its value.
    let map = HeapObj::Map {
        key_ty: ElemType::Object(0),
        val_ty: ElemType::Int,
        entries: vec![
            (Value::Ref(HandleId(2)), Value::Int(7)),
            (Value::Ref(HandleId(0)), Value::Int(8)),
        ],
    };
    assert_eq!(
        visited(&map),
        [
            Value::Ref(HandleId(2)),
            Value::Int(7),
            Value::Ref(HandleId(0)),
            Value::Int(8)
        ]
    );

    let object = HeapObj::Object {
        table_identity: None,
        type_id: 4,
        fields: vec![Value::Bool(true), Value::Ref(HandleId(5))],
    };
    assert_eq!(
        visited(&object),
        [Value::Bool(true), Value::Ref(HandleId(5))]
    );

    // `ref_indices` names the references in the same order.
    for (shape, refs) in [
        (&array, vec![]),
        (&matrix, vec![3, 1]),
        (&map, vec![2, 0]),
        (&object, vec![5]),
    ] {
        assert_eq!(shape.ref_indices(), refs, "{}", shape.kind_name());
    }
}

/// A matrix cell that holds a reference is rewritten to the handle its
/// target is restored under, like an array item.
#[test]
fn restore_rewrites_the_references_a_matrix_holds() {
    let mut snapshot = Heap::new();
    let baseline = snapshot
        .alloc(float_array(vec![Value::Float(1.0)]))
        .unwrap();
    let mut current = snapshot.clone();
    // A dead tick-local object takes the first handle past the snapshot.
    let temporary = current.alloc(float_array(vec![Value::Int(777)])).unwrap();
    let leaf = current.alloc(float_array(vec![Value::Float(2.0)])).unwrap();
    let matrix = current
        .alloc(ref_matrix(
            1,
            3,
            vec![Value::Ref(leaf), Value::Na, Value::Ref(baseline)],
        ))
        .unwrap();
    assert_eq!(
        (temporary, leaf, matrix),
        (HandleId(1), HandleId(2), HandleId(3))
    );

    let (restored, remap) = Heap::restore_preserving_roots(&snapshot, &current, &[matrix]).unwrap();

    assert_eq!(remap[&baseline], baseline);
    assert_eq!(remap[&leaf], HandleId(1));
    assert_eq!(remap[&matrix], HandleId(2));
    assert_eq!(restored.arena_len(), 3);
    assert_eq!(restored.live_elements(), 1 + 1 + 3);
    let Some(HeapObj::Matrix {
        rows, cols, items, ..
    }) = restored.get(HandleId(2))
    else {
        panic!("the matrix is restored under the compacted handle")
    };
    assert_eq!((*rows, *cols), (1, 3));
    assert_eq!(
        items,
        &[Value::Ref(HandleId(1)), Value::Na, Value::Ref(baseline)]
    );
    assert_eq!(
        restored.get(HandleId(1)),
        Some(&float_array(vec![Value::Float(2.0)]))
    );
}

/// A root that names an already-collected slot marks nothing and keeps
/// nothing alive.
#[test]
fn collect_from_a_collected_root_frees_only_the_unreachable() {
    let mut heap = Heap::new();
    let spent = heap.alloc(float_array(vec![Value::Float(1.0)])).unwrap();
    let keep = heap.alloc(float_array(vec![Value::Float(2.0); 2])).unwrap();
    let other = heap.alloc(float_array(vec![Value::Float(3.0); 3])).unwrap();
    assert_eq!(heap.collect(&[keep, other]), 1);
    assert!(heap.get(spent).is_none());

    assert_eq!(heap.collect(&[spent, keep]), 1);
    assert!(heap.get(keep).is_some());
    assert!(heap.get(other).is_none());
    assert_eq!(heap.live_elements(), 2);
    assert_eq!(heap.len(), 1);
    // Only the spent root is left, and it keeps nothing alive: `keep` is
    // freed too.
    assert_eq!(heap.collect(&[spent]), 1);
    assert!(heap.is_empty());

    // A spent root reaches nothing, not even an object that holds references.
    let holder = heap.alloc(ref_matrix(1, 1, vec![Value::Na])).unwrap();
    let held = heap.alloc(float_array(vec![Value::Float(4.0)])).unwrap();
    if let Some(HeapObj::Matrix { items, .. }) = heap.get_mut(holder) {
        items[0] = Value::Ref(held);
    }
    assert_eq!(heap.children(holder.index()), Some(vec![held.index()]));
    assert_eq!(heap.collect(&[spent]), 2);
    assert!(heap.get(holder).is_none());
    assert!(heap.get(held).is_none());
    assert!(heap.is_empty());
}

/// The rollback kernels see a collected slot as having no children, the
/// same as an index past the arena.
#[test]
fn the_rollback_graph_has_no_children_for_a_collected_slot() {
    let mut heap = Heap::new();
    let leaf = heap.alloc(float_array(vec![])).unwrap();
    let dropped = heap
        .alloc(ref_matrix(1, 1, vec![Value::Ref(leaf)]))
        .unwrap();
    let parent = heap
        .alloc(ref_matrix(1, 2, vec![Value::Ref(leaf), Value::Ref(leaf)]))
        .unwrap();
    assert_eq!(heap.children(dropped.index()), Some(vec![leaf.index()]));
    assert_eq!(heap.collect(&[parent]), 1);

    assert_eq!(heap.slot_count(), 3);
    assert!(!heap.is_live(dropped.index()));
    assert_eq!(heap.children(dropped.index()), None);
    assert_eq!(
        heap.children(parent.index()),
        Some(vec![leaf.index(), leaf.index()])
    );
    assert_eq!(heap.children(3), None);
    assert_eq!(
        heap_rollback::reachable_handles(&heap, &[dropped.index()]),
        Err(dropped.index())
    );
}

/// An object tag decodes to its type id for every id a `u32` holds, and is
/// out of range one past it, so `from_tag` never wraps an id.
#[test]
fn object_tags_decode_exactly_the_u32_type_ids() {
    for id in [0, 1, 12_345, u32::MAX] {
        let tag = ElemType::Object(id).to_tag();
        assert_eq!(tag, 1000 + i64::from(id));
        assert_eq!(ElemType::from_tag(tag), Some(ElemType::Object(id)));
    }
    let past = 1000 + i64::from(u32::MAX) + 1;
    assert_eq!(ElemType::from_tag(past), None);
    assert_eq!(ElemType::from_tag(i64::MAX), None);
    for tag in [5, 999, -1, i64::MIN] {
        assert_eq!(ElemType::from_tag(tag), None, "{tag}");
    }
}
