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
