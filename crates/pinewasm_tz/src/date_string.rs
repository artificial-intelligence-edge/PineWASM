//! Allocation-free parsing of timestamp strings. Constant text and text that
//! can change during the run have different rules.
use crate::{days_from_civil, days_in_month, parse_fixed, resolve, TimeZone};

/// Parse a supported constant Pine date string to UTC milliseconds. A missing
/// clock means midnight and a missing zone means UTC, even on a non-UTC chart.
/// After a month name, a year from 0 to 49 means 2000 to 2049, and one from 50
/// to 99 means 1950 to 1999. Other forms need a year of four digits.
pub fn parse_date_string(text: &str) -> Option<i64> {
    if let Some(ms) = iso(text).or_else(|| numeric(text)) {
        return Some(ms);
    }
    if let Some((prefix, rest)) = text.split_once(',') {
        if let Some(weekday) = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
            .iter()
            .position(|name| prefix.eq_ignore_ascii_case(name))
        {
            return with_weekday(rest, weekday);
        }
    }
    english(text)
}

/// RFC 2822 subset. Check agreement with the *local* weekday before
/// subtracting the offset, including on the other side of the date line.
fn with_weekday(rest: &str, weekday: usize) -> Option<i64> {
    if !rest.starts_with([' ', '\t']) || !rest.is_ascii() {
        return None;
    }
    let mut parts = rest.split_ascii_whitespace();
    let (day, month, year) = (parts.next()?, parts.next()?, parts.next()?);
    let (time, zone) = (parts.next()?, parts.next()?);
    if parts.next().is_some()
        || day.len() > 2
        || !day.bytes().all(|b| b.is_ascii_digit())
        || month.len() != 3
        || named_year(year)? < 1900
        || zone.len() != 5
        || !zone.starts_with(['+', '-'])
        || digits(&zone[1..], 4).is_none()
    {
        return None;
    }
    clock(time, Width::Two)?;
    let offset = i64::from(parse_fixed(zone)?);
    if offset.abs() > 14 * 3600 {
        return None;
    }
    let local = english(rest.strip_suffix(zone)?)?;
    let days = local.div_euclid(86_400_000);
    if (days + 3).rem_euclid(7) != i64::try_from(weekday).ok()? {
        return None;
    }
    local.checked_sub(offset * 1000)
}

/// Accept abbreviated or full English month names in either order.
fn english(text: &str) -> Option<i64> {
    let mut parts = text
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|s| !s.is_empty());
    let (a, b, year) = (parts.next()?, parts.next()?, named_year(parts.next()?)?);
    let (month, day) = if let Some(month) = month_number(b) {
        (month, a.parse().ok()?)
    } else {
        (month_number(a)?, b.parse().ok()?)
    };
    let time = match parts.next() {
        Some(value) => clock(value, Width::Any)?,
        None => [0; 3],
    };
    let zone = parts.next().unwrap_or("UTC");
    if parts.next().is_some() {
        return None;
    }
    instant([year, month, day], time, resolve(zone)?)
}

/// The year of a constant date with a month name.
fn named_year(text: &str) -> Option<i64> {
    let year = digits(text, text.len())?;
    match year {
        0..=49 => Some(year + 2000),
        50..=99 => Some(year + 1900),
        _ => (year <= 275_760).then_some(year),
    }
}

fn month_number(text: &str) -> Option<i64> {
    if text.eq_ignore_ascii_case("Sept") {
        return Some(9);
    }
    let names = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    let index = names
        .iter()
        .position(|name| name.eq_ignore_ascii_case(text) || name[..3].eq_ignore_ascii_case(text))?;
    Some(i64::try_from(index).ok()? + 1)
}

fn digits(text: &str, width: usize) -> Option<i64> {
    if text.len() != width || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// Numeric YYYY MM DD.
fn numeric(text: &str) -> Option<i64> {
    let mut parts = text.split_whitespace();
    let year = parts.next()?;
    let month = parts.next()?;
    let day = parts.next()?;
    if year.len() != 4 || parts.next().is_some() {
        return None;
    }
    instant(
        [year.parse().ok()?, month.parse().ok()?, day.parse().ok()?],
        [0; 3],
        TimeZone::Fixed(0),
    )
}

/// ISO 8601 YYYY-MM-DD with an optional clock and zone, or YYYY-MM for the
/// first day of the month. Pine scripts also write a space for the T, and one
/// digit for a month or a day below ten or for such an hour after a space.
fn iso(text: &str) -> Option<i64> {
    let (date, tail) = match text.split_once(['T', ' ']) {
        Some((date, tail)) => (date, Some(tail)),
        None => (text, None),
    };
    let spaced = text[date.len()..].starts_with(' ');
    let mut d = date.split('-');
    let year = digits(d.next()?, 4)?;
    let month = d.next()?;
    let Some(day) = d.next() else {
        if tail.is_some() {
            return None;
        }
        return instant([year, digits(month, 2)?, 1], [0; 3], TimeZone::Fixed(0));
    };
    if d.next().is_some() {
        return None;
    }
    let short = |s: &str| digits(s, 1).or_else(|| digits(s, 2));
    let date = [year, short(month)?, short(day)?];
    let Some(tail) = tail else {
        return instant(date, [0; 3], TimeZone::Fixed(0));
    };
    let (time, zone) = match tail.find(|c: char| !c.is_ascii_digit() && c != ':') {
        Some(end) => tail.split_at(end),
        None => (tail, "Z"),
    };
    let offset = iso_zone(zone)?;
    let clock = clock(time, if spaced { Width::ShortHour } else { Width::Two })?;
    instant(date, clock, TimeZone::Fixed(offset))
}

/// The zone after an ISO clock, in seconds east of UTC: `Z`, `±hh:mm`,
/// `±hhmm` or `±hh`, optionally after one space, or UTC and GMT notation after
/// one.
fn iso_zone(text: &str) -> Option<i32> {
    let name = text.strip_prefix(' ');
    let zone = name.unwrap_or(text);
    if zone == "Z" {
        return Some(0);
    }
    if let Some(offset) = zone.strip_prefix(['+', '-']) {
        match offset.split_once(':') {
            Some((hours, minutes)) => digits(hours, 2).and(digits(minutes, 2))?,
            None => digits(offset, 4).or_else(|| digits(offset, 2))?,
        };
    } else if name.is_none()
        || !(zone.starts_with("UTC") || zone.starts_with("GMT"))
        || zone.ends_with(char::is_whitespace)
    {
        return None;
    }
    parse_fixed(zone).filter(|offset| offset.abs() <= 14 * 3600)
}

/// How many digits the fields of a clock have.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Width {
    Any,
    Two,
    /// Two, or one in the hour.
    ShortHour,
}

fn clock(text: &str, width: Width) -> Option<[i64; 3]> {
    let field = |s: &str| match width {
        Width::Any => s.parse().ok(),
        Width::Two | Width::ShortHour => digits(s, 2),
    };
    let mut parts = text.split(':');
    let hour = parts.next()?;
    let hour = match width {
        Width::ShortHour if hour.len() == 1 => digits(hour, 1)?,
        _ => field(hour)?,
    };
    let minute = field(parts.next()?)?;
    let second = parts.next().map_or(Some(0), field)?;
    if parts.next().is_some()
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=59).contains(&second)
    {
        return None;
    }
    Some([hour, minute, second])
}

fn instant(
    [year, month, day]: [i64; 3],
    [hour, minute, second]: [i64; 3],
    zone: TimeZone<'_>,
) -> Option<i64> {
    if !(1..=12).contains(&month) || !(1..=days_in_month(year, month)).contains(&day) {
        return None;
    }
    let local = days_from_civil(year, month, day)
        .checked_mul(86_400)?
        .checked_add(hour * 3600 + minute * 60 + second)?;
    // Keep the same two-day margin as numeric timestamp conversion in named zones.
    let ms = local.checked_mul(1000)?;
    const MARGIN: i64 = 2 * 86_400_000;
    if ms <= i64::MIN + MARGIN || ms >= i64::MAX - MARGIN {
        return None;
    }
    zone.utc_from_local(local).checked_mul(1000)
}

/// The UTC offset of a series date string is out of range or malformed, as in
/// `"1 Jan 2024 09:30 GMT+19"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidOffset<'a>(pub &'a str);

/// Parse a date string that can change during the run to UTC milliseconds.
/// `Ok(None)` is text that is not a date, which gives `na`.
///
/// The rules differ from those of [`parse_date_string`]. A year is read as it
/// is written, so `1 Jan 24` is in the year 24. One space separates the parts of
/// a date with a month name, and an ISO date needs `T` before its clock:
///
/// - `[+-]Y[-M[-D]][T[h[:m[:s[.f]]][zone]]]`
/// - `D Mon Y [h:m[:s] [zone]]` or `Mon D Y [h:m[:s] [zone]]`
///
/// The zone is `Z`, `+hh`, `+hhmm` or `+hh:mm`, and after a month name also an
/// offset from UTC or GMT such as `GMT+3`.
pub fn parse_series_date_string(text: &str) -> Result<Option<i64>, InvalidOffset<'_>> {
    match month_name_parts(text) {
        Some((date, rest)) => series_named(date, rest),
        None => Ok(series_iso(text)),
    }
}

/// The year, month and day of a date with a month name, and the text after it.
fn month_name_parts(text: &str) -> Option<([i64; 3], Option<&str>)> {
    let mut parts = text.splitn(4, ' ');
    let (a, b, year) = (parts.next()?, parts.next()?, parts.next()?);
    let (month, day) = match short_number(a) {
        Some(day) if !b.eq_ignore_ascii_case("Sept") => (month_number(b)?, day),
        // The month before the day has three letters.
        None if a.len() == 3 => (month_number(a)?, short_number(b)?),
        _ => return None,
    };
    Some(([signed_year(year)?, month, day], parts.next()))
}

fn series_named(date: [i64; 3], rest: Option<&str>) -> Result<Option<i64>, InvalidOffset<'_>> {
    let (time, zone) = match rest.map(|rest| rest.split_once(' ').unwrap_or((rest, "Z"))) {
        Some((time, zone)) if time.contains(':') => (series_clock(time), zone),
        Some(_) => return Ok(None),
        None => (Some([0; 3]), "Z"),
    };
    let offset = match zone
        .strip_prefix("GMT")
        .or_else(|| zone.strip_prefix("UTC"))
    {
        Some(offset)
            if offset.len() > 1
                && offset.starts_with(['+', '-'])
                && offset[1..].bytes().all(|b| b.is_ascii_digit() || b == b':') =>
        {
            Some(named_offset(offset).ok_or(InvalidOffset(zone))?)
        }
        Some(_) => None,
        None => plain_offset(zone),
    };
    Ok(time
        .zip(offset)
        .and_then(|(time, offset)| instant(date, time, TimeZone::Fixed(offset))))
}

fn series_iso(text: &str) -> Option<i64> {
    let (date, tail) = match text.split_once(['T', 't']) {
        Some((date, tail)) => (date, tail),
        None => (text, ""),
    };
    // A sign belongs to the year.
    let split = date.get(1..)?.find('-').map_or(date.len(), |at| at + 1);
    let (year, rest) = date.split_at(split);
    let (month, day) = match rest.strip_prefix('-') {
        Some(rest) => match rest.split_once('-') {
            Some((month, day)) => (short_number(month)?, short_number(day)?),
            None => (short_number(rest)?, 1),
        },
        None => (1, 1),
    };
    let zone_at = tail.find(['+', '-', 'Z', 'z']).unwrap_or(tail.len());
    let (time, zone) = tail.split_at(zone_at);
    let offset = match zone {
        "" => 0,
        _ if time.is_empty() => return None,
        _ => plain_offset(zone)?,
    };
    let (time, fraction) = match time.split_once('.') {
        Some((time, fraction)) => (time, Some(fraction)),
        None => (time, None),
    };
    let clock = match time {
        "" if fraction.is_none() => [0; 3],
        _ => series_clock(time)?,
    };
    let millis = match fraction {
        // A fraction follows the seconds. Digits after the milliseconds are
        // dropped.
        Some(fraction) => {
            digits(fraction, fraction.len().max(1))?;
            if time.split(':').count() != 3 {
                return None;
            }
            fraction
                .bytes()
                .chain([b'0'; 2])
                .take(3)
                .fold(0, |ms, digit| ms * 10 + i64::from(digit - b'0'))
        }
        None => 0,
    };
    instant(
        [signed_year(year)?, month, day],
        clock,
        TimeZone::Fixed(offset),
    )?
    .checked_add(millis)
}

fn signed_year(text: &str) -> Option<i64> {
    let (negative, year) = match text.strip_prefix(['+', '-']) {
        Some(year) => (text.starts_with('-'), year),
        None => (false, text),
    };
    let year = digits(year, year.len().clamp(1, 9))?;
    Some(if negative { -year } else { year })
}

/// One or two digits.
fn short_number(text: &str) -> Option<i64> {
    digits(text, text.len().clamp(1, 2))
}

/// `h`, `h:m` or `h:m:s` with one or two digits in each field.
fn series_clock(text: &str) -> Option<[i64; 3]> {
    let mut clock = [0; 3];
    let mut fields = text.split(':');
    for (field, limit) in clock.iter_mut().zip([23, 59, 59]) {
        let Some(text) = fields.next() else { break };
        *field = short_number(text).filter(|value| *value <= limit)?;
    }
    fields.next().is_none().then_some(clock)
}

/// `Z`, `+hh`, `+hhmm` or `+hh:mm`, in seconds east of UTC.
fn plain_offset(text: &str) -> Option<i32> {
    if matches!(text, "Z" | "z") {
        return Some(0);
    }
    let fields = text.strip_prefix(['+', '-'])?;
    let (hours, minutes) = match fields.split_once(':') {
        Some((hours, minutes)) => (digits(hours, 2)?, digits(minutes, 2)?),
        None if fields.len() == 2 => (digits(fields, 2)?, 0),
        None => {
            let number = digits(fields, 4)?;
            (number / 100, number % 100)
        }
    };
    offset_seconds(text, hours, minutes, 23 * 60 + 59)
}

/// An offset after UTC or GMT: a sign and `h`, `hh`, `hhmm` or `h:mm`, up to
/// 18 hours.
fn named_offset(text: &str) -> Option<i32> {
    let fields = &text[1..];
    let (hours, minutes) = match fields.split_once(':') {
        Some((hours, minutes)) => (short_number(hours)?, digits(minutes, 2)?),
        None if fields.len() <= 2 => (short_number(fields)?, 0),
        None => {
            let number = digits(fields, 4)?;
            (number / 100, number % 100)
        }
    };
    offset_seconds(text, hours, minutes, 18 * 60)
}

fn offset_seconds(text: &str, hours: i64, minutes: i64, limit: i64) -> Option<i32> {
    let total = hours * 60 + minutes;
    if minutes > 59 || total > limit {
        return None;
    }
    let seconds = i32::try_from(total * 60).ok()?;
    Some(if text.starts_with('-') {
        -seconds
    } else {
        seconds
    })
}
