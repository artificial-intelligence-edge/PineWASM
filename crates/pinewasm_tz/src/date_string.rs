//! Allocation-free parsing for both constant and runtime timestamp strings.
use crate::{days_from_civil, days_in_month, parse_fixed, resolve, TimeZone};

/// Parse a supported Pine date string to UTC milliseconds. A missing clock
/// means midnight and a missing zone means UTC, even on a non-UTC chart.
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
        || digits(year, 4)? < 1900
        || zone.len() != 5
        || !zone.starts_with(['+', '-'])
        || digits(&zone[1..], 4).is_none()
    {
        return None;
    }
    clock(time, true)?;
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
    let (a, b, year) = (parts.next()?, parts.next()?, parts.next()?.parse().ok()?);
    let (month, day) = if let Some(month) = month_number(b) {
        (month, a.parse().ok()?)
    } else {
        (month_number(a)?, b.parse().ok()?)
    };
    let time = match parts.next() {
        Some(value) => clock(value, false)?,
        None => [0; 3],
    };
    let zone = parts.next().unwrap_or("UTC");
    if parts.next().is_some() {
        return None;
    }
    instant([year, month, day], time, resolve(zone)?)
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
/// first day of the month. Pine scripts also write a space for the T and one
/// digit for a month or a day below ten.
fn iso(text: &str) -> Option<i64> {
    let (date, tail) = match text.split_once(['T', ' ']) {
        Some((date, tail)) => (date, Some(tail)),
        None => (text, None),
    };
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
    instant(date, clock(time, true)?, TimeZone::Fixed(offset))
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

fn clock(text: &str, fixed_width: bool) -> Option<[i64; 3]> {
    let field = |s: &str| {
        if fixed_width {
            digits(s, 2)
        } else {
            s.parse().ok()
        }
    };
    let mut parts = text.split(':');
    let hour = field(parts.next()?)?;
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
