//! An untyped parameter inherits the argument qualifier. A typed value
//! parameter without a qualifier uses series unless the body needs simple.
//!
//! Resolve the normal calls first with simple wherever it could work. This
//! lets the binder see all uses in a nested call, including a later argument
//! when the first one must be simple. Trace the inputs of simple-only uses.
//! Replay once with the unconstrained parameters promoted to series. No
//! analysis state, diagnostics or emitted instructions from the probe leak
//! into a replay.

use crate::*;

type Origin = usize;

#[derive(Default)]
pub(super) struct Inference {
    // Each assignment snapshots the origins visible there. A later write
    // must not become a source of an earlier copy.
    origins: HashMap<SymbolId, Origin>,
    edges: Vec<Option<Vec<Origin>>>,
    candidates: HashMap<SymbolId, (Origin, Site)>,
    controls: Vec<(usize, Option<Origin>)>,
    series: HashSet<Site>,
}

impl Inference {
    fn reads(&self, value: &HirExpr) -> Vec<Origin> {
        let mut reads = Vec::new();
        if !self.candidates.is_empty() {
            temporal_fixedness::visit_expr(value, &mut |expr| {
                if let HirExprKind::ReadVar { symbol, .. } = expr.kind {
                    reads.extend(self.origins.get(&symbol));
                }
            });
        }
        reads
    }

    fn add(&mut self, reads: Vec<Origin>) -> Origin {
        let origin = self.edges.len();
        self.edges.push(Some(reads));
        origin
    }

    fn combine(&mut self, reads: Vec<Origin>) -> Option<Origin> {
        match reads.as_slice() {
            [] => None,
            [origin] => Some(*origin),
            _ => Some(self.add(reads)),
        }
    }

    fn bind(&mut self, id: SymbolId, mut reads: Vec<Origin>) {
        if !reads.is_empty() && !self.candidates.contains_key(&id) {
            reads.extend(self.origins.get(&id));
            if let Some(origin) = self.combine(reads) {
                self.origins.insert(id, origin);
            }
        }
    }

    // Iterative even for long chains of aliases. Each edge is consumed once.
    fn require(&mut self, mut pending: Vec<Origin>) {
        while let Some(id) = pending.pop() {
            if let Some(sources) = self.edges[id].take() {
                pending.extend(sources);
            }
        }
    }

    pub(super) fn close(&mut self, id: SymbolId) {
        if let Some((origin, site)) = self.candidates.remove(&id) {
            // Close this typed boundary. An outside use of the return value
            // cannot make the parameter simple, even through an alias.
            self.origins.remove(&id);
            if self.edges[origin].take().is_some() {
                self.series.insert(site);
            }
        }
    }

    pub(super) fn promoted(&mut self) -> Option<HashSet<Site>> {
        (!self.series.is_empty()).then(|| std::mem::take(&mut self.series))
    }
}

impl Analyzer<'_> {
    pub(super) fn infer_parameter(
        &mut self,
        value: &mut HirExpr,
        symbol: SymbolId,
        call: Span,
        parameter: Span,
    ) {
        if value.qualifier == Qualifier::Series {
            return;
        }
        let mut site = self.site(call);
        site.push(parameter);
        if let Some(series) = &self.series_parameters {
            value.qualifier = if series.contains(&site) {
                Qualifier::Series
            } else {
                Qualifier::Simple
            };
        } else {
            let probe = self.inference.get_mut();
            let origin = probe.add(probe.reads(value));
            probe.origins.insert(symbol, origin);
            probe.candidates.insert(symbol, (origin, site));
            value.qualifier = Qualifier::Simple;
        }
    }

    pub(super) fn parameter_tuple_sources<'e>(
        &self,
        elements: &[HirExpr],
        conditions: impl Iterator<Item = &'e HirExpr>,
        branches: &[(Vec<HirStmt>, HirExpr)],
    ) {
        let mut probe = self.inference.borrow_mut();
        if !probe.candidates.is_empty() {
            let mut reads: Vec<_> = conditions.flat_map(|value| probe.reads(value)).collect();
            for (_, value) in branches {
                reads.extend(probe.reads(value));
            }
            if let Some(origin) = probe.combine(reads) {
                for element in elements {
                    if let HirExprKind::ReadVar { symbol, .. } = element.kind {
                        probe.origins.insert(symbol, origin);
                    }
                }
            }
        }
    }

    pub(super) fn parameter_source(&self, symbol: SymbolId, value: &HirExpr) {
        let mut probe = self.inference.borrow_mut();
        let reads = probe.reads(value);
        probe.bind(symbol, reads);
    }

    pub(super) fn begin_parameter_control(&mut self) {
        self.inference
            .get_mut()
            .controls
            .push((self.assignment_controls.len(), None));
    }

    pub(super) fn parameter_control(&mut self, cond: &HirExpr) {
        let probe = self.inference.get_mut();
        let mut reads = probe.reads(cond);
        if !reads.is_empty() {
            let index = probe.controls.len() - 1;
            reads.extend(probe.controls[index].1);
            probe.controls[index].1 = probe.combine(reads);
        }
    }

    pub(super) fn end_parameter_control(&mut self) {
        self.inference.get_mut().controls.pop();
    }

    pub(super) fn parameter_controlled_write(
        &mut self,
        symbol: SymbolId,
        depth: usize,
        simple: bool,
    ) {
        let probe = self.inference.get_mut();
        if !probe.candidates.is_empty() {
            let reads = probe
                .controls
                .iter()
                .filter(|(level, _)| *level >= depth)
                .filter_map(|(_, origin)| *origin)
                .collect();
            if simple {
                probe.require(reads);
            } else {
                probe.bind(symbol, reads);
            }
        }
    }

    pub(super) fn require_simple(&self, value: &HirExpr) {
        let mut probe = self.inference.borrow_mut();
        let reads = probe.reads(value);
        probe.require(reads);
    }
}
