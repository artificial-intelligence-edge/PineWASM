//! Calendar offsets for `time()` and `time_close()`. Inside the feed, step
//! through the buckets that actually traded. Outside it, only the exchange
//! calendar can tell where a period starts.

use super::{
    week_bucket_of_day, BucketOpens, CalendarAlignment, MarketData, SessionShape, TimeframeBuckets,
    DAY_MS,
};
use crate::session::{session_shape, timeframe_in_seconds, timeframe_parts, utc_from_local_ms};
use pinewasm_tz::{
    civil_from_days, covered_day, days_from_civil, midnight_grid_end, month_start, week_end,
    DaySession, TimeZone,
};

/// The local date range of a calendar bucket, end excluded.
#[derive(Clone, Copy)]
struct Dates {
    start: i64,
    end: i64,
}

impl TimeframeBuckets {
    pub(super) fn uses_calendar(self) -> bool {
        matches!(
            self,
            Self::Fixed { step_ms: DAY_MS } | Self::Weeks { .. } | Self::Months { .. }
        )
    }

    /// A week id counts weeks from Monday 1970-01-05. Every block of
    /// multiple weeks stops at the first Monday of the following year.
    fn dates(self, id: i64) -> Option<Dates> {
        match self {
            Self::Fixed { step_ms: DAY_MS } => Some(Dates {
                start: id,
                end: id + 1,
            }),
            Self::Weeks { weeks } => Some(Dates {
                start: id * 7 + 4,
                end: week_end(id, weeks),
            }),
            Self::Months { months, .. } => {
                let index = id * months;
                let start = days_from_civil(index.div_euclid(12), index.rem_euclid(12) + 1, 1);
                Some(Dates {
                    start,
                    end: month_start(start, months),
                })
            }
            _ => None,
        }
    }

    /// The key used by the resampler. For daily offsets, use the date
    /// itself in place of its distance from the feed's first midnight.
    fn key(self, data: &MarketData, bar: usize) -> i64 {
        if let Self::Fixed { step_ms: DAY_MS } = self {
            data.trading_day_at(bar).div_euclid(DAY_MS)
        } else {
            self.bucket_id(data, bar)
        }
    }

    fn shifted(self, period: Dates, steps: i64, shape: SessionShape) -> Option<Dates> {
        match self {
            Self::Fixed { step_ms: DAY_MS } => self.dates(match shape.trading_day() {
                Some(hours) => hours.after(period.start, steps),
                None => period.start + steps,
            }),
            Self::Months { months, .. } => {
                let start = month_start(period.start, months * steps);
                Some(Dates {
                    start,
                    end: month_start(start, months),
                })
            }
            Self::Weeks { weeks: 1 } => Some(Dates {
                start: period.start + steps * 7,
                end: period.end + steps * 7,
            }),
            Self::Weeks { weeks } => {
                // The short final block of a year counts as one step too.
                let mut range = period;
                for _ in 0..steps.unsigned_abs() {
                    let day = if steps < 0 {
                        range.start - 1
                    } else {
                        range.end
                    };
                    range = self.dates(week_bucket_of_day(day, weeks))?;
                }
                Some(range)
            }
            _ => None,
        }
    }
}

/// The date after the calendar bucket of `bar`, for a week or month timeframe.
pub(crate) fn calendar_bucket_end(
    data: &MarketData,
    seconds: i64,
    calendar: CalendarAlignment,
    bar: usize,
) -> Option<i64> {
    let buckets = TimeframeBuckets::resolved(data, seconds, calendar);
    Some(buckets.dates(buckets.bucket_id(data, bar))?.end)
}

impl BucketOpens {
    /// Follow the calendar by `steps` from the bucket that contains `bar`.
    /// An observed open is the first supplied chart bar. A missing weekday
    /// surrounded by observed sessions is a holiday, including at week end.
    pub(crate) fn calendar_time(
        &self,
        data: &MarketData,
        bar: usize,
        steps: i64,
    ) -> Option<(i64, i64)> {
        let ordinal = i64::try_from(self.starts.partition_point(|&start| start <= bar))
            .ok()?
            .checked_sub(1)?
            .checked_add(steps)?;
        let last = i64::try_from(self.starts.len()).ok()? - 1;
        if last < 0 {
            return None;
        }
        let place = ordinal.clamp(0, last);
        let position = usize::try_from(place).ok()?;
        let start = self.starts[position];
        let shape = session_shape(&data.syminfo.session_hours)?;
        if matches!(shape, SessionShape::Overnight(_)) {
            return None;
        }
        let zone = data.exchange_zone();
        let dates = self.buckets.dates(self.buckets.key(data, start))?;
        if place != ordinal {
            let target = self.buckets.shifted(dates, ordinal - place, shape)?;
            return target.times(shape, &zone, None);
        }
        let mut dates = dates;
        // A multi-day bar's opening date only identifies its first day.
        // The next bar may even straddle the requested period's end.
        let chart_seconds = timeframe_in_seconds(&data.timeframe);
        if let (Some(&after), Some(hours)) = (
            self.starts.get(position + 1),
            shape.trading_day().filter(|_| chart_seconds <= 86_400),
        ) {
            let last_bar = after - 1;
            let day = if let Some(&date) = data.trading_day.get(last_bar) {
                date.div_euclid(DAY_MS)
            } else if chart_seconds == 86_400 {
                covered_day(&zone, shape.day_end()?, data.time_at(last_bar))
            } else {
                data.local_time_at(last_bar).div_euclid(DAY_MS)
            };
            if (dates.start..dates.end).contains(&day) && hours.trades_on(day) {
                dates.end = day + 1;
            }
        }
        dates.times(shape, &zone, Some(data.time_at(start)))
    }
}

impl Dates {
    fn times(
        self,
        shape: SessionShape,
        zone: &TimeZone<'_>,
        observed: Option<i64>,
    ) -> Option<(i64, i64)> {
        let open = match (observed, shape) {
            (Some(open), _) => open,
            (None, SessionShape::SinglePeriod(session)) => {
                let first = session.trading_day_after(self.start - 1, 1);
                session.bucket_on(zone, first, 0, DAY_MS).ok()?.open_ms
            }
            (None, _) => match shape.trading_day() {
                Some(hours) => hours.opens_on(zone, hours.after(self.start - 1, 1))?,
                None => utc_from_local_ms(zone, self.start.checked_mul(DAY_MS)?),
            },
        };
        let close = shape.close_before(zone, self.end)?;
        (close > open).then_some((open, close))
    }
}

impl MarketData {
    /// The fixed intraday grid restarts at exchange midnight. Its final
    /// bucket can be short. A shift counts each bucket as one step.
    /// Keep an observed open for an unshifted read, even when the first
    /// trade came late. The close follows the same grid as a request.
    pub(crate) fn fixed_bucket_times(&self, observed: i64, width: i64, steps: i64) -> (i64, i64) {
        if width >= DAY_MS {
            let open = observed.saturating_add(steps.saturating_mul(width));
            return (open, open.saturating_add(width));
        }
        let zone = self.exchange_zone();
        let open = if steps == 0 {
            observed
        } else {
            let offset = self.exchange_offset_at(observed).saturating_mul(1000);
            let bucket = super::fixed_bucket_id(observed, 0, width, offset).saturating_add(steps);
            // On the local grid, day zero starts at bucket zero.
            let per_day = super::fixed_bucket_id(DAY_MS, 0, width, 0);
            let local = bucket
                .div_euclid(per_day)
                .saturating_mul(DAY_MS)
                .saturating_add(bucket.rem_euclid(per_day) * width);
            utc_from_local_ms(&zone, local)
        };
        (open, midnight_grid_end(&zone, open, width))
    }
}

/// What the bars after the end of a feed follow, resolved once for all of them.
pub(crate) struct ChartGrid<'a> {
    data: &'a MarketData,
    shape: SessionShape,
    zone: TimeZone<'static>,
    /// The hours of a session with buckets of its own.
    session: Option<DaySession>,
    /// The chart's timeframe, in milliseconds and as written.
    width: i64,
    count: i64,
    unit: Option<char>,
}

impl<'a> ChartGrid<'a> {
    pub(crate) fn new(data: &'a MarketData, width: i64) -> Option<Self> {
        let (count, unit) = timeframe_parts(&data.timeframe);
        Some(Self {
            data,
            shape: session_shape(&data.syminfo.session_hours)?,
            zone: data.exchange_zone(),
            session: data.day_session(),
            width,
            count,
            unit,
        })
    }

    fn local(&self, time: i64) -> i64 {
        let offset = i64::from(self.zone.offset_at(time.div_euclid(1000)));
        time.saturating_add(offset * 1000)
    }

    /// The next chart open on a regular grid. A short final bar does not
    /// displace the first bar of the next day. A feed stamped at UTC midnight
    /// keeps that convention through exchange clock changes.
    pub(crate) fn next_open(&self, open: i64) -> Option<i64> {
        if self.width < DAY_MS {
            if let Some(session) = self.session {
                return super::session_bar_after(&self.zone, session, self.width, open, 1);
            }
            let next = open.checked_add(self.width)?;
            let midnight = (self.local(open).div_euclid(DAY_MS) + 1).checked_mul(DAY_MS)?;
            let boundary = utc_from_local_ms(&self.zone, midnight);
            return Some(if boundary > open {
                next.min(boundary)
            } else {
                next
            });
        }
        let dated = self.shape.dated(&self.zone, open);
        let first = match self.unit {
            Some('M') => month_start(dated.day, self.count),
            Some('W') => {
                let weeks = self.count.min(i64::from(u32::MAX));
                week_end(week_bucket_of_day(dated.day, weeks), weeks)
            }
            _ if self.width == DAY_MS => dated.day + 1,
            // A fixed multi-day interval still spans that many elapsed
            // hours across changes of the exchange clock.
            _ => return open.checked_add(self.width),
        };
        let day = match self.shape.trading_day() {
            Some(hours) => hours.after(first - 1, 1),
            None => first,
        };
        dated.on(&self.zone, day)
    }
}

impl TimeframeBuckets {
    /// Match the date the chart's own grouping would use, including an
    /// exchange-date lane and a supplied close shorter than a full day.
    fn projected_key(self, grid: &ChartGrid<'_>, open: i64) -> Option<i64> {
        let ChartGrid {
            data,
            shape,
            zone,
            width,
            ..
        } = grid;
        let (shape, width) = (*shape, *width);
        let local = grid.local(open);
        let own_day = local.div_euclid(DAY_MS);
        if let Self::Fixed { step_ms } = self {
            return Some(if step_ms == DAY_MS {
                own_day
            } else {
                super::fixed_bucket_id(local, data.local_time_at(0), step_ms, 0)
            });
        }
        let day = if !data.trading_day.is_empty() {
            if width >= DAY_MS && open.rem_euclid(DAY_MS) == 0 {
                open.div_euclid(DAY_MS)
            } else {
                own_day
            }
        } else if let Self::Months {
            day_end: Some(end), ..
        } = self
        {
            covered_day(zone, end, open)
        } else {
            // Use the same fallback as an observed bar. A monthly bar
            // stays in its exchange month even when it opens on the
            // first trading day after a weekend.
            let fallback = data.chart_close_in(shape, zone, open, width)?;
            let close = if data.time_close.is_empty() {
                fallback
            } else if width == DAY_MS {
                let date = shape
                    .day_end()
                    .map_or(own_day, |end| covered_day(zone, end, open));
                shape.close_before(zone, date + 1)?
            } else if width < DAY_MS {
                if let Some(session) = grid.session {
                    fallback.min(session.bucket(zone, open, DAY_MS).ok()?.close_ms)
                } else {
                    grid.next_open(open)?.min(fallback)
                }
            } else {
                fallback
            };
            let instant = close.saturating_sub(1);
            grid.local(instant).div_euclid(DAY_MS)
        };
        match self {
            Self::Weeks { weeks } => Some(week_bucket_of_day(day, weeks)),
            Self::Months { months, .. } => {
                let (year, month, _) = civil_from_days(day);
                Some(super::month_bucket_id(year, month, months))
            }
            _ => None,
        }
    }
}

impl BucketOpens {
    /// Project at most 500 chart bars, charged by the caller. Carry the
    /// observed open while the target remains in the feed's last bucket.
    /// A new bucket opens with the first projected bar that falls in it.
    pub(crate) fn projected_time(
        &self,
        data: &MarketData,
        after: i64,
        width: i64,
        steps: i64,
    ) -> Option<(i64, i64)> {
        let last = data.bars().checked_sub(1)?;
        let grid = ChartGrid::new(data, width)?;
        if matches!(grid.shape, SessionShape::Overnight(_)) {
            return None;
        }
        let mut key = self.buckets.key(data, last);
        let mut chart = data.time_at(last);
        let mut open = self.get(last)?;
        let mut elapsed = 0;
        for _ in 0..after {
            chart = grid.next_open(chart)?;
            let next = self.buckets.projected_key(&grid, chart)?;
            if next != key {
                key = next;
                open = chart;
                elapsed += 1;
            }
        }
        if self.buckets.uses_calendar() {
            if elapsed + steps <= 0 {
                return self.calendar_time(data, last, elapsed + steps);
            }
            let target = self.buckets.dates(key)?;
            let dates = self.buckets.shifted(target, steps, grid.shape)?;
            return dates.times(grid.shape, &grid.zone, (steps == 0).then_some(open));
        }
        let TimeframeBuckets::Fixed { step_ms } = self.buckets else {
            return None;
        };
        Some(data.fixed_bucket_times(open, step_ms, steps))
    }
}
