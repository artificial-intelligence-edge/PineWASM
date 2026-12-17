//! The bucket a chart bar falls in for a same-symbol `request.security`
//! lane: on the exchange's clock, for a fixed width, a calendar week or a
//! calendar month.
//!
//! The arithmetic mirrors the interpreter's resampler
//! (`crates/pinewasm_vm/src/resample.rs`: `fixed_bucket_id`,
//! `calendar_week_bucket_id`, `calendar_month_bucket_id` and
//! `month_bucket_id`), because this crate builds outside the workspace and
//! cannot link the VM. A request carries no `timeClose` or `tradingDay`
//! lane, so only the interpreter's fallback is mirrored: a bar's close is its
//! open plus the chart timeframe's nominal length. The differential tests
//! (`tests/standalone_wasm_calendar_security.rs`) run both over the same bars
//! and fail when the two drift.
//!
//! Panic-free like the rest of the blob: every step saturates or divides by
//! a positive constant.

/// One day in milliseconds.
pub(crate) const DAY_MS: i64 = 86_400_000;

/// Epoch day 4 is Monday 1970-01-05, the first day of week 0.
const FIRST_MONDAY: i64 = 4;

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

/// The calendar bucket of a bar opening at `open_ms` (epoch milliseconds)
/// on a chart whose timeframe is `chart_seconds` long, on an exchange clock
/// `offset_seconds` east of UTC.
///
/// As in the interpreter, the bar is dated by its nominal close minus one
/// millisecond (`time_close_fallback`: the open plus the chart's length),
/// read on the exchange clock. A week is Monday-based; `n` weeks are blocks
/// counted from the first Monday of the year that holds the week's Monday,
/// so they restart every year. `n` months are the absolute month index
/// `year * 12 + month - 1` divided by `n`, so they do not.
pub(crate) fn calendar_bucket_id(
    open_ms: i64,
    chart_seconds: i64,
    offset_seconds: i64,
    calendar: Calendar,
) -> i64 {
    let close = open_ms
        .saturating_add(chart_seconds.saturating_mul(1000))
        .saturating_sub(1);
    let day = close
        .saturating_add(offset_seconds.saturating_mul(1000))
        .div_euclid(DAY_MS);
    match calendar {
        Calendar::Weeks(weeks) => week_bucket_id(day, i64::from(weeks.max(1))),
        Calendar::Months(months) => {
            let (year, month, _) = pinewasm_tz::civil_from_days(day);
            year.saturating_mul(12)
                .saturating_add(month - 1)
                .div_euclid(i64::from(months.max(1)))
        }
    }
}

/// The bucket of epoch day `day` in blocks of `weeks` Monday-based weeks
/// (`calendar_week_bucket_id` after its date is read).
fn week_bucket_id(day: i64, weeks: i64) -> i64 {
    // Euclidean division also handles pre-epoch days.
    let week = day.saturating_sub(FIRST_MONDAY).div_euclid(7);
    if weeks == 1 {
        return week;
    }
    let monday = week.saturating_mul(7).saturating_add(FIRST_MONDAY);
    // The interpreter reads the Monday's year from its epoch milliseconds,
    // which saturate first; so do these.
    let (year, ..) = pinewasm_tz::civil_from_days(monday.saturating_mul(DAY_MS).div_euclid(DAY_MS));
    let jan1 = pinewasm_tz::days_from_civil(year, 1, 1);
    let first_monday =
        jan1.saturating_add((7 - jan1.saturating_add(3).rem_euclid(7)).rem_euclid(7));
    let first_week = first_monday.saturating_sub(FIRST_MONDAY).div_euclid(7);
    first_week.saturating_add(
        week.saturating_sub(first_week)
            .div_euclid(weeks)
            .saturating_mul(weeks),
    )
}
