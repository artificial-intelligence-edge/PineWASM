//! Compile-time provenance for automatic style color selectors.
//! Series selection between known choices is distinct from calculating a
//! runtime color. No runtime VM values participate in this classification.
use crate::*;
use pinewasm_hir::{StyleColorPaletteEntry, StyleColorSource};

type Origins<'a> = HashMap<SymbolId, Vec<&'a HirExpr>>;

#[derive(Clone, Copy)]
enum Family {
    Plot,
    Visual,
    Fill,
}
type Output<'a> = (Family, u32, &'a [(PlotColorRole, HirExpr)]);

fn collect<'a>(body: &'a [HirStmt], origins: &mut Origins<'a>, outputs: &mut Vec<Output<'a>>) {
    for statement in body {
        match statement {
            HirStmt::Assign { symbol, value, .. } if value.ty == Type::Color => {
                origins.entry(*symbol).or_default().push(value);
            }
            HirStmt::Destructure { targets, value, .. } => {
                if let HirExprKind::Tuple { elements } = &value.kind {
                    for (symbol, expr) in targets.iter().zip(elements) {
                        if expr.ty == Type::Color {
                            origins.entry(*symbol).or_default().push(expr);
                        }
                    }
                }
            }
            HirStmt::Plot { slot, colors, .. } => outputs.push((Family::Plot, slot.0, colors)),
            HirStmt::Visual { slot, colors, .. } => outputs.push((Family::Visual, slot.0, colors)),
            HirStmt::Fill { slot, colors, .. } => outputs.push((Family::Fill, slot.0, colors)),
            HirStmt::If {
                then_branch,
                else_branch,
                ..
            } => {
                collect(then_branch, origins, outputs);
                collect(else_branch, origins, outputs);
            }
            HirStmt::For { body, .. } | HirStmt::While { body, .. } => {
                collect(body, origins, outputs);
            }
            _ => {}
        }
    }
}

/// The distinct color choices of one output argument, in the order they are
/// first reached.
#[derive(Default)]
struct Sources {
    found: Vec<StyleColorSource>,
    seen: HashSet<(Option<u32>, [u8; 3], u64)>,
}

impl Sources {
    fn add(&mut self, source: StyleColorSource) {
        let key = match source {
            StyleColorSource::Constant { r, g, b, t } => {
                // Two choices are one when they compare equal: `-0.0` is
                // `0.0` (adding zero drops the sign).
                (None, [r, g, b], (t + 0.0).to_bits())
            }
            StyleColorSource::Input { input } => (Some(input), [0; 3], 0),
        };
        if self.seen.insert(key) {
            self.found.push(source);
        }
    }
}

impl Analyzer<'_> {
    /// The colors `expr` can select, or `None` when one of them is calculated
    /// at run time.
    ///
    /// The answer is the set of leaves reachable through variables and
    /// branches, so each variable is entered once per call however many paths
    /// lead to it: a chain of `c1 = cond ? c0 : c0` lines has a path count
    /// that doubles with every line. The walk keeps its own list of pending
    /// expressions because a chain of variables nests as deeply as all of its
    /// values together, which no per-expression limit bounds. Later branches
    /// are pushed first, so the leaves come out in source order.
    fn automatic_color_sources(
        &self,
        expr: &HirExpr,
        origins: &Origins<'_>,
    ) -> Option<Vec<StyleColorSource>> {
        let mut sources = Sources::default();
        let mut entered = HashSet::new();
        let mut pending = vec![expr];
        while let Some(expr) = pending.pop() {
            match &expr.kind {
                HirExprKind::ConstColor { r, g, b, t } => {
                    sources.add(StyleColorSource::Constant {
                        r: *r,
                        g: *g,
                        b: *b,
                        t: *t,
                    });
                }
                HirExprKind::ConstNa => {}
                HirExprKind::ReadInput { input } => {
                    let declaration = self.inputs.get(*input as usize)?;
                    if declaration.kind != InputKind::Color {
                        return None;
                    }
                    sources.add(StyleColorSource::Input { input: *input });
                }
                HirExprKind::ReadVar { symbol, .. }
                | HirExprKind::ReadVarDynamic { symbol, .. } => {
                    // A persistent color may retain a previous choice through
                    // a self-read. Its initializer and other writes still
                    // contribute.
                    if entered.insert(*symbol) {
                        pending.extend(origins.get(symbol)?.iter().rev());
                    }
                }
                HirExprKind::Ternary { then_e, else_e, .. } => {
                    pending.push(else_e);
                    pending.push(then_e);
                }
                HirExprKind::MaterializeHistory { expr, .. }
                | HirExprKind::MaterializeHistoryDynamic { expr, .. } => pending.push(expr),
                HirExprKind::CallPure {
                    func: PureFunc::CastColor,
                    args,
                } => pending.push(args.first()?),
                _ => {
                    let InputValue::Color { r, g, b, t } = self.const_input_value_from_hir(expr)?
                    else {
                        return None;
                    };
                    sources.add(StyleColorSource::Constant { r, g, b, t });
                }
            }
        }
        Some(sources.found)
    }

    pub(crate) fn finalize_automatic_colors(&mut self, body: &[HirStmt]) {
        let mut origins = HashMap::new();
        let mut outputs = Vec::new();
        collect(body, &mut origins, &mut outputs);
        let mut palettes = Vec::new();
        let mut all_known = true;
        for (family, slot, colors) in outputs {
            let mut palette = Vec::new();
            let mut known = true;
            for (role, expr) in colors {
                if expr.ty != Type::Color {
                    continue;
                }
                match self.automatic_color_sources(expr, &origins) {
                    Some(sources) => {
                        palette.extend(sources.into_iter().map(|source| StyleColorPaletteEntry {
                            role: *role,
                            source,
                            resolved_color: None,
                        }));
                    }
                    None => known = false,
                }
            }
            all_known &= known;
            let has_color = colors.iter().any(|(_, expr)| expr.ty == Type::Color);
            palettes.push((family, slot, palette, has_color));
        }
        let editable = !self.dynamic_color_calculation && all_known;
        for (family, slot, palette, has_color) in palettes {
            let style = match family {
                Family::Plot => &mut self.plots[slot as usize].style,
                Family::Visual => &mut self.visuals[slot as usize].style,
                Family::Fill => &mut self.fills[slot as usize].style,
            };
            style.color_editable = editable && (!has_color || !palette.is_empty());
            style.color_palette = palette;
        }
    }
}
