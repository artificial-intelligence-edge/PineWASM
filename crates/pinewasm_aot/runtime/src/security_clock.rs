//! The bucket a chart bar falls in for a same-symbol `request.security`
//! lane: on the exchange's clock, for a fixed width, a calendar week or a
//! calendar month.
//!
//! The arithmetic mirrors the interpreter's resampler
//! (`crates/pinewasm_vm/src/resample.rs`: `fixed_bucket_id`,
//! `BarDates`, `calendar_month_bucket_id` and
//! `month_bucket_id`), because this crate builds outside the workspace and
//! cannot link the VM. A request carries no `timeClose` or `tradingDay`
//! lane, so the runtime supplies the date from the shared chart clock.
//! The differential tests
//! (`tests/standalone_wasm_calendar_security.rs`) run both over the same bars
//! and fail when the two drift.
//!
//! Panic-free like the rest of the blob: every step saturates or divides by
//! a positive constant.

/// One day in milliseconds.
pub(crate) const DAY_MS: i64 = 86_400_000;

/// The bucket of a bar opening at `time` for a fixed width of `step_ms`,
/// with times already on the exchange's clock (`fixed_bucket_id`). A width
/// under one day walks from local midnight and restarts every day, so a
/// 60-minute bucket opens on the hour whatever bar the feed starts on. A
/// width of a day or more walks from local midnight of `first`, the feed's
/// first open time.
pub(crate) fn clock_bucket_id(time: i64, first: i64, step_ms: i64) -> i64 {
    if step_ms < DAY_MS {
        let day = time.div_euclid(DAY_MS);
        let per_day = DAY_MS.div_euclid(step_ms) + i64::from(DAY_MS.rem_euclid(step_ms) != 0);
        day.saturating_mul(per_day)
            .saturating_add(time.rem_euclid(DAY_MS).div_euclid(step_ms))
    } else {
        let anchor = first.div_euclid(DAY_MS).saturating_mul(DAY_MS);
        time.saturating_sub(anchor).div_euclid(step_ms)
    }
}

/// A calendar grouping: a count of Monday-based weeks or of months, at
/// least 1.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Calendar {
    Weeks(u32),
    Months(u32),
}

impl Calendar {
    /// The interpreter's nominal length of this grouping
    /// (`timeframe_in_seconds`): seven days a week, thirty days a month.
    pub(crate) fn nominal_seconds(self) -> i64 {
        match self {
            Calendar::Weeks(weeks) => i64::from(weeks).saturating_mul(604_800),
            Calendar::Months(months) => i64::from(months).saturating_mul(2_592_000),
        }
    }
}

/// The calendar bucket of the bar's date on the exchange clock, read at
/// `instant` (epoch milliseconds) with the given offset east of UTC.
///
/// `week_offset` puts the exchange's week start on the Monday calendar.
/// `n` weeks are blocks counted from the first Monday of the shifted year,
/// so they restart every year. `n` months are the absolute month index
/// `year * 12 + month - 1` divided by `n`, so they do not.
pub(crate) fn calendar_bucket_id(
    instant: i64,
    offset_seconds: i64,
    calendar: Calendar,
    week_offset: i64,
) -> i64 {
    let day = instant
        .saturating_add(offset_seconds.saturating_mul(1000))
        .div_euclid(DAY_MS);
    match calendar {
        Calendar::Weeks(weeks) => {
            pinewasm_tz::week_bucket_of_day(day + week_offset, i64::from(weeks))
        }
        Calendar::Months(months) => {
            let (year, month, _) = pinewasm_tz::civil_from_days(day);
            year.saturating_mul(12)
                .saturating_add(month - 1)
                .div_euclid(i64::from(months.max(1)))
        }
    }
}
