//! Present-reference visits with immutable context and explicit caller state.
use crate::CsilProgram;

pub(super) trait Reference<S> {
    fn observe(&self, state: &mut S, index: usize);
}

pub(super) fn references<C: Reference<S>, S>(program: &CsilProgram, context: &C, state: &mut S) {
    let mut index = 0;
    while index < program.functions.len() {
        if program.functions[index].budget_reference.is_some() {
            context.observe(state, index);
        }
        index += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn program() -> CsilProgram {
        let parsed =
            pinewasm_parse::parse("//@version=6\nindicator(\"budget state\")\nplot(close)");
        assert!(!pinewasm_span::has_errors(&parsed.diagnostics));
        let analysis = pinewasm_semantics::analyze(&parsed.program);
        assert!(!pinewasm_span::has_errors(&analysis.diagnostics));
        let mut p = crate::lower_mir(&pinewasm_mir::lower(&analysis.hir)).expect("lowers");
        for f in &mut p.functions {
            f.budget_reference = None;
        }
        p
    }
    fn reference(p: &CsilProgram) -> crate::BudgetReference {
        let f = &p.functions[0];
        crate::BudgetReference {
            version: 1,
            code: f.code.clone(),
            source_map: f.source_map.clone(),
            max_stack: f.max_stack,
        }
    }
    struct Trace {
        panic_at: Option<usize>,
    }
    impl Reference<Vec<usize>> for Trace {
        fn observe(&self, state: &mut Vec<usize>, index: usize) {
            assert_ne!(self.panic_at, Some(index), "injected observer failure");
            state.push(index);
        }
    }
    #[test]
    fn none_empty_order_and_panic_prefix() {
        let mut p = program();
        let mut state = vec![99];
        references(&p, &Trace { panic_at: Some(0) }, &mut state);
        assert_eq!(state, [99]);
        let r = reference(&p);
        let f = p.functions[0].clone();
        p.functions = vec![f.clone(), f.clone(), f.clone(), f];
        p.functions[0].budget_reference = Some(r.clone());
        p.functions[2].budget_reference = Some(r.clone());
        p.functions[3].budget_reference = Some(r);
        references(&p, &Trace { panic_at: None }, &mut state);
        assert_eq!(state, [99, 0, 2, 3]);
        let mut prefix = vec![99];
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| references(
                &p,
                &Trace { panic_at: Some(2) },
                &mut prefix
            )))
            .is_err()
        );
        assert_eq!(prefix, [99, 0]);
        p.functions.clear();
        references(&p, &Trace { panic_at: None }, &mut prefix);
        assert_eq!(prefix, [99, 0]);
    }
}
