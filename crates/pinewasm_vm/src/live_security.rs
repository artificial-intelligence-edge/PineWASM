//! Same-feed requests on the last, mutable chart bar. A tick can replace
//! that bar or append one. Rebuild its OHLCV from before the chart bar and
//! evaluate its expression from before the requested bar. Earlier requested
//! bars are final, including when the script skipped a read on some ticks.

use super::{
    resample::{FeedScan, LiveBuckets},
    HtfExpr, HtfLanes, RuntimeError, SecurityExprMemoKey, SecurityMemoKey, SecurityTimeframe,
    Value, Vm, RESAMPLE_CACHE_ENTRY_RESERVATION_BYTES, RESAMPLE_CACHE_RESERVATION_BYTES_PER_BAR,
};
use pinewasm_ta::{Decl, Engine, Layout, Smoother, State};
use std::{collections::HashMap, mem::size_of};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Site {
    Plain(SecurityMemoKey),
    Compound(SecurityExprMemoKey),
}

impl Site {
    fn modes(self) -> (SecurityTimeframe, bool, bool) {
        match self {
            Self::Plain((_, seconds, calendar, relative, gaps, lookahead))
            | Self::Compound((_, seconds, calendar, relative, gaps, lookahead)) => {
                ((seconds, calendar, relative), gaps, lookahead)
            }
        }
    }
}

#[derive(Default)]
pub(super) struct LiveSecurity {
    runs: HashMap<Site, Run>,
    tick: u64,
    /// Sum of the reservations for the retained buckets and history lanes.
    held: usize,
}

impl LiveSecurity {
    pub(super) fn next_tick(&mut self) -> usize {
        self.tick += 1;
        self.held
    }
}

#[derive(Default)]
struct Run {
    tick: u64,
    value: Option<f64>,
    scan: FeedScan,
    has_trading_day: bool,
    buckets: LiveBuckets,
    context: Option<Box<Context>>,
    held: usize,
}

impl Run {
    /// Supplying the first trading day materializes a lane for the previous
    /// bars, which can change their calendar grouping. Start over then.
    fn follow_trading_days(&mut self, supplied: bool) {
        if self.has_trading_day != supplied {
            self.has_trading_day = supplied;
            self.buckets = LiveBuckets::default();
            if let Some(context) = &mut self.context {
                context.reset();
            }
        }
    }
}

/// The same evaluator state serves historical and live requests. History
/// lanes only append, so rollback needs their lengths, never their contents.
pub(super) struct Context {
    ta: Vec<Vec<Option<f64>>>,
    history: Vec<Vec<Option<f64>>>,
    ema: Vec<Smoother>,
    decls: Vec<Decl>,
    states: Vec<State>,
    cells: Vec<f64>,
    scratch: Vec<f64>,
}

impl Context {
    pub(super) fn new(expr: &HtfExpr) -> Self {
        let mut decls = vec![Decl::default(); expr.ta_slot_count() as usize];
        Vm::collect_htf_window_decls(expr, &mut decls);
        Self::init(expr, decls)
    }

    fn init(expr: &HtfExpr, decls: Vec<Decl>) -> Self {
        let count = decls.len();
        let layout = Layout::plan(&decls);
        let mut states = vec![State::Invalid; count];
        let mut cells = vec![f64::NAN; layout.cells as usize];
        let mut scratch = vec![f64::NAN; layout.scratch as usize];
        Engine::init(&decls, &mut states, &mut cells, &mut scratch);
        Self {
            ta: vec![Vec::new(); count],
            history: vec![Vec::new(); expr.history_slot_count() as usize],
            ema: vec![Smoother::default(); count],
            decls,
            states,
            cells,
            scratch,
        }
    }

    /// Calendar regrouping can invalidate the entire history. Keep the
    /// existing buffers and the resolved parameters of this request.
    fn reset(&mut self) {
        for lane in self.ta.iter_mut().chain(&mut self.history) {
            lane.clear();
        }
        self.ema.fill(Smoother::default());
        Engine::init(
            &self.decls,
            &mut self.states,
            &mut self.cells,
            &mut self.scratch,
        );
    }

    pub(super) fn eval(
        &mut self,
        expr: &HtfExpr,
        lanes: &HtfLanes<'_>,
        bucket: u32,
        realtime: Option<u32>,
    ) -> Option<f64> {
        let mut engine = Engine::bind(
            &self.decls,
            &mut self.states,
            &mut self.cells,
            &mut self.scratch,
        );
        Vm::eval_htf(
            expr,
            &mut self.ta,
            &mut self.ema,
            &mut self.history,
            &mut engine,
            lanes,
            bucket,
            realtime,
        )
    }

    /// Commit buckets that have a successor. Evaluate the forming one
    /// speculatively: its next tick can change the whole requested bar.
    fn advance(&mut self, expr: &HtfExpr, lanes: &HtfLanes<'_>, from: usize) -> Option<f64> {
        let last = lanes.0.len().checked_sub(1)?;
        for bucket in from..last {
            self.eval(expr, lanes, bucket as u32, None);
        }
        let lengths: Vec<_> = self.ta.iter().chain(&self.history).map(Vec::len).collect();
        let mut states = self.states.clone();
        let mut cells = self.cells.clone();
        let mut engine = Engine::bind(&self.decls, &mut states, &mut cells, &mut self.scratch);
        let result = Vm::eval_htf(
            expr,
            &mut self.ta,
            &mut self.ema.clone(),
            &mut self.history,
            &mut engine,
            lanes,
            last as u32,
            Some(last as u32),
        );
        for (lane, len) in self.ta.iter_mut().chain(&mut self.history).zip(lengths) {
            lane.truncate(len);
        }
        result
    }
}

impl Vm {
    /// Host-supplied request bars and confirmation clocks have their own
    /// publication rules and require a complete snapshot. They keep the
    /// batch path, as does a run restricted to a prefix of the feed.
    pub(super) fn can_update_live_security(&self) -> bool {
        self.realtime_active
            && self.bar + 1 == self.bars
            && self.data.bars() == self.bars
            && self.data.request_time_close.is_empty()
            && self.data.request_bars.is_empty()
    }

    /// The per-bar memo reservation covers buckets and append-only lanes.
    /// Charge the fixed engine regions separately, including the temporary
    /// copies for the forming bucket, before allocating them.
    fn new_live_context(
        &mut self,
        expr: &HtfExpr,
        pc: usize,
    ) -> Result<Box<Context>, RuntimeError> {
        let n = expr.ta_slot_count() as usize;
        let per_slot = size_of::<Decl>() + 2 * (size_of::<Smoother>() + size_of::<State>());
        let headers = size_of::<Context>()
            .saturating_add(n.saturating_mul(per_slot))
            .saturating_add(
                (n + expr.history_slot_count() as usize).saturating_mul(size_of::<usize>()),
            );
        self.reserve_vm_bytes(headers, pc)?;
        let mut decls = vec![Decl::default(); n];
        Self::collect_htf_window_decls(expr, &mut decls);
        let layout = Layout::plan(&decls);
        let cells = (layout.cells as usize)
            .saturating_mul(2)
            .saturating_add(layout.scratch as usize);
        self.reserve_vm_bytes(cells.saturating_mul(size_of::<f64>()), pc)?;
        Ok(Box::new(Context::init(expr, decls)))
    }

    /// Charge for grouping the `changed` bars again and evaluating `expr` on
    /// their buckets.
    fn charge_live_evaluation(
        &mut self,
        expr: Option<&HtfExpr>,
        changed: usize,
        pc: usize,
        budget: &mut u64,
    ) -> Result<(), RuntimeError> {
        // The expression cost includes each window's length. Cloning state
        // and recording the lengths of history lanes also visits unused
        // slots (for example after selecting one of two input branches).
        let (work, slots) = expr.map_or((1, 0), |expr| {
            (
                Self::htf_expr_work(expr).saturating_add(2),
                u64::from(expr.ta_slot_count()) + u64::from(expr.history_slot_count()),
            )
        });
        let evaluated = (changed as u64).saturating_mul(work);
        self.charge_extra_work(budget, evaluated.saturating_add(slots), pc)
    }

    /// Reserve what `run` keeps for the next ticks, in place of what it kept
    /// from the last one.
    fn hold_live_memory(
        &mut self,
        run: &mut Run,
        expr: Option<&HtfExpr>,
        pc: usize,
    ) -> Result<(), RuntimeError> {
        self.request_memo.idle -= run.held;
        self.live_security.held -= run.held;
        run.held = match expr {
            Some(expr) => self.reserve_compound_memo(expr, pc)?,
            None => self.reserve_request_memo(
                RESAMPLE_CACHE_RESERVATION_BYTES_PER_BAR,
                RESAMPLE_CACHE_ENTRY_RESERVATION_BYTES,
                pc,
            )?,
        };
        self.live_security.held += run.held;
        Ok(())
    }

    pub(super) fn read_live_security(
        &mut self,
        site: Site,
        expr: Option<&HtfExpr>,
        pc: usize,
        budget: &mut u64,
    ) -> Result<Value, RuntimeError> {
        let value = |v: Option<f64>| {
            v.map_or(Value::Na, |v| {
                if expr.is_some_and(HtfExpr::result_is_bool) {
                    Value::Bool(v != 0.0)
                } else {
                    Value::from_f64(v)
                }
            })
        };
        if let Some(run) = self.live_security.runs.get(&site) {
            if run.tick == self.live_security.tick {
                return Ok(value(run.value));
            }
        }
        let (timeframe, gaps, lookahead) = site.modes();
        let (seconds, calendar, relative) = timeframe;
        let mut run = self.live_security.runs.remove(&site).unwrap_or_default();
        if !relative {
            self.refuse_unsettled_buckets(
                "request.security",
                seconds,
                calendar,
                true,
                &mut run.scan,
                pc,
            )?;
        }
        run.follow_trading_days(!self.data.trading_day.is_empty());
        let resolved = if let Some(expr) = expr {
            self.charge_extra_work(budget, Self::htf_input_binding_work(expr), pc)?;
            Some(self.resolve_htf_input_expr(expr, pc)?)
        } else {
            None
        };
        let changed = self.bars - run.buckets.first_changed();
        self.charge_live_evaluation(resolved.as_ref(), changed, pc, budget)?;
        self.hold_live_memory(&mut run, expr, pc)?;
        let from = run.buckets.bars.len().saturating_sub(1);
        run.buckets.refresh(&self.data, timeframe);
        let bars = &run.buckets.bars;
        let result = match site {
            Site::Plain((source, ..)) => bars
                .last()
                .and_then(|bar| Self::htf_source_value(bar, source)),
            Site::Compound(_) => {
                let expr = resolved.as_ref().expect("compound expression");
                let context = match &mut run.context {
                    Some(context) => context,
                    None => run.context.insert(self.new_live_context(expr, pc)?),
                };
                context.advance(expr, &HtfLanes(bars), from)
            }
        };
        run.value = result.filter(|_| run.buckets.visible(gaps, lookahead));
        run.tick = self.live_security.tick;
        let result = value(run.value);
        self.live_security.runs.insert(site, run);
        Ok(result)
    }
}
