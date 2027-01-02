//! Pine date patterns. The caller resolves the offset at the requested
//! instant, so names, ordinals and weeks all follow the same local date.

use super::{civil_from_epoch_ms, days_from_civil, iso_week_of_year};
use std::fmt::Write;

const MONTHS: [&str; 12] = [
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
const WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

/// Even at an i64 millisecond endpoint, the year has at most nine
/// digits. Keep the original allowance for old patterns. Adjacent y/Y
/// runs can each expand to nine digits with no separator in between.
pub(crate) fn projected_bytes(pattern: &str) -> usize {
    let previous = pattern.len().saturating_mul(8).saturating_add(64);
    // A single z can produce GMT+05:30. The longest expanded display
    // name fits within four letters at this bound.
    if pattern.contains(['Y', 'z']) {
        previous.max(pattern.len().saturating_mul(9))
    } else {
        previous
    }
}

/// The run length is controlled by the script. Pad directly into the result
/// without passing arbitrary widths to Rust's formatting machinery.
fn number(out: &mut String, value: i64, width: usize) {
    let small = width.min(10);
    out.extend(std::iter::repeat_n('0', width - small));
    let _ = write!(out, "{value:0small$}");
}

fn era_year(year: i64) -> i64 {
    if year > 0 {
        year
    } else {
        1 - year
    }
}

fn name(out: &mut String, text: &str, width: usize) {
    // The English names above are ASCII and at least three letters long.
    out.push_str(if width < 4 { &text[..3] } else { text });
}

fn offset(out: &mut String, seconds: i64, iso_width: Option<usize>) {
    if iso_width.is_some() && seconds == 0 {
        out.push('Z');
        return;
    }
    out.push(if seconds < 0 { '-' } else { '+' });
    let total = seconds.unsigned_abs();
    let _ = write!(out, "{:02}", total / 3600);
    if iso_width != Some(1) {
        if iso_width == Some(3) {
            out.push(':');
        }
        let _ = write!(out, "{:02}", total % 3600 / 60);
    }
}

/// `TZif` supplies abbreviations. Use an English display name for the
/// combinations we recognize, retaining the abbreviation elsewhere.
/// The active offset distinguishes North American from Asian CST.
/// Some locations still share both the designation and the offset.
fn long_name<'a>(short: &'a str, seconds: i64, id: &str) -> &'a str {
    let is = |name: &str| id.eq_ignore_ascii_case(name);
    match (short, seconds) {
        ("UTC", 0) => "Coordinated Universal Time",
        ("GMT", 0) => "Greenwich Mean Time",
        ("EST", -18_000) => "Eastern Standard Time",
        ("EDT", -14_400) => "Eastern Daylight Time",
        ("CST", -21_600) => "Central Standard Time",
        ("CDT", -18_000) => "Central Daylight Time",
        ("MST", -25_200)
            if is("America/Hermosillo") || is("America/Mazatlan") || is("Mexico/BajaSur") =>
        {
            "Mexican Pacific Standard Time"
        }
        ("MST", -25_200) => "Mountain Standard Time",
        ("MDT", -21_600) => "Mountain Daylight Time",
        ("PST", -28_800) => "Pacific Standard Time",
        ("PDT", -25_200) => "Pacific Daylight Time",
        ("HST", -36_000) if !is("HST") => "Hawaii-Aleutian Standard Time",
        ("HDT", -32_400) => "Hawaii-Aleutian Daylight Time",
        ("AKST", -32_400) => "Alaska Standard Time",
        ("AKDT", -28_800) => "Alaska Daylight Time",
        ("AST", -14_400) => "Atlantic Standard Time",
        ("ADT", -10_800) => "Atlantic Daylight Time",
        ("NST", -12_600) => "Newfoundland Standard Time",
        ("NDT", -9_000) => "Newfoundland Daylight Time",
        ("CST", -18_000) => "Cuba Standard Time",
        ("CDT", -14_400) => "Cuba Daylight Time",
        ("WET", 0) if !is("WET") => "Western European Standard Time",
        ("WEST", 3600) => "Western European Summer Time",
        ("CET", 3600) => "Central European Standard Time",
        ("CEST", 7200) => "Central European Summer Time",
        ("EET", 7200) if !is("EET") && !is("Asia/Famagusta") => "Eastern European Standard Time",
        ("EEST", 10_800) if !is("Asia/Famagusta") => "Eastern European Summer Time",
        ("MSK", 10_800) if is("Europe/Kirov") => "Kirov Standard Time",
        ("MSK", 10_800) if is("Europe/Volgograd") => "Volgograd Standard Time",
        ("MSK", 10_800) if is("Europe/Moscow") || is("Europe/Simferopol") || is("W-SU") => {
            "Moscow Standard Time"
        }
        ("BST", 3600) => "British Summer Time",
        ("IST", 3600) => "Irish Standard Time",
        ("IST", 7200) => "Israel Standard Time",
        ("IDT", 10_800) => "Israel Daylight Time",
        ("IST", 19_800) => "India Standard Time",
        ("PKT", 18_000) => "Pakistan Standard Time",
        ("WAT", 3600) => "West Africa Standard Time",
        ("CAT", 7200) if !is("Africa/Windhoek") => "Central Africa Time",
        ("SAST", 7200) => "South Africa Standard Time",
        ("EAT", 10_800) => "East Africa Time",
        ("HKT", 28_800) => "Hong Kong Standard Time",
        ("PST", 28_800) => "Philippine Standard Time",
        ("KST", 32_400) => "Korean Standard Time",
        ("WIB", 25_200) => "Western Indonesia Time",
        ("WITA", 28_800) => "Central Indonesia Time",
        ("WIT", 32_400) => "Eastern Indonesia Time",
        ("CST", 28_800) if is("Asia/Taipei") || is("ROC") => "Taipei Standard Time",
        ("CST", 28_800) => "China Standard Time",
        ("JST", 32_400) => "Japan Standard Time",
        ("AWST", 28_800) => "Australian Western Standard Time",
        ("ACST", 34_200) => "Australian Central Standard Time",
        ("ACDT", 37_800) => "Australian Central Daylight Time",
        ("AEST", 36_000) => "Australian Eastern Standard Time",
        ("AEDT", 39_600) => "Australian Eastern Daylight Time",
        ("ChST", 36_000) => "Chamorro Standard Time",
        ("NZST", 43_200) => "New Zealand Standard Time",
        ("NZDT", 46_800) => "New Zealand Daylight Time",
        ("SST", -39_600) => "Samoa Standard Time",
        _ => short,
    }
}

/// A numeric `TZif` designation can still identify a named zone when
/// paired with its location. Keep the GMT offset for unrecognized dates,
/// fixed offsets and short patterns.
fn numeric_display_name(id: &str, designation: &str, seconds: i64) -> Option<&'static str> {
    let in_zone = |names: &[&str]| names.iter().any(|name| id.eq_ignore_ascii_case(name));
    Some(match (designation, seconds) {
        ("+03", 10_800)
            if in_zone(&[
                "Asia/Aden",
                "Asia/Baghdad",
                "Asia/Bahrain",
                "Asia/Kuwait",
                "Asia/Qatar",
                "Asia/Riyadh",
            ]) =>
        {
            "Arabian Standard Time"
        }
        ("+04", 14_400) if in_zone(&["Asia/Dubai", "Asia/Muscat"]) => "Gulf Standard Time",
        ("+0545", 20_700) if in_zone(&["Asia/Kathmandu", "Asia/Katmandu"]) => "Nepal Time",
        ("+06", 21_600) if in_zone(&["Asia/Dacca", "Asia/Dhaka"]) => "Bangladesh Standard Time",
        ("+07", 25_200)
            if in_zone(&[
                "Asia/Bangkok",
                "Asia/Ho_Chi_Minh",
                "Asia/Phnom_Penh",
                "Asia/Saigon",
                "Asia/Vientiane",
            ]) =>
        {
            "Indochina Time"
        }
        ("+08", 28_800) if in_zone(&["Asia/Brunei"]) => "Brunei Darussalam Time",
        ("+08", 28_800) if in_zone(&["Asia/Kuala_Lumpur"]) => "Malaysia Time",
        ("+08", 28_800) if in_zone(&["Asia/Singapore", "Singapore"]) => "Singapore Standard Time",
        ("+1030", 37_800) if in_zone(&["Australia/Lord_Howe", "Australia/LHI"]) => {
            "Lord Howe Standard Time"
        }
        ("+11", 39_600) if in_zone(&["Australia/Lord_Howe", "Australia/LHI"]) => {
            "Lord Howe Daylight Time"
        }
        ("+1245", 45_900) if in_zone(&["Pacific/Chatham", "NZ-CHAT"]) => "Chatham Standard Time",
        ("+1345", 49_500) if in_zone(&["Pacific/Chatham", "NZ-CHAT"]) => "Chatham Daylight Time",
        _ => return None,
    })
}

pub(crate) fn format_time_string(
    epoch_ms: i64,
    format: &str,
    zone: &pinewasm_tz::TimeZone<'_>,
    zone_id: &str,
) -> String {
    let tz_offset_seconds = super::offset_at_ms(zone, epoch_ms);
    let designation = std::cell::LazyCell::new(|| match zone {
        pinewasm_tz::TimeZone::Rules(_) => {
            pinewasm_tz::bundled_abbreviation(zone_id, epoch_ms.div_euclid(1000))
        }
        pinewasm_tz::TimeZone::Fixed(0) => {
            let id = zone_id.trim();
            // Explicit zero offsets such as UTC+0 display GMT. Named UTC
            // and GMT zones keep their own abbreviations, including aliases.
            let gmt = !id.eq_ignore_ascii_case("UTC")
                && (pinewasm_tz::parse_fixed(id).is_some()
                    || pinewasm_tz::bundled_abbreviation(id, epoch_ms.div_euclid(1000))
                        == Some("GMT"));
            Some(if gmt { "GMT" } else { "UTC" })
        }
        pinewasm_tz::TimeZone::Fixed(_) => None,
    });
    let abbreviation = std::cell::LazyCell::new(|| {
        designation.filter(|name| {
            !name.is_empty() && name.len() <= 9 && name.bytes().all(|b| b.is_ascii_alphabetic())
        })
    });
    // A script may supply a long ID and repeat zzzz many times.
    // Resolve the display name at most once per format call.
    let display_name = std::cell::LazyCell::new(|| {
        let id = zone_id.trim();
        match *abbreviation {
            Some(short) => Some(long_name(short, tz_offset_seconds, id)),
            None => numeric_display_name(id, (*designation)?, tz_offset_seconds),
        }
    });
    let (year, month, day, hour, minute, second, dow) =
        civil_from_epoch_ms(epoch_ms, tz_offset_seconds);
    // Gregorian weekdays repeat every 400 years. Mapping to a complete
    // cycle keeps the ISO Thursday representable at both i64 endpoints.
    let cycle = 2000 + year.rem_euclid(400);
    let week = std::cell::LazyCell::new(|| iso_week_of_year(cycle, month, day).unwrap_or(1));
    let mut out = String::with_capacity(format.len());
    let mut chars = format.chars().peekable();
    let mut literal = false;
    while let Some(c) = chars.next() {
        if c == '\'' {
            if chars.next_if_eq(&'\'').is_some() {
                out.push('\'');
            } else {
                // An unterminated span keeps the rest literal.
                literal = !literal;
            }
            continue;
        }
        if literal || !c.is_ascii_alphabetic() {
            out.push(c);
            continue;
        }
        let mut width = 1;
        while chars.next_if_eq(&c).is_some() {
            width += 1;
        }
        let value = match c {
            'G' => {
                out.push_str(if year <= 0 { "BC" } else { "AD" });
                continue;
            }
            'y' | 'Y' => {
                let y = if c == 'y' {
                    year
                } else {
                    match (month, *week) {
                        (1, 52 | 53) => year - 1,
                        (12, 1) => year + 1,
                        _ => year,
                    }
                };
                if width == 2 {
                    era_year(y) % 100
                } else {
                    era_year(y)
                }
            }
            'M' | 'L' if width >= 3 => {
                name(
                    &mut out,
                    MONTHS[usize::try_from(month - 1).expect("civil month")],
                    width,
                );
                continue;
            }
            'M' | 'L' => month,
            'd' => day,
            'D' => {
                let current = days_from_civil(cycle, month, day).expect("date within cycle");
                let first = days_from_civil(cycle, 1, 1).expect("year within cycle");
                current - first + 1
            }
            'E' => {
                name(
                    &mut out,
                    WEEKDAYS[usize::try_from(dow - 1).expect("civil weekday")],
                    width,
                );
                continue;
            }
            'u' => (dow + 5) % 7 + 1,
            'w' => *week,
            // Calendar rows start Sunday and include a partial first week.
            'W' => (day - 1 + (dow - day).rem_euclid(7)) / 7 + 1,
            'F' => (day - 1) / 7 + 1,
            'a' => {
                out.push_str(if hour < 12 { "AM" } else { "PM" });
                continue;
            }
            'H' => hour,
            'k' => {
                if hour == 0 {
                    24
                } else {
                    hour
                }
            }
            'h' => (hour + 11) % 12 + 1,
            'K' => hour % 12,
            'm' => minute,
            's' => second,
            'S' => epoch_ms.rem_euclid(1000),
            'z' => {
                let label = if width >= 4 {
                    *display_name
                } else {
                    *abbreviation
                };
                if let Some(text) = label {
                    out.push_str(text);
                } else if tz_offset_seconds == 0 {
                    out.push_str("GMT");
                } else {
                    out.push_str("GMT");
                    offset(&mut out, tz_offset_seconds, Some(3));
                }
                continue;
            }
            'Z' => {
                offset(&mut out, tz_offset_seconds, None);
                continue;
            }
            'X' if width <= 3 => {
                offset(&mut out, tz_offset_seconds, Some(width));
                continue;
            }
            // Unknown letters and malformed ISO zone widths stay literal.
            _ => {
                out.extend(std::iter::repeat_n(c, width));
                continue;
            }
        };
        number(&mut out, value, width);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_zones_follow_the_transition_and_keep_offsets_distinct() {
        let jan = 1_705_320_000_000;
        let jul = 1_721_044_800_000;
        // At 16:00 UTC Sydney skips from 01:59:59 AEST to 03:00:00 AEDT.
        for (ms, id, expected) in [
            (
                1_727_357_400_000_i64,
                "Australia/Sydney",
                "AEST Australian Eastern Standard Time +1000",
            ),
            (
                1_728_143_999_999,
                "Australia/Sydney",
                "AEST Australian Eastern Standard Time +1000",
            ),
            (
                1_728_144_000_000,
                "Australia/Sydney",
                "AEDT Australian Eastern Daylight Time +1100",
            ),
            (
                jan,
                "Australia/Adelaide",
                "ACDT Australian Central Daylight Time +1030",
            ),
            (
                jul,
                "Australia/Adelaide",
                "ACST Australian Central Standard Time +0930",
            ),
            (
                jul,
                "Australia/Perth",
                "AWST Australian Western Standard Time +0800",
            ),
            (
                jan,
                "Pacific/Auckland",
                "NZDT New Zealand Daylight Time +1300",
            ),
            (
                jul,
                "Pacific/Auckland",
                "NZST New Zealand Standard Time +1200",
            ),
            (jul, "Europe/Dublin", "IST Irish Standard Time +0100"),
            (jan, "Asia/Jerusalem", "IST Israel Standard Time +0200"),
            (jan, "Asia/Kolkata", "IST India Standard Time +0530"),
            (jan, "America/Havana", "CST Cuba Standard Time -0500"),
            (jan, "Asia/Manila", "PST Philippine Standard Time +0800"),
            (
                jan,
                "America/Los_Angeles",
                "PST Pacific Standard Time -0800",
            ),
            (jan, " Asia/Taipei ", "CST Taipei Standard Time +0800"),
            (jan, "Asia/Shanghai", "CST China Standard Time +0800"),
            (
                jan,
                "Europe/Helsinki",
                "EET Eastern European Standard Time +0200",
            ),
            (
                jul,
                "Europe/Helsinki",
                "EEST Eastern European Summer Time +0300",
            ),
            (0, "UTC+0", "GMT Greenwich Mean Time +0000"),
            (0, "GMT-00:00", "GMT Greenwich Mean Time +0000"),
            (0, "Etc/Greenwich", "GMT Greenwich Mean Time +0000"),
            (0, "UTC", "UTC Coordinated Universal Time +0000"),
            (0, "Etc/UTC", "UTC Coordinated Universal Time +0000"),
            (0, "UTC+10", "GMT+10:00 GMT+10:00 +1000"),
        ] {
            let zone = pinewasm_tz::resolve(id).unwrap();
            assert_eq!(
                format_time_string(ms, "z zzzz Z", &zone, id),
                expected,
                "{id} at {ms}"
            );
        }
    }

    #[test]
    fn numeric_designations_follow_the_location_and_active_offset() {
        let jan = 1_705_320_000_000;
        let jul = 1_721_044_800_000;
        let transition = 1_712_415_600_000;
        for (ms, id, expected) in [
            (
                jan,
                " asia/singapore ",
                "GMT+08:00 Singapore Standard Time +0800",
            ),
            (jul, "Singapore", "GMT+08:00 Singapore Standard Time +0800"),
            (jan, "Asia/Kuala_Lumpur", "GMT+08:00 Malaysia Time +0800"),
            (jan, "Asia/Brunei", "GMT+08:00 Brunei Darussalam Time +0800"),
            (jan, "UTC+8", "GMT+08:00 GMT+08:00 +0800"),
            (jan, "Etc/GMT-8", "GMT+08:00 GMT+08:00 +0800"),
            (0, "Asia/Singapore", "GMT+07:30 GMT+07:30 +0730"),
            (jul, "Asia/Kathmandu", "GMT+05:45 Nepal Time +0545"),
            (jan, "Asia/Katmandu", "GMT+05:45 Nepal Time +0545"),
            (jan, "Asia/Dubai", "GMT+04:00 Gulf Standard Time +0400"),
            (jul, "Asia/Riyadh", "GMT+03:00 Arabian Standard Time +0300"),
            (jul, "Asia/Bangkok", "GMT+07:00 Indochina Time +0700"),
            (
                jul,
                "Asia/Dhaka",
                "GMT+06:00 Bangladesh Standard Time +0600",
            ),
            (
                jan,
                "Pacific/Chatham",
                "GMT+13:45 Chatham Daylight Time +1345",
            ),
            (jul, "NZ-CHAT", "GMT+12:45 Chatham Standard Time +1245"),
            (
                transition - 1,
                "Australia/Lord_Howe",
                "GMT+11:00 Lord Howe Daylight Time +1100",
            ),
            (
                transition,
                "Australia/Lord_Howe",
                "GMT+10:30 Lord Howe Standard Time +1030",
            ),
        ] {
            let zone = pinewasm_tz::resolve(id).unwrap();
            assert_eq!(
                format_time_string(ms, "z zzzz Z", &zone, id),
                expected,
                "{id} at {ms}"
            );
        }
    }

    #[test]
    fn named_zone_expansions_fit_the_precharge() {
        // A long name has four or more z letters to pay for its bytes.
        let pattern = "zzzzY".repeat(128);
        for id in pinewasm_tz::bundled_names() {
            let zone = pinewasm_tz::resolve(id).unwrap();
            for ms in [1_705_320_000_000_i64, 1_721_044_800_000] {
                let label = format_time_string(ms, "zzzz", &zone, id);
                assert!(label.len() <= 36, "{id}: {label}");
            }
        }
        let zone = pinewasm_tz::resolve("Australia/Sydney").unwrap();
        assert!(
            format_time_string(i64::MAX, &pattern, &zone, "Australia/Sydney").len()
                <= projected_bytes(&pattern)
        );
    }

    #[test]
    fn projection_covers_endpoints_and_long_runs_without_width_panics() {
        for time in [i64::MIN, -1, 0, i64::MAX] {
            for pattern in [
                "yY".repeat(128),
                "zy".repeat(128),
                "DEMMMEEEEXXX".repeat(80),
                "S".repeat(70_000),
            ] {
                let result = format_time_string(
                    time,
                    &pattern,
                    &pinewasm_tz::TimeZone::Fixed(-18_000),
                    "UTC-5",
                );
                assert!(result.len() <= projected_bytes(&pattern));
                if pattern.starts_with('S') {
                    assert_eq!(result.len(), pattern.len());
                    assert!(result.ends_with(&time.rem_euclid(1000).to_string()));
                }
            }
        }
    }
}
