//! A lower bound on unique requests needed by plotted values. The compiler
//! has no account plan. Reject only what exceeds even the largest allowance.

use crate::temporal_fixedness::loop_written_symbols;
use crate::*;

use pinewasm_hir::{CurrencySelector, IntAggregate, MAX_UNIQUE_REQUESTS};

/// The checker has already resolved defaults and equivalent timeframe
/// spellings. Omit unknown dimensions so they cannot prove distinctness.
#[derive(PartialEq, Eq, Hash)]
pub(super) enum Feed {
    Price(BuiltinSeries),
    PriceTuple(Vec<BuiltinSeries>),
    /// Count at least one computed value per resolved context. Two
    /// different spellings can lower to the same tree.
    Computation,
    /// The first price of a lower-timeframe request, or `None` for one that runs as a
    /// program. Two programs can hold the same expression.
    Intrabars(Option<BuiltinSeries>),
    External(RequestFunc, String),
}

#[derive(PartialEq, Eq, Hash)]
pub(super) struct Identity {
    pub symbol: Option<String>,
    pub seconds: i64,
    pub months: Option<u32>,
    pub gaps: bool,
    pub lookahead: bool,
}

#[derive(PartialEq, Eq)]
pub(super) struct Site {
    pub feed: Feed,
    pub identity: Identity,
}

impl Site {
    /// Before the merge suffix is applied, a host selector has a reserved
    /// head, an optional literal ticker and one or two fixed fields. Both
    /// chart markers can resolve to the same ticker. Skip ambiguous slashes.
    pub(super) fn external(func: RequestFunc, selector: &str, span: Span) -> Option<Self> {
        let (has_symbol, fields) = match func {
            RequestFunc::Dividends | RequestFunc::Earnings | RequestFunc::Splits => (true, 1),
            RequestFunc::Financial => (true, 2),
            RequestFunc::Economic | RequestFunc::CurrencyRate | RequestFunc::Seed => (false, 2),
            RequestFunc::Quandl | RequestFunc::SecurityExpression => return None,
        };
        // The code of a currency is a part of the call. The chart's own currency can be
        // the one that another call names.
        let (code, selector) = match CurrencySelector::parse(selector) {
            Some(parts) if func.takes_currency() => (Some(parts.code?), parts.plain),
            _ => (None, selector),
        };
        // Reusing a large constant at many call sites must not multiply
        // its retained text. Literal components fit the written call.
        if selector
            .split('/')
            .any(|part| part.len() > span.len() as usize)
        {
            return None;
        }
        let mut parts = selector.split('/');
        let head = parts.next()?;
        let symbol = if has_symbol && head == func.member() {
            let ticker = parts.next()?.trim();
            (!ticker.is_empty()).then(|| ticker.to_ascii_uppercase())
        } else {
            None
        };
        let mut key = parts.next()?.trim().to_ascii_uppercase();
        if fields == 2 {
            key.push('/');
            key.push_str(&parts.next()?.trim().to_ascii_uppercase());
        }
        if parts.next().is_some() {
            return None;
        }
        if let Some(code) = code {
            key = format!("{code}/{key}");
        }
        Some(Self {
            feed: Feed::External(func, key),
            identity: Identity {
                symbol,
                seconds: 0,
                months: None,
                gaps: false,
                lookahead: false,
            },
        })
    }
}

/// A chart or input symbol can equal a literal. Similarly "A" can
/// resolve to "EX:A". An unknown timeframe can equal a fixed one.
/// Take the largest lower bound across potentially overlapping pools.
#[derive(Default)]
struct Family<'a> {
    pools: HashMap<(Option<bool>, bool), HashSet<&'a Identity>>,
    minimum: usize,
}

impl<'a> Family<'a> {
    fn include(&mut self, site: &'a Site) -> usize {
        let qualified = site.identity.symbol.as_ref().map(|s| s.contains(':'));
        let unknown_time = site.identity.seconds == 0;
        let pool = self.pools.entry((qualified, unknown_time)).or_default();
        pool.insert(&site.identity);
        let before = self.minimum;
        self.minimum = before.max(pool.len());
        self.minimum - before
    }
}

#[derive(Default)]
struct Required<'a> {
    /// Variables whose current values flow to an unconditional plot.
    live: HashSet<SymbolId>,
    /// Prove each tuple at its own site before sharing identical requests.
    pending_fields: HashMap<Span, Vec<BuiltinSeries>>,
    // Distinct APIs and requested fields count together. A library contributes
    // even when its call duplicates a request in the main script.
    families: HashMap<(pinewasm_span::SourceId, &'a Feed), Family<'a>>,
    minimum: usize,
}

impl<'a> Required<'a> {
    fn value(&mut self, value: &HirExpr, sites: &'a HashMap<Span, Option<Site>>) -> Option<Span> {
        match &value.kind {
            HirExprKind::ReadVar { symbol, offset: 0 } => {
                self.live.insert(*symbol);
            }
            HirExprKind::ReadSecurity { .. }
            | HirExprKind::ReadSecurityExpr { .. }
            | HirExprKind::ReadRequestProgram { .. }
            | HirExprKind::ReadDynamicSecurity { .. }
            | HirExprKind::ReadRequest { .. }
            | HirExprKind::ReadSecurityLowerTf { .. }
            | HirExprKind::ReadLowerTfProgram { .. } => {
                let site = sites.get(&value.span)?.as_ref()?;
                if let Feed::PriceTuple(fields) = &site.feed {
                    // Lowering splits one tuple into separate reads. Only use
                    // the whole expression after observing every field.
                    let HirExprKind::ReadSecurity { source, .. } = &value.kind else {
                        return None;
                    };
                    let pending = self
                        .pending_fields
                        .entry(value.span)
                        .or_insert_with(|| fields.clone());
                    let index = pending.iter().position(|field| field == source)?;
                    pending.swap_remove(index);
                    if !pending.is_empty() {
                        return None;
                    }
                }
                let family = self
                    .families
                    .entry((value.span.source, &site.feed))
                    .or_default();
                self.minimum += family.include(site);
                if self.minimum > MAX_UNIQUE_REQUESTS {
                    return Some(value.span);
                }
            }
            HirExprKind::LimitRequest { read, .. } => return self.value(read, sites),
            HirExprKind::TaCall { source, .. } | HirExprKind::TaCallDynamic { source, .. } => {
                return self.value(source, sites);
            }
            HirExprKind::CallTaState { args, .. }
            | HirExprKind::CallPure {
                func: PureFunc::MathMin | PureFunc::MathMax | PureFunc::MathAvg | PureFunc::MathSqrt,
                args,
            } => return args.iter().find_map(|arg| self.value(arg, sites)),
            HirExprKind::CallPure {
                func: PureFunc::MathAbs | PureFunc::Nz,
                args,
            }
            | HirExprKind::CallCollection {
                func:
                    CollectionFunc::ArraySize
                    | CollectionFunc::ArrayGet
                    | CollectionFunc::ArraySum
                    | CollectionFunc::IntAggregate(IntAggregate::ArraySum)
                    | CollectionFunc::ArrayAvg,
                args,
            } => return self.value(args.first()?, sites),
            HirExprKind::IntToFloat(operand) | HirExprKind::Unary { operand, .. } => {
                return self.value(operand, sites);
            }
            HirExprKind::Binary { op, lhs, rhs } if !matches!(op, BinOp::And | BinOp::Or) => {
                return self.value(lhs, sites).or_else(|| self.value(rhs, sites));
            }
            // A selector in an untaken branch, an unused argument or an
            // unobserved tuple element does not prove a request executes.
            _ => {}
        }
        None
    }
}

impl Analyzer<'_> {
    /// A helper can be expanded with different arguments at the same
    /// source span. Never use a later expansion to count an earlier one.
    pub(super) fn record_request(&mut self, span: Span, site: Option<Site>) {
        if self.inside_request {
            return;
        }
        self.request_sites
            .entry(span)
            .and_modify(|old| {
                if *old != site {
                    *old = None;
                }
            })
            .or_insert(site);
    }

    pub(super) fn check_request_limit(&mut self, body: &[HirStmt]) {
        if self.request_sites.len() <= MAX_UNIQUE_REQUESTS {
            return;
        }
        let mut required = Required::default();
        // Work backwards so overwriting a name kills its earlier value and
        // an unused declaration contributes nothing. Do not follow a value
        // past an uncertain write or into an initialize-once declaration.
        let reachable = body
            .iter()
            .position(|stmt| matches!(stmt, HirStmt::RuntimeError { .. }))
            .unwrap_or(body.len());
        for statement in body[..reachable].iter().rev() {
            let value = match statement {
                HirStmt::Plot { value, .. } => value,
                HirStmt::Assign { symbol, value, .. } if required.live.remove(symbol) => {
                    let target = &self.symbols[symbol.0 as usize];
                    if target.persistent || target.varip {
                        continue;
                    }
                    value
                }
                HirStmt::If { .. } | HirStmt::For { .. } | HirStmt::While { .. }
                    if !required.live.is_empty() =>
                {
                    for symbol in loop_written_symbols(std::slice::from_ref(statement)) {
                        required.live.remove(&symbol);
                    }
                    continue;
                }
                _ => continue,
            };
            if let Some(span) = required.value(value, &self.request_sites) {
                let api = if required.families.keys().all(|(_, feed)| {
                    matches!(
                        feed,
                        Feed::Price(_) | Feed::PriceTuple(_) | Feed::Computation
                    )
                }) {
                    "request.security"
                } else {
                    "request.*"
                };
                self.error(
                    codes::E0242,
                    format!("plotted values require more than {MAX_UNIQUE_REQUESTS} unique `{api}` calls"),
                    span,
                    "reduce the number of distinct requests used by the script",
                );
                return;
            }
        }
    }
}
