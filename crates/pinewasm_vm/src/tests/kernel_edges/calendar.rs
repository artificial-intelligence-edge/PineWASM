use crate::session::{days_from_civil, epoch_ms_from_civil, timezone_offset_seconds};

/// A fixed offset whose hours exceed 14 or whose minutes exceed 59 is not a
/// timezone: it resolves to UTC, like any other unsupported text.
#[test]
fn out_of_range_fixed_offsets_resolve_to_utc() {
    for tz in ["UTC+15", "GMT-15:00", "+1500", "UTC+05:60", "-0099"] {
        assert_eq!(timezone_offset_seconds(tz), 0, "{tz}");
    }
    assert_eq!(timezone_offset_seconds("UTC+14"), 50_400);
    assert_eq!(timezone_offset_seconds("UTC-05:59"), -21_540);
    assert_eq!(timezone_offset_seconds("+0130"), 5_400);
}

/// `days_from_civil` is `None` wherever an intermediate leaves `i64`: the
/// year-of-era product, the day of era and the era's day count.
#[test]
fn days_from_civil_is_none_on_each_overflowing_step() {
    assert_eq!(days_from_civil(1970, 1, 1), Some(0));
    assert_eq!(days_from_civil(2000, 3, 1), Some(11_017));
    // `era * 400` overflows: `i64::MIN` is not a multiple of 400.
    assert_eq!(days_from_civil(i64::MIN, 3, 1), None);
    // The day of era overflows.
    assert_eq!(days_from_civil(2020, 3, i64::MAX), None);
    // The day of era fits exactly, the era's day count does not.
    assert_eq!(days_from_civil(2020, 3, i64::MAX - 7304), None);
}

/// `epoch_ms_from_civil` (the arithmetic behind `timestamp(...)`) is `None`
/// at each overflowing step after the month normalization, from the day of
/// year to the timezone subtraction; never a panic or a wrapped value. Each
/// case overflows at its step only: wrapping there instead would give a
/// small, valid-looking epoch, so every check is observable on its own.
#[test]
fn epoch_ms_from_civil_is_none_on_each_overflowing_step() {
    assert_eq!(epoch_ms_from_civil(1970, 1, 1, 0, 0, 0, 0), Some(0));
    assert_eq!(
        epoch_ms_from_civil(1970, 1, 2, 1, 1, 1, 3600),
        Some(86_400_000 + 61_000)
    );
    // Eras whose day count is just inside `i64`, either sign.
    let era = i64::MAX / 146_097;
    let low_era = i64::MIN / 146_097;
    // An hour count whose seconds are just inside `i64`.
    let hours = i64::MAX / 3600;
    let cases = [
        // `doy - 1` (wrapping would give `i64::MAX`, cancelled by the era).
        (-era * 400, 3, i64::MIN, 0, 0, 0, 0),
        // The day of year.
        (era * 400 - 400, 4, i64::MAX, 0, 0, 0, 0),
        // The day of era.
        (era * 400 - 399, 3, i64::MAX, 0, 0, 0, 0),
        // `era_days + doe`.
        (low_era * 400, 3, i64::MIN + 1, 0, 0, 0, 0),
        // `days - 719_468` (the seconds step would overflow next anyway).
        (low_era * 400, 3, 1, 0, 0, 0, 0),
        // `day_secs + hour_secs`.
        (1970, 1, i64::MAX / 86_400 + 1, hours, 0, 0, 0),
        // `minute * 60`.
        (2020, 1, 1, 0, i64::MAX, 0, 0),
        // `secs + minute_secs`.
        (1970, 1, 1, hours, i64::MAX / 60, 0, 0),
        // `secs + second`.
        (1970, 1, 1, hours, 0, i64::MAX, 0),
        // `secs - offset`.
        (1970, 1, 1, hours, 0, 0, i64::MIN),
    ];
    for (y, mo, d, h, mi, s, tz) in cases {
        assert_eq!(
            epoch_ms_from_civil(y, mo, d, h, mi, s, tz),
            None,
            "({y}, {mo}, {d}, {h}, {mi}, {s}, {tz})"
        );
    }
    // The largest hour count whose milliseconds fit still gives a value.
    let ms_hours = i64::MAX / 3_600_000;
    assert_eq!(
        epoch_ms_from_civil(1970, 1, 1, ms_hours, 0, 0, 0),
        Some(ms_hours * 3_600_000)
    );
}

/// The era whose day count is the smallest one past `i64::MAX`, and the day
/// of month that makes a wrapped day count land on 1970-01-01: wrapping
/// `era * 146_097` gives `33_185`, and `33_185 + (day - 1) - 719_468` is 0.
const WRAPPED_ERA: i64 = 126_263_674_638_833;
const EPOCH_AFTER_WRAP: i64 = 686_284;

/// `days_from_civil` is `None` at each overflowing step that the
/// `days_from_civil_is_none_on_each_overflowing_step` cases do not reach.
/// Each case overflows at its named step only, so a wrapping step there
/// would return a day instead of `None`.
#[test]
fn days_from_civil_is_none_where_a_wrap_would_still_give_a_day() {
    assert_eq!(
        WRAPPED_ERA.checked_mul(146_097),
        None,
        "the era's day count leaves i64"
    );
    assert_eq!(WRAPPED_ERA.wrapping_mul(146_097), 33_185);
    let cases = [
        // `mp * 153`, with a month past the documented `1..=12`.
        (1970, i64::MAX / 153 + 4, 1),
        // The day of year, in March of a year-of-era 0.
        (4000, 4, i64::MAX - 29),
        // `doy - 1`: the day of year is exactly `i64::MIN`.
        (-400, 3, i64::MIN),
        // `era * 146_097`.
        (WRAPPED_ERA * 400, 3, EPOCH_AFTER_WRAP),
        // The final `days - 719_468`.
        (-1, 4, i64::MIN + 1000),
    ];
    for (y, m, d) in cases {
        assert_eq!(days_from_civil(y, m, d), None, "({y}, {m}, {d})");
    }
}

/// `epoch_ms_from_civil` is `None` when `month - 1` or the era's day count
/// overflows, even where a wrapping step would give an epoch in range.
#[test]
fn epoch_ms_from_civil_is_none_where_a_wrap_would_still_give_an_epoch() {
    // `month - 1` overflows; a wrapped month would carry
    // `i64::MAX / 12` years back into 1970.
    assert_eq!(
        epoch_ms_from_civil(1970 - i64::MAX / 12, i64::MIN, 1, 0, 0, 0, 0),
        None
    );
    // `era * 146_097` overflows; a wrapped day count would be 1970-01-01.
    assert_eq!(
        epoch_ms_from_civil(WRAPPED_ERA * 400, 3, EPOCH_AFTER_WRAP, 0, 0, 0, 0),
        None
    );
}
