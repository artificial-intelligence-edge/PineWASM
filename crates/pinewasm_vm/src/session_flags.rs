//! Determine session edges from information available on the current bar.
//! A day with no trade in the final interval can have no last bar.

use crate::{resample, session, timeframe_in_seconds, vm_ops, MarketData, Value, Vm};
use pinewasm_tz::{SessionBucket, SessionShape, TimeZone, TradingDay};
use std::cell::{Cell, OnceCell};

/// The exchange calendar that the session flags of a run share. A script can
/// read a flag many times on a bar, so the texts of the session, the timezone
/// and the timeframe are read once. No update of the feed changes them.
#[derive(Default)]
pub(super) struct SessionClock {
    calendar: OnceCell<Calendar>,
    /// The span of the trading day that a bar is in.
    day: Cell<Option<Kept<Option<SessionBucket>>>>,
}

/// What a session flag found at the open of one bar, and the time before
/// which it also holds for the later bars.
#[derive(Clone, Copy)]
pub(super) struct Kept<T> {
    open: i64,
    until: i64,
    found: T,
}

impl<T: Copy> Kept<T> {
    /// `end` closes the period or the day of the bar. What was found holds up
    /// to it on the same exchange-local date, unless the clock changes on the
    /// way: even a bar before the close can then be in the next trading day.
    /// The changes of a timezone are days apart, so equal offsets at both
    /// ends show that there is none.
    pub(super) fn new(zone: &TimeZone<'_>, open: i64, end: i64, found: T) -> Self {
        let offset = |time| session::offset_at_ms(zone, time);
        let local = open.saturating_add(offset(open) * 1000);
        let midnight = open.saturating_add(86_400_000 - local.rem_euclid(86_400_000));
        let until = end.min(midnight);
        Self {
            open,
            until: if until > open && offset(until - 1) == offset(open) {
                until
            } else {
                open
            },
            found,
        }
    }

    pub(super) fn at(self, open: i64) -> Option<T> {
        (open == self.open || (self.open..self.until).contains(&open)).then_some(self.found)
    }
}

pub(super) struct Calendar {
    shape: SessionShape,
    pub(super) zone: TimeZone<'static>,
    /// Whether each bar covers a whole session.
    pub(super) daily: bool,
    /// The nominal length of a bar in milliseconds. A tick bar has none.
    width: Option<i64>,
    /// The open of a bar, and its close from that length.
    close: Cell<Option<(i64, i64)>>,
}

impl Calendar {
    fn new(data: &MarketData) -> Self {
        let tick = session::tick_timeframe(&data.timeframe);
        Self {
            shape: data.session_shape(),
            zone: data.exchange_zone(),
            daily: data.bars_cover_sessions(),
            width: (!tick).then(|| timeframe_in_seconds(&data.timeframe).saturating_mul(1000)),
            close: Cell::new(None),
        }
    }

    /// Whether the intraday bar `index` reaches `end`. A tick bar has no
    /// nominal length, so only the host's closing time can show it.
    pub(super) fn bar_reaches(&self, data: &MarketData, index: usize, end: i64) -> bool {
        self.close_of(data, index).is_some_and(|close| close >= end)
    }

    /// [`MarketData::time_close_at`] for an intraday bar whose close is known.
    fn close_of(&self, data: &MarketData, index: usize) -> Option<i64> {
        if !data.time_close.is_empty() {
            return Some(data.time_close_at(index));
        }
        let open = data.time_at(index);
        if let Some((_, close)) = self.close.get().filter(|(from, _)| *from == open) {
            return Some(close);
        }
        let close = self.shape.chart_close(&self.zone, open, self.width?, None);
        let close = close.unwrap_or(i64::MAX);
        self.close.set(Some((open, close)));
        Some(close)
    }
}

impl SessionClock {
    pub(super) fn calendar(&self, data: &MarketData) -> &Calendar {
        self.calendar.get_or_init(|| Calendar::new(data))
    }

    /// [`TradingDay::intraday_span`] at `open`.
    fn span(&self, hours: TradingDay, zone: &TimeZone<'_>, open: i64) -> Option<SessionBucket> {
        if let Some(span) = self.day.get().and_then(|day| day.at(open)) {
            return span;
        }
        let span = hours.intraday_span(zone, open);
        let end = span.map_or(open, |day| day.close_ms);
        self.day.set(Some(Kept::new(zone, open, end, span)));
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

    /// Whether each bar covers a whole session. A tick count is not a
    /// duration, so the nominal length of a tick timeframe does not decide it.
    pub(super) fn bars_cover_sessions(&self) -> bool {
        timeframe_in_seconds(&self.timeframe) >= 86_400 && !session::tick_timeframe(&self.timeframe)
    }
}

impl Vm {
    /// The host's daily close at each bar, for either session calendar.
    pub(super) fn daily_closes(&self) -> Option<&[i64]> {
        let key = self.daily_clock.as_ref()?;
        let closes = self.requested_feed().request_time_close.get(key)?;
        closes.get(self.chart_offset()..)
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
        let calendar = self.session_clock.calendar(data);
        if calendar.daily {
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
                calendar.bar_reaches(data, index, closes[index])
            });
        }
        let Calendar { shape, zone, .. } = calendar;
        let open = data.time_at(index);
        if let Some(hours) = shape.trading_day() {
            let Some(span) = self.session_clock.span(hours, zone, open) else {
                return Value::Bool(false);
            };
            return Value::Bool(if first {
                index == 0 || data.time_at(index - 1) < span.open_ms
            } else {
                calendar.bar_reaches(data, index, span.close_ms)
            });
        }
        // Only a continuous clock has a known midnight close. An ambiguous
        // overnight schedule needs a host closing lane. Without a lane of
        // trading days the exchange-local date is the trading day.
        let date = |time| vm_ops::fallback_trading_day(time, session::offset_at_ms(zone, time));
        Value::Bool(if first {
            index == 0 || date(open) != date(data.time_at(index - 1))
        } else {
            matches!(shape, SessionShape::Continuous(_) | SessionShape::Absent)
                && calendar
                    .close_of(data, index)
                    .is_some_and(|close| date(open) != date(close))
        })
    }
}
