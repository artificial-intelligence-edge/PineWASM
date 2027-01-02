//! A `varip` reference keeps its identity. Only the marked fields of a
//! user-defined object keep their contents. Built-in objects and collections
//! continue to use the normal transitive heap rollback.

use super::{CsilProgram, HandleId, Heap, HeapObj, HeapRestoreError, StateSnapshot, Value, Vm};
use pinewasm_mir::heap::{restore_varip_heap, varip_root_cells};
use std::collections::{BTreeMap, HashSet};

type RootCell = (usize, usize, HandleId);

/// Existing UDTs have their field values in the snapshot. For a new UDT
/// surviving via a persistent reference, restore ordinary fields to their
/// construction values. Move the first overwritten value into the log at
/// most once per field until the next rollback.
pub(super) struct FieldUndo {
    frontier: usize,
    initial: BTreeMap<(HandleId, usize), Value>,
}

impl FieldUndo {
    pub(super) fn record(
        &mut self,
        program: &CsilProgram,
        handle: HandleId,
        type_id: u32,
        index: usize,
        previous: Value,
    ) {
        if handle.index() < self.frontier {
            return;
        }
        if let Some(ty) = program.object_types.get(type_id as usize) {
            if ty.is_user_defined() && !ty.varip_fields.get(index).copied().unwrap_or(false) {
                self.initial.entry((handle, index)).or_insert(previous);
            }
        }
    }
}

impl Vm {
    /// Add to `roots`, which are those of [`Vm::gc_roots`], what a rollback to
    /// `snapshot` reads from this heap: the owners of marked fields at the start
    /// of the bar, and the construction values of the objects that it can keep.
    pub(super) fn push_rollback_roots(&self, snapshot: &StateSnapshot, roots: &mut Vec<HandleId>) {
        roots.extend(&snapshot.field_roots);
        let Some(undo) = self
            .field_undo
            .as_ref()
            .filter(|undo| !undo.initial.is_empty())
        else {
            return;
        };
        // An object that nothing keeps has no use for its construction values.
        // One such value can lead to another object that has its own.
        let mut pending = roots.clone();
        let mut visited = HashSet::new();
        while let Some(owner) = pending.pop() {
            let Some(obj) = self.heap.get(owner).filter(|_| visited.insert(owner)) else {
                continue;
            };
            obj.visit_values(&mut |value| {
                if let Some(child) = value.as_ref() {
                    pending.push(child);
                }
            });
            for (_, value) in undo.initial.range((owner, 0)..=(owner, usize::MAX)) {
                if let Some(child) = value.as_ref() {
                    roots.push(child);
                    pending.push(child);
                }
            }
        }
    }

    /// A field can persist even when its owner is stored in an ordinary
    /// variable or collection. Capture those owners at bar start. Unreachable
    /// garbage in the arena must not introduce additional persistent roots.
    pub(super) fn snapshot_fields(&mut self) -> Vec<HandleId> {
        let marked = self
            .program
            .object_types
            .iter()
            .any(|ty| !ty.varip_fields.is_empty());
        // Replaying an older artifact must retain the old transitive
        // rollback semantics, even for a varip slot reaching a user object.
        let needs_undo = pinewasm_csil::rolls_back_fields(&self.program);
        self.field_undo = needs_undo.then(|| FieldUndo {
            frontier: self.heap.arena_len(),
            initial: BTreeMap::new(),
        });
        if !marked {
            return Vec::new();
        }
        let mut roots = Vec::new();
        let mut pending = self.gc_roots();
        let mut visited = HashSet::new();
        while let Some(h) = pending.pop() {
            if !visited.insert(h) {
                continue;
            }
            let Some(obj) = self.heap.get(h) else {
                continue;
            };
            if let HeapObj::Object { type_id, .. } = obj {
                if self
                    .program
                    .object_types
                    .get(*type_id as usize)
                    .is_some_and(|ty| !ty.varip_fields.is_empty())
                {
                    roots.push(h);
                }
            }
            obj.visit_values(&mut |v| {
                if let Some(child) = v.as_ref() {
                    pending.push(child);
                }
            });
        }
        roots
    }

    pub(super) fn restore_field_heap(
        &mut self,
        snapshot: &StateSnapshot,
    ) -> Result<(Heap, Vec<RootCell>), HeapRestoreError> {
        let base = &snapshot.base.heap;
        let mask = super::vm_rollback::varip_mask(&self.program.series_slots);
        let Some(undo) = &mut self.field_undo else {
            return restore_varip_heap(base, &self.heap, &mask, &self.user_slots);
        };
        let mut cells = varip_root_cells(&mask, &self.user_slots);
        let mut roots = snapshot.field_roots.clone();
        roots.extend(cells.iter().map(|cell| cell.2));
        // Project ordinary fields before tracing. In particular a reference
        // that rolls back must not retain a discarded edge or its mutations.
        // Undo the projection before propagating even a failed restore.
        let hidden = project(&mut self.heap, base, &self.program, undo, &roots);
        let mut merged = Heap::restore_preserving_roots(base, &self.heap, &roots);
        for change in hidden {
            if let Some(HeapObj::Object { fields, .. }) = self.heap.get_mut(change.owner) {
                fields[change.index] = change.current;
            }
            // References into the bar-start heap denote the original object.
            // Restore their stable IDs without treating them as persistent
            // edges. An independently rooted alias still sees the same object.
            if let (Some(original), Ok((restored, remap))) = (change.original, &mut merged) {
                if let Some(&owner) = remap.get(&change.owner) {
                    if let Some(HeapObj::Object { fields, .. }) = restored.get_mut(owner) {
                        fields[change.index] = original;
                    }
                }
            }
        }
        let (restored, remap) = merged?;
        for (_, _, handle) in &mut cells {
            *handle = *remap
                .get(handle)
                .ok_or(HeapRestoreError::DanglingReference(*handle))?;
        }
        undo.initial.clear();
        Ok((restored, cells))
    }
}

struct HiddenField {
    owner: HandleId,
    index: usize,
    current: Value,
    /// A reference into the bar-start heap, with its access mode.
    original: Option<Value>,
}

/// Walk only retained objects. Cycles and aliases must project each field
/// exactly once. The heap kernel still performs validation, rebasing and
/// resource accounting, including for newly allocated reference targets.
fn project(
    heap: &mut Heap,
    base: &Heap,
    program: &CsilProgram,
    undo: &FieldUndo,
    roots: &[HandleId],
) -> Vec<HiddenField> {
    let mut pending = roots.to_vec();
    let mut visited = HashSet::new();
    let mut hidden = Vec::new();
    while let Some(owner) = pending.pop() {
        if !visited.insert(owner) {
            continue;
        }
        let Some(obj) = heap.get(owner) else { continue };
        let mut follow = |value: &Value| {
            if let Some(child) = value.as_ref() {
                pending.push(child);
            }
        };
        let ty = match obj {
            HeapObj::Object { type_id, .. } => program.object_types.get(*type_id as usize),
            _ => None,
        };
        let Some(ty) = ty.filter(|ty| ty.is_user_defined()) else {
            obj.visit_values(&mut follow);
            continue;
        };
        let Some(HeapObj::Object { fields, .. }) = heap.get_mut(owner) else {
            continue;
        };
        for (index, value) in fields.iter_mut().enumerate() {
            if !ty.varip_fields.get(index).copied().unwrap_or(false) {
                let original = match base.get(owner) {
                    Some(HeapObj::Object { fields, .. }) => fields.get(index),
                    _ => undo.initial.get(&(owner, index)),
                };
                let (replacement, original) = match original.unwrap_or(value) {
                    first
                        if first.as_ref().is_some_and(|old| {
                            old.index() < undo.frontier && base.get(old).is_some()
                        }) =>
                    {
                        (Value::Na, Some(first.clone()))
                    }
                    _ if original.is_none() => {
                        follow(value);
                        continue;
                    }
                    first => (first.clone(), None),
                };
                hidden.push(HiddenField {
                    owner,
                    index,
                    current: std::mem::replace(value, replacement),
                    original,
                });
            }
            follow(value);
        }
    }
    hidden
}

#[cfg(test)]
mod tests {
    use crate::{
        tests::{compile, data_from_close},
        HeapObj, RunOptions, RuntimeErrorKind, Value, Vm,
    };

    #[test]
    fn rollback_budget_and_dangling_errors_leave_the_live_projection_intact() {
        let program = compile("indicator(\"Fields\")\ntype Pair\n    int count\n    varip array<int> refs\nvar p = Pair.new()\nplot(p.count)\n");
        let type_id = u32::try_from(
            program
                .object_types
                .iter()
                .position(|ty| ty.name == "Pair")
                .unwrap(),
        )
        .unwrap();
        let opts = RunOptions {
            max_collection_elements: 4,
            ..RunOptions::default()
        };
        let mut vm = Vm::new(&program, &data_from_close(&[1.0]), &opts).unwrap();
        let array = |n| HeapObj::Array {
            elem_ty: crate::ElemType::Int,
            items: vec![Value::Int(1); n],
        };
        let other = vm.heap.alloc(array(2)).unwrap();
        let owner = vm
            .heap
            .alloc(HeapObj::Object {
                type_id,
                fields: vec![Value::Int(0), Value::Na],
                table_identity: None,
            })
            .unwrap();
        vm.stack.push(Value::Ref(owner));
        let snap = vm.snapshot(0);
        assert_eq!(snap.field_roots, [owner]);
        let Some(HeapObj::Array { items, .. }) = vm.heap.get_mut(other) else {
            panic!()
        };
        items.pop();
        vm.heap.release(1);
        let retained = vm.heap.alloc(array(1)).unwrap();
        for (reference, expected) in [
            (retained, RuntimeErrorKind::CollectionLimitExceeded),
            (crate::HandleId(u32::MAX), RuntimeErrorKind::InvalidProgram),
        ] {
            let Some(HeapObj::Object { fields, .. }) = vm.heap.get_mut(owner) else {
                panic!()
            };
            fields[0] = Value::Int(77);
            fields[1] = Value::Ref(reference);
            let error = vm.restore(0, &snap).unwrap_err();
            assert_eq!(error.kind, expected);
            let Some(HeapObj::Object { fields, .. }) = vm.heap.get(owner) else {
                panic!()
            };
            assert!(matches!(fields[0], Value::Int(77)));
            assert!(matches!(fields[1], Value::Ref(id) if id == reference));
            assert_eq!(vm.heap.live_elements(), 4);
        }
    }
}
