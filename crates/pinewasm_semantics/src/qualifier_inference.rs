//! The qualifier of a typed value parameter that has no written qualifier.
//!
//! An untyped parameter inherits the argument qualifier. A typed one is
//! `series`, unless the function body needs it to be `simple`. A use outside
//! the function cannot narrow the value that the function returns.
//!
//! `HirExpr::qualifier` says something else about such a parameter: how the
//! value of its argument varies. Folding, input binding, code generation and
//! the warnings need that, so it stays as it is. The declared qualifier only
//! matters where an argument or a declaration limits it. This file keeps the
//! parameters that each variable depends on, and [`Analyzer::limited_qualifier`]
//! reads them at those places.

use crate::*;

type Origin = usize;

/// What a value depends on. `Open`, `Simple` and `Series` are the qualifiers
/// of a parameter: undecided while its body is analyzed, then one of the two.
enum Node {
    Open(Vec<Origin>),
    Join(Vec<Origin>),
    /// Everything below is `simple` too, so there is nothing left to visit.
    Simple,
    Series,
}

#[derive(Default)]
pub(super) struct Inference {
    // Each assignment snapshots the origins visible there. A later write
    // must not become a source of an earlier copy.
    origins: HashMap<SymbolId, Origin>,
    nodes: Vec<Node>,
    open: HashMap<SymbolId, Origin>,
    controls: Vec<(usize, Option<Origin>)>,
}

impl Inference {
    fn reads(&self, value: &HirExpr) -> Vec<Origin> {
        let mut reads = Vec::new();
        if !self.nodes.is_empty() {
            temporal_fixedness::visit_expr(value, &mut |expr| {
                if let HirExprKind::ReadVar { symbol, .. } = expr.kind {
                    reads.extend(self.origins.get(&symbol));
                }
            });
        }
        reads
    }

    fn add(&mut self, node: Node) -> Origin {
        let origin = self.nodes.len();
        self.nodes.push(node);
        origin
    }

    fn combine(&mut self, mut reads: Vec<Origin>) -> Option<Origin> {
        reads.sort_unstable();
        reads.dedup();
        match reads.as_slice() {
            [] => None,
            [origin] => Some(*origin),
            _ => Some(self.add(Node::Join(reads))),
        }
    }

    fn bind(&mut self, id: SymbolId, mut reads: Vec<Origin>) {
        if !reads.is_empty() && !self.open.contains_key(&id) {
            reads.extend(self.origins.get(&id));
            if let Some(origin) = self.combine(reads) {
                self.origins.insert(id, origin);
            }
        }
    }

    /// Whether a parameter that is already `series` reaches one of `reads`.
    fn reaches_series(&mut self, reads: &[Origin]) -> bool {
        let mut pending = reads.to_vec();
        let mut seen = HashSet::new();
        // Iterative even for long chains of aliases.
        while let Some(id) = pending.pop() {
            match &self.nodes[id] {
                Node::Series => {
                    if let [read] = reads {
                        self.nodes[*read] = Node::Series;
                    }
                    return true;
                }
                Node::Open(sources) | Node::Join(sources) => {
                    if seen.insert(id) {
                        pending.extend(sources);
                    }
                }
                Node::Simple => {}
            }
        }
        false
    }

    /// Make every parameter that reaches `reads` simple, unless one of them is
    /// already `series`. Returns whether that is so. Each node is settled once.
    fn require_simple(&mut self, mut reads: Vec<Origin>) -> bool {
        if self.reaches_series(&reads) {
            return true;
        }
        while let Some(id) = reads.pop() {
            if let Node::Open(sources) | Node::Join(sources) =
                std::mem::replace(&mut self.nodes[id], Node::Simple)
            {
                reads.extend(sources);
            }
        }
        false
    }

    /// The body is done: a parameter that nothing in it needed to be `simple`
    /// is `series`, also in the value that the function returns.
    pub(super) fn close(&mut self, id: SymbolId) {
        if let Some(origin) = self.open.remove(&id) {
            if matches!(self.nodes[origin], Node::Open(_)) {
                self.nodes[origin] = Node::Series;
            }
        }
    }
}

impl Analyzer<'_> {
    pub(super) fn infer_parameter(&mut self, value: &HirExpr, symbol: SymbolId) {
        // The value alone already decides a series argument.
        if value.qualifier < Qualifier::Series {
            let inference = self.inference.get_mut();
            let reads = inference.reads(value);
            let origin = inference.add(Node::Open(reads));
            inference.origins.insert(symbol, origin);
            inference.open.insert(symbol, origin);
        }
    }

    /// The qualifier of `value` where at most `limit` is allowed. It differs
    /// from `value.qualifier` only when the value depends on a typed parameter
    /// without a written qualifier. A `simple` limit in the function body
    /// makes such a parameter `simple`. It is never weaker than that.
    pub(super) fn limited_qualifier(&self, value: &HirExpr, limit: Qualifier) -> Qualifier {
        if limit == Qualifier::Series || value.qualifier == Qualifier::Series || value.ty.is_error()
        {
            return value.qualifier;
        }
        let mut inference = self.inference.borrow_mut();
        let reads = inference.reads(value);
        if reads.is_empty() {
            return value.qualifier;
        }
        let series = if limit == Qualifier::Simple {
            inference.require_simple(reads)
        } else {
            inference.reaches_series(&reads)
        };
        if series {
            Qualifier::Series
        } else if limit < Qualifier::Simple {
            value.qualifier.join(Qualifier::Simple)
        } else {
            value.qualifier
        }
    }

    /// The least qualifier with which a variable that depends on typed parameters
    /// without a written qualifier chooses an overload. It agrees with
    /// [`Self::limited_qualifier`]: `simple` in the function of the parameter, and
    /// `series` once a function has returned the value.
    pub(super) fn parameter_overload_qualifier(&self, symbol: SymbolId) -> Qualifier {
        let mut inference = self.inference.borrow_mut();
        match inference.origins.get(&symbol).copied() {
            None => Qualifier::Const,
            Some(origin) if inference.reaches_series(&[origin]) => Qualifier::Series,
            Some(_) => Qualifier::Simple,
        }
    }

    pub(super) fn parameter_tuple_sources<'e>(
        &self,
        elements: &[HirExpr],
        conditions: impl Iterator<Item = &'e HirExpr>,
        branches: &[(Vec<HirStmt>, HirExpr)],
    ) {
        let mut inference = self.inference.borrow_mut();
        if inference.nodes.is_empty() {
            return;
        }
        let mut reads: Vec<_> = conditions
            .flat_map(|value| inference.reads(value))
            .collect();
        for (_, value) in branches {
            reads.extend(inference.reads(value));
        }
        if let Some(origin) = inference.combine(reads) {
            for element in elements {
                if let HirExprKind::ReadVar { symbol, .. } = element.kind {
                    inference.origins.insert(symbol, origin);
                }
            }
        }
    }

    pub(super) fn parameter_source(&self, symbol: SymbolId, value: &HirExpr) {
        let mut inference = self.inference.borrow_mut();
        let reads = inference.reads(value);
        inference.bind(symbol, reads);
    }

    pub(super) fn begin_parameter_control(&mut self) {
        self.inference
            .get_mut()
            .controls
            .push((self.assignment_controls.len(), None));
    }

    pub(super) fn parameter_control(&mut self, cond: &HirExpr) {
        let inference = self.inference.get_mut();
        let mut reads = inference.reads(cond);
        if !reads.is_empty() {
            let index = inference.controls.len() - 1;
            reads.extend(inference.controls[index].1);
            inference.controls[index].1 = inference.combine(reads);
        }
    }

    pub(super) fn end_parameter_control(&mut self) {
        self.inference.get_mut().controls.pop();
    }

    /// Join the conditions around a write to `symbol`. Returns whether one of
    /// them is too strong for a variable that is declared `simple`.
    pub(super) fn parameter_controlled_write(
        &mut self,
        symbol: SymbolId,
        depth: usize,
        simple: bool,
    ) -> bool {
        let inference = self.inference.get_mut();
        let reads: Vec<_> = inference
            .controls
            .iter()
            .filter(|(level, _)| *level >= depth)
            .filter_map(|(_, origin)| *origin)
            .collect();
        if simple {
            return inference.require_simple(reads);
        }
        inference.bind(symbol, reads);
        false
    }
}
