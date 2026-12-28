//! Resolve fixed request selectors once per run. For a per-bar price request,
//! resolve each pair once per call site and reuse it on subsequent visits.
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
    request_tree::{
        is_exact_input, is_worked_out, request_tree_is_constant, request_tree_reads_chart,
        RequestCall, BASE_CURRENCY_PREFIX, INPUT_TREE_PREFIX, MAX_REQUEST_TREE_DEPTH,
        RUN_TREE_PREFIX,
    },
    InputActiveBinaryOp, InputActiveUnaryOp, MAX_INPUT_ACTIVE_STRING_BYTES,
};
use pinewasm_mir::Value;

use crate::{
    chart_calendar_alignment, session::timeframe_in_seconds, vm_ops, RuntimeError,
    RuntimeErrorKind, SecurityTimeframe, Vm,
};

/// The most hex digits of a tree.
const MAX_TREE_DIGITS: usize = 128 * 1024;

/// Where the requests of a run take their values. Inputs and the chart's symbol and
/// timeframe are fixed for a run, so realtime ticks keep the entries.
#[derive(Default)]
pub(crate) struct RequestFeeds {
    /// By the instruction offset of a run-constant request.
    feeds: HashMap<usize, RequestFeed>,
    /// Per-site, per-execution selectors first seen on historical bars.
    dynamic: HashMap<(usize, String, String), DynamicFeed>,
    /// First-use order for the host. Different sites can share a feed.
    pub(super) discovered: Vec<crate::RequestedFeed>,
    by_name: HashMap<String, HashMap<String, usize>>,
    /// The names of the host's series that the script's requests ask for, once a
    /// request has to know them.
    requested: Option<HashSet<String>>,
    /// At most the nine plain-price source names, each a static string.
    dynamic_prices: HashSet<&'static str>,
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

/// Each key is local to the call site and includes both strings. Never use
/// the fixed selector cache for these reads, even on a hit in the same bar.
enum DynamicFeed {
    Missing,
    SuppliedBars(Vec<Option<f64>>),
    Host(Box<str>),
    Chart(SecurityTimeframe),
}

impl Vm {
    fn dynamic_operand(&mut self, name: &str, pc: usize) -> Result<String, RuntimeError> {
        match self.pop(pc)? {
            Value::String(text) => Ok(text),
            Value::Na => Err(self.fail(
                RuntimeErrorKind::Unsupported,
                format!("request.security: na {name} in a per-bar request is unsupported"),
                pc,
            )),
            _ => Err(self.fail(
                RuntimeErrorKind::TypeMismatch,
                format!("request.security: expected a string {name}"),
                pc,
            )),
        }
    }

    /// A fresh selector may reuse a previously sampled timeframe. Only a
    /// historical visit to this particular instruction authorizes a live read.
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
        let replaying = self.replayed_history_bar.is_some()
            && self
                .broker
                .as_ref()
                .is_some_and(pinewasm_broker::Broker::calc_on_every_history_tick);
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
            let feed = self.dynamic_feed(spec, &key.1, &key.2, pc, budget)?;
            self.record_dynamic_feed(
                spec,
                &key.1,
                &key.2,
                !matches!(feed, DynamicFeed::Missing),
                pc,
            )?;
            &*self.request_feeds.dynamic.entry(key).or_insert(feed)
        };
        let value = match resolved {
            DynamicFeed::Missing => Value::Na,
            DynamicFeed::SuppliedBars(series) => {
                if replaying {
                    return Err(self.fail(
                        RuntimeErrorKind::Unsupported,
                        "request.security cannot replay supplied bars on historical ticks".into(),
                        pc,
                    ));
                }
                series
                    .get(self.bar)
                    .copied()
                    .flatten()
                    .map_or(Value::Na, Value::from_f64)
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
                self.read_security(
                    spec.source,
                    seconds,
                    calendar,
                    relative,
                    spec.gaps_on,
                    spec.lookahead_on,
                    pc,
                    budget,
                )?
            }
        };
        self.push(value, pc)
    }

    /// Discovery is a separate policy from the per-site live guard.
    /// If one price of a pair is missing the host still needs the feed.
    fn record_dynamic_feed(
        &mut self,
        spec: pinewasm_hir::DynamicSecurity,
        symbol: &str,
        period: &str,
        supplied: bool,
        pc: usize,
    ) -> Result<(), RuntimeError> {
        // Per-run ceiling on distinct host contexts. Per-site keys, text,
        // snapshots and result copies also charge the run's VM budget.
        const MAX_DISCOVERED_FEEDS: usize = 4096;
        let chart;
        let symbol = if spec.symbol == pinewasm_hir::SecuritySymbol::Chart || symbol.is_empty() {
            chart = self.chart_tickerid();
            chart.as_str()
        } else {
            symbol
        };
        let period = if spec.chart_timeframe || period.is_empty() {
            self.data.timeframe.as_str()
        } else {
            period
        };
        if let Some(&i) = self
            .request_feeds
            .by_name
            .get(symbol)
            .and_then(|map| map.get(period))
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
            .saturating_add(period.len())
            .saturating_mul(3)
            .saturating_add(384);
        let item = crate::RequestedFeed {
            symbol: symbol.to_owned(),
            timeframe: period.to_owned(),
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

    fn dynamic_feed(
        &mut self,
        spec: pinewasm_hir::DynamicSecurity,
        symbol: &str,
        period: &str,
        pc: usize,
        budget: &mut u64,
    ) -> Result<DynamicFeed, RuntimeError> {
        use pinewasm_hir::SecuritySymbol;
        let chart_period = spec.chart_timeframe || period.is_empty();
        let timeframe = if chart_period {
            &*self.data.timeframe
        } else {
            period
        };
        let (seconds, calendar) = if chart_period {
            (
                timeframe_in_seconds(timeframe),
                chart_calendar_alignment(timeframe),
            )
        } else {
            crate::resample::host_timeframe_key(timeframe).ok_or_else(|| self.fail(
                RuntimeErrorKind::Unsupported,
                "request.security requires a positive timeframe in minutes or an S, D, W or M period".into(),
                pc,
            ))?
        };
        if seconds > 100 * 366 * 86_400 {
            return Err(self.fail(
                RuntimeErrorKind::Unsupported,
                "request.security timeframe is out of range".into(),
                pc,
            ));
        }
        if spec.symbol != SecuritySymbol::Chart {
            let len = symbol
                .len()
                .saturating_add(timeframe.len())
                .saturating_add(spec.source.name().len())
                .saturating_add("security///".len());
            self.reserve_string_bytes(len, pc)?;
            let timeframe = if chart_period {
                &*self.data.timeframe
            } else {
                period
            };
            let name = format!("security/{symbol}/{timeframe}/{}", spec.source.name());
            if self.data.request_data.contains_key(&name) {
                self.reserve_vm_bytes(len, pc)?;
                return Ok(DynamicFeed::Host(name.into_boxed_str()));
            }
            if let Some(count) = self
                .data
                .request_feeds
                .get(symbol)
                .and_then(|feeds| feeds.get(timeframe))
                .map(|bars| bars.time.len())
            {
                // Charge the output memo and transient grouping vectors before
                // allocating. Each chart open needs one binary search.
                let cells = count.saturating_add(self.bars);
                self.reserve_vm_bytes(
                    cells
                        .saturating_mul(crate::RESAMPLE_CACHE_RESERVATION_BYTES_PER_BAR)
                        .saturating_add(crate::RESAMPLE_CACHE_ENTRY_RESERVATION_BYTES),
                    pc,
                )?;
                self.charge_extra_work(
                    budget,
                    (count as u64).saturating_add(
                        (self.bars as u64)
                            .saturating_mul(u64::from(usize::BITS - count.leading_zeros()) + 1),
                    ),
                    pc,
                )?;
                let timeframe = if chart_period {
                    &*self.data.timeframe
                } else {
                    period
                };
                let feed = &self.data.request_feeds[symbol][timeframe];
                let sampled = crate::resample::host_bar_buckets(&self.data, feed, self.bars);
                let values = sampled.map_to_chart_bars(
                    crate::resample::Gaps::Off,
                    crate::resample::Lookahead::Off,
                    |b| Self::htf_source_value(&sampled.bars[b], spec.source),
                );
                return Ok(DynamicFeed::SuppliedBars(values));
            }
            if spec.symbol == SecuritySymbol::Named || !self.is_chart_symbol(symbol) {
                return Ok(DynamicFeed::Missing);
            }
        }
        self.check_security_timeframe(seconds, pc)?;
        Ok(DynamicFeed::Chart((seconds, calendar, chart_period)))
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
        const MAX_TF_SECONDS: i64 = 100 * 366 * 86_400;
        if seconds > MAX_TF_SECONDS {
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
        let is_charts = text.as_deref().is_none_or(|text| {
            request_tree_reads_chart(&tree) && bars(text) == bars(&self.data.timeframe)
        });
        Ok(WorkedOutTimeframe { text, is_charts })
    }

    /// The string that the tree in `encoded` gives, or `None` for `na`, and the tree.
    /// `argument` is the argument of `request.security` that the string is.
    pub(crate) fn worked_out_text(
        &mut self,
        argument: &str,
        encoded: &str,
        pc: usize,
    ) -> Result<(Option<String>, InputActiveExpr), RuntimeError> {
        let text = decode_tree(encoded).and_then(|tree| {
            let text = match self.worked_out_value(&tree, pc)? {
                Value::String(text) => Some(text),
                Value::Na => None,
                other => return Err(format!("it gives {}, not a string", other.type_name())),
            };
            Ok((text, tree))
        });
        text.map_err(|why| self.unworkable(argument, &why, pc))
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
    fn worked_out_value(&mut self, tree: &InputActiveExpr, pc: usize) -> Result<Value, String> {
        let mistyped = |_| "it mixes values of different types".to_string();
        match tree {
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
                    return Err(format!(
                        "input {input} is not a string, an int or a bool input"
                    ));
                }
                self.resolve_input_uncached(*input, pc)
                    .map_err(|error| error.message)
            }
            InputActiveExpr::Unary { op, operand } => {
                let operand = self.worked_out_value(operand, pc)?;
                match op {
                    InputActiveUnaryOp::Neg => {
                        let value = vm_ops::int_neg(&operand).map_err(mistyped)?;
                        in_range(value, &[&operand])
                    }
                    InputActiveUnaryOp::Not => vm_ops::bool_operand(operand)
                        .map(vm_ops::bool_not)
                        .map_err(|_| "it negates a value that is not a bool".into()),
                    InputActiveUnaryOp::IntToFloat => Err("it holds a float".into()),
                }
            }
            InputActiveExpr::Binary { op, lhs, rhs } => {
                let lhs = self.worked_out_value(lhs, pc)?;
                // A script evaluates the right side of `and` and `or` only when it
                // decides.
                match (op, &lhs) {
                    (InputActiveBinaryOp::And, Value::Bool(false))
                    | (InputActiveBinaryOp::Or, Value::Bool(true)) => return Ok(lhs),
                    _ => {}
                }
                let rhs = self.worked_out_value(rhs, pc)?;
                combine(*op, &lhs, &rhs)
            }
            InputActiveExpr::Ternary {
                condition,
                when_true,
                when_false,
            } => match self.worked_out_value(condition, pc)? {
                Value::Bool(true) => self.worked_out_value(when_true, pc),
                Value::Bool(false) | Value::Na => self.worked_out_value(when_false, pc),
                _ => Err("it chooses by a value that is not a bool".into()),
            },
            InputActiveExpr::Call { function, args } => {
                match RequestCall::of(function, args.len()) {
                    Some(RequestCall::Property(series)) => Ok(self.read_builtin(series, 0)),
                    Some(RequestCall::Function(func)) => {
                        let args = args
                            .iter()
                            .map(|arg| self.worked_out_value(arg, pc))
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
        }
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
    /// Its bytes count against the VM memory limit once.
    pub(crate) fn read_host_series(
        &mut self,
        selector: &str,
        symbol_input: Option<u32>,
        pc: usize,
    ) -> Result<Option<Value>, RuntimeError> {
        if !self.request_feeds.feeds.contains_key(&pc) {
            let feed = self.resolve_request_feed(selector, symbol_input, pc)?;
            if let RequestFeed::Host(name) = &feed {
                self.reserve_vm_bytes(name.len(), pc)?;
            }
            self.request_feeds.feeds.insert(pc, feed);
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
        pc: usize,
    ) -> Result<RequestFeed, RuntimeError> {
        #[cfg(test)]
        crate::request_resolutions::record();
        let series = self.requested_series(selector, symbol_input, pc)?;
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
                let (selector, symbol_input) = match instr {
                    CsilInstr::ReadSecurity {
                        selector: Some(selector),
                        symbol_input,
                        ..
                    }
                    | CsilInstr::ReadSecurityExpr {
                        selector: Some(selector),
                        symbol_input,
                        ..
                    } => (selector, *symbol_input),
                    CsilInstr::ReadRequest { selector, .. } => (selector, None),
                    _ => continue,
                };
                // One that cannot be worked out asks for no series.
                let series = self.requested_series(selector, symbol_input, pc).ok();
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
        pc: usize,
    ) -> Result<RequestedSeries, RuntimeError> {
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
            return Ok(RequestedSeries::named(self.chart_symbol_selector(selector)));
        };
        let timeframe = match parts.timeframe {
            SelectorTimeframe::Chart => None,
            SelectorTimeframe::Input(input) => self.selected_timeframe(input, pc)?,
            SelectorTimeframe::Text(text) if is_worked_out(text) => {
                self.worked_out_timeframe(text, pc)?.text
            }
            SelectorTimeframe::Text(text) => Some(text.to_owned()),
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
                // written out.
                Some(symbol) if !symbol.is_empty() && request_tree_is_constant(&tree) => {
                    return Ok(RequestedSeries::named(parts.name(&symbol, &timeframe)));
                }
                symbol => symbol,
            }
        } else {
            // A symbol that the script names is the host's, also when it is the
            // chart's.
            return Ok(RequestedSeries::named(parts.name(parts.symbol, &timeframe)));
        };
        Ok(RequestedSeries {
            is_charts: symbol
                .as_deref()
                .is_none_or(|symbol| self.is_chart_symbol(symbol)),
            name: symbol.map(|symbol| parts.name(&symbol, &timeframe)),
            default: default.map(|default| parts.name(&default, &timeframe)),
        })
    }

    /// `selector` with the chart's own symbol in it, where it asks for that: the
    /// selectors of `request.dividends` and the others that take a symbol.
    fn chart_symbol_selector(&self, selector: &str) -> String {
        let filled = selector.split_once('/').and_then(|(head, rest)| {
            let (member, symbol) = if let Some(member) = head.strip_suffix("_chart_tickerid") {
                (member, self.chart_tickerid())
            } else {
                let member = head.strip_suffix("_chart_ticker")?;
                (member, self.data.syminfo.ticker.clone())
            };
            Some(format!("{member}/{symbol}/{rest}"))
        });
        filled.unwrap_or_else(|| selector.to_owned())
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
