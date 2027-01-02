//! Resolve fixed request selectors once per run. A price request whose symbol or
//! timeframe is read each time the call runs resolves each pair of them once per
//! call site.
//!
//! A `request.*` instruction names the host's series by a selector, such as
//! `security/NASDAQ:AAPL/1D/close`. Parts of it can be known only in the run: the
//! chart's own symbol and timeframe, an input, or a tree
//! ([`pinewasm_hir::request_tree`]) over inputs and the chart's properties. A
//! symbol that the run works out can be the chart's own. The request then reads
//! the chart's bars, as one for `syminfo.tickerid` does.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use pinewasm_csil::{CsilInstr, InputActiveExpr, InputValue};
use pinewasm_hir::{
    is_request_currency_code,
    request_tree::{
        is_exact_input, is_worked_out, request_tree_is_constant, request_tree_measured_timeframes,
        request_tree_reads_chart, RequestCall, BASE_CURRENCY_PREFIX, INPUT_TREE_PREFIX,
        MAX_REQUEST_TREE_DEPTH, RUN_TREE_PREFIX,
    },
    CurrencyOperand, CurrencySelector, InputActiveBinaryOp, InputActiveUnaryOp, RequestFunc,
    MAX_INPUT_ACTIVE_STRING_BYTES, NO_CURRENCY,
};
use pinewasm_mir::Value;

use crate::{
    chart_calendar_alignment, session::timeframe_in_seconds, vm_ops, RuntimeError,
    RuntimeErrorKind, SecurityTimeframe, Vm,
};

mod limit;

/// The most hex digits of a tree.
const MAX_TREE_DIGITS: usize = 128 * 1024;

/// Where the requests of a run take their values. Inputs and the chart's symbol and
/// timeframe are fixed for a run, so realtime ticks keep the entries.
#[derive(Default)]
pub(crate) struct RequestFeeds {
    /// Selected requests across this entire run, including its live ticks.
    count: limit::Count,
    /// By the instruction offset of a run-constant request.
    feeds: HashMap<usize, RequestFeed>,
    /// Per-site, per-execution selectors first seen on historical bars.
    dynamic: HashMap<(usize, String, String), DynamicFeed>,
    /// First-use order for the host. Different sites can share a feed.
    pub(super) discovered: Vec<crate::RequestedFeed>,
    by_name: HashMap<String, HashMap<String, usize>>,
    /// The series that the other requests named in the run on historical bars, and
    /// those in a currency, in first-use order, and the same names to look them up by.
    pub(super) requested_data: Vec<crate::RequestedData>,
    /// It also has the names of fixed requests that a live bar read this way.
    named_data: HashSet<String>,
    /// The fixed requests that ran for the first time on a live bar. History did
    /// not read what they name.
    first_run_live: HashSet<usize>,
    /// The names of the host's series that the script's requests ask for, once a
    /// request has to know them.
    requested: Option<HashSet<String>>,
    /// At most the nine plain-price source names, each a static string.
    dynamic_prices: HashSet<&'static str>,
}

impl RequestFeeds {
    /// Whether a fixed request read the host's series `name` on a historical bar.
    fn fixed_request_read(&self, name: &str) -> bool {
        self.feeds.iter().any(|(pc, feed)| {
            matches!(feed, RequestFeed::Host(read) if **read == *name)
                && !self.first_run_live.contains(pc)
        })
    }
}

/// What a name in [`RequestFeeds::requested_data`] takes besides its two copies.
const REQUESTED_DATA_OVERHEAD: usize = 128;

/// `name` as a message shows it.
fn shortened(name: &str) -> std::borrow::Cow<'_, str> {
    const SHOWN: usize = 120;
    match name.char_indices().nth(SHOWN) {
        Some((end, _)) => format!("{}...", &name[..end]).into(),
        None => name.into(),
    }
}

/// Where a request takes its values.
enum RequestFeed {
    /// The host's series of this name. A request reads `na` when there is none.
    Host(Box<str>),
    /// The chart's own bars: the symbol that the run worked out is the chart's.
    Chart,
}

/// The host's series that a request asks for in this run.
struct RequestedSeries {
    /// Its name. The symbol `na`, which is the chart's own, has none.
    name: Option<String>,
    /// Whether the run worked the symbol out to be the chart's own.
    is_charts: bool,
    /// Where the symbol is an input, the name of the series for the input's default.
    default: Option<String>,
}

impl RequestedSeries {
    /// The series `name`, of a symbol that is always the host's.
    fn named(name: String) -> Self {
        Self {
            name: Some(name),
            is_charts: false,
            default: None,
        }
    }
}

/// A timeframe that the run worked out.
struct WorkedOutTimeframe {
    /// The string, or `None` for `na` and `""`, which ask for the chart's own.
    text: Option<String>,
    /// Whether a request for the chart's own symbol reads the chart's bars as they
    /// are: there is no string, or it was worked out from the chart's properties and
    /// has the length and the calendar unit of the chart's own timeframe.
    is_charts: bool,
}

/// The parts of a `request.security` selector.
struct SecuritySelector<'s> {
    /// `security`, or `security_expression` for a compound expression.
    head: &'static str,
    symbol: &'s str,
    timeframe: SelectorTimeframe<'s>,
    /// The source, or the merge modes and the expression.
    tail: &'s str,
}

enum SelectorTimeframe<'s> {
    Chart,
    /// The string input that is the timeframe.
    Input(u32),
    /// The timeframe itself, or its tree.
    Text(&'s str),
}

impl<'s> SecuritySelector<'s> {
    /// The parts of `selector`, or `None` when it is not one of
    /// `request.security`. A symbol that is an input begins with `default`.
    fn parse(selector: &'s str, default: Option<&str>) -> Option<Self> {
        let (head, rest) = selector.split_once('/')?;
        let kind = head.strip_prefix("security")?;
        // The merge modes come before an expression, which has a slash itself when
        // it divides. So may the symbol of a host.
        let (head, kind, at) = match kind.strip_prefix("_expression") {
            Some(kind) => ("security_expression", kind, rest.rfind("/gaps_")?),
            None => ("security", kind, rest.rfind('/')?),
        };
        let (rest, tail) = (&rest[..at], &rest[at + 1..]);
        let (symbol, timeframe) = match kind {
            "" => {
                let (symbol, timeframe) = match default {
                    Some(default) => (
                        rest.get(..default.len())?,
                        rest.strip_prefix(default)?.strip_prefix('/')?,
                    ),
                    None if is_worked_out(rest) => rest.split_once('/')?,
                    None => rest.rsplit_once('/')?,
                };
                (symbol, SelectorTimeframe::Text(timeframe))
            }
            "_chart" => (rest, SelectorTimeframe::Chart),
            "_input" => {
                let (input, symbol) = rest.split_once('/')?;
                (symbol, SelectorTimeframe::Input(input.parse().ok()?))
            }
            _ => return None,
        };
        Some(Self {
            head,
            symbol,
            timeframe,
            tail,
        })
    }

    /// The host's name for the series of `symbol` on `timeframe`.
    fn name(&self, symbol: &str, timeframe: &str) -> String {
        format!("{}/{symbol}/{timeframe}/{}", self.head, self.tail)
    }
}

/// Where one call takes the price of one pair of symbol and timeframe.
enum DynamicFeed {
    /// The host supplied nothing for it: the call reads `na`.
    Missing,
    /// The host's `requestFeeds` bars of this symbol and timeframe.
    SuppliedBars {
        symbol: Box<str>,
        timeframe: Box<str>,
    },
    /// The host's `requestData` series of this name.
    Host(Box<str>),
    /// The chart's own bars on this timeframe.
    Chart(SecurityTimeframe),
}

/// The symbol and the timeframe that a call asks for, with what an empty or
/// chart-relative operand stands for.
struct RequestedPair {
    symbol: String,
    timeframe: String,
    /// The call asks for the chart, or gives an empty symbol.
    chart_symbol: bool,
    /// The timeframe follows the chart's.
    chart_period: bool,
}

impl Vm {
    fn dynamic_operand(&mut self, name: &str, pc: usize) -> Result<String, RuntimeError> {
        match self.pop(pc)? {
            Value::String(text) => Ok(text),
            Value::Na => Err(self.fail(
                RuntimeErrorKind::Unsupported,
                format!("request.security: the {name} is na"),
                pc,
            )),
            _ => Err(self.fail(
                RuntimeErrorKind::TypeMismatch,
                format!("request.security: expected a string {name}"),
                pc,
            )),
        }
    }

    /// Read the price that the symbol and timeframe on the stack select. A
    /// call resolves each pair once, on its first historical visit, and keeps
    /// the result: a live bar cannot start a new one.
    pub(crate) fn exec_dynamic_security(
        &mut self,
        spec: pinewasm_hir::DynamicSecurity,
        pc: usize,
        budget: &mut u64,
    ) -> Result<(), RuntimeError> {
        let period = self.dynamic_operand("timeframe", pc)?;
        let symbol = self.dynamic_operand("symbol", pc)?;
        let bytes = symbol.len().saturating_add(period.len());
        self.charge_extra_work(budget, bytes as u64, pc)?;
        let key = (pc, symbol, period);
        let replaying = self.replaying_request_tick();
        let resolved = if let Some(feed) = self.request_feeds.dynamic.get(&key) {
            feed
        } else {
            if self.realtime_active {
                return Err(self.fail(
                    RuntimeErrorKind::Unsupported,
                    "request.security cannot start a new symbol or timeframe on a realtime bar"
                        .into(),
                    pc,
                ));
            }
            // Deterministic logical allowance for this site's key, resolved
            // value and hash table overhead. Count retained selector text too.
            const ENTRY_OVERHEAD: usize = 192;
            self.reserve_vm_bytes(ENTRY_OVERHEAD.saturating_add(bytes), pc)?;
            let pair = self.requested_pair(spec, &key.1, &key.2);
            self.prepare_request_counts(pc, budget)?;
            let feed = self.dynamic_feed(spec, &pair, pc)?;
            self.record_dynamic_feed(pair, !matches!(feed, DynamicFeed::Missing), pc)?;
            &*self.request_feeds.dynamic.entry(key).or_insert(feed)
        };
        let value = match resolved {
            DynamicFeed::Missing => Value::Na,
            DynamicFeed::SuppliedBars { symbol, timeframe } => {
                if replaying {
                    return Err(self.fail(
                        RuntimeErrorKind::Unsupported,
                        "request.security cannot replay supplied bars on historical ticks".into(),
                        pc,
                    ));
                }
                // Another symbol can trade while the chart is closed. Read the
                // newest bar that has closed by the end of this chart bar, so
                // that neither a later price nor a later chart bar matters.
                let feed = &self.data.request_feeds[&**symbol][&**timeframe];
                let now = self.data.time_close_at(self.bar);
                let closed = feed.time_close.partition_point(|&close| close <= now);
                let price = closed.checked_sub(1).and_then(|bar| {
                    Self::htf_source_value(&crate::resample::host_bar(feed, bar), spec.source)
                });
                let steps = usize::BITS - feed.time_close.len().leading_zeros();
                self.charge_extra_work(budget, u64::from(steps), pc)?;
                price.map_or(Value::Na, Value::from_f64)
            }
            DynamicFeed::Host(name) => {
                if replaying {
                    return Err(self.fail(
                        RuntimeErrorKind::Unsupported,
                        "request.security cannot replay per-bar host data on historical ticks"
                            .into(),
                        pc,
                    ));
                }
                self.data
                    .request_data
                    .get(&**name)
                    .and_then(|series| series.get(self.bar))
                    .copied()
                    .map_or(Value::Na, Value::from_f64)
            }
            DynamicFeed::Chart(axes) => {
                let (seconds, calendar, relative) = *axes;
                self.on_chart_feed(|vm| {
                    vm.read_security(
                        spec.source,
                        seconds,
                        calendar,
                        relative,
                        spec.gaps_on,
                        spec.lookahead_on,
                        pc,
                        budget,
                    )
                })?
            }
        };
        self.push(value, pc)
    }

    /// Read the host series that the identifiers and the currency on the stack name.
    /// The name is the one that a call with the same constants looks up.
    pub(crate) fn exec_dynamic_request(
        &mut self,
        func: RequestFunc,
        currency: CurrencyOperand,
        pc: usize,
        budget: &mut u64,
    ) -> Result<(), RuntimeError> {
        let mistyped = |vm: &Self, expected: &str| {
            let message = format!("request.{}: expected {expected}", func.member());
            vm.fail(RuntimeErrorKind::TypeMismatch, message, pc)
        };
        let code = match currency.is_given().then(|| self.pop(pc)).transpose()? {
            None => None,
            Some(Value::String(code)) => Some(code),
            Some(Value::Na) => {
                let message = format!("request.{}: `currency` is na", func.member());
                return Err(self.fail(RuntimeErrorKind::Unsupported, message, pc));
            }
            Some(_) => return Err(mistyped(self, "a string currency")),
        };
        let ignores_invalid = match self.pop(pc)? {
            Value::Bool(ignores) => ignores,
            Value::Na => false,
            _ => return Err(mistyped(self, "a bool")),
        };
        let params = func.identifiers();
        let mut identifiers = Vec::with_capacity(params.len());
        for _ in params {
            identifiers.push(match self.pop(pc)? {
                Value::String(text) => Some(text),
                Value::Na => None,
                _ => return Err(mistyped(self, "a string identifier")),
            });
        }
        identifiers.reverse();
        let mut name = func.member().to_owned();
        let bytes = identifiers.iter().flatten().map(|text| text.len() + 1);
        let bytes = bytes.fold(name.len(), usize::saturating_add);
        let compared = code.as_ref().map_or(0, String::len);
        self.charge_extra_work(budget, bytes.saturating_add(compared) as u64, pc)?;
        // A symbol cannot make a currency right that is none, except the chart's own.
        if let Some(code) = code.as_deref() {
            self.in_own_series(code, *code == *self.data.syminfo.currency)
                .map_err(|why| self.no_currency(func, &why, pc))?;
        }
        if let Some(missing) = identifiers.iter().position(Option::is_none) {
            if ignores_invalid {
                return self.push(Value::Na, pc);
            }
            return Err(self.fail(
                RuntimeErrorKind::Unsupported,
                format!("request.{}: `{}` is na", func.member(), params[missing]),
                pc,
            ));
        }
        // A currency is worth one of itself, without data from the host.
        if func == pinewasm_hir::RequestFunc::CurrencyRate && identifiers[0] == identifiers[1] {
            return self.push(Value::from_f64(1.0), pc);
        }
        let mut qualifies = None;
        if let Some(code) = code.as_deref() {
            let own = if *code == *self.data.syminfo.currency {
                let info = &self.data.syminfo;
                let names = [
                    &info.tickerid,
                    &info.main_tickerid,
                    &info.prefix,
                    &info.ticker,
                ];
                let compared = names.iter().map(|name| name.len() as u64).sum();
                self.charge_extra_work(budget, compared, pc)?;
                let symbol = identifiers[0].as_deref().unwrap_or_default();
                self.is_chart_symbol(symbol)
            } else {
                false
            };
            let apart = self
                .in_own_series(code, own)
                .map_err(|why| self.no_currency(func, &why, pc))?;
            qualifies = apart.then_some(code);
        }
        let prefix = qualifies.map_or(0, CurrencySelector::name_bytes);
        if bytes.saturating_add(prefix) > pinewasm_hir::MAX_REQUEST_KEY_BYTES {
            return Err(self.fail(
                RuntimeErrorKind::Unsupported,
                format!(
                    "request.{}: its identifiers{} take more than {} bytes",
                    func.member(),
                    if prefix > 0 { " and its currency" } else { "" },
                    pinewasm_hir::MAX_REQUEST_KEY_BYTES
                ),
                pc,
            ));
        }
        name.reserve_exact(bytes - name.len());
        for text in identifiers.iter().flatten() {
            name.push('/');
            name.push_str(text);
        }
        if let Some(code) = qualifies {
            let (code, plain) = (Some(code), &*name);
            name = CurrencySelector { code, plain }.text();
        }
        self.prepare_request_counts(pc, budget)?;
        if self.counts_request(pc) {
            self.charge_extra_work(budget, name.len() as u64, pc)?;
            self.count_external_key(func, &name, pc)?;
        }
        let series = self.data.request_data.get(&name);
        let sample = series.and_then(|series| series.get(self.bar).copied());
        if !self.request_feeds.named_data.contains(&name) {
            let supplied = series.is_some();
            if self.realtime_active {
                // A missing plain series is `na` for fixed identifiers, as for the
                // same call without a currency.
                let allowed = currency == CurrencyOperand::GivenForFixedIdentifiers
                    && (supplied || qualifies.is_none());
                self.check_live_name(func, &name, allowed, pc, budget)?;
            } else {
                self.list_requested_data(func, name, supplied, pc)?;
            }
        }
        self.push(sample.map_or(Value::Na, Value::from_f64), pc)
    }

    /// Let a live bar read the series `name` if `allowed`, or if a request asked for it
    /// on a historical bar, also a fixed one.
    fn check_live_name(
        &mut self,
        func: RequestFunc,
        name: &str,
        allowed: bool,
        pc: usize,
        budget: &mut u64,
    ) -> Result<(), RuntimeError> {
        self.charge_extra_work(budget, self.request_feeds.feeds.len() as u64, pc)?;
        if self.request_feeds.fixed_request_read(name) {
            self.reserve_vm_bytes(name.len() + REQUESTED_DATA_OVERHEAD, pc)?;
            self.request_feeds.named_data.insert(name.to_owned());
            return Ok(());
        }
        if allowed {
            return Ok(());
        }
        Err(self.new_on_a_live_bar(func, name, pc))
    }

    fn new_on_a_live_bar(&self, func: RequestFunc, name: &str, pc: usize) -> RuntimeError {
        let message = format!(
            "request.{} cannot ask for new data on a realtime bar: no historical bar read `{}`",
            func.member(),
            shortened(name)
        );
        self.fail(RuntimeErrorKind::Unsupported, message, pc)
    }

    /// List the series `name`, which is not in the list, for the host.
    fn list_requested_data(
        &mut self,
        func: RequestFunc,
        name: String,
        supplied: bool,
        pc: usize,
    ) -> Result<(), RuntimeError> {
        const MAX_REQUESTED_DATA: usize = 4096;
        if self.request_feeds.requested_data.len() >= MAX_REQUESTED_DATA {
            let message = format!(
                "request.{} exceeds the limit of {MAX_REQUESTED_DATA} distinct series",
                func.member()
            );
            return Err(self.fail(RuntimeErrorKind::Unsupported, message, pc));
        }
        self.reserve_vm_bytes(name.len() * 2 + REQUESTED_DATA_OVERHEAD, pc)?;
        self.request_feeds.named_data.insert(name.clone());
        self.request_feeds
            .requested_data
            .push(crate::RequestedData { name, supplied });
        Ok(())
    }

    /// Whether a request in the currency `code` reads a series of its own, and not the
    /// one of the same request without a currency. `own` says that both the currency
    /// and the symbol are the chart's. The error says why `code` is no currency.
    fn in_own_series(&self, code: &str, own: bool) -> Result<bool, String> {
        if own || code == NO_CURRENCY {
            return Ok(false);
        }
        // The host chooses the chart's currency, also one that is not written like a code.
        let charts = &self.data.syminfo.currency;
        if is_request_currency_code(code)
            || (code == charts && !code.is_empty() && !code.contains('/'))
        {
            Ok(true)
        } else if code.is_empty() && charts.is_empty() {
            Err("empty, and the chart has no `syminfo.currency`".into())
        } else {
            Err(format!(
                "{:?}, which is not a currency code",
                shortened(code)
            ))
        }
    }

    fn no_currency(&self, func: RequestFunc, why: &str, pc: usize) -> RuntimeError {
        let message = format!("request.{}: `currency` is {why}", func.member());
        self.fail(RuntimeErrorKind::Unsupported, message, pc)
    }

    fn requested_pair(
        &self,
        spec: pinewasm_hir::DynamicSecurity,
        symbol: &str,
        period: &str,
    ) -> RequestedPair {
        let chart_symbol = spec.symbol == pinewasm_hir::SecuritySymbol::Chart || symbol.is_empty();
        let chart_period = spec.chart_timeframe || period.is_empty();
        RequestedPair {
            symbol: if chart_symbol {
                self.chart_tickerid()
            } else {
                symbol.to_owned()
            },
            timeframe: if chart_period {
                self.data.timeframe.clone()
            } else {
                period.to_owned()
            },
            chart_symbol,
            chart_period,
        }
    }

    /// List `pair` for the host, once for the whole script. It counts as
    /// supplied only when every call that asks for it found its price.
    fn record_dynamic_feed(
        &mut self,
        pair: RequestedPair,
        supplied: bool,
        pc: usize,
    ) -> Result<(), RuntimeError> {
        // Distinct contexts of a run. The text and the keys of each call
        // also charge the run's memory budget.
        const MAX_DISCOVERED_FEEDS: usize = 4096;
        let RequestedPair {
            symbol, timeframe, ..
        } = pair;
        if let Some(&i) = self
            .request_feeds
            .by_name
            .get(&symbol)
            .and_then(|map| map.get(&timeframe))
        {
            self.request_feeds.discovered[i].supplied &= supplied;
            return Ok(());
        }
        let next = self.request_feeds.discovered.len();
        if next >= MAX_DISCOVERED_FEEDS {
            return Err(self.fail(
                RuntimeErrorKind::Unsupported,
                "request.security exceeds the limit of 4096 distinct feed contexts".into(),
                pc,
            ));
        }
        let bytes = symbol
            .len()
            .saturating_add(timeframe.len())
            .saturating_mul(3)
            .saturating_add(384);
        let item = crate::RequestedFeed {
            symbol,
            timeframe,
            supplied,
        };
        self.reserve_vm_bytes(bytes, pc)?;
        self.request_feeds
            .by_name
            .entry(item.symbol.clone())
            .or_default()
            .insert(item.timeframe.clone(), next);
        self.request_feeds.discovered.push(item);
        Ok(())
    }

    /// Find where a call takes the price of `pair`. The host's data comes
    /// first, also for a name that turns out to be the chart's own.
    fn dynamic_feed(
        &mut self,
        spec: pinewasm_hir::DynamicSecurity,
        pair: &RequestedPair,
        pc: usize,
    ) -> Result<DynamicFeed, RuntimeError> {
        let RequestedPair {
            symbol, timeframe, ..
        } = pair;
        if !pair.chart_period {
            self.check_script_timeframe(timeframe, pc)?;
        }
        let seconds = timeframe_in_seconds(timeframe);
        let calendar = chart_calendar_alignment(timeframe);
        if seconds > pinewasm_hir::MAX_REQUEST_TIMEFRAME_SECONDS {
            return Err(self.fail(
                RuntimeErrorKind::Unsupported,
                format!("request.security: timeframe `{timeframe}` is out of range"),
                pc,
            ));
        }
        if self.counts_request(pc) {
            self.count_dynamic_price(symbol, spec, seconds, calendar, pc)?;
        }
        if !pair.chart_symbol {
            let source = spec.source.name();
            let len = "security///".len() + symbol.len() + timeframe.len() + source.len();
            self.reserve_string_bytes(len, pc)?;
            let name = format!("security/{symbol}/{timeframe}/{source}");
            if self.data.request_data.contains_key(&name) {
                self.reserve_vm_bytes(len, pc)?;
                return Ok(DynamicFeed::Host(name.into_boxed_str()));
            }
            let feeds = self.data.request_feeds.get(symbol);
            if feeds.is_some_and(|feeds| feeds.contains_key(timeframe)) {
                self.reserve_vm_bytes(symbol.len() + timeframe.len(), pc)?;
                return Ok(DynamicFeed::SuppliedBars {
                    symbol: symbol.as_str().into(),
                    timeframe: timeframe.as_str().into(),
                });
            }
            if spec.symbol == pinewasm_hir::SecuritySymbol::Named || !self.is_chart_symbol(symbol) {
                return Ok(DynamicFeed::Missing);
            }
        }
        self.check_security_timeframe(seconds, pc)?;
        Ok(DynamicFeed::Chart(self.chart_security_timeframe(
            seconds,
            calendar,
            pair.chart_period,
        )))
    }
}

/// The bytes that `digits` spells in hex.
fn from_hex(digits: &str) -> Option<Vec<u8>> {
    if digits.len() % 2 != 0 {
        return None;
    }
    digits
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect()
}

/// The tree that `encoded` holds, or why there is none.
fn decode_tree(encoded: &str) -> Result<InputActiveExpr, String> {
    let digits = encoded
        .strip_prefix(INPUT_TREE_PREFIX)
        .or_else(|| encoded.strip_prefix(RUN_TREE_PREFIX))
        .ok_or("the program does not hold a tree for it")?;
    if digits.len() > MAX_TREE_DIGITS {
        return Err("its tree is too large".into());
    }
    let json = from_hex(digits).ok_or("its tree is not in hex")?;
    serde_json::from_slice(&json).map_err(|_| {
        format!("its tree is malformed, or nested more than {MAX_REQUEST_TREE_DEPTH} levels deep")
    })
}

impl Vm {
    /// Request arguments can be evaluated without ever pushing a string on the
    /// VM stack. Apply the same limit to the script's text, before building any
    /// (potentially much larger) host keys.
    fn check_request_text(&self, text: &str, pc: usize) -> Result<(), RuntimeError> {
        if pinewasm_hir::exceeds_string_limit(text) {
            return Err(self.string_length_error(pc));
        }
        Ok(())
    }

    /// Check a string supplied by the script before any duration conversion.
    /// A chart's own metadata keeps the host's nominal fallback rules.
    pub(crate) fn check_script_timeframe(&self, text: &str, pc: usize) -> Result<(), RuntimeError> {
        self.check_request_text(text, pc)?;
        pinewasm_hir::check_script_timeframe(text)
            .map_err(|message| self.fail(RuntimeErrorKind::Unsupported, message, pc))
    }

    /// Resolve a timeframe operand that is not a literal from the run's inputs
    /// and the chart (see [`Vm::security_timeframe`]).
    pub(crate) fn resolve_security_timeframe(
        &mut self,
        htf_seconds: i64,
        timeframe_expr: Option<&str>,
        pc: usize,
    ) -> Result<SecurityTimeframe, RuntimeError> {
        #[cfg(test)]
        crate::request_resolutions::record();
        let named = if let Some(encoded) = timeframe_expr {
            let timeframe = self.worked_out_timeframe(encoded, pc)?;
            timeframe.text.filter(|_| !timeframe.is_charts)
        } else if htf_seconds == 0 {
            None
        } else {
            let input = u32::try_from(-i128::from(htf_seconds) - 1).map_err(|_| {
                self.fail(
                    RuntimeErrorKind::InvalidProgram,
                    "request.security timeframe input id is out of range".into(),
                    pc,
                )
            })?;
            self.selected_timeframe(input, pc)?
        };
        let chart_relative = named.is_none();
        let timeframe = named.as_deref().unwrap_or(&self.data.timeframe);
        let seconds = timeframe_in_seconds(timeframe);
        if seconds > pinewasm_hir::MAX_REQUEST_TIMEFRAME_SECONDS {
            return Err(self.fail(
                RuntimeErrorKind::Unsupported,
                format!("request.security timeframe `{timeframe}` is out of range"),
                pc,
            ));
        }
        Ok((seconds, chart_calendar_alignment(timeframe), chart_relative))
    }

    /// The timeframe that string input `input` selects, or `None` when it selects
    /// `""`, the chart's own.
    fn selected_timeframe(&self, input: u32, pc: usize) -> Result<Option<String>, RuntimeError> {
        let selected = self.security_input_selection(input).ok_or_else(|| {
            self.fail(
                RuntimeErrorKind::InvalidProgram,
                format!("request.security timeframe input {input} is unavailable"),
                pc,
            )
        })?;
        self.check_script_timeframe(selected, pc)?;
        Ok((!selected.is_empty()).then(|| selected.to_owned()))
    }

    /// The timeframe that `encoded` gives.
    fn worked_out_timeframe(
        &mut self,
        encoded: &str,
        pc: usize,
    ) -> Result<WorkedOutTimeframe, RuntimeError> {
        let (text, tree) = self.worked_out_text("timeframe", encoded, pc)?;
        let bars = |timeframe: &str| {
            (
                timeframe_in_seconds(timeframe),
                chart_calendar_alignment(timeframe),
            )
        };
        let text = text.filter(|text| !text.is_empty());
        if let Some(text) = text.as_deref() {
            if text != self.data.timeframe.trim() || !request_tree_reads_chart(&tree) {
                self.check_script_timeframe(text, pc)?;
            }
        }
        let is_charts = match text.as_deref() {
            None => true,
            Some(text) => {
                bars(text) == bars(&self.data.timeframe)
                    && (request_tree_reads_chart(&tree) || self.measures_chart(&tree, pc))
            }
        };
        Ok(WorkedOutTimeframe { text, is_charts })
    }

    /// Whether `tree` holds a `timeframe.in_seconds` of an empty string, which
    /// measures the chart's timeframe as the call without an argument does.
    fn measures_chart(&mut self, tree: &InputActiveExpr, pc: usize) -> bool {
        request_tree_measured_timeframes(tree)
            .into_iter()
            .any(|timeframe| {
                matches!(
                    self.worked_out_value(timeframe, "timeframe", pc),
                    Ok(Value::String(text)) if text.trim().is_empty()
                )
            })
    }

    /// The string that the tree in `encoded` gives, or `None` for `na`, and the tree.
    /// `argument` is the argument of `request.security` that the string is.
    pub(crate) fn worked_out_text(
        &mut self,
        argument: &str,
        encoded: &str,
        pc: usize,
    ) -> Result<(Option<String>, InputActiveExpr), RuntimeError> {
        let tree = decode_tree(encoded).map_err(|why| self.unworkable(argument, &why, pc))?;
        let text = match self.worked_out_value(&tree, argument, pc)? {
            Value::String(text) => Some(text),
            Value::Na => None,
            other => {
                let why = format!("it gives {}, not a string", other.type_name());
                return Err(self.unworkable(argument, &why, pc));
            }
        };
        Ok((text, tree))
    }

    /// The error for an `argument` of `request.security` that has no value.
    fn unworkable(&self, argument: &str, why: &str, pc: usize) -> RuntimeError {
        self.fail(
            RuntimeErrorKind::InvalidProgram,
            format!("`request.security` {argument} cannot be worked out: {why}"),
            pc,
        )
    }

    /// The value of `tree` in this run, by the operators and functions that the
    /// script's own code runs, or why it has none. An int that overflows and a
    /// remainder by zero are `na` in a script, but no symbol or timeframe.
    fn worked_out_value(
        &mut self,
        tree: &InputActiveExpr,
        argument: &str,
        pc: usize,
    ) -> Result<Value, RuntimeError> {
        let value: Result<Value, String> = match tree {
            InputActiveExpr::Value { value } => match value {
                InputValue::String(text) => Ok(Value::String(text.clone())),
                InputValue::Int(value) => Ok(Value::Int(*value)),
                InputValue::Bool(value) => Ok(Value::Bool(*value)),
                _ => Err("it holds a constant that is not a string, an int or a bool".into()),
            },
            InputActiveExpr::Na => Ok(Value::Na),
            InputActiveExpr::Input { input } => {
                let declared = self.program.inputs.get(*input as usize);
                if !declared.is_some_and(is_exact_input) {
                    let why = format!("input {input} is not a string, an int or a bool input");
                    return Err(self.unworkable(argument, &why, pc));
                }
                self.resolve_input_uncached(*input, pc)
                    .map_err(|error| error.message)
            }
            InputActiveExpr::Unary { op, operand } => {
                let operand = self.worked_out_value(operand, argument, pc)?;
                match op {
                    InputActiveUnaryOp::Neg => {
                        let value = vm_ops::int_neg(&operand).map_err(|_| {
                            self.unworkable(argument, "it mixes values of different types", pc)
                        })?;
                        in_range(value, &[&operand])
                    }
                    InputActiveUnaryOp::Not => vm_ops::bool_operand(operand)
                        .map(vm_ops::bool_not)
                        .map_err(|_| "it negates a value that is not a bool".into()),
                    InputActiveUnaryOp::IntToFloat => Err("it holds a float".into()),
                }
            }
            InputActiveExpr::Binary { op, lhs, rhs } => {
                let lhs = self.worked_out_value(lhs, argument, pc)?;
                // A script evaluates the right side of `and` and `or` only when it
                // decides.
                match (op, &lhs) {
                    (InputActiveBinaryOp::And, Value::Bool(false))
                    | (InputActiveBinaryOp::Or, Value::Bool(true)) => return Ok(lhs),
                    _ => {}
                }
                let rhs = self.worked_out_value(rhs, argument, pc)?;
                // Preserve the independent byte bound on selector evaluation.
                // If both limits would fail, report the script error first.
                if let (InputActiveBinaryOp::Add, Value::String(a), Value::String(b)) =
                    (op, &lhs, &rhs)
                {
                    if a.len() + b.len() > MAX_INPUT_ACTIVE_STRING_BYTES
                        && a.chars().count() + b.chars().count() > pinewasm_hir::MAX_STRING_CHARS
                    {
                        return Err(self.string_length_error(pc));
                    }
                }
                combine(*op, &lhs, &rhs)
            }
            InputActiveExpr::Ternary {
                condition,
                when_true,
                when_false,
            } => match self.worked_out_value(condition, argument, pc)? {
                Value::Bool(true) => return self.worked_out_value(when_true, argument, pc),
                Value::Bool(false) | Value::Na => {
                    return self.worked_out_value(when_false, argument, pc)
                }
                _ => Err("it chooses by a value that is not a bool".into()),
            },
            InputActiveExpr::Call { function, args } => {
                match RequestCall::of(function, args.len()) {
                    Some(RequestCall::Property(series)) => Ok(self.read_builtin(series, 0)),
                    Some(RequestCall::Function(func)) => {
                        let args = args
                            .iter()
                            .map(|arg| self.worked_out_value(arg, argument, pc))
                            .collect::<Result<Vec<_>, _>>()?;
                        // None of these functions takes from the budget itself.
                        let mut budget = u64::MAX;
                        self.call_pure(func, &args, pc, &mut budget)
                            .map_err(|error| error.message)
                    }
                    None => Err(format!(
                        "this runtime does not know `{function}` with {} argument(s) in it",
                        args.len()
                    )),
                }
            }
        };
        let value = value.map_err(|why| self.unworkable(argument, &why, pc))?;
        if let Value::String(text) = &value {
            self.check_request_text(text, pc)?;
        }
        Ok(value)
    }

    /// The current bar's value of the host's series that `selector` names, or
    /// `None` when the request reads the chart's own bars: the symbol that the run
    /// worked out is the chart's. `symbol_input` is the input that is the symbol,
    /// if one is, and `selector` then names its default.
    ///
    /// The series comes from the optional host table
    /// `MarketData::request_data`. A name that it does not have, and a bar past the
    /// end of a short series, read `na`. No second data feed is involved.
    ///
    /// The selector is resolved when the request first runs and kept for the run.
    /// Its bytes count against the VM memory limit once. `func` is the scalar request
    /// that has the selector, if one does: only its selectors name a currency.
    pub(crate) fn read_host_series(
        &mut self,
        selector: &str,
        symbol_input: Option<u32>,
        func: Option<RequestFunc>,
        pc: usize,
    ) -> Result<Option<Value>, RuntimeError> {
        if !self.request_feeds.feeds.contains_key(&pc) {
            let feed = self.resolve_request_feed(selector, symbol_input, func, pc)?;
            if let RequestFeed::Host(name) = &feed {
                self.reserve_vm_bytes(name.len(), pc)?;
                if let Some(func) = func.filter(|func| func.takes_currency()) {
                    self.list_currency_name(func, name, pc)?;
                }
            }
            self.request_feeds.feeds.insert(pc, feed);
            if self.realtime_active {
                self.request_feeds.first_run_live.insert(pc);
            }
        }
        let Some(RequestFeed::Host(name)) = self.request_feeds.feeds.get(&pc) else {
            return Ok(None);
        };
        let series = self.data.request_data.get(&**name);
        // Match the resolved name after input and chart substitutions.
        // Missing selectors still read na. Other request.* calls keep
        // their ordinary per-bar semantics.
        if series.is_some()
            && self.replaying_request_tick()
            && (name.starts_with("security/") || name.starts_with("security_expression/"))
        {
            return Err(self.fail(
                RuntimeErrorKind::Unsupported,
                "`calc_on_every_history_tick` cannot replay a `request.security` result supplied once per bar in `requestData`.".into(),
                pc,
            ));
        }
        let sample = series.and_then(|series| series.get(self.bar).copied());
        Ok(Some(sample.map_or(Value::Na, Value::from_f64)))
    }

    /// List the series `name` of a fixed request if it is in a currency. Its app may
    /// not know that it is different from the one without. A live bar cannot list it.
    fn list_currency_name(
        &mut self,
        func: RequestFunc,
        name: &str,
        pc: usize,
    ) -> Result<(), RuntimeError> {
        if CurrencySelector::parse(name).is_none() || self.request_feeds.named_data.contains(name) {
            return Ok(());
        }
        let supplied = self.data.request_data.contains_key(name);
        if !self.realtime_active {
            return self.list_requested_data(func, name.to_owned(), supplied, pc);
        }
        if supplied {
            return Ok(());
        }
        Err(self.new_on_a_live_bar(func, name, pc))
    }

    /// Where the request of `selector` takes its values in this run.
    ///
    /// A series that the host supplies comes first. The one of a symbol input's
    /// default stands in for the one of the symbol that the run selects: the program
    /// names no other symbol, so a host that does not follow the input supplies it.
    /// When a request of the script asks for that series itself, it is there for
    /// that request and says nothing about this one.
    fn resolve_request_feed(
        &mut self,
        selector: &str,
        symbol_input: Option<u32>,
        func: Option<RequestFunc>,
        pc: usize,
    ) -> Result<RequestFeed, RuntimeError> {
        #[cfg(test)]
        crate::request_resolutions::record();
        let series = self.requested_series(selector, symbol_input, func, pc)?;
        self.count_host_request(&series, pc)?;
        let supplied = |name: &String| self.data.request_data.contains_key(name);
        if !series.name.as_ref().is_some_and(supplied) {
            if let Some(default) = series.default.filter(supplied) {
                if !self.is_requested(&default, pc)? {
                    return Ok(RequestFeed::Host(default.into()));
                }
            }
            if series.is_charts {
                return Ok(RequestFeed::Chart);
            }
        }
        // Only the chart's own symbol can be without a name.
        let name = series.name.unwrap_or_default();
        Ok(RequestFeed::Host(name.into()))
    }

    /// Whether a request of the script asks for the host's series `name` in this run.
    /// The names of all of them are worked out at the first question, and count
    /// against the VM memory limit.
    fn is_requested(&mut self, name: &str, pc: usize) -> Result<bool, RuntimeError> {
        if self.request_feeds.requested.is_none() {
            let program = Arc::clone(&self.program);
            let mut names = HashSet::new();
            for instr in program.functions.iter().flat_map(|function| &function.code) {
                // With a per-bar selector in this program the default could be
                // requested later. It cannot safely stand in for another feed.
                if let CsilInstr::ReadDynamicSecurity { spec } = instr {
                    if spec.symbol != pinewasm_hir::SecuritySymbol::Chart {
                        self.request_feeds.dynamic_prices.insert(spec.source.name());
                    }
                }
                let (selector, symbol_input, func) = match instr {
                    CsilInstr::ReadSecurity {
                        selector: Some(selector),
                        symbol_input,
                        ..
                    }
                    | CsilInstr::ReadSecurityExpr {
                        selector: Some(selector),
                        symbol_input,
                        ..
                    } => (selector, *symbol_input, None),
                    CsilInstr::ReadRequest { func, selector } => (selector, None, Some(*func)),
                    _ => continue,
                };
                // One that cannot be worked out asks for no series.
                let series = self.requested_series(selector, symbol_input, func, pc).ok();
                if let Some(name) = series.and_then(|series| series.name) {
                    if !names.contains(&name) {
                        self.reserve_vm_bytes(name.len(), pc)?;
                        names.insert(name);
                    }
                }
            }
            self.request_feeds.requested = Some(names);
        }
        let names = self.request_feeds.requested.as_ref();
        let dynamic = name.starts_with("security/")
            && name
                .rsplit_once('/')
                .is_some_and(|(_, source)| self.request_feeds.dynamic_prices.contains(source));
        Ok(dynamic || names.is_some_and(|names| names.contains(name)))
    }

    /// Fill in the parts of a selector that are known only in the run.
    fn requested_series(
        &mut self,
        selector: &str,
        symbol_input: Option<u32>,
        func: Option<RequestFunc>,
        pc: usize,
    ) -> Result<RequestedSeries, RuntimeError> {
        if let Some((func, currency)) = func
            .filter(|func| func.takes_currency())
            .and_then(|func| Some((func, CurrencySelector::parse(selector)?)))
        {
            let name = self.name_in_currency(func, currency, pc)?;
            return Ok(RequestedSeries::named(name));
        }
        let default = symbol_input.and_then(|input| {
            let declared = self.program.inputs.get(input as usize)?;
            match &declared.defval {
                InputValue::String(default) => Some(default.clone()),
                _ => None,
            }
        });
        let Some(parts) = SecuritySelector::parse(selector, default.as_deref()) else {
            if symbol_input.is_some() {
                let why = "the program does not name the default of its input";
                return Err(self.unworkable("symbol", why, pc));
            }
            let name = self.chart_symbol_selector(selector, pc)?;
            return Ok(RequestedSeries::named(name));
        };
        let timeframe = match parts.timeframe {
            SelectorTimeframe::Chart => None,
            SelectorTimeframe::Input(input) => self.selected_timeframe(input, pc)?,
            SelectorTimeframe::Text(text) if is_worked_out(text) => {
                self.worked_out_timeframe(text, pc)?.text
            }
            SelectorTimeframe::Text(text) => {
                self.check_script_timeframe(text, pc)?;
                Some(text.to_owned())
            }
        };
        let timeframe = timeframe.unwrap_or_else(|| self.data.timeframe.clone());
        let symbol = if let Some(input) = symbol_input {
            let selected = self.security_input_selection(input).ok_or_else(|| {
                let why = format!("input {input} is not a string input");
                self.unworkable("symbol", &why, pc)
            })?;
            Some(selected.to_owned())
        } else if let Some(suffix) = parts.symbol.strip_prefix(BASE_CURRENCY_PREFIX) {
            let suffix = from_hex(suffix)
                .and_then(|suffix| String::from_utf8(suffix).ok())
                .ok_or_else(|| self.unworkable("symbol", "its text is not in hex", pc))?;
            Some(format!("{}{suffix}", self.data.syminfo.basecurrency))
        } else if is_worked_out(parts.symbol) {
            let (symbol, tree) = self.worked_out_text("symbol", parts.symbol, pc)?;
            match symbol {
                // The compiler does not fold every constant. Each is as good as
                // written out, unless it depends on the chart's length.
                Some(symbol)
                    if !symbol.is_empty()
                        && request_tree_is_constant(&tree)
                        && !self.measures_chart(&tree, pc) =>
                {
                    return Ok(RequestedSeries::named(parts.name(&symbol, &timeframe)));
                }
                symbol => symbol,
            }
        } else {
            // A symbol that the script names is the host's, also when it is the
            // chart's.
            self.check_request_text(parts.symbol, pc)?;
            return Ok(RequestedSeries::named(parts.name(parts.symbol, &timeframe)));
        };
        if let Some(symbol) = symbol.as_deref() {
            self.check_request_text(symbol, pc)?;
        }
        Ok(RequestedSeries {
            is_charts: symbol
                .as_deref()
                .is_none_or(|symbol| self.is_chart_symbol(symbol)),
            name: symbol.map(|symbol| parts.name(&symbol, &timeframe)),
            default: default.map(|default| parts.name(&default, &timeframe)),
        })
    }

    /// The host's name for a fixed request of `func` with a currency.
    fn name_in_currency(
        &self,
        func: RequestFunc,
        currency: CurrencySelector<'_>,
        pc: usize,
    ) -> Result<String, RuntimeError> {
        let plain = currency.plain;
        let charts = &self.data.syminfo.currency;
        let code = currency.code.unwrap_or(charts);
        // A symbol that is written out ends at the slash before the next identifier.
        let of_chart = || match plain
            .strip_prefix(func.member())
            .and_then(|rest| rest.strip_prefix('/'))
        {
            Some(rest) => {
                let symbol = rest.rsplitn(func.identifiers().len(), '/').last();
                symbol.is_some_and(|symbol| self.is_chart_symbol(symbol))
            }
            None => true,
        };
        let apart = self
            .in_own_series(code, code == charts && of_chart())
            .map_err(|why| self.no_currency(func, &why, pc))?;
        let plain = self.chart_symbol_selector(plain, pc)?;
        Ok(if apart {
            let (code, plain) = (Some(code), &*plain);
            CurrencySelector { code, plain }.text()
        } else {
            plain
        })
    }

    /// `selector` with the chart's own symbol in it, where it asks for that: the
    /// selectors of `request.dividends` and the others that take a symbol.
    fn chart_symbol_selector(&self, selector: &str, pc: usize) -> Result<String, RuntimeError> {
        let name = self.with_chart_symbol(selector, pc)?;
        // Non-security requests store their literal arguments in a flat
        // host key. A slash can be inside an argument too, so only reject
        // a part that independently proves an argument was too long.
        if name.len() > pinewasm_hir::MAX_STRING_CHARS {
            for part in name.split('/').skip(1) {
                self.check_request_text(part, pc)?;
            }
        }
        Ok(name)
    }

    fn with_chart_symbol(&self, selector: &str, pc: usize) -> Result<String, RuntimeError> {
        let Some((head, rest)) = selector.split_once('/') else {
            return Ok(selector.to_owned());
        };
        let (member, symbol) = if let Some(member) = head.strip_suffix("_chart_tickerid") {
            (member, self.chart_tickerid())
        } else if let Some(member) = head.strip_suffix("_chart_ticker") {
            (member, self.data.syminfo.ticker.clone())
        } else {
            return Ok(selector.to_owned());
        };
        self.check_request_text(&symbol, pc)?;
        Ok(format!("{member}/{symbol}/{rest}"))
    }

    /// `syminfo.tickerid`.
    pub(crate) fn chart_tickerid(&self) -> String {
        let info = &self.data.syminfo;
        if !info.tickerid.is_empty() {
            info.tickerid.clone()
        } else if !info.main_tickerid.is_empty() {
            info.main_tickerid.clone()
        } else if !info.prefix.is_empty() && !info.ticker.is_empty() {
            format!("{}:{}", info.prefix, info.ticker)
        } else {
            info.ticker.clone()
        }
    }

    /// Whether `symbol` is exactly one of the chart's own names: `""`,
    /// `syminfo.tickerid`, `syminfo.prefix + ":" + syminfo.ticker` or
    /// `syminfo.ticker`.
    fn is_chart_symbol(&self, symbol: &str) -> bool {
        let info = &self.data.syminfo;
        symbol.is_empty()
            || symbol == info.ticker
            || symbol == self.chart_tickerid()
            || symbol == format!("{}:{}", info.prefix, info.ticker)
    }
}

/// `lhs op rhs`, as a script's own code gives it.
fn combine(op: InputActiveBinaryOp, lhs: &Value, rhs: &Value) -> Result<Value, String> {
    use InputActiveBinaryOp as Op;
    let mistyped = |_| "it mixes values of different types".to_string();
    let bools = |combine: fn(Option<bool>, Option<bool>) -> Value| {
        let operand = |value: &Value| vm_ops::bool_operand(value.clone()).map_err(|_| ());
        match (operand(lhs), operand(rhs)) {
            (Ok(lhs), Ok(rhs)) => Ok(combine(lhs, rhs)),
            _ => Err("it combines values that are not bools".to_string()),
        }
    };
    let ints = |op| {
        let value = vm_ops::int_arith(op, lhs, rhs).map_err(mistyped)?;
        in_range(value, &[lhs, rhs])
    };
    let order = |op| vm_ops::cmp_values(op, lhs, rhs).map_err(mistyped);
    match op {
        Op::Add => match vm_ops::str_concat_operands(lhs, rhs) {
            Ok(Some((lhs, rhs))) if lhs.len() + rhs.len() > MAX_INPUT_ACTIVE_STRING_BYTES => Err(
                format!("its text is longer than {MAX_INPUT_ACTIVE_STRING_BYTES} bytes"),
            ),
            Ok(Some((lhs, rhs))) => Ok(Value::String(format!("{lhs}{rhs}"))),
            Ok(None) => Ok(Value::Na),
            Err(_) => ints(vm_ops::IntArithOp::Add),
        },
        Op::Sub => ints(vm_ops::IntArithOp::Sub),
        Op::Mul => ints(vm_ops::IntArithOp::Mul),
        Op::Rem => ints(vm_ops::IntArithOp::Rem),
        Op::Div => Err("it divides, which gives a float".into()),
        Op::Eq => vm_ops::cmp_eq(false, lhs, rhs).map_err(mistyped),
        Op::Ne => vm_ops::cmp_eq(true, lhs, rhs).map_err(mistyped),
        Op::Lt => order(vm_ops::CmpOp::Lt),
        Op::Le => order(vm_ops::CmpOp::Le),
        Op::Gt => order(vm_ops::CmpOp::Gt),
        Op::Ge => order(vm_ops::CmpOp::Ge),
        Op::And => bools(vm_ops::bool_and),
        Op::Or => bools(vm_ops::bool_or),
    }
}

/// `value`, unless it is `na` although no operand is: the int is out of range, or
/// there is no remainder.
fn in_range(value: Value, operands: &[&Value]) -> Result<Value, String> {
    if value.is_na() && !operands.iter().any(|operand| operand.is_na()) {
        return Err("an int in it overflows, or is divided by zero".into());
    }
    Ok(value)
}
