//! Optional regular trading hours nested in the chart session.
//! Both calendars are expressed in minutes on the exchange clock.

use super::{pine_dayofweek_from_days, TimeSession, TimeSessionPeriod};
use crate::{resample, timeframe_in_seconds, BuiltinSeries, MarketData, Value};

/// Exchange-local periods relative to the day the session ends. An
/// overnight session begins at a negative minute of that day.
#[derive(Clone)]
pub(crate) struct MarketHours {
    chart: std::sync::Arc<[TimeSessionPeriod]>,
    regular: TimeSessionPeriod,
    days: [bool; 8],
    daily_clock: Option<String>,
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
        let full = Self::schedule(chart)?;
        let core = Self::schedule(regular)?;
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
            daily_clock: None,
        })
    }
}

impl MarketData {
    pub(crate) fn market_hours(&self) -> Option<MarketHours> {
        if self.syminfo.regular_session_hours.is_empty() {
            return None;
        }
        let mut hours = MarketHours::parse(
            &self.syminfo.session_hours,
            &self.syminfo.regular_session_hours,
        )?;
        hours.daily_clock = self
            .request_time_close
            .keys()
            .find(|key| {
                resample::host_timeframe_key(key)
                    == Some((86_400, resample::CalendarAlignment::Fixed))
            })
            .cloned();
        Some(hours)
    }
}

impl MarketHours {
    pub(crate) fn flag(&self, data: &MarketData, source: BuiltinSeries, index: usize) -> Value {
        use BuiltinSeries::{
            SessionIsfirstbar, SessionIsfirstbarRegular, SessionIslastbar, SessionIslastbarRegular,
            SessionIsmarket, SessionIspostmarket, SessionIspremarket,
        };
        if timeframe_in_seconds(&data.timeframe) >= 86_400 {
            return Value::Bool(!matches!(source, SessionIspremarket | SessionIspostmarket));
        }
        let open = data.time_at(index);
        let zone = data.exchange_zone();
        let local = open.saturating_add(i64::from(zone.offset_at(open.div_euclid(1000))) * 1000);
        let mut day = local.div_euclid(86_400_000);
        // Use actual instants for comparisons. On a fall-back day, the
        // second 01:00 can be later than a regular opening at the first
        // 01:30. Resolving just the offset at the bar would reopen it.
        let instant = |date: i64, minute: i64| {
            zone.utc_from_local((date * 1440 + minute) * 60)
                .saturating_mul(1000)
        };
        let start = self.chart[0].start_minute;
        if start < 0 && open >= instant(day + 1, start) {
            day += 1;
        }
        let weekday = usize::try_from(pine_dayofweek_from_days(day)).unwrap_or(0);
        if !self.days[weekday] {
            return Value::Bool(false);
        }
        let at = |minute| instant(day, minute);
        let position = self.chart.partition_point(|p| at(p.end_minute) <= open);
        let Some(current) = self.chart.get(position) else {
            return Value::Bool(false);
        };
        let period_start = at(current.start_minute);
        if open < period_start {
            return Value::Bool(false);
        }
        let regular_start = at(self.regular.start_minute);
        let regular_end = at(self.regular.end_minute);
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
                    at(start)
                };
                // A break need not have any rows. Even with off-session
                // rows, a later trading window cannot open the day twice.
                let prior = &data.time[..index];
                if prior.last().is_none_or(|&t| t < start) {
                    true
                } else if prior.last().is_some_and(|&t| t >= period_start) {
                    false
                } else {
                    !self.chart[..position].iter().any(|p| {
                        let begin = at(p.start_minute).max(start);
                        let i = prior.partition_point(|&t| t < begin);
                        prior.get(i).is_some_and(|&t| t < at(p.end_minute))
                    })
                }
            }
            SessionIslastbar | SessionIslastbarRegular => {
                let close = data.time_close_at(index);
                let host_end = self
                    .daily_clock
                    .as_ref()
                    .and_then(|key| data.request_time_close.get(key)?.get(index).copied());
                let end = if source == SessionIslastbarRegular {
                    host_end.map_or(regular_end, |end| end.min(regular_end))
                } else {
                    host_end.unwrap_or_else(|| at(self.chart[self.chart.len() - 1].end_minute))
                };
                close >= end
            }
            _ => unreachable!("only session predicates use the two schedules"),
        })
    }
}
