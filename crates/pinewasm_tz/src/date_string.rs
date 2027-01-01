//! Allocation-free parsing for both constant and runtime timestamp strings.
use crate::{days_from_civil, days_in_month, parse_fixed, resolve, TimeZone};

/// Why a date string has no timestamp.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DateStringError {
    /// The year has a sign, or a number of digits that the form does not accept.
    Year,
    /// The text is not a valid date in a supported form.
    Unrecognized,
}

const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

/// Parse a supported Pine date string to UTC milliseconds. A missing clock
/// means midnight and a missing zone means UTC, even on a non-UTC chart.
/// The year needs four digits and no sign. After a month name, two digits are
/// enough: 00 to 49 mean 2000 to 2049, and 50 to 99 mean 1950 to 1999.
pub fn parse_date_string(text: &str) -> Result<i64, DateStringError> {
    parse(text).ok_or_else(|| {
        let wrong_year = |(year, named): (&str, bool)| {
            if named {
                named_year(year).is_none()
            } else {
                digits(year, 4).is_none()
            }
        };
        if year_field(text).is_some_and(wrong_year) {
            DateStringError::Year
        } else {
            DateStringError::Unrecognized
        }
    })
}

/// The number in the year position of text that is laid out like a date, and
/// whether the month is a name. Only the message for a refused date depends on it.
fn year_field(text: &str) -> Option<(&str, bool)> {
    let day = |s: &str| digits(s, 1).or_else(|| digits(s, 2)).is_some();
    let number = |s: &str| {
        let s = s.strip_prefix(['+', '-']).unwrap_or(s);
        !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
    };
    let mut parts = text
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|s| !s.is_empty())
        .skip_while(|s| WEEKDAYS.iter().any(|name| s.eq_ignore_ascii_case(name)));
    let first = parts.next()?;
    let mut iso = first.split('T').next()?.split('-');
    if let (Some(year), Some(month), Some(date), None) =
        (iso.next(), iso.next(), iso.next(), iso.next())
    {
        return (number(year) && day(month) && day(date)).then_some((year, false));
    }
    let (second, third) = (parts.next()?, parts.next()?);
    let named = (day(first) && month_number(second).is_some())
        || (month_number(first).is_some() && day(second));
    if named {
        number(third).then_some((third, true))
    } else {
        (number(first) && day(second) && day(third)).then_some((first, false))
    }
}

fn parse(text: &str) -> Option<i64> {
    if let Some(ms) = iso(text).or_else(|| numeric(text)) {
        return Some(ms);
    }
    if let Some((prefix, rest)) = text.split_once(',') {
        if let Some(weekday) = WEEKDAYS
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
    let (a, b, year) = (parts.next()?, parts.next()?, named_year(parts.next()?)?);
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

/// The year of a date with a month name. The Pine reference names RFC 2822, whose
/// section 4.3 reads two digits as 2000 to 2049 and 1950 to 1999.
fn named_year(text: &str) -> Option<i64> {
    digits(text, 4).or_else(|| {
        let short = digits(text, 2)?;
        Some(short + if short < 50 { 2000 } else { 1900 })
    })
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
    if parts.next().is_some() {
        return None;
    }
    instant(
        [digits(year, 4)?, month.parse().ok()?, day.parse().ok()?],
        [0; 3],
        TimeZone::Fixed(0),
    )
}

/// ISO YYYY-MM-DD with an optional T clock and zone, or YYYY-MM-DD HH:MM.
fn iso(text: &str) -> Option<i64> {
    // Pine's space-separated example uses a minute clock without a zone.
    // Keep seconds and zone suffixes exclusive to the T form.
    let split = text
        .split_once('T')
        .or_else(|| text.split_once(' ').filter(|(_, time)| time.len() == 5));
    let (date, tail) = match split {
        Some((date, clock)) => (date, Some(clock)),
        None => (text, None),
    };
    let mut d = date.split('-');
    let year = d.next()?;
    let month = d.next()?;
    let day = d.next()?;
    if d.next().is_some() {
        return None;
    }
    let date = [digits(year, 4)?, digits(month, 2)?, digits(day, 2)?];
    let Some(tail) = tail else {
        return instant(date, [0; 3], TimeZone::Fixed(0));
    };
    let (time, offset) = match tail.find(['+', '-']) {
        Some(sign) => {
            let (time, zone) = tail.split_at(sign);
            let (hours, minutes) = zone[1..].split_once(':')?;
            if digits(hours, 2)? * 60 + digits(minutes, 2)? > 14 * 60 {
                return None;
            }
            (time, parse_fixed(zone)?)
        }
        None => (tail.strip_suffix('Z').unwrap_or(tail), 0),
    };
    instant(date, clock(time, true)?, TimeZone::Fixed(offset))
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
