//! Analyzer-only, per-invocation rendering metadata. Executable expressions,
//! symbols, source spans and serialized HIR/CSIL are never replaced.
//!
//! Only the static colors of `plotarrow`, `plotcandle` and `plotbar` read it, so
//! a script without one of them keeps nothing here. In one that has them, each
//! expression around a call copies the value of the call, which can be large when
//! helpers call helpers: the copies have a limit ([`MAX_SHADOW_NODES`]).
use crate::{
    request_program::{blocks, own_expressions},
    temporal_fixedness::visit_expr,
    *,
};

/// How many expression nodes the shadows of one script may be worked out from.
///
/// Each expression that has a call in it is copied together with the value of the
/// call, once for each level of the source around it, and so is each statement
/// that a call puts ahead of it. So 20 helpers of 30 bytes that each call the one
/// before took 20 copies of the first one's value: a script of 1.5 KB held over a
/// gigabyte. Over the limit there are no shadows at all: of the colors that read
/// them, only one that needs no variable and no call is still proven (see
/// [`Analyzer::finalize_inline_colors`]). What the script computes is the same.
pub(crate) const MAX_SHADOW_NODES: usize = 1 << 18;

/// The symbol that stands for a value which nothing is known about.
const UNKNOWN: SymbolId = SymbolId(u32::MAX);

#[derive(Default)]
pub(super) struct InlineProvenance {
    /// Whether the script has an output that reads the shadows. Without one, there
    /// are none.
    kept: bool,
    /// The nodes that the shadows were worked out from. More than
    /// [`MAX_SHADOW_NODES`] once an expression went over it.
    nodes: usize,
    frames: Vec<Frame>,
    last: Shadow,
    pub calls: Vec<InlineCall>,
    attachments: HashMap<Anchor, Vec<(HirExpr, HirExpr)>>,
    statements: HashMap<Anchor, Vec<(HirStmt, HirStmt)>>,
    /// The colors of outputs that have a call in them, once over the limit.
    unknown_colors: HashSet<Anchor>,
}
/// What the last expression has for a shadow.
#[derive(Default)]
enum Shadow {
    /// None: it has no call in it.
    #[default]
    None,
    /// The expression and its shadow.
    Known(Box<(HirExpr, HirExpr)>),
    /// It has a call in it, and was over the limit.
    Unknown,
}
#[derive(Default)]
struct Frame {
    children: Vec<(HirExpr, HirExpr)>,
    result: Option<HirExpr>,
    /// Whether a call in this expression was over the limit.
    unknown: bool,
}
pub(super) struct InlineCall {
    pub parameters: Vec<SymbolId>,
    pub result: Option<HirExpr>,
}
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Anchor {
    Assignment(SymbolId, Span),
    Plot(PlotSlot, PlotColorRole),
    Condition(Span),
}

/// The spans come first: they tell most expressions apart without a walk over both.
fn same(left: &HirExpr, right: &HirExpr) -> bool {
    left.span == right.span && left.ty == right.ty && left.kind == right.kind
}

fn unknown_value(real: &HirExpr) -> HirExpr {
    HirExpr {
        kind: HirExprKind::ReadVar {
            symbol: UNKNOWN,
            offset: 0,
        },
        ty: real.ty.clone(),
        qualifier: real.qualifier,
        span: real.span,
    }
}

/// The nodes of `expr`, with those of the request trees in it.
fn nodes(expr: &HirExpr) -> usize {
    let mut nodes = 0;
    visit_expr(expr, &mut |part| {
        nodes += match &part.kind {
            HirExprKind::ReadSecurityExpr { expr, .. } => expr.node_count(),
            _ => 1,
        };
    });
    nodes
}

pub(super) fn statement_nodes(body: &[HirStmt]) -> usize {
    let mut found = 0;
    let mut pending: Vec<&HirStmt> = body.iter().collect();
    while let Some(statement) = pending.pop() {
        found += 1;
        own_expressions(statement, &mut |expr| found += nodes(expr));
        pending.extend(blocks(statement).into_iter().flatten());
    }
    found
}

/// Compose only metadata-bearing child occurrences, in evaluation order. A
/// helper returning an identical literal still has its own metadata graph node.
fn compose(expr: &HirExpr, children: &[(HirExpr, HirExpr)]) -> HirExpr {
    compose_occurrence(expr, children, &mut vec![false; children.len()])
}

fn compose_occurrence(
    expr: &HirExpr,
    children: &[(HirExpr, HirExpr)],
    used: &mut [bool],
) -> HirExpr {
    let mut result = expr.clone();
    replace_occurrences(&mut result, children, used);
    result
}

/// Replace, in evaluation order, each expression that equals an unused child.
/// `expr` is the caller's own copy: copying at every level would take time and
/// memory with the square of the depth, and a long `switch` is a deep chain.
fn replace_occurrences(expr: &mut HirExpr, children: &[(HirExpr, HirExpr)], used: &mut [bool]) {
    if let Some((index, (_, shadow))) = children
        .iter()
        .enumerate()
        .find(|(index, (real, _))| !used[*index] && same(real, expr))
    {
        used[index] = true;
        *expr = shadow.clone();
        return;
    }
    match &mut expr.kind {
        HirExprKind::Unary { operand, .. } | HirExprKind::IntToFloat(operand) => {
            replace_occurrences(operand, children, used);
        }
        HirExprKind::Binary { lhs, rhs, .. } => {
            replace_occurrences(lhs, children, used);
            replace_occurrences(rhs, children, used);
        }
        HirExprKind::Ternary {
            cond,
            then_e,
            else_e,
        } => {
            replace_occurrences(cond, children, used);
            replace_occurrences(then_e, children, used);
            replace_occurrences(else_e, children, used);
        }
        HirExprKind::CallPure { args, .. } | HirExprKind::Tuple { elements: args } => {
            for arg in args {
                replace_occurrences(arg, children, used);
            }
        }
        HirExprKind::MaterializeHistory { expr, .. }
        | HirExprKind::MaterializeHistoryDynamic { expr, .. } => {
            replace_occurrences(expr, children, used);
        }
        _ => {}
    }
}

fn statement_anchor(stmt: &HirStmt) -> Option<Anchor> {
    match stmt {
        HirStmt::Assign { symbol, span, .. } => Some(Anchor::Assignment(*symbol, *span)),
        HirStmt::If { span, .. } | HirStmt::For { span, .. } | HirStmt::While { span, .. } => {
            Some(Anchor::Condition(*span))
        }
        _ => None,
    }
}

fn compose_statement(
    stmt: &HirStmt,
    children: &[(HirExpr, HirExpr)],
    used: &mut [bool],
) -> HirStmt {
    let mut result = stmt.clone();
    replace_in_statement(&mut result, children, used);
    result
}

fn replace_in_statement(stmt: &mut HirStmt, children: &[(HirExpr, HirExpr)], used: &mut [bool]) {
    match stmt {
        HirStmt::Assign { value, .. } => replace_occurrences(value, children, used),
        HirStmt::If {
            cond,
            then_branch,
            else_branch,
            ..
        } => {
            replace_occurrences(cond, children, used);
            for child in then_branch.iter_mut().chain(else_branch) {
                replace_in_statement(child, children, used);
            }
        }
        HirStmt::For { body, .. } | HirStmt::While { body, .. } => {
            for child in body {
                replace_in_statement(child, children, used);
            }
        }
        _ => {}
    }
}

fn unknown_statement(stmt: &HirStmt) -> HirStmt {
    let mut result = stmt.clone();
    forget_statement(&mut result);
    result
}

fn forget_statement(stmt: &mut HirStmt) {
    fn unknown(expr: &mut HirExpr) {
        *expr = unknown_value(expr);
    }
    match stmt {
        HirStmt::Assign { value, .. } => unknown(value),
        HirStmt::If {
            cond,
            then_branch,
            else_branch,
            ..
        } => {
            unknown(cond);
            for child in then_branch.iter_mut().chain(else_branch) {
                forget_statement(child);
            }
        }
        HirStmt::For { body, .. } | HirStmt::While { body, .. } => {
            for child in body {
                forget_statement(child);
            }
        }
        _ => {}
    }
}

impl InlineProvenance {
    /// Keep shadows from here on: the script has an output that reads them.
    pub fn keep_shadows(&mut self) {
        self.kept = true;
        // The first reserved symbol is what stands for an unknown value.
        self.calls.push(InlineCall {
            parameters: Vec::new(),
            result: None,
        });
    }
    pub fn over_limit(&self) -> bool {
        self.nodes > MAX_SHADOW_NODES
    }
    /// Whether shadows may still be worked out from the nodes that `more` counts.
    /// Over the limit nothing is counted, as that takes a walk over them.
    fn afford(&mut self, more: impl FnOnce() -> usize) -> bool {
        if self.over_limit() {
            return false;
        }
        self.nodes = self.nodes.saturating_add(more());
        if self.over_limit() {
            // Nothing reads the shadows any more. What has one has a call in it.
            let attachments = std::mem::take(&mut self.attachments);
            self.unknown_colors = attachments
                .into_keys()
                .filter(|anchor| matches!(anchor, Anchor::Plot(..)))
                .collect();
            self.statements = HashMap::new();
            self.calls.truncate(1);
        }
        !self.over_limit()
    }
    pub fn begin(&mut self) {
        if self.kept {
            self.frames.push(Frame::default());
        }
    }
    pub fn finish(&mut self, real: &HirExpr, pending: &[HirStmt]) {
        if !self.kept {
            return;
        }
        let frame = self.frames.pop().expect("expression metadata frame");
        self.last = Shadow::None;
        if frame.children.is_empty() && frame.result.is_none() && !frame.unknown {
            return;
        }
        // Only a call among the parts of this expression can be in a statement.
        let ahead = if frame.children.is_empty() {
            &[]
        } else {
            pending
        };
        if !self.afford(|| nodes(real) + statement_nodes(ahead)) {
            self.last = Shadow::Unknown;
            if let Some(parent) = self.frames.last_mut() {
                parent.unknown = true;
            }
            return;
        }
        self.pending(
            ahead,
            &frame.children,
            &mut vec![false; frame.children.len()],
        );
        let shadow = frame
            .result
            .unwrap_or_else(|| compose(real, &frame.children));
        if !same(real, &shadow) {
            if let Some(parent) = self.frames.last_mut() {
                parent.children.push((real.clone(), shadow.clone()));
            }
            self.last = Shadow::Known(Box::new((real.clone(), shadow)));
        }
    }
    fn pending(&mut self, body: &[HirStmt], children: &[(HirExpr, HirExpr)], used: &mut [bool]) {
        for stmt in body {
            let Some(anchor) = statement_anchor(stmt) else {
                continue;
            };
            let shadow = compose_statement(stmt, children, used);
            if shadow != *stmt {
                let entries = self.statements.entry(anchor).or_default();
                if !entries
                    .iter()
                    .any(|(real, saved)| real == stmt && saved == &shadow)
                {
                    entries.push((stmt.clone(), shadow));
                }
            }
        }
    }
    /// Generated branch result stores can share a symbol, span and literal.
    /// Preserve their positions inside the internal statement tree instead of
    /// merging their expression attachments at that shared assignment key.
    pub fn statement(&self, real: &HirStmt) -> Option<HirStmt> {
        let entries = self.statements.get(&statement_anchor(real)?)?;
        let mut matching = entries.iter().filter(|(value, _)| value == real);
        let (_, first) = matching.next()?;
        if matching.any(|(_, next)| next != first) {
            return Some(unknown_statement(real));
        }
        Some(first.clone())
    }
    pub fn last(&mut self, real: &HirExpr) -> Option<HirExpr> {
        if matches!(self.last, Shadow::None) {
            return None;
        }
        self.afford(|| nodes(real));
        match &self.last {
            Shadow::Known(known) if !self.over_limit() => {
                let (value, shadow) = &**known;
                if same(value, real) {
                    return Some(shadow.clone());
                }
                let composed = compose(real, std::slice::from_ref(&**known));
                (!same(real, &composed)).then_some(composed)
            }
            _ => Some(unknown_value(real)),
        }
    }
    pub fn call(&mut self, real: &HirExpr, parameters: Vec<SymbolId>) {
        if !self.kept {
            return;
        }
        let last = self.last(real);
        if last.is_none() {
            self.afford(|| nodes(real));
        }
        if self.over_limit() {
            if let Some(frame) = self.frames.last_mut() {
                frame.unknown = true;
            }
            return;
        }
        let result = last.unwrap_or_else(|| real.clone());
        // These IDs exist only in the internal metadata graph; no Symbol is allocated.
        let index = self.calls.len();
        self.calls.push(InlineCall {
            parameters,
            result: Some(result),
        });
        let shadow = HirExpr {
            kind: HirExprKind::ReadVar {
                symbol: SymbolId(UNKNOWN.0 - index as u32),
                offset: 0,
            },
            ty: real.ty.clone(),
            qualifier: real.qualifier,
            span: real.span,
        };
        if let Some(frame) = self.frames.last_mut() {
            frame.result = Some(shadow);
        }
    }
    pub fn get_call(&self, symbol: SymbolId) -> Option<&InlineCall> {
        self.calls.get((UNKNOWN.0 - symbol.0) as usize)
    }
    pub fn attach(&mut self, anchor: Anchor, real: &HirExpr, shadow: Option<HirExpr>) {
        if let Some(shadow) = shadow {
            if self.over_limit() {
                if matches!(anchor, Anchor::Plot(..)) {
                    self.unknown_colors.insert(anchor);
                }
                return;
            }
            let entries = self.attachments.entry(anchor).or_default();
            if !entries
                .iter()
                .any(|(value, saved)| same(value, real) && same(saved, &shadow))
            {
                entries.push((real.clone(), shadow));
            }
        }
    }
    pub fn expression(&self, anchor: Anchor, real: &HirExpr) -> HirExpr {
        debug_assert!(self.kept, "an output reads shadows that were not kept");
        if self.unknown_colors.contains(&anchor) {
            return unknown_value(real);
        }
        let Some(entries) = self.attachments.get(&anchor) else {
            return real.clone();
        };
        let mut matching = entries.iter().filter(|(value, _)| same(value, real));
        let Some((_, first)) = matching.next() else {
            return real.clone();
        };
        if matching.any(|(_, next)| !same(first, next)) {
            // Never union qualifications from indistinguishable attachments.
            return unknown_value(real);
        }
        first.clone()
    }
}

/// Whether the value of `expr` depends on nothing but itself, the inputs and the bar.
fn stands_alone(expr: &HirExpr) -> bool {
    let mut alone = true;
    visit_expr(expr, &mut |part| {
        alone &= matches!(
            part.kind,
            HirExprKind::ConstInt(_)
                | HirExprKind::ConstFloat(_)
                | HirExprKind::ConstBool(_)
                | HirExprKind::ConstString(_)
                | HirExprKind::ConstColor { .. }
                | HirExprKind::ConstNa
                | HirExprKind::ReadInput { .. }
                | HirExprKind::ReadBuiltin { .. }
                | HirExprKind::Unary { .. }
                | HirExprKind::IntToFloat(_)
                | HirExprKind::Binary { .. }
                | HirExprKind::Ternary { .. }
                | HirExprKind::CallPure { .. }
        );
    });
    alone
}

impl Analyzer<'_> {
    /// Work out which colors of `plotarrow`, `plotcandle` and `plotbar` are the same
    /// on every bar.
    ///
    /// Over [`MAX_SHADOW_NODES`] the values of variables cannot be followed, as some
    /// come from calls, and over [`arrow_static_colors::MAX_COLOR_SEARCH`] that takes too
    /// long. Then only the outputs whose colors need no variable are worked out, and each
    /// other color is recorded as one that is not proven.
    pub(crate) fn finalize_inline_colors(&mut self, body: &[HirStmt]) {
        let drawn = |kind| {
            matches!(
                kind,
                OutputDisplayKind::PlotArrow
                    | OutputDisplayKind::PlotCandle
                    | OutputDisplayKind::PlotBar
            )
        };
        if !self.plots.iter().any(|plot| drawn(plot.style.kind)) {
            return;
        }
        let changed = if self.rendering_inline.over_limit() {
            None
        } else {
            self.mutable_arrow_persistent_symbols(body)
        };
        let mut alone = Vec::new();
        let (body, changed) = if let Some(changed) = changed {
            (body, changed)
        } else {
            self.outputs_that_stand_alone(body, &mut alone);
            (&*alone, HashSet::new())
        };
        self.finalize_arrow_static_colors(body, &changed);
        self.finalize_arrow_runtime_colorers(body, &changed);
        self.finalize_ohlc_body_style(body, &changed);
    }

    fn outputs_that_stand_alone(&mut self, body: &[HirStmt], alone: &mut Vec<HirStmt>) {
        for statement in body {
            for block in blocks(statement) {
                self.outputs_that_stand_alone(block, alone);
            }
            let HirStmt::Plot {
                slot, colors, span, ..
            } = statement
            else {
                continue;
            };
            let slot = *slot;
            let kind = self.plots[slot.0 as usize].style.kind;
            let field = |role| match (kind, role) {
                (OutputDisplayKind::PlotArrow, PlotColorRole::Up) => Some("colorup"),
                (OutputDisplayKind::PlotArrow, PlotColorRole::Down) => Some("colordown"),
                (
                    OutputDisplayKind::PlotCandle | OutputDisplayKind::PlotBar,
                    PlotColorRole::Color,
                ) => Some("color"),
                _ => None,
            };
            let unproven: Vec<UnsupportedVisualOption> = colors
                .iter()
                .filter_map(|(role, color)| {
                    let field = field(*role)?;
                    let color = self
                        .rendering_inline
                        .expression(Anchor::Plot(slot, *role), color);
                    (!stands_alone(&color)).then(|| UnsupportedVisualOption {
                        field: field.into(),
                        reason:
                            "static color cannot be proven: the script is too large to follow it"
                                .into(),
                    })
                })
                .collect();
            if unproven.is_empty() {
                alone.push(HirStmt::Plot {
                    slot,
                    // Only the colors are read.
                    value: unknown_value(&HirExpr {
                        kind: HirExprKind::ConstNa,
                        ty: Type::Float,
                        qualifier: Qualifier::Series,
                        span: *span,
                    }),
                    colors: colors.clone(),
                    span: *span,
                });
                continue;
            }
            let style = &mut self.plots[slot.0 as usize].style;
            style.arrow_static_colors = None;
            style.ohlc_body_style = None;
            style.unsupported.extend(unproven);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept() -> InlineProvenance {
        let mut book = InlineProvenance::default();
        book.keep_shadows();
        book
    }

    fn literal() -> HirExpr {
        HirExpr {
            kind: HirExprKind::ConstBool(true),
            ty: Type::Bool,
            qualifier: Qualifier::Const,
            span: Span::dummy(),
        }
    }

    fn read(symbol: u32) -> HirExpr {
        HirExpr {
            kind: HirExprKind::ReadVar {
                symbol: SymbolId(symbol),
                offset: 0,
            },
            qualifier: Qualifier::Series,
            ..literal()
        }
    }

    fn invocation(
        book: &mut InlineProvenance,
        real: &HirExpr,
        parameters: Vec<SymbolId>,
    ) -> HirExpr {
        book.begin();
        // Lowering the actual body tail clears an earlier invocation's `last`.
        book.begin();
        book.finish(real, &[]);
        book.call(real, parameters);
        book.finish(real, &[]);
        book.last(real).expect("internal call shadow")
    }

    fn symbol(expr: &HirExpr) -> SymbolId {
        let HirExprKind::ReadVar { symbol, offset: 0 } = expr.kind else {
            panic!("internal read node expected")
        };
        symbol
    }

    fn assignment(target: u32, value: HirExpr) -> HirStmt {
        HirStmt::Assign {
            symbol: SymbolId(target),
            value,
            init: false,
            span: Span::dummy(),
        }
    }

    fn assigned(stmt: &HirStmt) -> &HirExpr {
        let HirStmt::Assign { value, .. } = stmt else {
            panic!("assignment expected")
        };
        value
    }

    fn shadows_of(body: &str) -> InlineProvenance {
        let source = format!("//@version=6\nindicator(\"t\")\nf(x) => x + 1\n{body}\n");
        let parsed = pinewasm_parse::parse(&source);
        let mut analyzer = Analyzer::new(
            BuiltinRegistry::standard_ref(),
            ImportedLibraries::default(),
        );
        analyzer.analyze_script(&parsed.program);
        assert!(analyzer.diagnostics.finish().is_empty(), "{body}");
        analyzer.rendering_inline
    }

    #[test]
    fn only_a_script_with_an_output_that_reads_them_has_shadows() {
        for body in [
            "plot(f(close))",
            "plotshape(f(close) > 0)",
            "bgcolor(f(close) > 0 ? color.red : color.blue)",
        ] {
            let book = shadows_of(body);
            assert_eq!((book.nodes, book.calls.len()), (0, 0), "{body}");
        }
        for body in [
            "plotarrow(f(close))",
            "plotcandle(f(open), high, low, close)",
            "plotbar(f(open), high, low, close)",
        ] {
            let book = shadows_of(body);
            assert!(book.nodes > 0 && book.calls.len() == 2, "{body}");
        }
    }

    /// Over the limit, no color is taken for a static one that is not.
    #[test]
    fn over_the_limit_only_a_color_that_needs_no_variable_is_proven() {
        let styles = |nodes: usize, body: &str| {
            let source = format!(
                "//@version=6\nindicator(\"t\")\nc = input.color(color.red)\nf(x) => x\nk(x) => color.red\n{body}\n"
            );
            let parsed = pinewasm_parse::parse(&source);
            let mut analyzer = Analyzer::new(
                BuiltinRegistry::standard_ref(),
                ImportedLibraries::default(),
            );
            analyzer.rendering_inline.nodes = nodes;
            let body = analyzer.analyze_script(&parsed.program);
            assert_eq!(analyzer.rendering_inline.over_limit(), nodes > 0);
            analyzer.finalize_inline_colors(&body);
            assert!(analyzer.diagnostics.finish().is_empty(), "{source}");
            let styles = analyzer.plots.into_iter().map(|plot| plot.style);
            styles.collect::<Vec<_>>()
        };
        for output in ["plotcandle", "plotbar"] {
            for (color, proven) in [
                ("color.red", true),
                ("color.new(color.red, 20)", true),
                ("c", false),
                ("close > open ? color.green : color.red", true),
                ("f(color.red)", false),
                ("k(close)", false),
                ("v", false),
                ("color.new(c, v == color.red ? 10 : 20)", false),
                ("color.from_gradient(50, 0, 100, v, color.red)", false),
            ] {
                let body = format!(
                    "v = f(c)\n{output}(open, high, low, close, color = {color})\nplot(f(close))"
                );
                let within = styles(0, &body);
                let colored = |styles: &[DisplayStyle]| {
                    let style = styles.iter().find(|style| {
                        style.ohlc_body_style.is_some() || !style.unsupported.is_empty()
                    });
                    style.expect("a candle or bar").clone()
                };
                // Over the limit from the first call on, and only after the output.
                let calls = vec!["f(close)"; 50].join(" + ");
                for over in [
                    styles(MAX_SHADOW_NODES, &body),
                    styles(MAX_SHADOW_NODES - 100, &format!("{body}\nplot({calls})")),
                ] {
                    let over = colored(&over);
                    if proven {
                        assert_eq!(over, colored(&within), "{body}");
                        continue;
                    }
                    assert_eq!(over.ohlc_body_style, None, "{body}");
                    assert_eq!(over.unsupported.len(), 1, "{body}");
                    assert_eq!(over.unsupported[0].field, "color");
                }
            }
        }
        let arrow = "plotarrow(f(close), colorup = color.lime, colordown = f(color.red))";
        assert!(styles(0, arrow)[0].arrow_static_colors.is_some());
        let over = &styles(MAX_SHADOW_NODES, arrow)[0];
        assert_eq!(over.arrow_static_colors, None);
        assert_eq!(over.arrow_runtime_colorers, None);
        assert_eq!(over.unsupported.len(), 1);
        assert_eq!(over.unsupported[0].field, "colordown");
        let literal = "plotarrow(f(close), colorup = color.lime)";
        assert_eq!(styles(0, literal), styles(MAX_SHADOW_NODES, literal));
    }

    #[test]
    fn identical_body_occurrences_keep_distinct_argument_roots() {
        let mut book = kept();
        let real = literal();
        let original = serde_json::to_vec(&real).unwrap();
        let first = invocation(&mut book, &real, vec![SymbolId(11)]);
        let second = invocation(&mut book, &real, vec![SymbolId(12)]);
        assert_ne!(symbol(&first), symbol(&second));
        assert_eq!(
            book.get_call(symbol(&first)).unwrap().parameters,
            [SymbolId(11)]
        );
        assert_eq!(
            book.get_call(symbol(&second)).unwrap().parameters,
            [SymbolId(12)]
        );
        let pair = HirExpr {
            kind: HirExprKind::Binary {
                op: BinOp::And,
                lhs: Box::new(real.clone()),
                rhs: Box::new(real.clone()),
            },
            ..real.clone()
        };
        let shadow = compose(
            &pair,
            &[
                (real.clone(), first.clone()),
                (real.clone(), second.clone()),
            ],
        );
        let HirExprKind::Binary { lhs, rhs, .. } = shadow.kind else {
            panic!("binary expected")
        };
        assert_eq!(*lhs, first);
        assert_eq!(*rhs, second);
        assert_eq!(serde_json::to_vec(&real).unwrap(), original);
    }

    #[test]
    fn argument_temp_and_later_generated_store_consume_separate_occurrences() {
        let mut book = kept();
        let real = literal();
        book.begin();
        let argument = invocation(&mut book, &real, vec![SymbolId(11)]);
        let result = invocation(&mut book, &real, vec![SymbolId(12)]);
        let anchor = Anchor::Assignment(SymbolId(21), Span::dummy());
        book.attach(anchor, &real, Some(argument.clone()));
        let pending = vec![assignment(21, real.clone()), assignment(22, real.clone())];
        let original = serde_json::to_vec(&pending).unwrap();
        book.finish(&read(22), &pending);
        assert_eq!(book.expression(anchor, &real), argument);
        assert_eq!(*assigned(&book.statement(&pending[0]).unwrap()), argument);
        assert_eq!(*assigned(&book.statement(&pending[1]).unwrap()), result);
        assert_eq!(serde_json::to_vec(&pending).unwrap(), original);
    }

    #[test]
    fn generated_branch_stores_keep_distinct_shadows_at_one_assignment_anchor() {
        let mut book = kept();
        let real = literal();
        book.begin();
        let first = invocation(&mut book, &real, vec![SymbolId(11)]);
        let second = invocation(&mut book, &real, vec![SymbolId(12)]);
        let actual = HirStmt::If {
            cond: read(10),
            then_branch: vec![assignment(22, real.clone())],
            else_branch: vec![assignment(22, real.clone())],
            span: Span::dummy(),
        };
        let original = serde_json::to_vec(&actual).unwrap();
        book.finish(&read(22), std::slice::from_ref(&actual));
        let HirStmt::If {
            then_branch,
            else_branch,
            ..
        } = book.statement(&actual).unwrap()
        else {
            panic!("if expected")
        };
        assert_eq!(*assigned(&then_branch[0]), first);
        assert_eq!(*assigned(&else_branch[0]), second);
        assert_eq!(serde_json::to_vec(&actual).unwrap(), original);
    }

    #[test]
    fn enclosing_call_uses_the_just_lowered_tail_not_first_equal_child() {
        let mut book = kept();
        let real = literal();
        book.begin();
        let first = invocation(&mut book, &real, vec![SymbolId(11)]);
        let tail = invocation(&mut book, &real, vec![SymbolId(12)]);
        book.call(&real, vec![SymbolId(13)]);
        book.finish(&real, &[]);
        let outer = book.last(&real).unwrap();
        let result = book
            .get_call(symbol(&outer))
            .unwrap()
            .result
            .as_ref()
            .unwrap();
        assert_eq!(result, &tail);
        assert_ne!(result, &first);
    }

    #[test]
    fn repeated_zero_argument_condition_attachments_fail_closed_without_union() {
        let mut book = kept();
        let real = literal();
        let first = invocation(&mut book, &real, vec![]);
        let second = invocation(&mut book, &real, vec![]);
        let anchor = Anchor::Condition(Span::dummy());
        book.attach(anchor, &real, Some(first.clone()));
        book.attach(anchor, &real, Some(first));
        assert_eq!(book.attachments[&anchor].len(), 1);
        book.attach(anchor, &real, Some(second));
        let result = book.expression(anchor, &real);
        assert_eq!(symbol(&result), SymbolId(u32::MAX));
        assert!(book.get_call(symbol(&result)).unwrap().result.is_none());
    }

    #[test]
    fn indistinguishable_generated_statement_trees_fail_closed_without_union() {
        let mut book = kept();
        let real = literal();
        let actual = HirStmt::If {
            cond: read(10),
            then_branch: vec![assignment(22, real.clone())],
            else_branch: vec![],
            span: Span::dummy(),
        };
        let original = serde_json::to_vec(&actual).unwrap();
        for _ in 0..2 {
            book.begin();
            invocation(&mut book, &real, vec![]);
            book.finish(&read(22), std::slice::from_ref(&actual));
        }
        let HirStmt::If {
            cond, then_branch, ..
        } = book.statement(&actual).unwrap()
        else {
            panic!("if expected")
        };
        assert_eq!(symbol(&cond), SymbolId(u32::MAX));
        assert_eq!(symbol(assigned(&then_branch[0])), SymbolId(u32::MAX));
        assert_eq!(serde_json::to_vec(&actual).unwrap(), original);
    }
}
