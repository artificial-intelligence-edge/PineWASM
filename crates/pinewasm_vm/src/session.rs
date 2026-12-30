//! Timeframe, timezone, trading-session, and civil-calendar helpers: pure
//! string parsing and date/time arithmetic with no `Vm` state.

/// The length of a timeframe string in seconds. Recognizes the second
/// (`"1S"`, `"30S"`), minute (bare `"1"`, `"5"`, `"60"`, `"240"`), and
/// daily/weekly/monthly (`"1D"`, `"3D"`, `"1W"`, `"1M"`) forms. An
/// empty trimmed string or an unrecognized trailing ASCII unit gives one day.
/// A malformed numeric part uses a multiplier of one under the selected unit
/// (one minute for the bare form). Valid multipliers are clamped below at one,
/// and duration products saturate at `i64::MAX`. `1M` has a nominal width
/// of 30 days. The end of a monthly chart bar follows the exchange calendar.
pub fn timeframe_in_seconds(tf: &str) -> i64 {
    timeframe_seconds_trimmed_bytes(tf.trim().as_bytes())
}

/// The length of a month in Pine's `timeframe.in_seconds`: the same for
/// every month count and calendar month, so `"3M"` is three of them.
pub const PINE_MONTH_SECONDS: i64 = 2_628_003;

/// What Pine's `timeframe.in_seconds` returns for `tf`: [`timeframe_in_seconds`],
/// except that a month is [`PINE_MONTH_SECONDS`]. Request comparisons
/// keep the 30-day month of [`timeframe_in_seconds`].
pub fn pine_timeframe_in_seconds(tf: &str) -> i64 {
    let bytes = tf.trim().as_bytes();
    match bytes.split_last() {
        Some((&last, numeral)) if last.eq_ignore_ascii_case(&b'M') => {
            pinewasm_hir::parse_i64_decimal_bytes(numeral)
                .unwrap_or(1)
                .max(1)
                .saturating_mul(PINE_MONTH_SECONDS)
        }
        _ => timeframe_seconds_trimmed_bytes(bytes),
    }
}

/// Decode the bytes after the native string caller has trimmed whitespace.
/// Only a trailing ASCII letter is a unit; all other bytes belong to the
/// decimal numeral. Numeric parse errors keep the existing multiplier of one.
#[expect(
    clippy::manual_range_contains,
    reason = "Keep byte bounds explicit in the timeframe decoder"
)]
pub(crate) fn timeframe_seconds_trimmed_bytes(bytes: &[u8]) -> i64 {
    if bytes.is_empty() {
        return 86_400;
    }
    let last_index = bytes.len() - 1;
    let last = bytes[last_index];
    let upper = last >= b'A' && last <= b'Z';
    let lower = last >= b'a' && last <= b'z';
    let (num_part, unit) = if upper || lower {
        let uppercase = if lower { last - 32 } else { last };
        (&bytes[..last_index], Some(char::from(uppercase)))
    } else {
        (bytes, None)
    };
    let mult = pinewasm_hir::parse_i64_decimal_bytes(num_part).unwrap_or(1);
    nominal_timeframe_seconds(mult, unit)
}

/// Nominal duration after the timeframe parser has selected its multiplier and
/// optional uppercase unit. Parsing and its defaults remain in the caller.
/// The clamp is applied first, then the saturating products, in a fixed order.
pub(crate) fn nominal_timeframe_seconds(mult: i64, unit: Option<char>) -> i64 {
    let mult = mult.max(1);
    match unit {
        // Bare number = minutes.
        None => mult.saturating_mul(60),
        Some(unit) => {
            // Equality branches keep the parser's cases without a char switch,
            // which the Aeneas-extractable subset does not translate.
            if unit == 'S' {
                mult
            } else if unit == 'D' {
                mult.saturating_mul(86_400)
            } else if unit == 'W' {
                mult.saturating_mul(7).saturating_mul(86_400)
            } else if unit == 'M' {
                mult.saturating_mul(30).saturating_mul(86_400)
            } else {
                // Unrecognized unit: one day.
                86_400
            }
        }
    }
}

#[cfg(test)]
mod nominal_timeframe_tests {
    use super::{
        nominal_timeframe_seconds, pine_timeframe_in_seconds, timeframe_in_seconds,
        PINE_MONTH_SECONDS,
    };

    /// Pine's length differs from the nominal one only for months.
    #[test]
    fn pine_length_differs_only_for_months() {
        let units = ["", "S", "s", "D", "d", "W", "w", "M", "m", "H", "x"];
        let counts = [
            "",
            "0",
            "1",
            "2",
            "7",
            "-3",
            "12",
            "+5",
            "x",
            "9223372036854775807",
        ];
        for unit in units {
            for count in counts {
                for pad in ["", " "] {
                    let timeframe = format!("{pad}{count}{unit}{pad}");
                    let pine = pine_timeframe_in_seconds(&timeframe);
                    if unit.eq_ignore_ascii_case("m") {
                        let months = pinewasm_hir::parse_i64_decimal_bytes(count.as_bytes())
                            .unwrap_or(1)
                            .max(1);
                        assert_eq!(
                            pine,
                            months.saturating_mul(PINE_MONTH_SECONDS),
                            "{timeframe:?}"
                        );
                    } else {
                        assert_eq!(pine, timeframe_in_seconds(&timeframe), "{timeframe:?}");
                    }
                }
            }
        }
    }

    // Test copy of the parsing and multiplier logic, used as a test expectation.
    fn reference_timeframe_in_seconds(tf: &str) -> i64 {
        let tf = tf.trim();
        if tf.is_empty() {
            return 86_400;
        }
        let (num_part, unit) = match tf.chars().last() {
            Some(c) if c.is_ascii_alphabetic() => {
                (&tf[..tf.len() - 1], Some(c.to_ascii_uppercase()))
            }
            _ => (tf, None),
        };
        let mult: i64 = num_part.parse().unwrap_or(1).max(1);
        match unit {
            None => mult.saturating_mul(60),
            Some('S') => mult,
            Some('D') => mult.saturating_mul(86_400),
            Some('W') => mult.saturating_mul(7).saturating_mul(86_400),
            Some('M') => mult.saturating_mul(30).saturating_mul(86_400),
            Some(_) => 86_400,
        }
    }

    // The wide-integer test model avoids reproducing saturating products.
    fn nominal_oracle(mult: i64, unit: Option<char>) -> i64 {
        let factor = match unit {
            None => 60_i128,
            Some('S') => 1,
            Some('D') => 86_400,
            Some('W') => 604_800,
            Some('M') => 2_592_000,
            Some(_) => return 86_400,
        };
        i64::try_from((i128::from(mult.max(1)) * factor).min(i128::from(i64::MAX)))
            .expect("positive product is capped at i64::MAX")
    }

    #[test]
    fn all_unicode_units_and_none_match_wide_oracle() {
        let multipliers = [i64::MIN, -1, 0, 1, 2, 31, i64::MAX / 60, i64::MAX];
        for mult in multipliers {
            assert_eq!(
                nominal_timeframe_seconds(mult, None),
                nominal_oracle(mult, None)
            );
        }
        let mut units = 0;
        for codepoint in 0..=0x10_FFFF {
            if let Some(unit) = char::from_u32(codepoint) {
                units += 1;
                for mult in multipliers {
                    assert_eq!(
                        nominal_timeframe_seconds(mult, Some(unit)),
                        nominal_oracle(mult, Some(unit)),
                        "mult={mult}, unit={unit:?}"
                    );
                }
            }
        }
        assert_eq!(units, 1_112_064);
    }

    #[test]
    fn clamp_scale_and_every_saturation_boundary() {
        let mut multipliers = vec![i64::MIN, -100, -1, 0, 1, 2, i64::MAX];
        for factor in [7, 30, 60, 86_400, 604_800, 2_592_000] {
            let boundary = i64::MAX / factor;
            multipliers.extend([boundary - 1, boundary, boundary + 1]);
        }
        for mult in multipliers {
            for unit in [None, Some('S'), Some('D'), Some('W'), Some('M'), Some('X')] {
                let actual = nominal_timeframe_seconds(mult, unit);
                assert_eq!(actual, nominal_oracle(mult, unit), "{mult}, {unit:?}");
                assert!(actual > 0);
            }
        }
    }

    #[test]
    fn parser_defaults_remain_exact() {
        for (text, expected) in [
            ("", 86_400),
            (" \t\r\n", 86_400),
            ("\u{2003}", 86_400),
            ("+", 60),
            ("-", 60),
            ("é", 60),
            ("💡", 60),
            ("0", 60),
            ("-9", 60),
            ("S", 1),
            ("D", 86_400),
            ("1m", 2_592_000),
            ("+2D", 172_800),
            ("1.5", 60),
            ("1X", 86_400),
            ("9223372036854775808S", 1),
            ("9223372036854775807D", i64::MAX),
            ("-9223372036854775808W", 604_800),
        ] {
            assert_eq!(timeframe_in_seconds(text), expected, "{text:?}");
            assert_eq!(
                timeframe_in_seconds(text),
                reference_timeframe_in_seconds(text)
            );
        }
    }

    #[test]
    fn parser_matches_frozen_body_on_unit_number_and_whitespace_grid() {
        let numbers = [
            "",
            "0",
            "1",
            "2",
            "-1",
            "+1",
            "0008",
            "1.5",
            "--1",
            "1_000",
            "é",
            "9223372036854775807",
            "9223372036854775808",
            "-9223372036854775808",
        ];
        let whitespace = ["", " ", "\t", "\r\n", "\u{2003}"];
        let mut cases = 0;
        for number in numbers {
            for codepoint in 0..=127 {
                let unit = char::from_u32(codepoint).expect("ASCII is a scalar value");
                for space in whitespace {
                    let text = format!("{space}{number}{unit}{space}");
                    assert_eq!(
                        timeframe_in_seconds(&text),
                        reference_timeframe_in_seconds(&text),
                        "{text:?}"
                    );
                    cases += 1;
                }
            }
        }
        assert_eq!(cases, 8_960);
    }

    #[test]
    fn parser_matches_frozen_body_on_generated_malformed_inputs() {
        let alphabet = [
            '0', '1', '9', '+', '-', '.', '_', 'S', 'd', 'w', 'M', 'X', ' ', '\t', 'é', '💡',
        ];
        let mut state = 0xD1CE_BA5E_F00D_1234_u64;
        for _ in 0..4096 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            let len = usize::try_from(state % 25).expect("length is below 25");
            let mut text = String::new();
            for _ in 0..len {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1);
                let index = usize::try_from(state % 16).expect("alphabet index is below 16");
                text.push(alphabet[index]);
            }
            assert_eq!(
                timeframe_in_seconds(&text),
                reference_timeframe_in_seconds(&text),
                "{text:?}"
            );
        }
    }
}

#[cfg(test)]
mod timeframe_bytes_tests {
    use super::{timeframe_in_seconds, timeframe_seconds_trimmed_bytes};

    fn reference_timeframe_in_seconds(tf: &str) -> i64 {
        let tf = tf.trim();
        if tf.is_empty() {
            return 86_400;
        }
        let (num_part, unit) = match tf.chars().last() {
            Some(c) if c.is_ascii_alphabetic() => {
                (&tf[..tf.len() - 1], Some(c.to_ascii_uppercase()))
            }
            _ => (tf, None),
        };
        let mult: i64 = num_part.parse().unwrap_or(1).max(1);
        match unit {
            None => mult.saturating_mul(60),
            Some('S') => mult,
            Some('D') => mult.saturating_mul(86_400),
            Some('W') => mult.saturating_mul(7).saturating_mul(86_400),
            Some('M') => mult.saturating_mul(30).saturating_mul(86_400),
            Some(_) => 86_400,
        }
    }

    fn assert_frozen(text: &str) {
        let actual = timeframe_in_seconds(text);
        assert_eq!(actual, reference_timeframe_in_seconds(text), "{text:?}");
        assert!(actual > 0, "{text:?}");
    }

    #[test]
    fn shared_decimal_wrapper_matches_std_on_short_and_long_inputs() {
        fn assert_parse(text: &str) {
            assert_eq!(
                pinewasm_hir::parse_i64_decimal_bytes(text.as_bytes()),
                text.parse::<i64>().ok(),
                "{text:?}"
            );
        }
        fn visit(text: &mut String, remaining: usize, count: &mut usize) {
            assert_parse(text);
            *count += 1;
            if remaining > 0 {
                for ch in ['+', '-', '0', '1', '9', 'x', ' ', '\n'] {
                    text.push(ch);
                    visit(text, remaining - 1, count);
                    text.pop();
                }
            }
        }
        let mut count = 0;
        visit(&mut String::new(), 4, &mut count);
        assert_eq!(count, 4681);
        for value in [i64::MIN, i64::MIN + 1, -1, 0, 1, i64::MAX - 1, i64::MAX] {
            for prefix in ["", "+", "-", "000000000000000000000000000000000000"] {
                for suffix in ["", "x", "0", "9", "\0", "é"] {
                    assert_parse(&format!("{prefix}{value}{suffix}"));
                }
            }
        }
        for sign in ["", "+", "-"] {
            for digit in ["0", "9"] {
                for length in [256, 4096, 100_000] {
                    assert_parse(&format!("{sign}{}", digit.repeat(length)));
                }
            }
        }
        for bytes in [&[0xFF][..], &[0xC0, 0xAF], &[0, b'1'], &[b'1', 0x80]] {
            assert_eq!(pinewasm_hir::parse_i64_decimal_bytes(bytes), None);
        }
    }

    #[test]
    fn every_terminal_byte_has_defined_exact_default_and_unit_behavior() {
        fn oracle(bytes: &[u8]) -> i64 {
            let Some((&last, prefix)) = bytes.split_last() else {
                return 86_400;
            };
            let (number, unit) = if last.is_ascii_alphabetic() {
                (prefix, Some(last.to_ascii_uppercase()))
            } else {
                (bytes, None)
            };
            let mult = std::str::from_utf8(number)
                .ok()
                .and_then(|text| text.parse::<i64>().ok())
                .unwrap_or(1)
                .max(1);
            let factor = match unit {
                None => 60_i128,
                Some(b'S') => 1,
                Some(b'D') => 86_400,
                Some(b'W') => 604_800,
                Some(b'M') => 2_592_000,
                Some(_) => return 86_400,
            };
            i64::try_from((i128::from(mult) * factor).min(i128::from(i64::MAX)))
                .expect("positive duration is capped at i64::MAX")
        }
        assert_eq!(timeframe_seconds_trimmed_bytes(b""), oracle(b""));
        for stem in [
            "",
            "+",
            "-",
            "0",
            "1",
            "-1",
            "1.5",
            "é",
            "9223372036854775807",
            "9223372036854775808",
        ] {
            for last in 0..=u8::MAX {
                let mut bytes = stem.as_bytes().to_vec();
                bytes.push(last);
                assert_eq!(
                    timeframe_seconds_trimmed_bytes(&bytes),
                    oracle(&bytes),
                    "{bytes:?}"
                );
            }
        }
        // This helper receives already-trimmed bytes, so raw whitespace is
        // intentionally distinct from the native String wrapper.
        assert_eq!(timeframe_seconds_trimmed_bytes(b" "), 60);
        assert_eq!(timeframe_in_seconds(" "), 86_400);
        assert_eq!(timeframe_seconds_trimmed_bytes(b" 2D "), 60);
        assert_eq!(timeframe_in_seconds(" 2D "), 172_800);
    }

    #[test]
    fn unicode_whitespace_and_multibyte_prefixes_preserve_native_trim() {
        let spaces = [
            "",
            " ",
            "\t\r\n",
            "\u{000B}\u{000C}",
            "\u{0085}",
            "\u{00A0}",
            "\u{1680}",
            "\u{2000}",
            "\u{2003}",
            "\u{200A}",
            "\u{2028}",
            "\u{2029}",
            "\u{202F}",
            "\u{205F}",
            "\u{3000}",
        ];
        for before in spaces {
            for after in spaces {
                for middle in [
                    "",
                    "2",
                    "+2d",
                    "-2W",
                    "S",
                    "1X",
                    "éS",
                    "💡m",
                    "١D",
                    "１M",
                    "\0D",
                    "\u{200B}1D",
                ] {
                    assert_frozen(&format!("{before}{middle}{after}"));
                }
            }
        }
    }

    #[test]
    fn signed_boundaries_long_numerals_and_saturation_preserve_full_parser() {
        let mut numbers = vec![
            String::new(),
            "+".to_owned(),
            "-".to_owned(),
            "++1".to_owned(),
            "--1".to_owned(),
            "1.5".to_owned(),
            "1_000".to_owned(),
            "9223372036854775808".to_owned(),
            "-9223372036854775809".to_owned(),
        ];
        for value in [i64::MIN, i64::MIN + 1, -1, 0, 1, i64::MAX - 1, i64::MAX] {
            numbers.push(value.to_string());
        }
        for factor in [7, 30, 60, 86_400, 604_800, 2_592_000] {
            let boundary = i64::MAX / factor;
            for value in [boundary - 1, boundary, boundary + 1] {
                numbers.push(value.to_string());
            }
        }
        for sign in ["", "+", "-"] {
            for length in [256, 4096, 100_000] {
                numbers.push(format!("{sign}{}", "0".repeat(length)));
                numbers.push(format!("{sign}{}", "9".repeat(length)));
            }
        }
        for number in numbers {
            for suffix in ["", "S", "s", "D", "d", "W", "w", "M", "m", "X", "é", "💡"] {
                assert_frozen(&format!("{number}{suffix}"));
            }
        }
        for (text, expected) in [
            ("", 86_400),
            ("+", 60),
            ("0", 60),
            ("-1S", 1),
            ("1m", 2_592_000),
            ("1X", 86_400),
            ("9223372036854775808S", 1),
        ] {
            assert_eq!(timeframe_in_seconds(text), expected, "{text:?}");
        }
    }
}

/// A timeframe's unit class, used by the `timeframe.is*` predicates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TfClass {
    Seconds,
    Minutes,
    Daily,
    Weekly,
    Monthly,
}

/// Split a timeframe string into its trailing unit letter (uppercased) and
/// the leading numeric part. A bare number is minutes (no unit letter). An
/// empty/malformed string is treated as `"1D"` (daily), matching
/// [`timeframe_in_seconds`].
pub(crate) fn timeframe_parts(tf: &str) -> (i64, Option<char>) {
    let tf = tf.trim();
    if tf.is_empty() {
        return (1, Some('D'));
    }
    let (num_part, unit) = match tf.chars().last() {
        Some(c) if c.is_ascii_alphabetic() => (&tf[..tf.len() - 1], Some(c.to_ascii_uppercase())),
        _ => (tf, None),
    };
    let mult = num_part.parse().unwrap_or(1).max(1);
    (mult, unit)
}

/// The unit class of a parsed timeframe's trailing unit letter
/// ([`timeframe_parts`]; drives `timeframe.isdaily`, etc.): a bare number is
/// minutes, and an unrecognized letter falls back to daily (matching
/// [`timeframe_in_seconds`]). Extracted with the `timeframe.*` read kernel
/// (`vm_ops::timeframe_series_value`), which also yields the multiplier
/// (`timeframe.multiplier`: 5 for `"5"`, 30 for `"30S"`, 1 for `"1D"`).
#[inline(always)]
pub(crate) fn tf_class_of_unit(unit: Option<char>) -> TfClass {
    // An `if` chain on `==` rather than a `match` on the letter: Aeneas does
    // not translate a switch on a `char`.
    match unit {
        None => TfClass::Minutes,
        Some(c) => {
            if c == 'S' {
                TfClass::Seconds
            } else if c == 'W' {
                TfClass::Weekly
            } else if c == 'M' {
                TfClass::Monthly
            } else {
                // `D`, and the fallback for an unrecognized letter.
                TfClass::Daily
            }
        }
    }
}

/// What Pine's `timeframe.from_seconds` gives for `seconds`: the shortest
/// timeframe a chart can use that is at least that long.
///
/// - Up to 30 seconds: 1, 5, 10, 15 or 30 seconds (`"5S"`).
/// - Longer, and under a day: whole minutes (`"1"` for 31 seconds, up to
///   `"1440"`).
/// - A day or longer: a whole number of months of [`PINE_MONTH_SECONDS`] as
///   `"<n>M"`, a whole number of weeks as `"<n>W"`, any other length as whole
///   days (`"1D"`, `"8D"`), and 365 days or more as `"12M"`. So a length
///   from `timeframe.in_seconds` of a month count comes back as that count.
/// - Zero and negative lengths give `"1S"`.
///
/// Requests name their timeframes with [`timeframe_from_seconds`] instead,
/// which keeps the exact length.
pub fn pine_timeframe_from_seconds(seconds: i64) -> String {
    const DAY: i64 = 86_400;
    const WEEK: i64 = 7 * DAY;
    // Zero and negative lengths fall to the first step, one second.
    if seconds <= 30 {
        let step = [1, 5, 10, 15, 30]
            .into_iter()
            .find(|&step| seconds <= step)
            .unwrap_or(30);
        return format!("{step}S");
    }
    if seconds < DAY {
        return ((seconds + 59) / 60).to_string();
    }
    if seconds >= 365 * DAY {
        return "12M".to_owned();
    }
    // Under 365 days, so at most 11 months and 52 weeks.
    if seconds % PINE_MONTH_SECONDS == 0 {
        return format!("{}M", seconds / PINE_MONTH_SECONDS);
    }
    if seconds % WEEK == 0 {
        return format!("{}W", seconds / WEEK);
    }
    format!("{}D", (seconds + DAY - 1) / DAY)
}

/// Format a length in seconds back into a canonical timeframe string that
/// keeps the exact length. Chooses the largest exact unit: whole days →
/// `"<n>D"`, whole minutes → `"<n>"` (bare minutes), else `"<n>S"`. A
/// non-positive input yields `"1S"` (the smallest representable timeframe).
pub fn timeframe_from_seconds(seconds: i64) -> String {
    if seconds <= 0 {
        return "1S".to_string();
    }
    if seconds % 86_400 == 0 {
        return format!("{}D", seconds / 86_400);
    }
    if seconds % 60 == 0 {
        return format!("{}", seconds / 60);
    }
    format!("{seconds}S")
}

/// The time zone `name` denotes: a fixed offset in a form
/// [`timezone_offset_seconds`] reads, or an IANA zone of the pinned release
/// [`pinewasm_tz::TZDATA_VERSION`] (`"America/New_York"`), whose offset
/// follows every daylight-saving change. `None` for any other name, an empty
/// one included: there is no fallback to UTC.
///
/// Recent names are cached, because a script reads the exchange timezone,
/// and any it names, on every bar.
pub fn resolve_timezone(name: &str) -> Option<pinewasm_tz::TimeZone<'static>> {
    const CAPACITY: usize = 8;
    // A poisoned lock only means another thread panicked mid-update; the
    // cache holds plain values, so keep using it.
    let mut recent = RECENT_TIMEZONES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((_, zone)) = recent.iter().find(|(cached, _)| cached == name) {
        return *zone;
    }
    let zone = pinewasm_tz::resolve(name);
    if recent.len() == CAPACITY {
        recent.remove(0);
    }
    recent.push((name.to_string(), zone));
    zone
}

/// A timezone name and what [`resolve_timezone`] resolved it to.
type ResolvedTimezone = (String, Option<pinewasm_tz::TimeZone<'static>>);

/// The names [`resolve_timezone`] resolved most recently, oldest first.
static RECENT_TIMEZONES: std::sync::Mutex<Vec<ResolvedTimezone>> =
    std::sync::Mutex::new(Vec::new());

/// The offset of `zone` in seconds east of UTC at the epoch-millisecond
/// instant `time`.
pub(crate) fn offset_at_ms(zone: &pinewasm_tz::TimeZone<'_>, time: i64) -> i64 {
    i64::from(zone.offset_at(time.div_euclid(1000)))
}

/// Whether an epoch-millisecond wall-clock reading is far enough inside the
/// i64 range that any offset (under a day) converts it without overflow.
pub(crate) fn local_ms_in_range(local: i64) -> bool {
    const MARGIN: i64 = 2 * 86_400_000;
    local > i64::MIN + MARGIN && local < i64::MAX - MARGIN
}

/// The epoch-millisecond instant of `local`, an epoch-millisecond reading of
/// `zone`'s wall clock, by [`pinewasm_tz::TimeZone::utc_from_local`]'s rules
/// for readings that occur twice or never.
pub(crate) fn utc_from_local_ms(zone: &pinewasm_tz::TimeZone<'_>, local: i64) -> i64 {
    let seconds = zone.utc_from_local(local.div_euclid(1000));
    seconds
        .saturating_mul(1000)
        .saturating_add(local.rem_euclid(1000))
}

/// Parse a fixed-offset timezone string to an offset in **seconds** east of
/// UTC. Recognizes `"UTC"`/`"GMT"` (0), and the `UTC±HH[:MM]` / `GMT±HH[MM]`
/// forms (`"UTC-5"`, `"UTC+05:30"`, `"GMT+0530"`). Full IANA names (e.g.
/// `"America/New_York"`) are NOT resolved — pulling in a tz database is a
/// deliberate non-dependency, so such strings return `0` (UTC) as a known
/// limitation.
pub fn timezone_offset_seconds(tz: &str) -> i64 {
    let tz = tz.trim();
    if tz.is_empty() {
        return 0;
    }
    // Strip a leading "UTC"/"GMT" prefix; what remains is the signed offset.
    let rest = tz
        .strip_prefix("UTC")
        .or_else(|| tz.strip_prefix("GMT"))
        .unwrap_or(tz);
    if rest.is_empty() {
        return 0; // bare "UTC"/"GMT"
    }
    let (negative, digits) = match rest.as_bytes()[0] {
        b'+' => (false, &rest[1..]),
        b'-' => (true, &rest[1..]),
        // Anything else (an IANA name like "America/New_York") is unsupported.
        _ => return 0,
    };
    // Accept "H", "HH", "HH:MM", or "HHMM". Lengths are byte lengths, and
    // the "HHMM" split is guarded by a char-boundary check: `digits` comes
    // from a user-script string, and byte-slicing a multi-byte string at 2
    // would panic (a wasm trap in the browser). Non-ASCII content fails the
    // i64 parses and lands on the unsupported-timezone fallback either way.
    let (hh, mm) = match digits.split_once(':') {
        Some((h, m)) => (h.parse::<i64>().ok(), m.parse::<i64>().ok()),
        None => match digits.len() {
            1 | 2 => (digits.parse::<i64>().ok(), Some(0)),
            4 if digits.is_char_boundary(2) => (
                digits[..2].parse::<i64>().ok(),
                digits[2..].parse::<i64>().ok(),
            ),
            _ => (None, None),
        },
    };
    fixed_offset_seconds(negative, hh, mm)
}

/// The last step of [`timezone_offset_seconds`]: the signed offset of parsed
/// `HH`/`MM` fields, or `0` (UTC) when either is missing or out of range
/// (`HH` in `0..=14`, `MM` in `0..=59`). Every result is within ±14h59m
/// (±53,940 s).
// Aeneas has no model of `RangeInclusive::contains`; the explicit comparisons
// are the same test.
#[allow(clippy::manual_range_contains)]
pub(crate) fn fixed_offset_seconds(negative: bool, hh: Option<i64>, mm: Option<i64>) -> i64 {
    let (h, m) = match (hh, mm) {
        (Some(h), Some(m)) => (h, m),
        _ => return 0,
    };
    if h < 0 || h > 14 || m < 0 || m > 59 {
        return 0;
    }
    let magnitude = h * 3600 + m * 60;
    if negative {
        -magnitude
    } else {
        magnitude
    }
}

/// The `weekofyear(time, timezone)` builtin (function and `weekofyear`
/// variable forms) after the timezone is resolved to `tz_offset_seconds`: the
/// ISO 8601 week (1..=53) of the local civil date of `time`, or `None` (the
/// VM's `na`) when the date's ISO Thursday leaves the i64 epoch-ms range.
pub(crate) fn week_of_year_at(time: i64, tz_offset_seconds: i64) -> Option<i64> {
    let (year, month, day, _, _, _, _) = civil_from_epoch_ms(time, tz_offset_seconds);
    iso_week_of_year(year, month, day)
}

/// The `timestamp(...)` builtin after its six `int` fields (`year, month,
/// day, hour, minute, second`) are read: the epoch-ms time in the fixed-offset
/// timezone `tz_offset_seconds`, or `None` (the VM's `na`) when an
/// intermediate of the calendar arithmetic leaves i64. `fields` has length 6
/// (the caller passes a `[i64; 6]`; a slice because Aeneas does not translate
/// constant indexing into a borrowed array).
pub(crate) fn timestamp_at(fields: &[i64], tz_offset_seconds: i64) -> Option<i64> {
    epoch_ms_from_civil(
        fields[0],
        fields[1],
        fields[2],
        fields[3],
        fields[4],
        fields[5],
        tz_offset_seconds,
    )
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct TimeSessionPeriod {
    start_minute: i64,
    end_minute: i64,
}

#[derive(Debug, Clone)]
pub(crate) struct TimeSession {
    periods: Vec<TimeSessionPeriod>,
    days: [bool; 8],
}

/// The shape of a feed's declared session (`syminfo.session_hours`), or
/// `None` when it is not a session specification: the shared
/// [`pinewasm_tz::session_shape`], which emitted artifacts run too.
pub(crate) fn session_shape(hours: &str) -> Option<pinewasm_tz::SessionShape> {
    pinewasm_tz::session_shape(hours)
}

impl TimeSession {
    pub(crate) fn parse(input: &str) -> Option<Self> {
        let input = input.trim();
        if input.eq_ignore_ascii_case("24x7") {
            return Some(Self::full_week());
        }
        let (periods_src, days_src) = input.split_once(':').unwrap_or((input, "1234567"));
        if periods_src.is_empty() || days_src.is_empty() {
            return None;
        }
        let mut days = [false; 8];
        for ch in days_src.chars() {
            let d = ch.to_digit(10)?;
            if !(1..=7).contains(&d) {
                return None;
            }
            days[d as usize] = true;
        }
        if !days.iter().any(|d| *d) {
            return None;
        }
        let mut periods = Vec::new();
        for part in periods_src.split(',') {
            let (start, end) = part.split_once('-')?;
            periods.push(TimeSessionPeriod {
                start_minute: parse_session_hhmm(start)?,
                end_minute: parse_session_hhmm(end)?,
            });
        }
        if periods.is_empty() {
            return None;
        }
        Some(Self { periods, days })
    }

    fn full_week() -> Self {
        let mut days = [false; 8];
        days[1..].fill(true);
        Self {
            periods: vec![TimeSessionPeriod {
                start_minute: 0,
                end_minute: 0,
            }],
            days,
        }
    }

    pub(crate) fn is_full_week(&self) -> bool {
        self.periods.len() == 1
            && self.periods[0].start_minute == 0
            && self.periods[0].end_minute == 0
            && self.days[1..].iter().all(|d| *d)
    }

    pub(crate) fn close_for_open(&self, open_ms: i64, tz_offset_seconds: i64) -> Option<i64> {
        const SECONDS_PER_DAY: i64 = 86_400;
        let local_seconds = open_ms.div_euclid(1000).saturating_add(tz_offset_seconds);
        let local_day = local_seconds.div_euclid(SECONDS_PER_DAY);
        let seconds_of_day = local_seconds.rem_euclid(SECONDS_PER_DAY);
        let minute_of_day = seconds_of_day / 60;

        for period in &self.periods {
            if let Some(close_local_ms) =
                self.period_close_local_ms(*period, local_day, minute_of_day)
            {
                return Some(close_local_ms.saturating_sub(tz_offset_seconds.saturating_mul(1000)));
            }
        }
        None
    }

    fn period_close_local_ms(
        &self,
        period: TimeSessionPeriod,
        local_day: i64,
        minute_of_day: i64,
    ) -> Option<i64> {
        let current_day = pine_dayofweek_from_days(local_day) as usize;
        let next_day = if current_day == 7 { 1 } else { current_day + 1 };
        let start = period.start_minute;
        let end = period.end_minute;
        let close_local_minute = match start.cmp(&end) {
            std::cmp::Ordering::Less => {
                if minute_of_day >= start && minute_of_day < end && self.days[current_day] {
                    local_day.saturating_mul(1440).saturating_add(end)
                } else {
                    return None;
                }
            }
            std::cmp::Ordering::Greater => {
                if minute_of_day >= start {
                    if self.days[next_day] {
                        local_day
                            .saturating_add(1)
                            .saturating_mul(1440)
                            .saturating_add(end)
                    } else {
                        return None;
                    }
                } else if minute_of_day < end {
                    if self.days[current_day] {
                        local_day.saturating_mul(1440).saturating_add(end)
                    } else {
                        return None;
                    }
                } else {
                    return None;
                }
            }
            std::cmp::Ordering::Equal => {
                if start == 0 {
                    if self.days[current_day] {
                        local_day.saturating_add(1).saturating_mul(1440)
                    } else {
                        return None;
                    }
                } else if minute_of_day >= start {
                    if self.days[next_day] {
                        local_day
                            .saturating_add(1)
                            .saturating_mul(1440)
                            .saturating_add(end)
                    } else {
                        return None;
                    }
                } else if self.days[current_day] {
                    local_day.saturating_mul(1440).saturating_add(end)
                } else {
                    return None;
                }
            }
        };
        Some(close_local_minute.saturating_mul(60_000))
    }
}

pub(crate) fn parse_session_hhmm(input: &str) -> Option<i64> {
    if input.len() != 4 || !input.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let hour = input[..2].parse::<i64>().ok()?;
    let minute = input[2..].parse::<i64>().ok()?;
    if !(0..=23).contains(&hour) || !(0..=59).contains(&minute) {
        return None;
    }
    Some(hour * 60 + minute)
}

pub(crate) fn pine_dayofweek_from_days(days: i64) -> i64 {
    let dow0 = (days.rem_euclid(7) + 4) % 7;
    dow0 + 1
}

/// Civil (calendar) breakdown of an epoch-millisecond timestamp shifted into a
/// fixed-offset timezone. Uses the standard `civil_from_days` algorithm
/// (proleptic Gregorian, valid for all years). Fields, in order:
/// `(year, month 1..=12, day 1..=31, hour 0..=23, minute, second,
/// dayofweek 1..=7 with 1 = Sunday)`.
pub(crate) fn civil_from_epoch_ms(
    epoch_ms: i64,
    tz_offset_seconds: i64,
) -> (i64, i64, i64, i64, i64, i64, i64) {
    // Shift into local time, then split into whole days and intra-day seconds.
    let local_secs = epoch_ms.div_euclid(1000) + tz_offset_seconds;
    let days = local_secs.div_euclid(86_400);
    let secs_of_day = local_secs.rem_euclid(86_400);

    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;

    // civil_from_days: days since 1970-01-01 -> (y, m, d).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };

    // Day of week: 1970-01-01 was a Thursday; this runtime numbers Sunday as 1.
    // `weekday_from_days`: (days + 4) mod 7 gives 0 = Sunday.
    let dow0 = (days.rem_euclid(7) + 4) % 7; // 0 = Sunday
    let dayofweek = dow0 + 1; // 1 = Sunday .. 7 = Saturday

    (year, m, d, hour, minute, second, dayofweek)
}

/// The ISO 8601 week-of-year (1..=53) for a civil date. ISO week 1 is the week
/// (Monday-based) containing the year's first Thursday, equivalently the week
/// containing January 4. The `weekofyear` builtin uses this value. Pure integer
/// date math.
///
/// Total: every intermediate that can leave `i64` is checked, and the function
/// returns `None` instead of panicking (debug) or wrapping (release). For a
/// valid civil date that happens exactly when the date's ISO Thursday lies more
/// than 106,751,991,167 days from 1970-01-01, so that `thursday * 86_400_000`
/// (the Thursday's epoch-ms) leaves `i64`: dates after 292278994-08-17 or
/// before -292275055-05-17. Callers map `None` to `na`. Whenever no
/// intermediate overflows, the result equals the plain unchecked computation. `month` is not normalized: callers pass civil dates with
/// `month` in `1..=12`.
// `let ... else` instead of `?`: Aeneas's model of `?` on `Option` (the
// `Try`/`FromResidual` impls) is unverified, so the item avoids it.
#[allow(clippy::question_mark)]
pub(crate) fn iso_week_of_year(year: i64, month: i64, day: i64) -> Option<i64> {
    let Some(days) = days_from_civil(year, month, day) else {
        return None;
    };
    let Some(weekday) = iso_weekday(days) else {
        return None;
    };
    // The Thursday of the current ISO week determines the ISO year and week: a
    // week belongs to the year containing its Thursday. `weekday - 4` is in
    // `-3..=3`.
    let Some(thursday) = days.checked_sub(weekday - 4) else {
        return None;
    };
    let Some(thursday_ms) = thursday.checked_mul(86_400_000) else {
        return None;
    };
    // `civil_from_epoch_ms` cannot overflow with a zero offset.
    let (ty, _, _, _, _, _, _) = civil_from_epoch_ms(thursday_ms, 0);
    let Some(jan1) = days_from_civil(ty, 1, 1) else {
        return None;
    };
    let Some(since_jan1) = thursday.checked_sub(jan1) else {
        return None;
    };
    Some(since_jan1 / 7 + 1)
}

/// Days since the Gregorian epoch (1970-01-01) via the inverse of the civil
/// algorithm in [`civil_from_epoch_ms`], or `None` if an intermediate leaves
/// `i64`. Expects `m` in `1..=12` (other months are not normalized); used by
/// [`iso_week_of_year`].
#[allow(clippy::question_mark)]
pub(crate) fn days_from_civil(y: i64, m: i64, d: i64) -> Option<i64> {
    let y = if m <= 2 { y.checked_sub(1) } else { Some(y) };
    let Some(y) = y else {
        return None;
    };
    let era = y.div_euclid(400);
    let Some(era_years) = era.checked_mul(400) else {
        return None;
    };
    let Some(yoe) = y.checked_sub(era_years) else {
        return None;
    };
    // `m - 3` (for `m > 2`) and `m + 9` (for `m <= 2`) cannot overflow.
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let Some(mp153) = mp.checked_mul(153) else {
        return None;
    };
    let Some(mp153) = mp153.checked_add(2) else {
        return None;
    };
    let Some(doy) = (mp153 / 5).checked_add(d) else {
        return None;
    };
    let Some(doy) = doy.checked_sub(1) else {
        return None;
    };
    // `yoe` is in `0..400`, so the year-of-era terms cannot overflow.
    let Some(doe) = (yoe * 365 + yoe / 4 - yoe / 100).checked_add(doy) else {
        return None;
    };
    let Some(era_days) = era.checked_mul(146_097) else {
        return None;
    };
    let Some(days) = era_days.checked_add(doe) else {
        return None;
    };
    days.checked_sub(719_468)
}

/// ISO weekday: Monday = 1 .. Sunday = 7. 1970-01-01 was a Thursday (=4).
/// `None` only when `days + 3` leaves `i64`.
#[allow(clippy::question_mark)]
fn iso_weekday(days: i64) -> Option<i64> {
    let Some(shifted) = days.checked_add(3) else {
        return None;
    };
    Some(shifted.rem_euclid(7) + 1)
}

/// Format an epoch-ms `time` into a date/time string against a `format`
/// pattern in the given fixed-offset timezone (`tz_offset_seconds` east of
/// UTC). Supported tokens are: `yy` for
/// the last two digits of the year and a four-digit year for any other `y`
/// run; one- or two-width `M`/`d`/`H`/`h`/`m`/`s`, where `h` is the 12-hour
/// hour (1 to 12); `a` for `AM`/`PM`; an `S` run for the milliseconds,
/// zero-padded to the run's length; and the `+HHmm` offset for any `Z` run.
/// Single-quoted spans are literal text and `''` is an apostrophe. Other
/// field-letter runs pass through literally. IANA zone names and DST are not
/// handled.
pub(crate) fn format_time_string(epoch_ms: i64, format: &str, tz_offset_seconds: i64) -> String {
    render_time(epoch_ms, format, tz_offset_seconds, false)
}

/// Date and time arguments in a message use English text and UTC.
pub(crate) fn format_message_time(epoch_ms: i64, format: &str) -> String {
    render_time(epoch_ms, format, 0, true)
}

fn render_time(epoch_ms: i64, format: &str, tz_offset_seconds: i64, message: bool) -> String {
    let (year, month, day, hour, minute, second, dow) =
        civil_from_epoch_ms(epoch_ms, tz_offset_seconds);
    // Whole-second offsets never change the millisecond.
    let millisecond = epoch_ms.rem_euclid(1000);
    let hour12 = if hour % 12 == 0 { 12 } else { hour % 12 };
    let mut out = String::with_capacity(format.len());
    let bytes: Vec<char> = format.chars().collect();
    let mut i = 0usize;
    while i < bytes.len() {
        let c = bytes[i];
        // Single-quoted literal span. `''` (empty or doubled) is one apostrophe.
        if c == '\'' {
            // Doubled quote -> a literal apostrophe.
            if i + 1 < bytes.len() && bytes[i + 1] == '\'' {
                out.push('\'');
                i += 2;
                continue;
            }
            i += 1;
            while i < bytes.len() && bytes[i] != '\'' {
                out.push(bytes[i]);
                i += 1;
            }
            // Skip the closing quote (if present; an unterminated span ends).
            if i < bytes.len() {
                i += 1;
            }
            continue;
        }
        // Count a run of the same field letter.
        if c.is_ascii_alphabetic() {
            let mut n = 1usize;
            while i + n < bytes.len() && bytes[i + n] == c {
                n += 1;
            }
            let run: String = std::iter::repeat_n(c, n).collect();
            let replaced = match (c, n) {
                ('y', 2) => Some(format!("{:02}", year.rem_euclid(100))),
                ('y', _) => Some(format!("{year:04}")),
                ('M' | 'E', _) if message && (c == 'E' || n >= 3) => {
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
                    const DAYS: [&str; 7] = [
                        "Sunday",
                        "Monday",
                        "Tuesday",
                        "Wednesday",
                        "Thursday",
                        "Friday",
                        "Saturday",
                    ];
                    let name = if c == 'E' {
                        DAYS[(dow - 1) as usize]
                    } else {
                        MONTHS[(month - 1) as usize]
                    };
                    Some(if n < 4 { &name[..3] } else { name }.to_owned())
                }
                ('z', _) if message => Some(
                    if n < 4 {
                        "UTC"
                    } else {
                        "Coordinated Universal Time"
                    }
                    .to_owned(),
                ),
                ('M', 2) => Some(format!("{month:02}")),
                ('M', 1) => Some(format!("{month}")),
                ('d', 2) => Some(format!("{day:02}")),
                ('d', 1) => Some(format!("{day}")),
                ('H', 2) => Some(format!("{hour:02}")),
                ('H', 1) => Some(format!("{hour}")),
                ('h', 2) => Some(format!("{hour12:02}")),
                ('h', 1) => Some(format!("{hour12}")),
                ('a', _) => Some(if hour < 12 { "AM" } else { "PM" }.to_string()),
                ('S', n) => {
                    let digits = millisecond.to_string();
                    Some("0".repeat(n.saturating_sub(digits.len())) + &digits)
                }
                ('m', 2) => Some(format!("{minute:02}")),
                ('m', 1) => Some(format!("{minute}")),
                ('s', 2) => Some(format!("{second:02}")),
                ('s', 1) => Some(format!("{second}")),
                ('Z', _) => {
                    let sign = if tz_offset_seconds < 0 { '-' } else { '+' };
                    let magnitude = tz_offset_seconds.unsigned_abs();
                    Some(format!(
                        "{sign}{:02}{:02}",
                        magnitude / 3600,
                        magnitude % 3600 / 60
                    ))
                }
                _ => None,
            };
            match replaced {
                Some(s) => out.push_str(&s),
                // Unsupported field letter: pass through literally.
                None => out.push_str(&run),
            }
            i += n;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

/// The UNIX time in **milliseconds** of a calendar date/time expressed in a
/// fixed-offset timezone (`tz_offset_seconds` east of UTC). Uses the standard
/// `days_from_civil` algorithm (proleptic Gregorian, the exact
/// inverse of the `civil_from_days` in [`civil_from_epoch_ms`]), valid for all
/// years. Out-of-range month and day values carry into the adjacent unit (e.g.
/// month 13 rolls into the next year).
///
/// Total: every intermediate that can leave `i64` is checked, from the month
/// normalization through the day count to the final millisecond product. The
/// function returns `None` as soon as any of them overflows (the caller maps
/// that to `na`), in debug and release alike; it never panics. Whenever no
/// intermediate overflows, the result equals the plain unchecked computation.
// `let ... else` instead of `?`: Aeneas's model of `?` on `Option` (the
// `Try`/`FromResidual` impls) is unverified, so the item avoids it.
#[allow(clippy::question_mark)]
pub(crate) fn epoch_ms_from_civil(
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
    tz_offset_seconds: i64,
) -> Option<i64> {
    // days_from_civil: (y, m, d) -> days since 1970-01-01. Normalize the month
    // into 1..=12 with a year carry so out-of-range months roll over.
    let Some(m0) = month.checked_sub(1) else {
        return None;
    };
    let Some(year) = year.checked_add(m0.div_euclid(12)) else {
        return None;
    };
    // From here on `month` is in `1..=12`, `mp` in `0..=11` and `yoe` in
    // `0..400`, so the plain operations on them cannot overflow.
    let month = m0.rem_euclid(12) + 1;
    let y = if month <= 2 {
        year.checked_sub(1)
    } else {
        Some(year)
    };
    let Some(y) = y else {
        return None;
    };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let Some(doy) = ((153 * mp + 2) / 5).checked_add(day) else {
        return None;
    };
    let Some(doy) = doy.checked_sub(1) else {
        return None;
    };
    let Some(doe) = (yoe * 365 + yoe / 4 - yoe / 100).checked_add(doy) else {
        return None;
    };
    let Some(era_days) = era.checked_mul(146_097) else {
        return None;
    };
    let Some(days) = era_days.checked_add(doe) else {
        return None;
    };
    let Some(days) = days.checked_sub(719_468) else {
        return None;
    };

    // The overflow checks run in the same order as a `checked_*` method chain;
    // they are spelled with `let ... else` so the item stays within the
    // Aeneas-extractable subset (no `?` on `Option`).
    let Some(day_secs) = days.checked_mul(86_400) else {
        return None;
    };
    let Some(hour_secs) = hour.checked_mul(3600) else {
        return None;
    };
    let Some(secs) = day_secs.checked_add(hour_secs) else {
        return None;
    };
    let Some(minute_secs) = minute.checked_mul(60) else {
        return None;
    };
    let Some(secs) = secs.checked_add(minute_secs) else {
        return None;
    };
    let Some(secs) = secs.checked_add(second) else {
        return None;
    };
    // Fields are wall-clock in the local zone; subtract the offset to get UTC.
    let Some(secs) = secs.checked_sub(tz_offset_seconds) else {
        return None;
    };
    secs.checked_mul(1000)
}

/// Tests for the calendar helpers' overflow behavior.
#[cfg(test)]
mod aeneas_findings {
    use super::*;
    use std::hint::black_box;
    use std::panic::catch_unwind;

    /// Whether this build panics on `i64` overflow (debug / test profile) or wraps.
    fn overflow_checks_on() -> bool {
        catch_unwind(|| black_box(i64::MAX) + black_box(1)).is_err()
    }

    /// The plain unchecked computation is exact only while the ISO Thursday satisfies
    /// `|thursday| <= 106_751_991_167` (so that `thursday * 86_400_000` fits in i64).
    /// The checked version returns `None` past the limit in debug and release
    /// builds alike.
    #[test]
    fn iso_week_of_year_is_none_past_the_thursday_limit() {
        // Last admitted date on each side.
        assert!(iso_week_of_year(292_278_994, 8, 17).is_some());
        assert!(iso_week_of_year(-292_275_055, 5, 17).is_some());
        for (y, m, d) in [
            (292_278_994, 8, 18),
            (-292_275_055, 5, 16),
            (300_000_000, 1, 1),
            (-300_000_000, 1, 1),
            (i64::MAX, 12, 31),
            (i64::MIN, 1, 1),
            (1970, 1, i64::MAX),
            (1970, 1, i64::MIN),
            (1970, i64::MAX, 1),
            (1970, i64::MIN, 1),
        ] {
            assert_eq!(iso_week_of_year(y, m, d), None, "({y}, {m}, {d})");
        }
    }

    /// The `weekofyear` path reaches this limit: the civil date of the bar time
    /// `i64::MIN` (offset 0) is -292275055-05-16, whose ISO Thursday is past the limit. The
    /// checked function returns `None` there (the VM maps it to `na`).
    #[test]
    fn weekofyear_of_min_epoch_is_none() {
        let (y, m, d, ..) = civil_from_epoch_ms(i64::MIN, 0);
        assert_eq!((y, m, d), (-292_275_055, 5, 16));
        assert_eq!(iso_week_of_year(y, m, d), None);
        // The `i64::MAX` side stays in range (its Thursday is 3 days earlier).
        let (y, m, d, ..) = civil_from_epoch_ms(i64::MAX, 0);
        assert_eq!((y, m, d), (292_278_994, 8, 17));
        assert!(matches!(iso_week_of_year(y, m, d), Some(1..=53)));
        // Every exchange offset the VM can resolve, at both ends of the bar-time range.
        for tz in [-53_940, -3600, 0, 3600, 53_940] {
            for ms in [i64::MIN, i64::MIN + 1, i64::MAX - 1, i64::MAX] {
                let (y, m, d, ..) = civil_from_epoch_ms(ms, tz);
                if let Some(w) = iso_week_of_year(y, m, d) {
                    assert!((1..=53).contains(&w), "{ms} {tz}: {w}");
                }
            }
        }
    }

    /// Script ints passed to `timestamp(...)` reach the day-count arithmetic
    /// (`month - 1`, the year carry, the day count, `era * 146_097`). Plain
    /// arithmetic on them panics in debug builds (e.g. month `i64::MIN`), so every
    /// intermediate is checked and yields `None`.
    #[test]
    fn epoch_ms_from_civil_is_none_on_extreme_fields() {
        for (y, mo, d) in [
            (2020, i64::MIN, 1),
            (i64::MAX, 12, 1),
            (i64::MIN, 1, 1),
            (i64::MIN, 3, 1),
            (2020, 1, i64::MAX),
            (2020, 1, i64::MIN),
            (2020, i64::MAX, 1),
            (i64::MAX, i64::MAX, i64::MAX),
            (i64::MIN, i64::MIN, i64::MIN),
        ] {
            assert_eq!(
                epoch_ms_from_civil(y, mo, d, 0, 0, 0, 0),
                None,
                "({y}, {mo}, {d})"
            );
        }
        // The last representable instant round-trips; one second more is `None`.
        let (y, mo, d, h, mi, s, _) = civil_from_epoch_ms(i64::MAX - 807, 0);
        assert_eq!(
            epoch_ms_from_civil(y, mo, d, h, mi, s, 0),
            Some(i64::MAX - 807)
        );
        assert_eq!(epoch_ms_from_civil(y, mo, d, h, mi, s + 1, 0), None);
    }

    /// The function fails exactly when `epoch_ms.div_euclid(1000) + tz_offset_seconds`
    /// leaves i64. Not reachable through `timezone_offset_seconds`, which is bounded
    /// by 14h59m.
    #[test]
    fn civil_from_epoch_ms_overflows_on_extreme_offset() {
        assert!(catch_unwind(|| civil_from_epoch_ms(0, i64::MAX)).is_ok());
        if overflow_checks_on() {
            assert!(catch_unwind(|| civil_from_epoch_ms(1000, i64::MAX)).is_err());
            assert!(catch_unwind(|| civil_from_epoch_ms(-1, i64::MIN)).is_err());
        }
        assert_eq!(timezone_offset_seconds("UTC+14:59"), 53_940);
        assert_eq!(timezone_offset_seconds("UTC-14:59"), -53_940);
    }
}

#[cfg(test)]
mod session_shape_tests {
    use super::{session_shape, TimeSession};
    use pinewasm_tz::SessionShape as S;

    #[test]
    fn the_shared_parser_accepts_exactly_what_time_session_reads() {
        let mut texts: Vec<String> = [
            "24x7",
            "24X7",
            " 24x7 ",
            "0930-1600",
            "0930-1600:23456",
            "0000-0000",
            "0000-0000:1234567",
            "1700-1600",
            "1700-1700:2345671",
            "0900-1130,1230-1500",
            "0930-1600,1800-0200",
            "",
            " ",
            "0930-1600:",
            ":23456",
            "0930-1600:8",
            "0930-1600:0",
            "093-1600",
            "0930-2400",
            "0960-1600",
            "0930 -1600",
            "0930-1600,",
            "abcd-efgh",
            "0930",
            "24x5",
            "0930-1600:2345a",
            "١٢٣٤-1600",
        ]
        .iter()
        .map(ToString::to_string)
        .collect();
        // Every HHMM pair on a coarse grid, with and without days.
        for start in (0..2400).step_by(130) {
            for end in (0..2400).step_by(170) {
                texts.push(format!("{start:04}-{end:04}"));
                texts.push(format!("{start:04}-{end:04}:2345"));
            }
        }
        for text in &texts {
            let shared = session_shape(text);
            let blank = text.trim().is_empty();
            assert_eq!(
                shared.is_some_and(|shape| shape != S::Absent),
                TimeSession::parse(text).is_some(),
                "{text:?}"
            );
            assert_eq!(shared == Some(S::Absent), blank, "{text:?}");
        }
        assert_eq!(session_shape("24x7"), Some(S::Continuous(None)));
        assert_eq!(session_shape("0000-0000"), Some(S::Continuous(None)));
        let shape = session_shape("0000-0000:23456");
        assert!(matches!(shape, Some(S::Continuous(Some(_)))));
        assert!(matches!(
            session_shape("0930-1600"),
            Some(S::SinglePeriod(_))
        ));
        assert!(matches!(
            session_shape("0900-1130,1230-1500"),
            Some(S::SeveralPeriods(_))
        ));
        for hours in ["1700-1600", "1700-1700", "2100-0230,0900-1500"] {
            let shape = session_shape(hours);
            assert!(matches!(shape, Some(S::Overnight(Some(_)))), "{hours}");
        }
        // The last period crosses midnight, so its trading day has no one date.
        assert_eq!(
            session_shape("0930-1600,1800-0200"),
            Some(S::Overnight(None))
        );
    }
}
