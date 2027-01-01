//! A declaration window is a chart-feed boundary, fixed before history runs.
//! Internally every kernel, slot, broker and tick uses local coordinates. Only
//! host input, output and admission use the full chart's coordinates. Requested
//! bars and `time(timeframe)` buckets also do: their bars can open before the
//! first that the script executes on. That the declaration does not limit them
//! is an assumption. See "Historical calculation windows" in docs/runtime.md.

use crate::{
    CsilProgram, DrawKind, MarketData, PolyPointDto, RunOptions, RuntimeError, StrategyOutcome,
    Value, Vm,
};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Window {
    pub(super) start: usize,
    idle_rates: Vec<Option<f64>>,
    feed: Option<Box<ChartFeed>>,
}

/// The whole chart, for the readers that group its bars.
struct ChartFeed {
    data: MarketData,
    /// The first bar of the script whose prices can differ from `data`'s.
    changed: usize,
    /// Whether the VM reads `data` now ([`Vm::on_chart_feed`]).
    active: bool,
}

pub(super) fn start(program: &CsilProgram, options: &RunOptions, bars: usize) -> usize {
    let meta = &program.metadata;
    if !meta.rebase_calculated_bars {
        return 0;
    }
    let count = if let Some(strategy) = &meta.strategy {
        options
            .strategy
            .calc_bars_count
            .unwrap_or(strategy.calc_bars_count)
    } else {
        meta.indicator
            .as_ref()
            .and_then(|info| info.calc_bars_count)
            .unwrap_or(0)
    };
    if count == 0 {
        0
    } else {
        bars.saturating_sub(usize::try_from(count).unwrap_or(usize::MAX))
    }
}

/// What the VM holds for the whole chart in addition to its working copy of
/// the feed, once `bars` of them are the script's.
pub(super) fn feed_bytes(data: &MarketData, bars: usize) -> Option<usize> {
    let lanes = 6 + usize::from(!data.time_close.is_empty()) // OHLCV and time.
        + usize::from(!data.trading_day.is_empty());
    let clock = if data.time.is_empty() { data.bars() } else { 0 };
    bars.checked_mul(lanes)?
        .checked_add(clock)?
        .checked_mul(size_of::<i64>())
}

/// What one appended bar adds to the whole chart: OHLCV, time and trading day.
pub(super) const APPENDED_FEED_BYTES: usize = 7 * size_of::<i64>();

impl ChartFeed {
    /// Take the lanes that a request or a clock groups, and leave `data` its
    /// bars from `start` on. The host's rows for single chart bars stay with
    /// the script. The requested clocks and candles, and the rows of
    /// lower-timeframe values, which only a request reads, move here.
    fn split(data: &mut MarketData, start: usize) -> Self {
        fn split<T: Clone>(lane: &mut Vec<T>, start: usize) -> Vec<T> {
            let own = lane[start.min(lane.len())..].to_vec();
            std::mem::replace(lane, own)
        }
        if data.time.is_empty() {
            // Preserve synthetic timestamps at their original positions.
            data.time = (0..data.bars()).map(|bar| data.time_at(bar)).collect();
        }
        let feed = MarketData {
            open: split(&mut data.open, start),
            high: split(&mut data.high, start),
            low: split(&mut data.low, start),
            close: split(&mut data.close, start),
            volume: split(&mut data.volume, start),
            time: split(&mut data.time, start),
            time_close: split(&mut data.time_close, start),
            trading_day: split(&mut data.trading_day, start),
            request_time_close: std::mem::take(&mut data.request_time_close),
            request_bars: std::mem::take(&mut data.request_bars),
            security_lower_tf_data: std::mem::take(&mut data.security_lower_tf_data),
            mintick: data.mintick,
            timeframe: data.timeframe.clone(),
            syminfo: data.syminfo.clone(),
            ..MarketData::default()
        };
        ChartFeed {
            data: feed,
            changed: 0,
            active: false,
        }
    }

    /// Bring over what changed since the last read. Only the bar that runs
    /// changes its prices, and only appended bars come after it.
    fn refresh(&mut self, script: &MarketData, start: usize, bar: usize) {
        let data = &mut self.data;
        if data.trading_day.is_empty() && !script.trading_day.is_empty() {
            data.trading_day = (0..data.bars()).map(|i| data.trading_day_at(i)).collect();
        }
        let known = data.bars() - start;
        for from in (self.changed..known.min(bar + 1)).chain(known..script.bars()) {
            let to = start + from;
            if to == data.bars() {
                for lane in [
                    &mut data.open,
                    &mut data.high,
                    &mut data.low,
                    &mut data.close,
                    &mut data.volume,
                ] {
                    lane.push(0.0);
                }
                data.time.push(script.time[from]);
                data.trading_day.extend(script.trading_day.get(from));
            }
            data.open[to] = script.open[from];
            data.high[to] = script.high[from];
            data.low[to] = script.low[from];
            data.close[to] = script.close[from];
            data.volume[to] = script.volume[from];
        }
        self.changed = bar;
    }
}

impl Vm {
    /// Run `read` on the whole chart, whose bars it groups or counts. The
    /// current bar, the bar count and the feed are the chart's meanwhile, and
    /// the memos that `read` keeps hold chart positions.
    pub(super) fn on_chart_feed<R>(
        &mut self,
        read: impl FnOnce(&mut Self) -> Result<R, RuntimeError>,
    ) -> Result<R, RuntimeError> {
        let start = self.window.start;
        let Some(mut feed) = self.window.feed.take() else {
            return read(self);
        };
        feed.refresh(&self.data, start, self.bar);
        feed.active = true;
        std::mem::swap(&mut self.data, &mut feed.data);
        self.window.feed = Some(feed);
        self.bar += start;
        self.bars += start;
        if let Some(replayed) = &mut self.replayed_history_bar {
            replayed.bar += start;
        }
        let result = read(self);
        if let Some(replayed) = &mut self.replayed_history_bar {
            replayed.bar -= start;
        }
        self.bars -= start;
        self.bar -= start;
        if let Some(mut feed) = self.window.feed.take() {
            std::mem::swap(&mut self.data, &mut feed.data);
            feed.active = false;
            self.window.feed = Some(feed);
        }
        // The caller adds the origin again, as for every error of the script.
        result.map_err(|mut error| {
            let local = |bar: u32| (bar as usize).saturating_sub(start) as u32;
            error.bar_index = error.bar_index.map(local);
            error
        })
    }

    /// The data that holds the requested clocks, candles and lower-timeframe rows.
    pub(super) fn requested_feed(&self) -> &MarketData {
        match &self.window.feed {
            Some(feed) if !feed.active => &feed.data,
            _ => &self.data,
        }
    }

    /// How far the bars that apply now are behind those of the chart.
    pub(super) fn chart_offset(&self) -> usize {
        self.window.start - self.window.first_bar()
    }

    /// The caller has validated and budgeted the entire input. Divide the VM's
    /// existing clone between the script and what requests and clocks group.
    pub(super) fn install_window(&mut self, start: usize) {
        if start == 0 {
            return;
        }
        self.window.start = start;
        if self.broker.is_some() {
            self.window.idle_rates = (0..start)
                .map(|bar| self.symbol_to_account_rate_at(bar, false))
                .collect();
        }
        self.window.feed = Some(Box::new(ChartFeed::split(&mut self.data, start)));
        trim_rows(&mut self.data, start);
    }
}

/// Drop the host's rows for the chart bars before the window.
fn trim_rows(data: &mut MarketData, start: usize) {
    fn trim<T>(lane: &mut Vec<T>, start: usize) {
        lane.drain(..start.min(lane.len()));
    }
    trim(&mut data.bid, start);
    trim(&mut data.ask, start);
    if let Some(standard) = &mut data.standard_ohlc {
        for lane in [
            &mut standard.open,
            &mut standard.high,
            &mut standard.low,
            &mut standard.close,
        ] {
            trim(lane, start);
        }
    }
    for lane in data.request_data.values_mut() {
        trim(lane, start);
    }
    for lane in data.footprint_data.values_mut() {
        trim(lane, start);
    }
}

impl Window {
    /// The first bar, in the coordinates that apply now, that the script can
    /// refer to.
    pub(super) fn first_bar(&self) -> usize {
        match &self.feed {
            Some(feed) if feed.active => self.start,
            _ => 0,
        }
    }

    /// Whether the host supplied requested clocks or candles.
    pub(super) fn has_requested_feed(&self) -> bool {
        self.feed.as_ref().is_some_and(|feed| {
            !feed.data.request_time_close.is_empty() || !feed.data.request_bars.is_empty()
        })
    }

    pub(super) fn chart(&self, bar: usize) -> usize {
        self.start.saturating_add(bar)
    }

    pub(super) fn chart_u32(&self, bar: u32) -> u32 {
        bar.saturating_add(u32::try_from(self.start).unwrap_or(u32::MAX))
    }

    pub(super) fn strategy(&self, outcome: &mut StrategyOutcome) {
        if self.start == 0 {
            return;
        }
        for trade in &mut outcome.trades {
            trade.entry_bar = self.chart_u32(trade.entry_bar);
            trade.exit_bar = self.chart_u32(trade.exit_bar);
        }
        outcome.first_entry_bar = outcome.first_entry_bar.map(|i| self.chart_u32(i));
        // The broker is flat before the first execution. Keep the host's idle
        // equity, margin and conversion rows without exposing idle snapshots
        // or charging idle rows to the script's history.
        outcome.equity = prefixed(self.start, outcome.initial_capital, &outcome.equity);
        outcome.margin_used = prefixed(self.start, 0.0, &outcome.margin_used);
        outcome.currency_conversion_complete &= self.idle_rates.iter().all(Option::is_some);
        outcome.currency_rates = self
            .idle_rates
            .iter()
            .chain(&outcome.currency_rates)
            .copied()
            .collect();
    }

    /// Translate the serialized copy only. Getters and bounds checks see local
    /// coordinates, table coordinates are cells, and time anchors are absolute.
    pub(super) fn drawing(
        &self,
        kind: DrawKind,
        fields: &mut BTreeMap<String, Value>,
        points: &mut [PolyPointDto],
    ) {
        if self.start == 0 {
            return;
        }
        let offset = i64::try_from(self.start).unwrap_or(i64::MAX);
        let translate = |value: &mut Value| match value {
            Value::Int(index) => *index = index.saturating_add(offset),
            Value::Float(index) => *index += offset as f64,
            _ => {}
        };
        for point in points {
            translate(&mut point.index);
        }
        if matches!(fields.get("xloc"), Some(Value::String(mode)) if mode == "xloc.bar_time") {
            return;
        }
        let names: &[&str] = match kind {
            DrawKind::Line => &["x1", "x2"],
            DrawKind::Box => &["left", "right"],
            DrawKind::Label => &["x"],
            _ => &[],
        };
        for &name in names {
            if let Some(value) = fields.get_mut(name) {
                translate(value);
            }
        }
    }
}

/// Allocate the host lane exactly once. Both the resident and exported
/// snapshots are charged at full length by the VM admission plan.
pub(super) fn prefixed<T: Clone>(count: usize, empty: T, values: &[T]) -> Vec<T> {
    if count == 0 {
        return values.to_vec();
    }
    let mut lane = Vec::with_capacity(count + values.len());
    lane.resize(count, empty);
    lane.extend_from_slice(values);
    lane
}
