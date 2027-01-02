//! Optional regular trading hours nested in the chart session.
//! Both calendars are expressed in minutes on the exchange clock.

use super::{pine_dayofweek_from_days, TimeSession, TimeSessionPeriod};
use crate::session_flags::{Calendar, Kept};
use crate::{BuiltinSeries, MarketData, Value};
use pinewasm_tz::{plain_sessions, TimeZone};
use std::cell::Cell;

/// Exchange-local periods relative to the day the session ends. An
/// overnight session begins at a negative minute of that day.
#[derive(Clone)]
pub(crate) struct MarketHours {
    chart: std::sync::Arc<[TimeSessionPeriod]>,
    regular: TimeSessionPeriod,
    days: [bool; 8],
    /// The weekdays from a dated change on, with its first day.
    change: Option<(i64, [bool; 8])>,
    /// Where a bar opens in the session.
    place: Cell<Option<Kept<Option<Place>>>>,
}

/// The trading period that a bar opens in, with the instants that the flags
/// compare, in epoch milliseconds.
#[derive(Clone, Copy)]
struct Place {
    day: i64,
    day_start: i64,
    day_end: i64,
    period: usize,
    period_start: i64,
    regular_start: i64,
    regular_end: i64,
}

/// The instant `minute` minutes after midnight of the exchange-local date
/// `day`. Resolving just the offset at a bar would be wrong on a fall-back
/// day: the second 01:00 can be later than a regular opening at the first
/// 01:30, and would reopen it.
fn instant(zone: &TimeZone<'_>, day: i64, minute: i64) -> i64 {
    zone.utc_from_local((day * 1440 + minute) * 60)
        .saturating_mul(1000)
}

impl MarketHours {
    fn schedule(text: &str) -> Option<TimeSession> {
        // No more than 1,440 disjoint, nonempty HHMM-HHMM periods
        // fit in a day. Bound the temporary vector before parsing it.
        if text.trim().split(':').next()?.len() > 1440 * 10 - 1 {
            return None;
        }
        let mut schedule = TimeSession::parse(text)?;
        let periods = &mut schedule.periods;
        // A final midnight closes the last visible date. Earlier
        // overnight pieces end on the date containing the regular hours.
        if periods.last()?.end_minute == 0 {
            periods.last_mut()?.end_minute = 1440;
        }
        for period in periods.iter_mut() {
            if period.start_minute >= period.end_minute {
                period.start_minute -= 1440;
            }
        }
        // The day ends with the last period. An earlier one that starts
        // later on the clock belongs to the evening before, also when it
        // closes before midnight. A last period that crosses midnight does
        // not tell on which date the day ends.
        let last = *periods.last()?;
        if last.start_minute >= 0 {
            for period in periods.iter_mut() {
                if period.start_minute >= last.end_minute {
                    period.start_minute -= 1440;
                    period.end_minute -= 1440;
                }
            }
        }
        if periods
            .windows(2)
            .any(|p| p[0].end_minute > p[1].start_minute)
            || periods.last()?.end_minute - periods.first()?.start_minute > 1440
        {
            return None;
        }
        periods.dedup_by(|next, prior| {
            if prior.end_minute == next.start_minute {
                prior.end_minute = next.end_minute;
                true
            } else {
                false
            }
        });
        Some(schedule)
    }

    pub(crate) fn parse(chart: &str, regular: &str) -> Option<Self> {
        let (chart, chart_change) = plain_sessions(chart)?;
        let (regular, regular_change) = plain_sessions(regular)?;
        let full = Self::schedule(chart)?;
        let core = Self::schedule(regular)?;
        // The hours stay the same, so only the weekdays have to match again.
        let change = match (chart_change, regular_change) {
            (None, None) => None,
            (Some((day, chart)), Some((regular_day, regular))) if day == regular_day => {
                let days = Self::schedule(chart)?.days;
                if days != Self::schedule(regular)?.days {
                    return None;
                }
                Some((day, days))
            }
            _ => return None,
        };
        let regular = TimeSessionPeriod {
            start_minute: core.periods.first()?.start_minute,
            end_minute: core.periods.last()?.end_minute,
        };
        // Visible trading inside the regular interval must be exactly
        // the regular windows. A chart-only lunch period would have no
        // unambiguous premarket or postmarket designation.
        let visible = full.periods.iter().filter_map(|p| {
            let start_minute = regular.start_minute.max(p.start_minute);
            let end_minute = regular.end_minute.min(p.end_minute);
            (start_minute < end_minute).then_some(TimeSessionPeriod {
                start_minute,
                end_minute,
            })
        });
        if full.days != core.days || !visible.eq(core.periods) {
            return None;
        }
        Some(Self {
            chart: full.periods.into(),
            regular,
            days: full.days,
            change,
            place: Cell::new(None),
        })
    }
}

impl MarketData {
    pub(crate) fn market_hours(&self) -> Option<MarketHours> {
        if self.syminfo.regular_session_hours.is_empty() {
            return None;
        }
        MarketHours::parse(
            &self.syminfo.session_hours,
            &self.syminfo.regular_session_hours,
        )
    }
}

impl MarketHours {
    /// The trading period that a bar with this open is in, or `None` for a
    /// bar outside of the session.
    fn place(&self, zone: &TimeZone<'_>, open: i64) -> Option<Place> {
        if let Some(place) = self.place.get().and_then(|kept| kept.at(open)) {
            return place;
        }
        let place = self.find_place(zone, open);
        let end = place.map_or(open, |place| {
            let next = instant(zone, place.day + 1, self.chart[0].start_minute);
            instant(zone, place.day, self.chart[place.period].end_minute).min(next)
        });
        self.place.set(Some(Kept::new(zone, open, end, place)));
        place
    }

    fn find_place(&self, zone: &TimeZone<'_>, open: i64) -> Option<Place> {
        let local = open.saturating_add(i64::from(zone.offset_at(open.div_euclid(1000))) * 1000);
        let mut day = local.div_euclid(86_400_000);
        let start = self.chart[0].start_minute;
        let end = self.chart[self.chart.len() - 1].end_minute;
        if start < 0 && open >= instant(zone, day + 1, start) {
            day += 1;
        }
        let weekday = usize::try_from(pine_dayofweek_from_days(day)).unwrap_or(0);
        let days = match &self.change {
            Some((first, days)) if day >= *first => days,
            _ => &self.days,
        };
        if !days[weekday] {
            return None;
        }
        let at = |minute| instant(zone, day, minute);
        let period = self.chart.partition_point(|p| at(p.end_minute) <= open);
        let current = self.chart.get(period)?;
        let period_start = at(current.start_minute);
        (period_start <= open).then(|| Place {
            day,
            day_start: at(start),
            day_end: at(end),
            period,
            period_start,
            regular_start: at(self.regular.start_minute),
            regular_end: at(self.regular.end_minute),
        })
    }

    /// `calendar` is the one of `data`, and `daily_closes` the host's daily
    /// closing lane, if it supplies one.
    pub(crate) fn flag(
        &self,
        data: &MarketData,
        calendar: &Calendar,
        daily_closes: Option<&[i64]>,
        source: BuiltinSeries,
        index: usize,
    ) -> Value {
        use BuiltinSeries::{
            SessionIsfirstbar, SessionIsfirstbarRegular, SessionIslastbar, SessionIslastbarRegular,
            SessionIsmarket, SessionIspostmarket, SessionIspremarket,
        };
        if calendar.daily {
            return Value::Bool(!matches!(source, SessionIspremarket | SessionIspostmarket));
        }
        let open = data.time_at(index);
        let zone = &calendar.zone;
        let Some(place) = self.place(zone, open) else {
            return Value::Bool(false);
        };
        let (regular_start, regular_end) = (place.regular_start, place.regular_end);
        let regular = (regular_start..regular_end).contains(&open);
        Value::Bool(match source {
            SessionIsmarket => regular,
            SessionIspremarket => open < regular_start,
            SessionIspostmarket => open >= regular_end,
            SessionIsfirstbarRegular | SessionIslastbarRegular if !regular => false,
            SessionIsfirstbar | SessionIsfirstbarRegular => {
                let start = if source == SessionIsfirstbarRegular {
                    regular_start
                } else {
                    place.day_start
                };
                // A break need not have any rows. Even with off-session
                // rows, a later trading window cannot open the day twice.
                let prior = &data.time[..index];
                if prior.last().is_none_or(|&t| t < start) {
                    true
                } else if prior.last().is_some_and(|&t| t >= place.period_start) {
                    false
                } else {
                    let at = |minute| instant(zone, place.day, minute);
                    !self.chart[..place.period].iter().any(|p| {
                        let begin = at(p.start_minute).max(start);
                        let i = prior.partition_point(|&t| t < begin);
                        prior.get(i).is_some_and(|&t| t < at(p.end_minute))
                    })
                }
            }
            SessionIslastbar | SessionIslastbarRegular => {
                let host_end = daily_closes.and_then(|closes| closes.get(index).copied());
                let end = if source == SessionIslastbarRegular {
                    host_end.map_or(regular_end, |end| end.min(regular_end))
                } else {
                    host_end.unwrap_or(place.day_end)
                };
                calendar.bar_reaches(data, index, end)
            }
            _ => unreachable!("only session predicates use the two schedules"),
        })
    }
}
