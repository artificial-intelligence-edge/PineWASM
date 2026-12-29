//! Determine session edges from information available on the current bar.
//! A day with no trade in the final interval can have no last bar.

use crate::{resample, timeframe_in_seconds, vm_ops, MarketData, Value, Vm};
use pinewasm_tz::SessionShape;

impl MarketData {
    /// Validation makes equivalent daily keys unique. Look up the spelling
    /// once, including when an emitted chart uses the VM for individual reads.
    pub(super) fn daily_clock_key(&self) -> Option<String> {
        self.request_time_close
            .keys()
            .find(|tf| {
                resample::host_timeframe_key(tf)
                    == Some((86_400, resample::CalendarAlignment::Fixed))
            })
            .cloned()
    }
}

impl Vm {
    pub(super) fn session_boundary(&self, index: usize, first: bool) -> Value {
        let data = &self.data;
        let daily = self
            .daily_clock
            .as_ref()
            .and_then(|k| data.request_time_close.get(k));
        if data.time.is_empty() && data.trading_day.is_empty() && daily.is_none() {
            // Undated feeds keep the single-session convention. Synthetic
            // timestamps do not establish that a new market session opened.
            let flag = if first {
                vm_ops::BarFlag::SessionIsfirstbar
            } else {
                vm_ops::BarFlag::SessionIslastbar
            };
            return vm_ops::bar_flag_value(flag, index, self.bars);
        }
        if timeframe_in_seconds(&data.timeframe) >= 86_400 {
            return Value::Bool(true);
        }
        if first && !data.trading_day.is_empty() {
            return Value::Bool(
                index == 0 || data.trading_day_at(index) != data.trading_day_at(index - 1),
            );
        }
        if let Some(closes) = daily {
            return Value::Bool(if first {
                index == 0 || closes[index] != closes[index - 1]
            } else {
                data.time_close_at(index) >= closes[index]
            });
        }
        let shape = data.session_shape();
        let open = data.time_at(index);
        if let Some(hours) = shape.trading_day() {
            let Some(span) = hours.intraday_span(&data.exchange_zone(), open) else {
                return Value::Bool(false);
            };
            return Value::Bool(if first {
                index == 0 || data.time_at(index - 1) < span.open_ms
            } else {
                data.time_close_at(index) >= span.close_ms
            });
        }
        // Only a continuous clock has a known midnight close. An ambiguous
        // overnight schedule needs a host closing lane.
        Value::Bool(if first {
            index == 0 || data.trading_day_at(index) != data.trading_day_at(index - 1)
        } else {
            matches!(shape, SessionShape::Continuous(_) | SessionShape::Absent)
                && data.fallback_trading_day_for_time(open)
                    != data.fallback_trading_day_for_time(data.time_close_at(index))
        })
    }
}
