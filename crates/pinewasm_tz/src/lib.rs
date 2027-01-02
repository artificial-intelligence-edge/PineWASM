//! Time zone rules shared by the interpreter and every emitted artifact, so
//! both turn an instant into an exchange's local time the same way.
//!
//! A [`TimeZone`] is either a fixed offset, in one of the forms PineWASM
//! accepts (`"UTC"`, `"UTC-5"`, `"GMT+0530"`, `"+05:30"`), or the rules of
//! an IANA zone (`"America/New_York"`): every historical offset change, then
//! the zone's current daylight-saving rule. The rules are read from `TZif` data
//! (RFC 8536, version 2 or later): explicit transitions, then the POSIX `TZ`
//! string in the footer for every instant after the last one.
//!
//! With the `bundled` feature, [`resolve`] reads the IANA Time Zone Database
//! release [`TZDATA_VERSION`], embedded through the exactly pinned
//! `jiff-tzdb` crate. Without it, the crate is the fixed-offset and session
//! readers ([`parse_fixed`], [`session_shape`]) and the `TZif` reader
//! ([`Zone::from_tzif`]) over bytes its caller supplies; emitted runtimes
//! link it this way and carry no zone data.
//!
//! Nothing here allocates or panics; arithmetic that could overflow
//! saturates, so the crate can run inside a `panic = "abort"` artifact.
#![no_std]
#![forbid(unsafe_code)]

#[cfg(feature = "bundled")]
mod date_string;
#[cfg(feature = "bundled")]
pub use date_string::{parse_date_string, parse_series_date_string, InvalidOffset};

/// The IANA Time Zone Database release that [`resolve`] reads. A new release
/// is a change of the `jiff-tzdb` pin in this crate's manifest, and a test
/// keeps this constant equal to the release that crate reports.
pub const TZDATA_VERSION: &str = "2026e";

/// Seconds in a day.
const DAY: i64 = 86_400;
/// Milliseconds in a day.
const DAY_MS: i64 = DAY * 1000;

/// A time zone: a fixed offset, or the rules of an IANA zone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeZone<'a> {
    /// A fixed offset in seconds east of UTC.
    Fixed(i32),
    /// The rules of an IANA zone.
    Rules(Zone<'a>),
}

impl TimeZone<'_> {
    /// The zone's offset from UTC, in seconds east, at `utc_seconds`.
    pub fn offset_at(&self, utc_seconds: i64) -> i32 {
        match self {
            TimeZone::Fixed(offset) => *offset,
            TimeZone::Rules(zone) => zone.offset_at(utc_seconds),
        }
    }

    /// The UTC instant of the local wall-clock time `local_seconds` (local
    /// seconds since 1970-01-01T00:00 on the zone's clock).
    ///
    /// A local time that occurs once has one answer. Where clocks go back and
    /// a local time occurs twice, this is the earlier instant, read with the
    /// offset in force before the change. Where clocks go forward and a local
    /// time never occurs, it is read with the offset in force before the
    /// change too, which lands after the gap: 02:30 on a night New York skips
    /// from 02:00 to 03:00 becomes 03:30. Both follow the usual convention for
    /// local date-times.
    pub fn utc_from_local(&self, local_seconds: i64) -> i64 {
        match self {
            TimeZone::Fixed(offset) => local_seconds.saturating_sub(i64::from(*offset)),
            TimeZone::Rules(zone) => zone.utc_from_local(local_seconds),
        }
    }
}

/// The offset of a fixed-offset timezone string, in seconds east of UTC, in
/// the forms PineWASM accepts: `"UTC"` or `"GMT"` alone (0), or optionally
/// prefixed by either, a sign and `H`, `HH`, `HH:MM` or `HHMM` (`"UTC-5"`,
/// `"GMT+0530"`, `"+05:30"`), with `HH` in `0..=14` and `MM` in `0..=59`.
/// Surrounding whitespace is ignored. `None` for anything else, an IANA name
/// included.
pub fn parse_fixed(text: &str) -> Option<i32> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let rest = text
        .strip_prefix("UTC")
        .or_else(|| text.strip_prefix("GMT"))
        .unwrap_or(text);
    if rest.is_empty() {
        return Some(0);
    }
    let (negative, digits) = match rest.as_bytes()[0] {
        b'+' => (false, &rest[1..]),
        b'-' => (true, &rest[1..]),
        _ => return None,
    };
    let (hours, minutes) = match digits.split_once(':') {
        Some((h, m)) => (two_digits(h)?, two_digits(m)?),
        None => match digits.len() {
            1 | 2 => (two_digits(digits)?, 0),
            4 => (two_digits(digits.get(..2)?)?, two_digits(digits.get(2..)?)?),
            _ => return None,
        },
    };
    if hours > 14 || minutes > 59 {
        return None;
    }
    let magnitude = hours * 3600 + minutes * 60;
    Some(if negative { -magnitude } else { magnitude })
}

/// One or two ASCII digits.
fn two_digits(text: &str) -> Option<i32> {
    let bytes = text.as_bytes();
    if bytes.is_empty() || bytes.len() > 2 || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some(bytes.iter().fold(0, |n, b| n * 10 + i32::from(b - b'0')))
}

/// The time zone a name denotes: a fixed offset ([`parse_fixed`]) or a zone
/// of the embedded IANA Time Zone Database release [`TZDATA_VERSION`],
/// matched without regard to ASCII case after surrounding whitespace is
/// removed. `None` for any other name: there is no fallback.
#[cfg(feature = "bundled")]
pub fn resolve(name: &str) -> Option<TimeZone<'static>> {
    if let Some(offset) = parse_fixed(name) {
        return Some(TimeZone::Fixed(offset));
    }
    let (_, tzif) = bundled_tzif(name)?;
    let zone = Zone::from_tzif(tzif)?;
    // A zone that has only ever kept one offset (`Etc/UTC`, `Etc/GMT+5`) is
    // that fixed offset.
    Some(match zone.constant_offset() {
        Some(offset) => TimeZone::Fixed(offset),
        None => TimeZone::Rules(zone),
    })
}

/// `name` as the embedded database spells it, matched as [`resolve`] matches
/// it, and its `TZif` bytes. An alias keeps its own name and shares the bytes.
/// The compiler copies them into an artifact that needs the zone.
#[cfg(feature = "bundled")]
pub fn bundled_tzif(name: &str) -> Option<(&'static str, &'static [u8])> {
    jiff_tzdb::get(name.trim())
}

/// The names of every zone in the embedded database.
#[cfg(feature = "bundled")]
pub fn bundled_names() -> impl Iterator<Item = &'static str> {
    jiff_tzdb::available()
}

/// The rules of one IANA zone, read from its `TZif` bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Zone<'a> {
    /// The transition instants, big-endian `i64` seconds, ascending.
    times: &'a [u8],
    /// For each transition, the index of the local time type it starts.
    indices: &'a [u8],
    /// The local time types: a big-endian `i32` offset, an is-DST byte and
    /// an abbreviation index, six bytes each.
    types: &'a [u8],
    /// The footer's rule for instants after the last transition.
    footer: Option<Posix>,
}

impl<'a> Zone<'a> {
    /// Read a zone from `TZif` data of version 2 or later (RFC 8536). `None`
    /// when the bytes are not well-formed `TZif`, the version 1 data has no
    /// 64-bit section, the data declares leap seconds, a transition is out of
    /// order or names a missing type, or the footer is not a rule this crate
    /// evaluates.
    pub fn from_tzif(bytes: &'a [u8]) -> Option<Self> {
        let (v1, after_v1) = Header::read(bytes)?;
        if v1.version < b'2' {
            return None;
        }
        let v1_len = v1.data_len(4, 8)?;
        let second = after_v1.get(v1_len..)?;
        let (header, data) = Header::read(second)?;
        if header.leapcnt != 0 || header.typecnt == 0 {
            return None;
        }
        let time_bytes = header.timecnt.checked_mul(8)?;
        let type_bytes = header.typecnt.checked_mul(6)?;
        let (times, rest) = split(data, time_bytes)?;
        let (indices, rest) = split(rest, header.timecnt)?;
        let (types, rest) = split(rest, type_bytes)?;
        let (_, rest) = split(rest, header.charcnt)?;
        let (_, rest) = split(rest, header.isstdcnt)?;
        let (_, footer) = split(rest, header.isutcnt)?;

        if indices.iter().any(|&i| usize::from(i) >= header.typecnt) {
            return None;
        }
        let mut previous = i64::MIN;
        for (n, chunk) in times.chunks_exact(8).enumerate() {
            let time = be_i64(chunk);
            if n > 0 && time <= previous {
                return None;
            }
            previous = time;
        }
        // The footer is a newline, a POSIX `TZ` string (possibly empty), and
        // a newline.
        let footer = footer.strip_prefix(b"\n")?;
        let end = footer.iter().position(|&b| b == b'\n')?;
        let rule = &footer[..end];
        let footer = if rule.is_empty() {
            None
        } else {
            Some(Posix::parse(rule)?)
        };
        Some(Zone {
            times,
            indices,
            types,
            footer,
        })
    }

    /// The one offset the zone has always kept, or `None` when its offset
    /// has ever changed or may change.
    pub fn constant_offset(&self) -> Option<i32> {
        let first = self.type_offset(0);
        let types_agree = self
            .types
            .chunks_exact(6)
            .all(|chunk| i32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) == first);
        match self.footer {
            Some(Posix {
                standard,
                daylight: None,
            }) if types_agree && standard == first => Some(first),
            None if types_agree => Some(first),
            _ => None,
        }
    }

    /// The offset in seconds east of UTC at `utc_seconds`.
    pub fn offset_at(&self, utc_seconds: i64) -> i32 {
        let count = self.indices.len();
        if count == 0 {
            return match self.footer {
                Some(rule) => rule.offset_at(utc_seconds),
                None => self.type_offset(0),
            };
        }
        // The number of transitions at or before `utc_seconds`.
        let (mut low, mut high) = (0, count);
        while low < high {
            let mid = low + (high - low) / 2;
            if self.time(mid) <= utc_seconds {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        if low == 0 {
            // Before the first transition: the first local time type.
            return self.type_offset(0);
        }
        if low == count {
            if let Some(rule) = self.footer {
                return rule.offset_at(utc_seconds);
            }
        }
        self.type_offset(usize::from(self.indices[low - 1]))
    }

    /// [`TimeZone::utc_from_local`] for this zone.
    fn utc_from_local(&self, local_seconds: i64) -> i64 {
        // No offset exceeds a day, so the offsets in force a day either side
        // of the local reading bracket any change it falls near.
        let before = i64::from(self.offset_at(local_seconds.saturating_sub(DAY)));
        let after = i64::from(self.offset_at(local_seconds.saturating_add(DAY)));
        let candidate = local_seconds.saturating_sub(before);
        if i64::from(self.offset_at(candidate)) == before {
            return candidate;
        }
        let candidate = local_seconds.saturating_sub(after);
        if i64::from(self.offset_at(candidate)) == after {
            return candidate;
        }
        // A gap: read with the offset before the change.
        local_seconds.saturating_sub(before)
    }

    fn time(&self, index: usize) -> i64 {
        be_i64(&self.times[index * 8..index * 8 + 8])
    }

    fn type_offset(&self, index: usize) -> i32 {
        let at = index * 6;
        i32::from_be_bytes([
            self.types[at],
            self.types[at + 1],
            self.types[at + 2],
            self.types[at + 3],
        ])
    }
}

/// The counts of a `TZif` header.
struct Header {
    version: u8,
    isutcnt: usize,
    isstdcnt: usize,
    leapcnt: usize,
    timecnt: usize,
    typecnt: usize,
    charcnt: usize,
}

impl Header {
    /// Read the 44-byte header at the start of `bytes`; the rest follows.
    fn read(bytes: &[u8]) -> Option<(Header, &[u8])> {
        let (head, rest) = split(bytes, 44)?;
        if &head[..4] != b"TZif" {
            return None;
        }
        let count = |at: usize| -> Option<usize> {
            let word = u32::from_be_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
            usize::try_from(word).ok()
        };
        Some((
            Header {
                version: head[4],
                isutcnt: count(20)?,
                isstdcnt: count(24)?,
                leapcnt: count(28)?,
                timecnt: count(32)?,
                typecnt: count(36)?,
                charcnt: count(40)?,
            },
            rest,
        ))
    }

    /// The length of the data block after this header, with transition
    /// times and leap-second records of `time_size` bytes (4 in version 1, 8
    /// after) and leap counts of 4 bytes after each record's time.
    fn data_len(&self, time_size: usize, leap_size: usize) -> Option<usize> {
        let times = self.timecnt.checked_mul(time_size)?;
        let types = self.typecnt.checked_mul(6)?;
        let leaps = self.leapcnt.checked_mul(leap_size)?;
        times
            .checked_add(self.timecnt)?
            .checked_add(types)?
            .checked_add(self.charcnt)?
            .checked_add(leaps)?
            .checked_add(self.isstdcnt)?
            .checked_add(self.isutcnt)
    }
}

fn split(bytes: &[u8], at: usize) -> Option<(&[u8], &[u8])> {
    if at > bytes.len() {
        return None;
    }
    Some(bytes.split_at(at))
}

fn be_i64(bytes: &[u8]) -> i64 {
    let mut word = [0; 8];
    word.copy_from_slice(&bytes[..8]);
    i64::from_be_bytes(word)
}

/// A POSIX `TZ` rule from a `TZif` footer: a standard offset, and possibly a
/// daylight-saving offset with the rules that start and end it each year.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Posix {
    /// The standard offset, in seconds east of UTC.
    standard: i32,
    daylight: Option<Daylight>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Daylight {
    /// The daylight-saving offset, in seconds east of UTC.
    offset: i32,
    /// When daylight-saving time starts, on the standard clock.
    start: RuleDate,
    /// When it ends, on the daylight-saving clock.
    end: RuleDate,
}

/// A day of the year and a local time of day.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RuleDate {
    day: RuleDay,
    /// Seconds after local midnight, possibly negative or past a day
    /// (RFC 8536 allows -167 to 167 hours).
    time: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RuleDay {
    /// `Jn`: day 1 to 365, never counting February 29.
    Julian(u16),
    /// `n`: day 0 to 365, counting February 29.
    Zero(u16),
    /// `Mm.w.d`: weekday `d` (0 is Sunday) of week `w` (5 is the last) of
    /// month `m`.
    Month { month: u8, week: u8, weekday: u8 },
}

impl Posix {
    fn parse(text: &[u8]) -> Option<Posix> {
        let mut cursor = Cursor { text, at: 0 };
        cursor.name()?;
        // POSIX offsets are hours west of UTC; these are seconds east.
        let standard = -cursor.hms(24)?;
        if cursor.done() {
            return Some(Posix {
                standard,
                daylight: None,
            });
        }
        cursor.name()?;
        let offset = if cursor.peek().is_some_and(|b| b != b',') {
            -cursor.hms(24)?
        } else {
            standard.checked_add(3600)?
        };
        // A daylight-saving name without rules leaves its dates to the
        // implementation; TZif footers always give them.
        cursor.eat(b',')?;
        let start = cursor.rule_date()?;
        cursor.eat(b',')?;
        let end = cursor.rule_date()?;
        if !cursor.done() {
            return None;
        }
        Some(Posix {
            standard,
            daylight: Some(Daylight { offset, start, end }),
        })
    }

    fn offset_at(&self, utc_seconds: i64) -> i32 {
        let Some(daylight) = self.daylight else {
            return self.standard;
        };
        let local = utc_seconds.saturating_add(i64::from(self.standard));
        let (year, _, _) = civil_from_days(local.div_euclid(DAY));
        let start = daylight.start.utc_in(year, self.standard);
        let end = daylight.end.utc_in(year, daylight.offset);
        let in_daylight = if start < end {
            utc_seconds >= start && utc_seconds < end
        } else {
            // Daylight-saving time spans the new year (southern hemisphere).
            !(utc_seconds >= end && utc_seconds < start)
        };
        if in_daylight {
            daylight.offset
        } else {
            self.standard
        }
    }
}

impl RuleDate {
    /// The UTC instant this rule names in `year`, read on a clock `offset`
    /// seconds east of UTC.
    fn utc_in(self, year: i64, offset: i32) -> i64 {
        let jan1 = days_from_civil(year, 1, 1);
        let leap = is_leap(year);
        let day = match self.day {
            RuleDay::Julian(n) => {
                let n = i64::from(n) - 1;
                jan1.saturating_add(if leap && n >= 59 { n + 1 } else { n })
            }
            RuleDay::Zero(n) => jan1.saturating_add(i64::from(n)),
            RuleDay::Month {
                month,
                week,
                weekday,
            } => {
                let first = days_from_civil(year, i64::from(month), 1);
                let first_weekday = weekday_of(first);
                let mut day = 1
                    + (i64::from(weekday) - first_weekday).rem_euclid(7)
                    + 7 * (i64::from(week) - 1);
                let length = days_in_month(year, i64::from(month));
                while day > length {
                    day -= 7;
                }
                first.saturating_add(day - 1)
            }
        };
        day.saturating_mul(DAY)
            .saturating_add(i64::from(self.time))
            .saturating_sub(i64::from(offset))
    }
}

/// A reader over a POSIX `TZ` string.
struct Cursor<'a> {
    text: &'a [u8],
    at: usize,
}

impl Cursor<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.get(self.at).copied()
    }

    fn done(&self) -> bool {
        self.at == self.text.len()
    }

    fn eat(&mut self, byte: u8) -> Option<()> {
        (self.peek()? == byte).then(|| self.at += 1)
    }

    /// A zone abbreviation: three or more letters, or `<...>`.
    fn name(&mut self) -> Option<()> {
        if self.peek()? == b'<' {
            self.at += 1;
            let start = self.at;
            while self.peek()? != b'>' {
                self.at += 1;
            }
            if self.at - start < 3 {
                return None;
            }
            self.at += 1;
            return Some(());
        }
        let start = self.at;
        while self.peek().is_some_and(|b| b.is_ascii_alphabetic()) {
            self.at += 1;
        }
        (self.at - start >= 3).then_some(())
    }

    /// `[+-]hh[:mm[:ss]]` in seconds, with hours up to `max_hours`.
    fn hms(&mut self, max_hours: i32) -> Option<i32> {
        let negative = match self.peek()? {
            b'+' => {
                self.at += 1;
                false
            }
            b'-' => {
                self.at += 1;
                true
            }
            _ => false,
        };
        let hours = self.number(3)?;
        if hours > max_hours {
            return None;
        }
        let mut seconds = hours * 3600;
        if self.peek() == Some(b':') {
            self.at += 1;
            let minutes = self.number(2)?;
            if minutes > 59 {
                return None;
            }
            seconds += minutes * 60;
            if self.peek() == Some(b':') {
                self.at += 1;
                let secs = self.number(2)?;
                if secs > 59 {
                    return None;
                }
                seconds += secs;
            }
        }
        Some(if negative { -seconds } else { seconds })
    }

    /// One to `digits` ASCII digits.
    fn number(&mut self, digits: usize) -> Option<i32> {
        let start = self.at;
        let mut value: i32 = 0;
        while self.at - start < digits {
            match self.peek() {
                Some(b) if b.is_ascii_digit() => {
                    value = value * 10 + i32::from(b - b'0');
                    self.at += 1;
                }
                _ => break,
            }
        }
        (self.at > start).then_some(value)
    }

    /// `Jn`, `n` or `Mm.w.d`, then an optional `/time` (02:00 by default).
    fn rule_date(&mut self) -> Option<RuleDate> {
        let day = match self.peek()? {
            b'J' => {
                self.at += 1;
                let n = self.number(3)?;
                if !(1..=365).contains(&n) {
                    return None;
                }
                RuleDay::Julian(u16::try_from(n).ok()?)
            }
            b'M' => {
                self.at += 1;
                let month = self.number(2)?;
                self.eat(b'.')?;
                let week = self.number(1)?;
                self.eat(b'.')?;
                let weekday = self.number(1)?;
                if !(1..=12).contains(&month) || !(1..=5).contains(&week) || weekday > 6 {
                    return None;
                }
                RuleDay::Month {
                    month: u8::try_from(month).ok()?,
                    week: u8::try_from(week).ok()?,
                    weekday: u8::try_from(weekday).ok()?,
                }
            }
            _ => {
                let n = self.number(3)?;
                if n > 365 {
                    return None;
                }
                RuleDay::Zero(u16::try_from(n).ok()?)
            }
        };
        let time = if self.peek() == Some(b'/') {
            self.at += 1;
            self.hms(167)?
        } else {
            2 * 3600
        };
        Some(RuleDate { day, time })
    }
}

/// How a trading session lies in the exchange's day, which is what
/// grouping bars into days and higher timeframes depends on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionShape {
    /// No session declared (an empty or blank specification).
    Absent,
    /// Trading around the clock, each day from local midnight to midnight
    /// (`24x7`, `0000-0000`). It has hours only when it does not trade every
    /// day (`0000-0000:23456`).
    Continuous(Option<TradingDay>),
    /// One period that opens and closes within one local day (`0930-1600`).
    SinglePeriod(DaySession),
    /// Several periods, each within one local day (`0900-1130,1230-1500`).
    SeveralPeriods(TradingDay),
    /// A period crosses local midnight, or a 24-hour day starts at another
    /// time (`1700-1600`, `1700-1700`). `None` when the last of several
    /// periods does (`0900-1500,2100-0230`): the list then does not tell on
    /// which date the trading day ends.
    Overnight(Option<TradingDay>),
}

/// The first and last minute of a trading day, and the weekdays it trades. A
/// day that starts in the evening has the date on which it ends, so
/// `1700-1600:23456` trades from Sunday 17:00 to Friday 16:00.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TradingDay {
    /// Minutes after local midnight, on the date before when this is not
    /// earlier than `close_minute`.
    open_minute: u16,
    /// Minutes after local midnight, up to 24 hours.
    close_minute: u16,
    /// Bit 0 is Sunday, bit 6 Saturday.
    days: u8,
    /// Explicit host metadata overrides the week inferred from the mask.
    week: Option<WeekCalendar>,
}

/// Exchange week boundaries. Internally the start of a week is shifted to
/// the nearest Monday so that multiweek requests retain their annual anchor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WeekCalendar {
    shift: i64,
    change: Option<WeekChange>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WeekChange {
    /// First day of the first new week, in days since the epoch.
    day: i32,
    first: u8,
    days: u8,
}

impl WeekCalendar {
    /// A change can shorten even a single week.
    pub fn changes(self) -> bool {
        self.change.is_some()
    }

    /// First day and exclusive end of the block containing `day`.
    /// The blocks on either side of a change meet at the first new week.
    pub fn bounds(self, day: i64, weeks: i64) -> (i64, i64) {
        let (shift, low, high) = match self.change {
            Some(c) if day >= i64::from(c.day) => (
                weekday_to_monday(i64::from(c.first)),
                i64::from(c.day),
                i64::MAX,
            ),
            Some(c) => (self.shift, i64::MIN, i64::from(c.day)),
            None => (self.shift, i64::MIN, i64::MAX),
        };
        let id = week_bucket_of_day(day.saturating_add(shift), weeks);
        let start = id.saturating_mul(7).saturating_add(4).saturating_sub(shift);
        (
            start.max(low),
            week_end(id, weeks).saturating_sub(shift).min(high),
        )
    }
}

impl TradingDay {
    /// The date of a bar of a day or more that opens at `time_ms`, in days since
    /// 1970-01-01. A stamp of 00:00 UTC is that date, unless the trading day opens
    /// just then. Any other stamp is an instant, and the bar covers the first day
    /// that has not ended by then. So the date is the same for a bar stamped at
    /// 00:00 UTC, at local midnight or at the session's open. The weekday is not
    /// checked, because an exchange can trade on a day that its session leaves out.
    pub fn date_of(self, zone: &TimeZone<'_>, time_ms: i64) -> i64 {
        let local = local_ms(zone, time_ms);
        if time_ms.rem_euclid(DAY_MS) == 0 && !self.opens_at(local) {
            return time_ms.div_euclid(DAY_MS);
        }
        let ended = local.rem_euclid(DAY_MS) >= i64::from(self.close_minute) * 60_000;
        local.div_euclid(DAY_MS) + i64::from(ended)
    }

    /// Whether the clock reads the open at `local`, in local milliseconds.
    fn opens_at(self, local: i64) -> bool {
        local.rem_euclid(DAY_MS) == i64::from(self.open_minute) * 60_000
    }

    /// Whether it opens on the date before the one on which it ends.
    fn opens_the_evening_before(self) -> bool {
        self.open_minute >= self.close_minute
    }

    /// The weekday on which its week starts, 0 for Sunday: the first one after
    /// the longest run of closed days. `None` when it trades every day.
    fn first_weekday(self) -> Option<i64> {
        let closed_before =
            |day: i64| (1..7).take_while(move |back| !self.trades_on_weekday(day - back));
        (0..7)
            .rev()
            .filter(|&day| self.trades_on_weekday(day) && !self.trades_on_weekday(day - 1))
            .max_by_key(|&day| closed_before(day).count())
    }

    fn trades_on_weekday(self, weekday: i64) -> bool {
        self.days >> weekday.rem_euclid(7) & 1 == 1
    }

    /// Whether it trades on the weekday of `day`, in days since 1970-01-01. The
    /// specification does not name holidays.
    pub fn trades_on(self, day: i64) -> bool {
        let mask = match self.week.and_then(|week| week.change) {
            Some(change) if day >= i64::from(change.day) => change.days,
            _ => self.days,
        };
        mask >> weekday_of(day) & 1 == 1
    }

    /// Count weekdays strictly after `from` through `to` under a fixed mask.
    fn count(self, from: i64, to: i64) -> i64 {
        let days = to.saturating_sub(from).max(0);
        let extra = (0..days % 7)
            .filter(|back| self.trades_on_weekday(weekday_of(to - back)))
            .count();
        (days / 7)
            .saturating_mul(i64::from(self.days.count_ones()))
            .saturating_add(i64::try_from(extra).unwrap_or(0))
    }

    /// The day `steps` trading days after `day` (before it, when negative),
    /// by [`Self::trades_on`].
    pub fn after(self, day: i64, steps: i64) -> i64 {
        // Split once at the switch so a large offset still takes constant time.
        if let Some(change) = self.week.and_then(|w| w.change) {
            let first = i64::from(change.day);
            let next = Self {
                days: change.days,
                week: None,
                ..self
            };
            if day < first {
                let left = self.count(day, first - 1);
                if steps > left {
                    return next.after_fixed(first - 1, steps - left);
                }
            } else {
                let left = next.count(first - 1, day - 1);
                if steps >= -left {
                    return next.after_fixed(day, steps);
                }
                return self.after_fixed(first, steps + left);
            }
        }
        self.after_fixed(day, steps)
    }

    fn after_fixed(self, day: i64, steps: i64) -> i64 {
        // Any seven days in a row hold every weekday once. The last step is
        // always walked, so that it ends on a day that trades from any `day`.
        let weekdays = i64::from(self.days.count_ones()).max(1);
        let weeks = (steps - steps.signum()) / weekdays;
        let mut day = day.saturating_add(weeks.saturating_mul(7));
        let mut left = steps - weeks * weekdays;
        while left != 0 {
            let next = day.saturating_add(left.signum());
            if next == day {
                break;
            }
            day = next;
            if self.trades_on_weekday(weekday_of(day)) {
                left -= left.signum();
            }
        }
        day
    }

    /// The span of the trading day containing an intraday bar's opening
    /// instant. A split day spans its breaks. An overnight session belongs
    /// to the day on which it closes. Unlike a daily bar's date stamp, an
    /// intraday open at 00:00 UTC always denotes an instant.
    pub fn intraday_span(self, zone: &TimeZone<'_>, time_ms: i64) -> Option<SessionBucket> {
        let local = local_ms(zone, time_ms);
        let minute = local.rem_euclid(DAY_MS) / 60_000;
        let evening =
            self.open_minute >= self.close_minute && minute >= i64::from(self.open_minute);
        let day = local.div_euclid(DAY_MS) + i64::from(evening);
        if !self.trades_on(day) {
            return None;
        }
        // Resolve the endpoints independently across clock changes.
        let open_ms = self.opens_on(zone, day)?;
        let close_ms = local_minute_ms(zone, day, self.close_minute)?;
        (open_ms <= time_ms && time_ms < close_ms).then_some(SessionBucket { open_ms, close_ms })
    }

    /// When the trading day `day` opens, in epoch milliseconds. `None` when
    /// that is outside the range of i64.
    pub fn opens_on(self, zone: &TimeZone<'_>, day: i64) -> Option<i64> {
        let evening_before = i64::from(self.opens_the_evening_before());
        local_minute_ms(zone, day.checked_sub(evening_before)?, self.open_minute)
    }

    /// When the last trading day before the date `end` closes, as
    /// [`Self::opens_on`].
    pub fn close_before(self, zone: &TimeZone<'_>, end: i64) -> Option<i64> {
        local_minute_ms(zone, self.after(end, -1), self.close_minute)
    }
}

/// The instant `minute` minutes after midnight on the local date `day`.
fn local_minute_ms(zone: &TimeZone<'_>, day: i64, minute: u16) -> Option<i64> {
    let local = day.checked_mul(DAY)?.checked_add(i64::from(minute) * 60)?;
    zone.utc_from_local(local).checked_mul(1000)
}

/// `time_ms` on the wall clock of `zone`.
fn local_ms(zone: &TimeZone<'_>, time_ms: i64) -> i64 {
    let offset = i64::from(zone.offset_at(time_ms.div_euclid(1000)));
    time_ms.saturating_add(offset * 1000)
}

/// The dates of a chart bar of a day or more, in days since 1970-01-01.
#[derive(Clone, Copy, Debug)]
struct DatedOpen {
    /// The first trading day that the bar can cover. It differs from `stamped`
    /// when that date is closed: a Friday evening opens Monday's trading day in
    /// some markets, and a host can count its weeks from Sunday.
    day: i64,
    /// The date of the stamp. An evening counts as the next date.
    stamped: i64,
    open: i64,
    /// The stamp is 00:00 UTC, which names the date and not an instant.
    utc: bool,
    /// The stamp is an instant after the end of its own local date's trading, so
    /// it counts as the next date.
    evening: bool,
}

impl DatedOpen {
    /// The stamp `days` later, at the same time on the same clock.
    fn later(self, zone: &TimeZone<'_>, days: i64) -> Option<i64> {
        let days = days.checked_mul(DAY_MS)?;
        if self.utc {
            return self.open.checked_add(days);
        }
        let local = local_ms(zone, self.open).checked_add(days)?;
        let whole = zone.utc_from_local(local.div_euclid(1000));
        whole.checked_mul(1000)?.checked_add(local.rem_euclid(1000))
    }
}

/// The calendar that a chart of weeks or months follows, even when a fixed
/// number of days has the same nominal duration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CalendarPeriod {
    Weeks(i64),
    Months(i64),
}

impl SessionShape {
    /// The trading day of a session that names its hours and their dates.
    pub fn trading_day(self) -> Option<TradingDay> {
        match self {
            Self::SinglePeriod(session) => Some(session.hours),
            Self::SeveralPeriods(hours) => Some(hours),
            Self::Continuous(hours) | Self::Overnight(hours) => hours,
            Self::Absent => None,
        }
    }

    /// The date of a chart bar of a day or more that opens at `open`.
    fn dated(self, zone: &TimeZone<'_>, open: i64) -> DatedOpen {
        // Without trading hours, a bar that opens at 17:00 or later is taken to
        // start the next day, as in foreign exchange and futures. New York's
        // stock market opens at 14:30 on the clock of UTC.
        const EVENING_MS: i64 = 17 * 3_600_000;
        let hours = self.trading_day();
        let local = local_ms(zone, open);
        // At UTC midnight with no offset, the stamp is local midnight too.
        let utc = open.rem_euclid(DAY_MS) == 0
            && local != open
            && !hours.is_some_and(|hours| hours.opens_at(local));
        let stamped = match hours {
            Some(hours) => hours.date_of(zone, open),
            None if utc => open.div_euclid(DAY_MS),
            None => local.div_euclid(DAY_MS) + i64::from(local.rem_euclid(DAY_MS) >= EVENING_MS),
        };
        DatedOpen {
            day: hours.map_or(stamped, |hours| hours.after(stamped - 1, 1)),
            stamped,
            open,
            utc,
            evening: !utc && stamped != local.div_euclid(DAY_MS),
        }
    }

    /// A host can name the first weekday. Otherwise use the first trading
    /// day after the longest break, or Monday when there is no weekly break.
    pub fn week_calendar(self) -> WeekCalendar {
        let hours = self.trading_day();
        hours.and_then(|h| h.week).unwrap_or_else(|| WeekCalendar {
            shift: hours
                .and_then(TradingDay::first_weekday)
                .map_or(0, weekday_to_monday),
            change: None,
        })
    }

    /// Whether day bars have an explicit exchange week calendar.
    pub fn has_explicit_week(self) -> bool {
        self.trading_day().is_some_and(|hours| hours.week.is_some())
    }

    /// The first date after the weekly or monthly chart bar that covers the
    /// trading day `day`.
    ///
    /// Weeks start on Monday, or on the first day of the session's own week, as
    /// `1000-1500:12345` starts on Sunday. In a market that trades every day, a bar
    /// dated on a weekend shows that the host counts its weeks from that day. A
    /// bar that starts one of the blocks of [`week_bucket_of_day`] ends with it,
    /// also in the short last block of a year. A host can count its blocks
    /// otherwise, and such a bar lasts all its weeks.
    fn period_end(self, day: i64, period: CalendarPeriod) -> i64 {
        const SUNDAY: i64 = 0;
        const MONDAY: i64 = 1;
        const SATURDAY: i64 = 6;
        let weeks = match period {
            CalendarPeriod::Months(months) => return month_start(day, months),
            CalendarPeriod::Weeks(weeks) => weeks.max(1),
        };
        if let Some(calendar) = self.trading_day().and_then(|h| h.week) {
            return calendar.bounds(day, weeks).1;
        }
        let own = self.trading_day().and_then(TradingDay::first_weekday);
        let first = own.unwrap_or_else(|| match weekday_of(day) {
            weekend @ (SUNDAY | SATURDAY) => weekend,
            _ => MONDAY,
        });
        let start = day.saturating_sub((weekday_of(day) - first).rem_euclid(7));
        // The Monday nearest to that start tells which block of weeks it is.
        let to_monday = weekday_to_monday(first);
        let monday = start.saturating_add(to_monday);
        let block = week_bucket_of_day(monday, weeks);
        if block == week_bucket_of_day(monday, 1) {
            week_end(block, weeks).saturating_sub(to_monday)
        } else {
            start.saturating_add(weeks.saturating_mul(7))
        }
    }

    /// The last date of a weekly or monthly chart bar that opens at `open`: its
    /// last trading day or, without trading hours, the day before the next bar's.
    /// This date groups the bar into longer weeks and months.
    pub fn last_date(self, zone: &TimeZone<'_>, open: i64, period: CalendarPeriod) -> i64 {
        let end = self.period_end(self.dated(zone, open).day, period);
        self.trading_day()
            .map_or(end.saturating_sub(1), |hours| hours.after(end, -1))
    }

    /// The trading day of a daily bar. When the evening before opens the trading
    /// day, the evening of a closed day opens the next one. Any other bar has its
    /// own date, because an exchange can trade on a day that its session leaves out.
    fn day_of(self, dated: DatedOpen) -> i64 {
        match self.trading_day() {
            Some(hours) if dated.evening && hours.opens_the_evening_before() => dated.day,
            _ => dated.stamped,
        }
    }

    /// A chart bar's close in the absence of a supplied close. `calendar` is the
    /// period of a chart of weeks or months, `None` for a chart of fixed bars.
    /// A daily bar ends with its session, and a longer fixed bar lasts its width.
    /// `None` means that the timestamp would be outside the range of i64.
    pub fn chart_close(
        self,
        zone: &TimeZone<'_>,
        open: i64,
        width_ms: i64,
        calendar: Option<CalendarPeriod>,
    ) -> Option<i64> {
        self.chart_close_before(zone, open, None, width_ms, calendar)
    }

    /// [`Self::chart_close`] of a bar in a feed whose next bar opens at `next`. The
    /// end of a daily bar's session does not pass that open, because a feed can have a
    /// bar for a day that the session leaves out.
    pub fn chart_close_before(
        self,
        zone: &TimeZone<'_>,
        open: i64,
        next: Option<i64>,
        width_ms: i64,
        calendar: Option<CalendarPeriod>,
    ) -> Option<i64> {
        let nominal = open.checked_add(width_ms)?;
        let Some(period) = calendar else {
            return Some(if width_ms == DAY_MS {
                self.day_close(zone, open, next).unwrap_or(nominal)
            } else {
                self.within_session(zone, open, nominal)
            });
        };
        // A bar ends with the last session of its period or, without trading
        // hours, where the next one opens.
        let dated = self.dated(zone, open);
        let end = self.period_end(dated.day, period);
        let close = match self.trading_day() {
            Some(hours) => hours.close_before(zone, end)?,
            None => dated.later(zone, end.checked_sub(dated.day)?)?,
        };
        // A stamp of 00:00 UTC can come after the only session of its date.
        Some(if close > open { close } else { nominal })
    }

    /// The end of the trading day of a daily bar that opens at `open`, before the
    /// open `next` of the bar after it. `None` when the session does not name it, or
    /// it is not after the open.
    fn day_close(self, zone: &TimeZone<'_>, open: i64, next: Option<i64>) -> Option<i64> {
        let hours = match self {
            Self::Absent | Self::Continuous(_) => return None,
            _ => self.trading_day()?,
        };
        let dated = self.dated(zone, open);
        let mut close = local_minute_ms(zone, self.day_of(dated), hours.close_minute)?;
        // A clock that skips the time of the close can move it past the next open, and
        // so can a bar for a day that the session leaves out. The next stamp of 00:00
        // UTC names a date and not an open.
        if !dated.utc {
            let usual = self.next_open(zone, open, None)?;
            close = close.min(next.map_or(usual, |next| next.min(usual)));
        }
        (close > open).then_some(close)
    }

    /// How far a chart bar without a supplied close reaches when bars are grouped:
    /// to its [close](Self::chart_close), except that a daily bar keeps its 24 hours.
    /// Nothing trades between the end of its session and the next one.
    pub fn span_end(
        self,
        zone: &TimeZone<'_>,
        open: i64,
        width_ms: i64,
        calendar: Option<CalendarPeriod>,
    ) -> Option<i64> {
        if calendar.is_none() && width_ms == DAY_MS {
            return open.checked_add(width_ms);
        }
        self.chart_close(zone, open, width_ms, calendar)
    }

    /// The end of an intraday bar from `open` to `nominal`, which cannot extend
    /// past the end of a day session.
    fn within_session(self, zone: &TimeZone<'_>, open: i64, nominal: i64) -> i64 {
        match self {
            Self::SinglePeriod(session) if nominal.saturating_sub(open) < DAY_MS => session
                .bucket(zone, open, DAY_MS)
                .map_or(nominal, |day| nominal.min(day.close_ms)),
            _ => nominal,
        }
    }

    /// Where the chart bar after the one that opens at `open` opens, on a chart
    /// of `calendar` periods, or of days when it is `None`. The specification
    /// does not name holidays.
    pub fn next_open(
        self,
        zone: &TimeZone<'_>,
        open: i64,
        calendar: Option<CalendarPeriod>,
    ) -> Option<i64> {
        let dated = self.dated(zone, open);
        let end = match calendar {
            Some(period) => self.period_end(dated.day, period),
            None => self.day_of(dated).checked_add(1)?,
        };
        let next = self
            .trading_day()
            .map_or(end, |hours| hours.after(end.saturating_sub(1), 1));
        // Weeks open at the same time of the week, also over closed days. Days
        // and months open at the same time of the day.
        let from = match calendar {
            Some(CalendarPeriod::Weeks(_)) => dated.day,
            _ => dated.stamped,
        };
        dated.later(zone, next.checked_sub(from)?)
    }

    /// The close of the last trading day before the local date `end`.
    /// Without trading hours, count to the start of that date.
    pub fn close_before(self, zone: &TimeZone<'_>, end: i64) -> Option<i64> {
        match self.trading_day() {
            Some(hours) => hours.close_before(zone, end),
            None => local_minute_ms(zone, end, 0),
        }
    }

    /// Whether every period opens and closes within one local day, so that
    /// each bar belongs to the trading day of its own local date.
    pub fn within_one_day(self) -> bool {
        matches!(
            self,
            SessionShape::SinglePeriod(_) | SessionShape::SeveralPeriods(_)
        )
    }

    /// The hours that date a daily bar however it is stamped, when the trading
    /// day ends on the date on which its last period opens. A list that starts
    /// with the evening before, `2100-2300,0900-1500`, ends at 15:00.
    pub fn daily_hours(self) -> Option<TradingDay> {
        match self {
            Self::Overnight(_) => None,
            _ => self.trading_day(),
        }
    }
}

/// The one trading period of a day session, on the exchange's clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DaySession {
    /// The period holds the open minute and ends before the close minute, which
    /// is later.
    hours: TradingDay,
}

/// An intraday bucket, in epoch milliseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionBucket {
    /// Where the bucket starts on the clock, whether or not a bar opens there.
    pub open_ms: i64,
    /// Where it ends: one width later, or at the session's close if that comes
    /// first.
    pub close_ms: i64,
}

/// Why a bar is in no intraday bucket of a day session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionMiss {
    /// The bar opens outside the session's hours or on a day it does not trade.
    Outside,
    /// The exchange's clock changes between that day's open and close, and
    /// where a bucket starts across a repeated or skipped hour is not settled.
    ClockChange,
}

impl DaySession {
    /// The bucket of `width_ms` that holds a bar opening at `time_ms`. Buckets
    /// start at the session's open, so `0930-1600` has 60-minute buckets at
    /// 09:30, 10:30, ... and a last one of 30 minutes at 15:30. A width of the
    /// whole session or more gives one bucket for the day. The zone's offset
    /// is read on the bar's own date: a clock change on another day, or
    /// outside the session's hours, does not matter.
    pub fn bucket(
        &self,
        zone: &TimeZone<'_>,
        time_ms: i64,
        width_ms: i64,
    ) -> Result<SessionBucket, SessionMiss> {
        let offset_at = |instant_ms: i64| zone.offset_at(instant_ms.div_euclid(1000));
        let offset = offset_at(time_ms);
        let since_open = self
            .since_open(offset, time_ms)
            .ok_or(SessionMiss::Outside)?;
        let opened = time_ms.saturating_sub(since_open);
        let closes = opened.saturating_add(self.length_ms());
        if offset_at(opened) != offset || offset_at(closes.saturating_sub(1)) != offset {
            return Err(SessionMiss::ClockChange);
        }
        let width = width_ms.max(1);
        let open_ms = time_ms.saturating_sub(since_open % width);
        Ok(SessionBucket {
            open_ms,
            close_ms: open_ms.saturating_add(width).min(closes),
        })
    }

    /// Whether a bar opening at `time_ms` opens in the session: on a weekday
    /// it trades, at its open or later, and before its close.
    pub fn holds(&self, zone: &TimeZone<'_>, time_ms: i64) -> bool {
        let offset = zone.offset_at(time_ms.div_euclid(1000));
        self.since_open(offset, time_ms).is_some()
    }

    /// How long after the session's open a bar at `time_ms` opens, on a clock
    /// `offset` seconds east of UTC, or `None` for a bar outside the session.
    fn since_open(self, offset: i32, time_ms: i64) -> Option<i64> {
        let local = time_ms.saturating_add(i64::from(offset) * 1000);
        let since_open = local.rem_euclid(DAY_MS) - i64::from(self.hours.open_minute) * 60_000;
        let inside = (0..self.length_ms()).contains(&since_open);
        (inside && self.hours.trades_on(local.div_euclid(DAY_MS))).then_some(since_open)
    }

    /// From the session's open to its close, in milliseconds.
    fn length_ms(self) -> i64 {
        i64::from(self.hours.close_minute - self.hours.open_minute) * 60_000
    }

    /// How many buckets of `width_ms` one trading day has, the short last one
    /// included.
    pub fn buckets_per_day(&self, width_ms: i64) -> i64 {
        self.length_ms().saturating_add(width_ms.max(1) - 1) / width_ms.max(1)
    }

    /// The local day `time_ms` falls on, in days since 1970-01-01, and which
    /// of the day's buckets of `width_ms` holds it. Only for a bar that
    /// [`Self::bucket`] accepts.
    pub fn position(&self, zone: &TimeZone<'_>, time_ms: i64, width_ms: i64) -> (i64, i64) {
        let local = local_ms(zone, time_ms);
        let since_open = local.rem_euclid(DAY_MS) - i64::from(self.hours.open_minute) * 60_000;
        (local.div_euclid(DAY_MS), since_open / width_ms.max(1))
    }

    /// Its open, its close and the weekdays that it trades.
    pub fn hours(&self) -> TradingDay {
        self.hours
    }

    /// How many trading days follow `from`, up to and including the later day
    /// `to`.
    pub fn trading_days_between(&self, from: i64, to: i64) -> i64 {
        let Some(change) = self.hours.week.and_then(|week| week.change) else {
            return self.hours.count(from, to);
        };
        let last = i64::from(change.day) - 1;
        let next = TradingDay {
            days: change.days,
            week: None,
            ..self.hours
        };
        self.hours
            .count(from.min(last), to.min(last))
            .saturating_add(next.count(from.max(last), to.max(last)))
    }

    /// Whether the clock reads the session's open twice on the local day
    /// `day`, because it goes back over it.
    pub fn opens_twice(&self, zone: &TimeZone<'_>, day: i64) -> bool {
        read_twice(zone, self.open_on(zone, day))
    }

    /// Whether the clock goes back over the end of the session on the local day
    /// `day`, so that it reads the session's last moment twice. A bar that opens
    /// then is still within the session's hours.
    pub fn closes_twice(&self, zone: &TimeZone<'_>, day: i64) -> bool {
        read_twice(
            zone,
            self.open_on(zone, day).saturating_add(self.length_ms() - 1),
        )
    }

    /// The instant the clock reads the session's open on the local day `day`:
    /// the earlier one, when it reads it twice.
    fn open_on(self, zone: &TimeZone<'_>, day: i64) -> i64 {
        let local = day
            .saturating_mul(DAY)
            .saturating_add(i64::from(self.hours.open_minute) * 60);
        zone.utc_from_local(local).saturating_mul(1000)
    }

    /// The bucket number `index` of `width_ms` on the local day `day`, which
    /// must be one the session trades. A day on which the session
    /// [opens twice](Self::opens_twice) has no settled buckets.
    pub fn bucket_on(
        &self,
        zone: &TimeZone<'_>,
        day: i64,
        index: i64,
        width_ms: i64,
    ) -> Result<SessionBucket, SessionMiss> {
        if self.opens_twice(zone, day) {
            return Err(SessionMiss::ClockChange);
        }
        let opened = self.open_on(zone, day);
        self.bucket(
            zone,
            opened.saturating_add(index.saturating_mul(width_ms)),
            width_ms,
        )
    }
}

/// Whether the clock reads the time of `instant_ms` once more within half a
/// day, because it goes back over it.
fn read_twice(zone: &TimeZone<'_>, instant_ms: i64) -> bool {
    let offset_at = |instant_ms: i64| i64::from(zone.offset_at(instant_ms.div_euclid(1000)));
    let later = offset_at(instant_ms.saturating_add(DAY * 500));
    let back = offset_at(instant_ms) - later;
    back > 0 && offset_at(instant_ms.saturating_add(back * 1000)) == later
}

/// The shape of a session specification, or `None` when it is
/// not one: `24x7` (any case), or comma-separated `HHMM-HHMM` periods
/// optionally followed by `:` and the trading days (`1` Sunday to `7`),
/// with surrounding whitespace ignored. In exchange metadata a single
/// daytime period also admits an explicit first weekday (`1;1000-1500`)
/// and one dated change to its weekdays, keeping the same hours.
pub fn session_shape(hours: &str) -> Option<SessionShape> {
    let hours = hours.trim();
    if hours.as_bytes().get(1) != Some(&b';') {
        return plain_session(hours);
    }
    let (old, change) = hours
        .split_once('#')
        .map_or((hours, None), |(a, b)| (a, Some(b)));
    let (mut session, first) = anchored_session(old)?;
    let change = if let Some(change) = change {
        let (date, new) = change.split_once('/')?;
        let (new, first) = anchored_session(new)?;
        if session.open_minute != new.open_minute || session.close_minute != new.close_minute {
            return None;
        }
        Some(WeekChange {
            day: switch_date(date, first)?,
            first,
            days: new.days,
        })
    } else {
        None
    };
    session.week = Some(WeekCalendar {
        shift: weekday_to_monday(i64::from(first)),
        change,
    });
    Some(SessionShape::SinglePeriod(DaySession { hours: session }))
}

/// The sessions in `hours` without their first weekday, as a Pine session
/// argument spells them: the one that holds first and, when the weekdays
/// change, the other one with the first day of its first week (in days since
/// the epoch). Text without a first weekday comes back as it is, unchecked.
pub fn plain_sessions(hours: &str) -> Option<(&str, Option<(i64, &str)>)> {
    let hours = hours.trim();
    if hours.as_bytes().get(1) != Some(&b';') {
        return Some((hours, None));
    }
    let change = session_shape(hours)?.week_calendar().change;
    let (first, second) = hours
        .split_once('#')
        .map_or((hours, None), |(first, second)| (first, Some(second)));
    let plain = |spec: &str| spec.find(';').map(|at| at + 1);
    let change = match change.zip(second) {
        Some((change, second)) => Some((i64::from(change.day), &second[plain(second)?..])),
        None => None,
    };
    Some((&first[plain(first)?..], change))
}

fn anchored_session(spec: &str) -> Option<(TradingDay, u8)> {
    let (anchor, body) = spec.split_once(';')?;
    let [digit @ b'1'..=b'7'] = anchor.as_bytes() else {
        return None;
    };
    let first = *digit - b'1';
    let SessionShape::SinglePeriod(period) = plain_session(body)? else {
        return None;
    };
    period
        .hours
        .trades_on_weekday(i64::from(first))
        .then_some((period.hours, first))
}

/// A midweek change starts at the next occurrence of the new first weekday.
fn switch_date(text: &str, first: u8) -> Option<i32> {
    if text.len() != 8 || !text.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let value = text.parse::<i64>().ok()?;
    let ymd = (value / 10_000, value / 100 % 100, value % 100);
    if ymd.0 == 0 || !(1..=12).contains(&ymd.1) || !(1..=31).contains(&ymd.2) {
        return None;
    }
    let day = days_from_civil(ymd.0, ymd.1, ymd.2);
    if civil_from_days(day) != ymd {
        return None;
    }
    let wait = (i64::from(first) - weekday_of(day)).rem_euclid(7);
    i32::try_from(day + wait).ok()
}

fn plain_session(hours: &str) -> Option<SessionShape> {
    if hours.is_empty() {
        return Some(SessionShape::Absent);
    }
    if hours.eq_ignore_ascii_case("24x7") {
        return Some(SessionShape::Continuous(None));
    }
    let (periods, days) = hours.split_once(':').unwrap_or((hours, "1234567"));
    if periods.is_empty() || days.is_empty() {
        return None;
    }
    if !days.bytes().all(|b| (b'1'..=b'7').contains(&b)) {
        return None;
    }
    let days = days.bytes().fold(0, |days, b| days | 1 << (b - b'1'));
    let (mut continuous, mut within_day, mut crosses) = (true, true, false);
    let (mut count, mut opens, mut closes) = (0, 0, 0);
    for period in periods.split(',') {
        let (start, end) = period.split_once('-')?;
        let (start, end) = (session_minute(start)?, session_minute(end)?);
        continuous &= start == 0 && end == 0;
        within_day &= start < end;
        // A period that ends at midnight ends on the date that it starts on.
        closes = if end == 0 { 24 * 60 } else { end };
        crosses = start >= closes;
        if count == 0 {
            opens = start;
        }
        count += 1;
    }
    let hours = TradingDay {
        open_minute: opens,
        close_minute: closes,
        days,
        week: None,
    };
    Some(if continuous {
        SessionShape::Continuous((days != 0b111_1111).then_some(hours))
    } else if !within_day {
        SessionShape::Overnight((count == 1 || !crosses).then_some(hours))
    } else if count == 1 {
        SessionShape::SinglePeriod(DaySession { hours })
    } else {
        SessionShape::SeveralPeriods(hours)
    })
}

/// The bucket of epoch day `day` in blocks of `weeks` Monday-based weeks
/// (after the date of the bar is read, `BarDates` in the interpreter).
pub fn week_bucket_of_day(day: i64, weeks: i64) -> i64 {
    const FIRST_MONDAY: i64 = 4;
    let weeks = weeks.max(1);
    // Euclidean division also handles pre-epoch days.
    let week = day.saturating_sub(FIRST_MONDAY).div_euclid(7);
    if weeks == 1 {
        return week;
    }
    let monday = week.saturating_mul(7).saturating_add(FIRST_MONDAY);
    // The interpreter reads the Monday's year from its epoch milliseconds,
    // which saturate first; so do these.
    let (year, ..) = civil_from_days(monday.saturating_mul(DAY_MS).div_euclid(DAY_MS));
    let jan1 = days_from_civil(year, 1, 1);
    let first_monday =
        jan1.saturating_add((7 - jan1.saturating_add(3).rem_euclid(7)).rem_euclid(7));
    let first_week = first_monday.saturating_sub(FIRST_MONDAY).div_euclid(7);
    first_week.saturating_add(
        week.saturating_sub(first_week)
            .div_euclid(weeks)
            .saturating_mul(weeks),
    )
}

/// The first day after this block of weeks. Blocks restart at the first
/// Monday of each year, so the last block can be shorter than `weeks`.
pub fn week_end(id: i64, weeks: i64) -> i64 {
    let start = id.saturating_mul(7).saturating_add(4);
    let end = start.saturating_add(weeks.saturating_mul(7));
    if weeks <= 1 {
        return end;
    }
    let jan = days_from_civil(civil_from_days(start).0 + 1, 1, 1);
    end.min(jan.saturating_add((4 - jan.rem_euclid(7)).rem_euclid(7)))
}

/// Where the bucket of `width_ms`, less than a day, that holds `open_ms` ends,
/// on a grid that starts at every local midnight. The last bucket of a day can
/// be short.
pub fn midnight_grid_end(zone: &TimeZone<'_>, open_ms: i64, width_ms: i64) -> i64 {
    let elapsed = local_ms(zone, open_ms).rem_euclid(DAY_MS);
    let width = width_ms.max(1);
    let remaining = width - elapsed.rem_euclid(width);
    open_ms.saturating_add(remaining.min(DAY_MS - elapsed))
}

/// The first day of the month `months` after the month containing `day`,
/// using days since 1970-01-01. A negative offset moves backwards.
pub fn month_start(day: i64, months: i64) -> i64 {
    let (year, month, _) = civil_from_days(day);
    let index = (month - 1).saturating_add(months);
    days_from_civil(
        year.saturating_add(index.div_euclid(12)),
        index.rem_euclid(12) + 1,
        1,
    )
}

/// `HHMM`, four ASCII digits, as minutes after midnight.
fn session_minute(text: &str) -> Option<u16> {
    let bytes = text.as_bytes();
    if bytes.len() != 4 || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let digit = |at: usize| u16::from(bytes[at] - b'0');
    let (hour, minute) = (digit(0) * 10 + digit(1), digit(2) * 10 + digit(3));
    if hour > 23 || minute > 59 {
        return None;
    }
    Some(hour * 60 + minute)
}

/// Days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant's
/// `days_from_civil`), saturating far outside any market's history.
pub fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 {
        year.saturating_sub(1)
    } else {
        year
    };
    let era = year.div_euclid(400);
    let year_of_era = year - era.saturating_mul(400);
    let month_index = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era.saturating_mul(146_097)
        .saturating_add(day_of_era)
        .saturating_sub(719_468)
}

/// The proleptic Gregorian `(year, month, day)` of `days` since 1970-01-01.
pub fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days.saturating_add(719_468);
    let era = z.div_euclid(146_097);
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era.saturating_add(era.saturating_mul(400));
    (
        if month <= 2 {
            year.saturating_add(1)
        } else {
            year
        },
        month,
        day,
    )
}

fn is_leap(year: i64) -> bool {
    year.rem_euclid(4) == 0 && (year.rem_euclid(100) != 0 || year.rem_euclid(400) == 0)
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Shift a declared week start to its nearest Monday.
fn weekday_to_monday(weekday: i64) -> i64 {
    (4 - weekday).rem_euclid(7) - 3
}

/// The weekday of `days` since 1970-01-01, 0 for Sunday.
fn weekday_of(days: i64) -> i64 {
    // 1970-01-01 was a Thursday.
    (days + 4).rem_euclid(7)
}

/// The active short designation recorded by a bundled IANA zone, including
/// the POSIX footer after its last transition. Fixed-offset spellings that
/// are absent from the database have no designation.
///
/// Read the designation only for formatting. This view uses the bundled
/// bytes exclusively and leaves the offset reader, its cached representation
/// and the zone-data-free artifact runtime unchanged.
#[cfg(feature = "bundled")]
pub fn bundled_abbreviation(name: &str, utc_seconds: i64) -> Option<&'static str> {
    let (_, bytes) = bundled_tzif(name)?;
    let (v1, after_v1) = Header::read(bytes)?;
    let (header, data) = Header::read(after_v1.get(v1.data_len(4, 8)?..)?)?;
    if header.leapcnt != 0 || header.typecnt == 0 {
        return None;
    }
    let (times, rest) = split(data, header.timecnt.checked_mul(8)?)?;
    let (indices, rest) = split(rest, header.timecnt)?;
    let (types, rest) = split(rest, header.typecnt.checked_mul(6)?)?;
    let (abbreviations, rest) = split(rest, header.charcnt)?;
    let (mut low, mut high) = (0, indices.len());
    while low < high {
        let mid = low + (high - low) / 2;
        let at = mid * 8;
        if be_i64(&times[at..at + 8]) <= utc_seconds {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    if low == indices.len() {
        let (_, rest) = split(rest, header.isstdcnt)?;
        let (_, rest) = split(rest, header.isutcnt)?;
        let footer = rest.strip_prefix(b"\n")?.strip_suffix(b"\n")?;
        if !footer.is_empty() {
            let rule = Posix::parse(footer)?;
            let mut cursor = Cursor {
                text: footer,
                at: 0,
            };
            let mut start = 0;
            cursor.name()?;
            if rule.offset_at(utc_seconds) != rule.standard {
                cursor.hms(24)?;
                start = cursor.at;
                cursor.name()?;
            }
            let text = core::str::from_utf8(footer.get(start..cursor.at)?).ok()?;
            return Some(text.trim_start_matches('<').trim_end_matches('>'));
        }
    }
    let kind = if low == 0 {
        0
    } else {
        usize::from(*indices.get(low - 1)?)
    };
    let start = usize::from(*types.get(kind * 6 + 5)?);
    let names = abbreviations.get(start..)?;
    let end = names.iter().position(|&b| b == 0)?;
    core::str::from_utf8(names.get(..end)?).ok()
}

#[cfg(test)]
mod tests;
