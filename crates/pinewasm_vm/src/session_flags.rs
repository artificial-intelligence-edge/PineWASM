//! Determine session edges from information available on the current bar.
//! A day with no trade in the final interval can have no last bar.

use crate::{resample, session, timeframe_in_seconds, vm_ops, MarketData, Value, Vm};
use pinewasm_tz::{SessionBucket, SessionShape, TimeZone, TradingDay};
use std::cell::{Cell, OnceCell};

/// The exchange calendar that the session flags of a run share. A script can
/// read a flag many times on a bar, so the text of the session and the name
/// of the timezone are resolved once. No update of the feed changes them.
#[derive(Default)]
pub(super) struct SessionClock {
    calendar: OnceCell<(SessionShape, TimeZone<'static>)>,
    /// The open of a bar, and the span of the trading day that it is in.
    day: Cell<Option<(i64, Option<SessionBucket>)>>,
}

impl SessionClock {
    pub(super) fn calendar(&self, data: &MarketData) -> (SessionShape, TimeZone<'static>) {
        *self
            .calendar
            .get_or_init(|| (data.session_shape(), data.exchange_zone()))
    }

    /// [`TradingDay::intraday_span`] at `open`, kept for more reads of the
    /// same bar.
    fn span(&self, hours: TradingDay, zone: &TimeZone<'_>, open: i64) -> Option<SessionBucket> {
        if let Some((_, span)) = self.day.get().filter(|(from, _)| *from == open) {
            return span;
        }
        let span = hours.intraday_span(zone, open);
        self.day.set(Some((open, span)));
        span
    }
}

impl MarketData {
    /// Validation makes equivalent daily keys unique. Look up the spelling
    /// once, including when an emitted chart uses the VM for individual reads.
    pub(super) fn daily_clock_key(&self) -> Option<&String> {
        self.request_time_close.keys().find(|tf| {
            resample::host_timeframe_key(tf) == Some((86_400, resample::CalendarAlignment::Fixed))
        })
    }
}

impl Vm {
    /// The host's daily close at each bar, for either session calendar.
    pub(super) fn daily_closes(&self) -> Option<&[i64]> {
        let key = self.daily_clock.as_ref()?;
        self.data.request_time_close.get(key).map(Vec::as_slice)
    }

    /// The first or last bar flag of a chart without separate regular hours.
    pub(super) fn session_boundary(&self, index: usize, first: bool) -> Value {
        let data = &self.data;
        let daily = self.daily_closes();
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
        let (shape, zone) = self.session_clock.calendar(data);
        let open = data.time_at(index);
        if let Some(hours) = shape.trading_day() {
            let Some(span) = self.session_clock.span(hours, &zone, open) else {
                return Value::Bool(false);
            };
            return Value::Bool(if first {
                index == 0 || data.time_at(index - 1) < span.open_ms
            } else {
                data.time_close_at(index) >= span.close_ms
            });
        }
        // Only a continuous clock has a known midnight close. An ambiguous
        // overnight schedule needs a host closing lane. Without a lane of
        // trading days the exchange-local date is the trading day.
        let date = |time| vm_ops::fallback_trading_day(time, session::offset_at_ms(&zone, time));
        Value::Bool(if first {
            index == 0 || date(open) != date(data.time_at(index - 1))
        } else {
            matches!(shape, SessionShape::Continuous(_) | SessionShape::Absent)
                && date(open) != date(data.time_close_at(index))
        })
    }
}
