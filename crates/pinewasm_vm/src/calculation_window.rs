//! A declaration window is a chart-feed boundary, fixed before history runs.
//! Internally every kernel, slot, broker and tick uses local coordinates. Only
//! host input, output and admission use the full chart's coordinates.

use crate::{
    CsilProgram, DrawKind, MarketData, PolyPointDto, RunOptions, StrategyOutcome, Value, Vm,
};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Window {
    pub(super) start: usize,
    idle_rates: Vec<Option<f64>>,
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

impl Vm {
    /// The caller has validated and budgeted the entire input. Drain the VM's
    /// existing clone in place. Independent requested candles keep their own
    /// clock and coverage; requestTimeClose is indexed by chart row instead.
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
        trim_chart(&mut self.data, start);
    }
}

fn trim_chart(data: &mut MarketData, start: usize) {
    fn trim<T>(lane: &mut Vec<T>, start: usize) {
        lane.drain(..start.min(lane.len()));
    }
    // Preserve synthetic timestamps at their original physical positions.
    if data.time.is_empty() {
        data.time = (start..data.bars()).map(|bar| data.time_at(bar)).collect();
    } else {
        trim(&mut data.time, start);
    }
    for lane in [
        &mut data.open,
        &mut data.high,
        &mut data.low,
        &mut data.close,
        &mut data.volume,
        &mut data.bid,
        &mut data.ask,
    ] {
        trim(lane, start);
    }
    trim(&mut data.time_close, start);
    trim(&mut data.trading_day, start);
    for lane in data.request_time_close.values_mut() {
        trim(lane, start);
    }
    for lane in data.request_data.values_mut() {
        trim(lane, start);
    }
    for lane in data.footprint_data.values_mut() {
        trim(lane, start);
    }
    for lane in data.security_lower_tf_data.values_mut() {
        trim(lane, start);
    }
}

impl Window {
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
