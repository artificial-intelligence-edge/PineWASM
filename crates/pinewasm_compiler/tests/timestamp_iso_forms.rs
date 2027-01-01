//! `timestamp(dateString)` calendar validation, ISO 8601 clocks and RFC
//! 2822 weekdays. String dates must denote valid civil dates even though
//! numeric calendar fields can roll over.

use pinewasm_compiler::{compile, compile_and_run, CompileOptions, InputValue, MarketData};
use pinewasm_compiler::{RunOptions, Value};

const DAY_MS: i64 = 86_400_000;
const HOUR_MS: i64 = 3_600_000;
const MINUTE_MS: i64 = 60_000;
/// 2023-11-15T00:00:00 UTC.
const NOV_15_2023: i64 = 1_700_006_400_000;

/// Compile `input.time(timestamp("<date>"))` and return the folded default.
fn input_time_default(date: &str) -> Result<i64, Vec<Option<String>>> {
    let source = format!(
        "//@version=6\nindicator(\"t\")\nstart = input.time(timestamp(\"{date}\"), \"Start\")\nplot(start)\n"
    );
    let result = compile(&source, CompileOptions::default());
    if !result.success {
        return Err(result.diagnostics.into_iter().map(|d| d.code).collect());
    }
    let program = result.program.expect("program present on success");
    match program.inputs[0].defval {
        InputValue::Int(value) => Ok(value),
        ref other => panic!("{date}: input.time default is not an int: {other:?}"),
    }
}

#[test]
fn iso_date_only_strings_fold_to_utc_midnight() {
    for (date, expected) in [
        ("2023-11-15", NOV_15_2023),
        // Date-only string in the ISO 8601 form.
        ("2020-02-20", 1_582_156_800_000),
        ("2024-02-29", 1_709_164_800_000),
        ("1970-01-01", 0),
        ("1969-12-31", -DAY_MS),
    ] {
        assert_eq!(input_time_default(date), Ok(expected), "{date}");
    }
}

#[test]
fn a_space_before_a_minute_clock_folds_to_a_utc_time_input() {
    for (date, expected) in [
        ("2025-03-24 10:00", 1_742_810_400_000),
        ("2023-11-15 00:00", NOV_15_2023),
        ("1969-12-31 23:59", -MINUTE_MS),
    ] {
        assert_eq!(input_time_default(date), Ok(expected), "{date}");
    }
}

#[test]
fn iso_clock_without_seconds_folds() {
    assert_eq!(
        input_time_default("2023-11-15T09:30"),
        Ok(NOV_15_2023 + 9 * HOUR_MS + 30 * MINUTE_MS)
    );
    assert_eq!(input_time_default("2023-11-15T00:00"), Ok(NOV_15_2023));
}

#[test]
fn iso_utc_offsets_shift_the_wall_clock() {
    for (date, expected) in [
        ("2023-11-15T00:00:00+00:00", NOV_15_2023),
        ("2023-11-15T00:00:00-00:00", NOV_15_2023),
        // Midnight five hours west of UTC is 05:00 UTC.
        ("2023-11-15T00:00:00-05:00", NOV_15_2023 + 5 * HOUR_MS),
        // 09:30 at +05:30 is 04:00 UTC.
        ("2023-11-15T09:30+05:30", NOV_15_2023 + 4 * HOUR_MS),
        (
            "2023-11-15T09:30:15+05:30",
            NOV_15_2023 + 4 * HOUR_MS + 15_000,
        ),
        ("2023-11-15T00:00:00+14:00", NOV_15_2023 - 14 * HOUR_MS),
    ] {
        assert_eq!(input_time_default(date), Ok(expected), "{date}");
    }
}

#[test]
fn numeric_timestamp_needs_exchange_metadata_even_for_literal_fields() {
    for (body, code) in [
        ("const int t = timestamp(2024, 1, 1)", "E0226"),
        (
            "const int t = timestamp(month=1, year=2024, day=1)",
            "E0226",
        ),
        ("t = input.time(timestamp(2024, 1, 1))", "E0230"),
        ("t0 = timestamp(2024, 1, 1)\nt = input.time(t0)", "E0230"),
        ("simple int t = timestamp(2024, 1, 1 + bar_index)", "E0226"),
    ] {
        let source = format!("//@version=6\nindicator(\"t\")\n{body}\nplot(close)\n");
        let result = compile(&source, CompileOptions::default());
        assert!(
            !result.success
                && result
                    .diagnostics
                    .iter()
                    .any(|d| d.code.as_deref() == Some(code)),
            "{source}\n{:?}",
            result.diagnostics
        );
    }
    let source = r#"//@version=6
indicator("t")
simple int t = timestamp(2024, 1, 1)
simple int s = timestamp(month=1, year=input.int(2024), day=1)
const int d = timestamp("2024-01-01")
t0 = input.time(timestamp("UTC", 2024, 1, 1))
plot(t + s - d - t0)
"#;
    let result = compile(source, CompileOptions::default());
    assert!(result.success, "{:?}", result.diagnostics);
}

#[test]
fn iso_date_only_timestamp_is_a_plottable_const() {
    let source = "//@version=6\nindicator(\"t\")\nplot(timestamp(\"2023-11-15\"))\n";
    let data = MarketData {
        open: vec![1.0, 2.0],
        high: vec![1.0, 2.0],
        low: vec![1.0, 2.0],
        close: vec![1.0, 2.0],
        volume: vec![1.0, 1.0],
        ..MarketData::default()
    };
    let run = compile_and_run(
        source,
        &data,
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    assert_eq!(
        run.plots[0].values,
        vec![Value::Float(NOV_15_2023 as f64); 2]
    );
}

#[test]
fn previously_accepted_date_strings_are_unchanged() {
    for (date, expected) in [
        ("2023-11-15T00:00:00", NOV_15_2023),
        ("2019-11-01T00:00:00", 1_572_566_400_000),
        ("2015 03 03", 1_425_340_800_000),
        ("15 Nov 2023", NOV_15_2023),
        ("Nov 15 2023", NOV_15_2023),
        ("15 Nov 2023 00:00 +0300", NOV_15_2023 - 3 * HOUR_MS),
        ("27 Dec 2024 09:30 -0500", 1_735_309_800_000),
    ] {
        assert_eq!(input_time_default(date), Ok(expected), "{date}");
    }
}

#[test]
fn zero_offset_designator_and_matching_weekdays_fold_to_const_ints() {
    for (date, expected) in [
        ("2023-11-15T00:00:00Z", NOV_15_2023),
        (
            "2023-11-15T09:30Z",
            NOV_15_2023 + 9 * HOUR_MS + 30 * MINUTE_MS,
        ),
        ("Wed, 15 Nov 2023 00:00:00 +0000", NOV_15_2023),
        ("Mon, 01 Jan 2024 00:00:00 +0000", 1_704_067_200_000),
        ("Thu, 1 Jan 1970 00:00 +0000", 0),
        ("wed, 31 dec 1969 23:59:59 +0000", -1000),
        // The weekday belongs to the local date on both sides of midnight.
        (
            "Thu, 01 Jan 1970 00:00 +0530",
            -5 * HOUR_MS - 30 * MINUTE_MS,
        ),
        ("Wed, 31 Dec 1969 23:30 -0500", 4 * HOUR_MS + 30 * MINUTE_MS),
        ("Thu, 29 Feb 2024 00:00:00 +0000", 1_709_164_800_000),
        ("29 February 2000", 951_782_400_000),
    ] {
        assert_eq!(input_time_default(date), Ok(expected), "{date}");
    }
}

#[test]
fn calendar_strings_keep_the_wall_clock_rules_for_known_zones() {
    for (date, expected) in [
        // A gap reads with the previous offset, an overlap uses the earlier instant.
        ("10 Mar 2024 02:30 America/New_York", 1_710_055_800_000),
        ("3 Nov 2024 01:30 America/New_York", 1_730_611_800_000),
        // Apia skipped a whole day when moving across the date line.
        ("30 Dec 2011 12:00 Pacific/Apia", 1_325_282_400_000),
        ("31 Dec 2011 12:00 Pacific/Apia", 1_325_282_400_000),
    ] {
        assert_eq!(input_time_default(date), Ok(expected), "{date}");
    }
}

#[test]
fn named_date_string_choices_keep_the_selector_and_series_qualifier() {
    let source = r#"//@version=6
indicator("Dates")
use = input.bool(true)
const int base = timestamp(dateString = "1970-01-01T00:00:00Z")
int next = timestamp(dateString = use ? (bar_index % 2 == 0 ? "1970-01-02T00:00:00Z" : "Thu, 01 Jan 1970 00:00:00 +0000") : "1969-12-31")
plot(next - base)
plot(timestamp(2024, 2, 30) - timestamp("2024-03-01"))
"#;
    let data = MarketData {
        open: vec![1.; 4],
        high: vec![2.; 4],
        low: vec![0.; 4],
        close: vec![1.; 4],
        volume: vec![1.; 4],
        ..MarketData::default()
    };
    for (value, expected) in [(true, [DAY_MS, 0, DAY_MS, 0]), (false, [-DAY_MS; 4])] {
        let options = RunOptions {
            inputs: std::collections::HashMap::from([(0, InputValue::Bool(value))]),
            ..RunOptions::default()
        };
        let run = compile_and_run(source, &data, CompileOptions::default(), &options);
        assert!(run.diagnostics.is_empty(), "{:?}", run.diagnostics);
        assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
        assert_eq!(
            run.plots[0].values,
            expected.map(|ms| Value::Float(ms as f64))
        );
        assert_eq!(run.plots[1].values, vec![Value::Float(0.); 4]);
    }
    for (body, code) in [
        (
            r#"simple int n = timestamp(input.bool(true) ? "1970-01-01" : "1970-01-02")"#,
            "E0226",
        ),
        (
            r#"x = input.time(timestamp(bar_index == 0 ? "1970-01-01" : "1970-01-02"))"#,
            "E0230",
        ),
        (
            r#"simple int x = timestamp(input.string("1970-01-01"))"#,
            "E0226",
        ),
        (
            r#"x = timestamp(bar_index == 0 ? "1970-01-01" : "1970-02-30")"#,
            "E0204",
        ),
    ] {
        let source = format!("//@version=6\nindicator(\"Dates\")\n{body}\nplot(close)");
        let result = compile(&source, CompileOptions::default());
        assert!(!result.success, "{body}");
        assert!(
            result
                .diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some(code)),
            "{body}: {:?}",
            result.diagnostics
        );
    }
}

#[test]
fn unconfirmed_and_malformed_forms_stay_rejected() {
    for date in [
        // A Z requires a clock and cannot be combined with a second zone.
        "2023-11-15Z",
        "2023-11-15T00:00:00ZZ",
        "2023-11-15T00:00:00z",
        "2023-11-15T00:00:00+00:00Z",
        "2023-11-15T00:00Z+00:00",
        "2023-11-15T00:00:00 Z",
        // RFC prefix requires matching local date, comma, clock and zone.
        "Tue, 15 Nov 2023 00:00:00 +0000",
        "Wed, 01 Jan 1970 00:00:00 +0530",
        "Wednesday, 15 Nov 2023 00:00:00 +0000",
        "Wed 15 Nov 2023 00:00:00 +0000",
        "Wed, 15 Nov 2023 00:00:00",
        "Wed, 15 Nov 2023 00:00:00 +00:00",
        "Wed, 15 Nov 2023 00:00:00 +1460",
        "Wed, 15 Nov 2023 00:00:00 +1401",
        "Wed, 15 Nov 2023 00:00:00 +0000 extra",
        "Wed, 15 Nov 2023 0:00 +0000",
        "Wed, 15 Nov 2023 00:00:00 🕐",
        "Fri, 30 Feb 2024 00:00:00 +0000",
        "29 Feb 1900",
        "Feb 30 2024",
        "31 Apr 2023",
        "29 Feb 2023 12:00 UTC",
        "10 Mar 2024 02:30 Missing/Zone",
        "15 Oct 2024 14:00 +1500",
        "15 Oct 2024 14:00 +0560",
        // A space introduces only a zero-padded HH:MM clock without a zone.
        "2023-11-15 9:00",
        "2023-11-15  00:00",
        "2023-11-15 24:00",
        "2023-11-15 09:60",
        "2023-02-29 10:00",
        "2023-11-15 00:00Z",
        "2023-11-15 00:00+01:00",
        "2023-11-15 00:00:00",
        // Not calendar dates or clock times.
        "2023-02-29",
        "2023-02-30",
        "2023-13-01",
        "2023-00-10",
        "2023-11-00",
        "2023-11-15T24:00",
        "2023-11-15T00:60",
        "2023-11-15T00:00:60",
        // Offsets outside the fixed-offset range or not `±hh:mm`.
        "2023-11-15T00:00:00+15:00",
        "2023-11-15T00:00:00+14:01",
        "2023-11-15T00:00:00-14:59",
        "2023-11-15T00:00:00+05:60",
        "2023-11-15T00:00:00+0500",
        "2023-11-15T00:00:00+05",
        "2023-11-15T00:00:00+5:00",
        "2023-11-15T00:00:00 +05:00",
        "2023-11-15T00:00:00+05:00:00",
        "2023-11-15T00:00:00+",
        "2023-11-15T00:00:00UTC+5",
        // An offset needs a clock.
        "2023-11-15+05:00",
        "2023-11-15-05:00",
        // Truncated, padded or unpadded fields.
        "2023-11-15T",
        "2023-11-15T00",
        "2023-11-15T00:",
        "2023-11-15T00:00:",
        "2023-11-15T00:00:00:00",
        "2023-11-15T0:00",
        "2023-11",
        "2023-1-5",
        "23-11-15",
        "02023-11-15",
        "2023-11-15-",
        "2023-11-15 ",
        " 2023-11-15",
        "2023/11/15",
        "20231115",
        "2023-11-15t00:00",
        // Signs are not digits.
        "2023-+1-15",
        "2023-11-+5",
        "2023-11-15T+1:00",
        "2019-+1-01T00:00:00",
        "",
    ] {
        let codes = input_time_default(date).expect_err(date);
        assert!(
            codes.iter().any(|code| code.as_deref() == Some("E0204")),
            "{date}: {codes:?}"
        );
    }
}

/// Dates that are valid except for the year, in each accepted format.
const REFUSED_YEARS: [&str; 19] = [
    "1 Jan 4",
    "Jan 1, 4",
    "1 Jan 024",
    "1 Jan 02024",
    "1 Jan 12024",
    "1 Jan +24",
    "1 Jan +024",
    "1 Jan -100",
    "1 Jan +2024",
    "Jan 1, +2024",
    "1 Jan -2024",
    "Mon, 1 Jan 024 00:00 +0000",
    "24-01-01",
    "24-01-01 09:30",
    "24-01-01T09:30:00Z",
    "24 01 01",
    "+024 01 01",
    "+2024 01 01",
    "+2024-01-01",
];

#[test]
fn a_constant_date_needs_a_year_with_four_digits() {
    for date in REFUSED_YEARS {
        for body in [
            format!("plot(timestamp(\"{date}\"))"),
            format!("start = input.time(timestamp(dateString = \"{date}\"))\nplot(start)"),
            format!("const string d = \"{date}\"\nplot(timestamp(d))"),
            format!("plot(timestamp(close > open ? \"{date}\" : \"2024-01-01\"))"),
            format!("plot(timestamp(close > open ? \"2024-01-01\" : \"{date}\"))"),
        ] {
            let source = format!("//@version=6\nindicator(\"t\")\n{body}\n");
            let result = compile(&source, CompileOptions::default());
            assert!(!result.success, "{body}");
            // `input.time` also reports that it has no default value.
            let first = &result.diagnostics[0];
            assert_eq!(
                (first.code.as_deref(), first.message.as_str()),
                (
                    Some("E0204"),
                    "`timestamp` date string needs a four-digit year without a sign"
                ),
                "{body}"
            );
        }
    }
}

#[test]
fn a_two_digit_year_after_a_month_name_follows_the_mail_standard() {
    for (date, expected) in [
        // Days from 1970-01-01 to the date in 2000 to 2049 or 1950 to 1999.
        ("1 Jan 24", 19_723 * DAY_MS),
        ("01 Jan 24 00:00 +0000", 19_723 * DAY_MS),
        (
            "1 January 24 09:30 America/New_York",
            19_723 * DAY_MS + 52_200_000,
        ),
        ("Mon, 1 Jan 24 00:00 +0000", 19_723 * DAY_MS),
        ("Jan 1 24", 19_723 * DAY_MS),
        ("Jan 1, 24", 19_723 * DAY_MS),
        ("29 Feb 24", 19_782 * DAY_MS),
        ("05 Jan 15 00:00 +0000", 16_440 * DAY_MS),
        ("Jan 01 23", 19_358 * DAY_MS),
        ("24 Jan 01", 11_346 * DAY_MS),
        ("1 Jan 00", 10_957 * DAY_MS),
        ("1 Jan 49", 28_855 * DAY_MS),
        ("1 Jan 50", -7_305 * DAY_MS),
        ("1 Jan 99", 10_592 * DAY_MS),
    ] {
        assert_eq!(input_time_default(date), Ok(expected), "{date}");
    }
}

#[test]
fn four_digit_years_keep_their_value() {
    for (date, expected) in [
        // Days from 1970-01-01 in the proleptic Gregorian calendar.
        ("1 Jan 2024", 19_723 * DAY_MS),
        ("1 Jan 1924", -16_802 * DAY_MS),
        ("1 Jan 0024", -710_762 * DAY_MS),
        ("Jan 1, 0024", -710_762 * DAY_MS),
        ("0024-01-01", -710_762 * DAY_MS),
        ("0024 01 01", -710_762 * DAY_MS),
        ("31 Dec 9999", 2_932_896 * DAY_MS),
    ] {
        assert_eq!(input_time_default(date), Ok(expected), "{date}");
    }
}

#[test]
fn other_mistakes_do_not_blame_the_year() {
    for date in [
        "29 Feb 2023",
        "29 Feb 23",
        "Tue, 1 Jan 24 00:00 +0000",
        "1 Jan",
        "1 Jan 09:30",
        "01-02-2024",
        "01 02 2024",
        "2024 Jan 1",
        "1-Jan-24",
        "24/01/01",
        "1 Foo 24",
        "24",
        "bad",
        "",
    ] {
        let source = format!("//@version=6\nindicator(\"t\")\nplot(timestamp(\"{date}\"))\n");
        let result = compile(&source, CompileOptions::default());
        assert!(!result.success, "{date}");
        assert_eq!(
            result.diagnostics[0].message,
            "`timestamp` date string is not a recognized calendar date",
            "{date}"
        );
    }
}
