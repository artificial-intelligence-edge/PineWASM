//! A lower bound from requests actually executed in one run.
//! Discovery reports exact host pairs. This count also considers which
//! price and merge modes the call asks for, and allows for ticker aliases.
use super::{RequestFeed, RequestedSeries};
use crate::{
    chart_calendar_alignment, resample::CalendarAlignment, session::timeframe_in_seconds,
    vm_fault_location, RuntimeError, RuntimeErrorKind, Vm,
};
use pinewasm_csil::CsilInstr;
use pinewasm_hir::{
    BuiltinSeries, CurrencySelector, DynamicSecurity, SecuritySymbol, MAX_UNIQUE_REQUESTS,
};
use pinewasm_span::Span;
use std::collections::{HashMap, HashSet};

mod sites;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Context {
    seconds: i64,
    months: Option<u32>,
    gaps: bool,
    lookahead: bool,
}

impl Context {
    fn new(seconds: i64, calendar: CalendarAlignment, gaps: bool, lookahead: bool) -> Self {
        // Match the compiler's conservative period equivalence. A calendar
        // month differs from its nominal length in seconds.
        let months = match calendar {
            CalendarAlignment::Months(n) => Some(n),
            CalendarAlignment::Fixed | CalendarAlignment::Weeks(_) => None,
        };
        Self {
            seconds,
            months,
            gaps,
            lookahead,
        }
    }
}

#[derive(Default)]
struct Fields {
    fixed: Vec<BuiltinSeries>,
    dynamic: Vec<BuiltinSeries>,
    computed: bool,
}

impl Fields {
    fn minimum(&self) -> usize {
        // Each dynamic price is a scalar. Several fixed reads can be a
        // single tuple, so count at most one additional fixed expression.
        self.dynamic.len()
            + usize::from(self.computed || self.fixed.iter().any(|s| !self.dynamic.contains(s)))
    }

    fn add(&mut self, source: Option<BuiltinSeries>, dynamic: bool) -> usize {
        let before = self.minimum();
        let Some(source) = source else {
            self.computed = true;
            return self.minimum() - before;
        };
        let seen = if dynamic {
            &mut self.dynamic
        } else {
            &mut self.fixed
        };
        if !seen.contains(&source) {
            seen.push(source);
        }
        self.minimum() - before
    }
}

#[derive(Default)]
struct Symbols {
    fields: HashMap<String, Fields>,
    aliases: Tickers,
}

#[derive(Default)]
struct Tickers {
    // For the same short ticker, a name without an exchange may refer to
    // any one of the fully qualified names. Take the larger requirement.
    short_names: HashMap<String, [usize; 2]>,
    named: usize,
    unidentified_chart: usize,
}

impl Tickers {
    fn minimum(&self) -> usize {
        self.named.max(self.unidentified_chart)
    }

    fn add(&mut self, symbol: &str, extra: usize) -> usize {
        let before = self.minimum();
        let (ticker, qualified) = symbol
            .split_once(':')
            .map_or((symbol, 0), |(_, ticker)| (ticker, 1));
        let ticker = ticker.to_owned();
        if symbol.is_empty() {
            self.unidentified_chart += extra;
        } else {
            let counts = self.short_names.entry(ticker).or_default();
            self.named -= counts[0].max(counts[1]);
            counts[qualified] += extra;
            self.named += counts[0].max(counts[1]);
        }
        self.minimum() - before
    }
}

#[derive(Default)]
pub(super) struct Count {
    sites: Option<Vec<bool>>,
    external: HashSet<String>,
    intrabars: HashSet<(Context, String)>,
    // Each field of a requested tuple has its own instruction, and all of
    // them share the span of the one call.
    intrabar_calls: HashSet<(Context, Option<Span>)>,
    events: HashMap<String, Tickers>,
    by_context: HashMap<Context, Symbols>,
    minimum: usize,
}

impl Vm {
    fn count_price(
        &mut self,
        symbol: &str,
        context: Context,
        source: Option<BuiltinSeries>,
        dynamic: bool,
        pc: usize,
    ) -> Result<(), RuntimeError> {
        let symbol = if self.is_chart_symbol(symbol) {
            self.chart_tickerid().trim().to_ascii_uppercase()
        } else {
            symbol.trim().to_ascii_uppercase()
        };
        if self
            .request_feeds
            .count
            .by_context
            .get(&context)
            .is_none_or(|group| !group.fields.contains_key(&symbol))
        {
            // Context, two hash tables, the nine possible price fields and
            // two retained copies of the symbol (full and short).
            self.reserve_vm_bytes(1024usize.saturating_add(symbol.len().saturating_mul(2)), pc)?;
        }
        let prices = &mut self.request_feeds.count;
        let group = prices.by_context.entry(context).or_default();
        let mut entry = match group.fields.entry(symbol) {
            std::collections::hash_map::Entry::Occupied(entry) => entry,
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert_entry(Fields::default())
            }
        };
        let extra = entry.get_mut().add(source, dynamic);
        prices.minimum += group.aliases.add(entry.key(), extra);
        self.check_request_total(pc)
    }

    fn check_request_total(&self, pc: usize) -> Result<(), RuntimeError> {
        let prices = &self.request_feeds.count;
        if prices.minimum > MAX_UNIQUE_REQUESTS {
            return Err(self.fail(
                RuntimeErrorKind::Unsupported,
                format!("more than {MAX_UNIQUE_REQUESTS} unique request.*() calls in one run"),
                pc,
            ));
        }
        Ok(())
    }

    /// Count exact host keys only after resolution. Normalize aliases for the
    /// quota, without changing the host lookup. Legacy keys with separators
    /// inside an argument cannot prove distinctness.
    pub(super) fn count_external_key(
        &mut self,
        func: pinewasm_hir::RequestFunc,
        name: &str,
        pc: usize,
    ) -> Result<(), RuntimeError> {
        use pinewasm_hir::RequestFunc as F;
        let has_ticker = match func {
            F::Dividends | F::Earnings | F::Splits | F::Financial => true,
            F::CurrencyRate | F::Seed | F::Economic => false,
            F::Quandl | F::SecurityExpression => return Ok(()),
        };
        // A currency is a part of the call.
        let (code, key) = match CurrencySelector::parse(name) {
            Some(parts) if func.takes_currency() => (parts.code.unwrap_or_default(), parts.plain),
            _ => ("", name),
        };
        let Some((head, path)) = key.split_once('/') else {
            return Ok(());
        };
        let Some((first, tail)) = path.split_once('/') else {
            return Ok(());
        };
        if tail.bytes().filter(|&b| b == b'/').count() != usize::from(func == F::Financial) {
            return Ok(());
        }
        let chart;
        let first = if has_ticker && self.is_chart_symbol(first) {
            chart = self.chart_tickerid();
            chart.as_str()
        } else {
            first
        };
        let mut canonical = format!("{code} {head}/{}", first.trim());
        for part in tail.split('/') {
            canonical.push('/');
            canonical.push_str(part.trim());
        }
        canonical.make_ascii_uppercase();
        if !self.request_feeds.count.external.contains(&canonical) {
            // The key and, for a ticker, a second copy split between
            // the family and short name. Only the quota folds aliases.
            let bytes = if has_ticker {
                512usize.saturating_add(canonical.len().saturating_mul(2))
            } else {
                128usize.saturating_add(canonical.len())
            };
            self.reserve_vm_bytes(bytes, pc)?;
            let prices = &mut self.request_feeds.count;
            prices.minimum += if has_ticker {
                // A slash cannot enter the normalized key here. The
                // arity check above already excluded ambiguous spellings.
                let Some((family, path)) = canonical.split_once('/') else {
                    return Ok(());
                };
                let Some((ticker, field)) = path.split_once('/') else {
                    return Ok(());
                };
                prices
                    .events
                    .entry(format!("{family}/{field}"))
                    .or_default()
                    .add(ticker, 1)
            } else {
                1
            };
            prices.external.insert(canonical);
        }
        self.check_request_total(pc)
    }

    pub(super) fn count_dynamic_price(
        &mut self,
        symbol: &str,
        spec: DynamicSecurity,
        seconds: i64,
        calendar: CalendarAlignment,
        pc: usize,
    ) -> Result<(), RuntimeError> {
        let symbol = if spec.symbol == SecuritySymbol::Chart {
            ""
        } else {
            symbol
        };
        self.count_price(
            symbol,
            Context::new(seconds, calendar, spec.gaps_on, spec.lookahead_on),
            Some(spec.source),
            true,
            pc,
        )
    }

    // Fixed chart prices have no selector to cache. Mark each visited site
    // once so later bars and iterations need no string work.
    pub(crate) fn count_chart_price(
        &mut self,
        source: Option<BuiltinSeries>,
        seconds: i64,
        calendar: CalendarAlignment,
        gaps: bool,
        lookahead: bool,
        pc: usize,
    ) -> Result<(), RuntimeError> {
        if self.counts_request(pc) && !self.request_feeds.feeds.contains_key(&pc) {
            self.reserve_vm_bytes(64, pc)?;
            self.count_price(
                "",
                Context::new(seconds, calendar, gaps, lookahead),
                source,
                false,
                pc,
            )?;
            self.request_feeds.feeds.insert(pc, RequestFeed::Chart);
        }
        Ok(())
    }

    pub(crate) fn count_intrabars(
        &mut self,
        selector: &str,
        pc: usize,
        budget: &mut u64,
    ) -> Result<(), RuntimeError> {
        self.prepare_request_counts(pc, budget)?;
        if !self.counts_request(pc) || self.request_feeds.feeds.contains_key(&pc) {
            return Ok(());
        }
        // This instruction always reads the chart symbol. Both Pine
        // spellings and the empty chart selector name the same feed.
        let mut split = selector.split('/');
        let (Some("security_lower_tf"), Some(_), Some(period), Some(source), None) = (
            split.next(),
            split.next(),
            split.next(),
            split.next(),
            split.next(),
        ) else {
            return Ok(());
        };
        if period.is_empty() {
            return Ok(());
        }
        self.count_intrabar_call(period, source, pc)
    }

    /// Count a lower-timeframe request that runs as a program: once for all its outputs.
    /// Each call has a program of its own, so two of them can hold the same expression.
    /// Those of one timeframe share a count, as on higher timeframes.
    pub(crate) fn count_intrabar_program(
        &mut self,
        program: u32,
        pc: usize,
        budget: &mut u64,
    ) -> Result<(), RuntimeError> {
        self.prepare_request_counts(pc, budget)?;
        if !self.counts_request(pc) || self.request_feeds.feeds.contains_key(&pc) {
            return Ok(());
        }
        let request = self.program.request_programs.get(program as usize);
        let Some(feed) = request.and_then(|request| request.intrabars.as_ref()) else {
            return Ok(());
        };
        let period = feed.timeframe.clone();
        self.count_intrabar_call(&period, "", pc)
    }

    fn count_intrabar_call(
        &mut self,
        period: &str,
        source: &str,
        pc: usize,
    ) -> Result<(), RuntimeError> {
        let seconds = timeframe_in_seconds(period);
        let context = Context::new(seconds, chart_calendar_alignment(period), false, false);
        self.reserve_vm_bytes(256usize.saturating_add(source.len()), pc)?;
        let source_map = &self.program.main().source_map;
        let (_, _, call) = vm_fault_location::fault_location(self.bar, pc, source_map);
        let prices = &mut self.request_feeds.count;
        // Count a call by its first field. Two tuples that start with the
        // same field share a count, which keeps this a lower bound.
        if prices.intrabar_calls.insert((context, call)) {
            prices.minimum += usize::from(prices.intrabars.insert((context, source.to_owned())));
        }
        self.request_feeds.feeds.insert(pc, RequestFeed::Chart);
        self.check_request_total(pc)
    }

    // Resolve the actual selected name first, before a legacy host may
    // supply the same samples under an input's default. Strip the known
    // suffix from the right so a symbol containing slashes remains intact.
    pub(super) fn count_host_request(
        &mut self,
        series: &RequestedSeries,
        pc: usize,
    ) -> Result<(), RuntimeError> {
        if !self.counts_request(pc) {
            return Ok(());
        }
        let Some(name) = series.name.as_deref() else {
            return Ok(());
        };
        let source = match self.program.main().code.get(pc) {
            Some(
                CsilInstr::ReadRequest {
                    func: pinewasm_hir::RequestFunc::SecurityExpression,
                    ..
                }
                | CsilInstr::ReadSecurityExpr { .. },
            ) => None,
            Some(CsilInstr::ReadRequest { func, .. }) => {
                return self.count_external_key(*func, name, pc)
            }
            Some(CsilInstr::ReadSecurity { source, .. }) => Some(*source),
            _ => return Ok(()),
        };
        let (path, gaps, lookahead) = if let Some(rest) = name.strip_prefix("security_expression/")
        {
            let mut parts = rest.rsplitn(4, '/');
            let (Some(_), Some(lookahead), Some(gaps), Some(path)) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            else {
                return Ok(());
            };
            (path, gaps == "gaps_on", lookahead == "lookahead_on")
        } else if let Some((path, _)) = name
            .strip_prefix("security/")
            .and_then(|s| s.rsplit_once('/'))
        {
            (path, false, false)
        } else {
            return Ok(());
        };
        let Some((symbol, timeframe)) = path.rsplit_once('/') else {
            return Ok(());
        };
        let context = Context::new(
            timeframe_in_seconds(timeframe),
            chart_calendar_alignment(timeframe),
            gaps,
            lookahead,
        );
        self.count_price(symbol, context, source, false, pc)
    }
}
