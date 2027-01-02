//! How many of the last requested bars a request reads (`calc_bars_count`).
//!
//! The window ends with the chart's history and starts so many requested bars before
//! that end. It is found once: live bars make it longer, and its start stays. Requests
//! for the same expression and timeframe share the count of the first one that runs
//! with a count above zero. Zero asks for all bars, and such a call takes no part in that.

use std::collections::HashMap;

use crate::{
    chart_calendar_alignment, resample::CalendarAlignment, session::timeframe_in_seconds,
    RuntimeError, RuntimeErrorKind, SecurityTimeframe, Vm, RESAMPLE_CACHE_ENTRY_RESERVATION_BYTES,
};

/// The counts of a run, and the windows that they give. The memory of an entry stays
/// reserved for the run, so none is removed.
#[derive(Default)]
pub(crate) struct RequestLimits {
    /// The expression and the count of `LIMIT_REQUEST`, for the read that follows it.
    next: Option<(u32, u32)>,
    /// For each expression and timeframe, the chart bar of the first read with a count,
    /// and that count. `None` once a tick has undone that read.
    first: HashMap<(u32, i64, CalendarAlignment), Option<(usize, u32)>>,
    /// The requested bars of the whole history. Only needed while the ticks of its bars
    /// are replayed, because a request sees no later bar then.
    history: HashMap<SecurityTimeframe, usize>,
    /// For a program on lower-timeframe bars and its count: the first chart bar of the
    /// window, and how many bars of its row come before the window.
    rows: HashMap<(u32, u32), (usize, usize)>,
}

impl RequestLimits {
    /// Whether `LIMIT_REQUEST` ran just before.
    pub(crate) fn applies(&self) -> bool {
        self.next.is_some()
    }

    /// A tick runs chart bar `bar`, perhaps again. A first read there is undone.
    pub(crate) fn forget_first_reads(&mut self, bar: usize) {
        for first in self.first.values_mut() {
            *first = first.filter(|(own, _)| *own != bar);
        }
    }
}

impl Vm {
    /// `LIMIT_REQUEST`: take the count for the read that follows.
    pub(crate) fn exec_limit_request(
        &mut self,
        expression: u32,
        pc: usize,
    ) -> Result<(), RuntimeError> {
        let found = match self.pop_int(pc, "calc_bars_count")? {
            Some(bars) if bars >= 0 => {
                let bars = u32::try_from(bars).unwrap_or(u32::MAX);
                self.request_limits.next = Some((expression, bars));
                return Ok(());
            }
            Some(bars) => bars.to_string(),
            None => "na".into(),
        };
        let message = format!("a request's `calc_bars_count` must be 0 or more, found {found}");
        Err(self.fail(RuntimeErrorKind::Unsupported, message, pc))
    }

    /// The count for a read of `timeframe` right after `LIMIT_REQUEST`. Zero is all bars,
    /// also for a read without a count.
    pub(crate) fn request_limit(
        &mut self,
        timeframe: SecurityTimeframe,
        pc: usize,
    ) -> Result<u32, RuntimeError> {
        let Some((expression, bars)) = self.request_limits.next.take() else {
            return Ok(0);
        };
        if bars == 0 {
            return Ok(0);
        }
        // `""` and the chart's own timeframe written out are the same one.
        let (seconds, calendar) = match timeframe {
            (_, _, true) => {
                let own = &self.data.timeframe;
                (timeframe_in_seconds(own), chart_calendar_alignment(own))
            }
            (seconds, calendar, false) => (seconds, calendar),
        };
        let key = (expression, seconds, calendar);
        if !self.request_limits.first.contains_key(&key) {
            self.reserve_vm_bytes(RESAMPLE_CACHE_ENTRY_RESERVATION_BYTES, pc)?;
        }
        let bar = self.bar + self.chart_offset();
        let first = self.request_limits.first.entry(key).or_default();
        Ok(first.get_or_insert((bar, bars)).1)
    }

    /// The requested bars of `timeframe` in the whole history, while the ticks of a history
    /// bar are replayed.
    pub(crate) fn replayed_history(
        &mut self,
        timeframe: SecurityTimeframe,
        pc: usize,
        budget: &mut u64,
    ) -> Result<usize, RuntimeError> {
        if let Some(&bars) = self.request_limits.history.get(&timeframe) {
            return Ok(bars);
        }
        self.charge_extra_work(budget, self.bars as u64, pc)?;
        self.reserve_vm_bytes(RESAMPLE_CACHE_ENTRY_RESERVATION_BYTES, pc)?;
        let (seconds, calendar, chart_relative) = timeframe;
        let feed = self.data.request_prefix(self.bars, Some(timeframe));
        let buckets = Vm::security_buckets(&feed, seconds, calendar, chart_relative);
        let bars = buckets.bucket_of.last().map_or(0, |last| last + 1);
        self.request_limits.history.insert(timeframe, bars);
        Ok(bars)
    }

    /// Where the last `limit` bars of the history start for program `program` on
    /// lower-timeframe bars: the chart bar, and how many bars of its row come before
    /// them. `bars_in` tells how many bars the row of each of the `history` chart bars has.
    pub(crate) fn intrabar_window(
        &mut self,
        program: u32,
        limit: u32,
        history: usize,
        bars_in: &dyn Fn(usize) -> usize,
        pc: usize,
        budget: &mut u64,
    ) -> Result<(usize, usize), RuntimeError> {
        if limit == 0 {
            return Ok((0, 0));
        }
        if let Some(&window) = self.request_limits.rows.get(&(program, limit)) {
            return Ok(window);
        }
        self.charge_intrabars(budget, history as u64, pc)?;
        self.reserve_vm_bytes(RESAMPLE_CACHE_ENTRY_RESERVATION_BYTES, pc)?;
        let mut left = limit as usize;
        let start = (0..history).rev().find_map(|chart_bar| {
            let bars = bars_in(chart_bar);
            let before = bars.checked_sub(left);
            left = left.saturating_sub(bars);
            before.map(|before| (chart_bar, before))
        });
        let window = start.unwrap_or((0, 0));
        self.request_limits.rows.insert((program, limit), window);
        Ok(window)
    }
}
