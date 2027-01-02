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
fn a_space_before_the_clock_allows_seconds() {
    for (date, expected) in [
        ("2023-11-15 00:00:00", NOV_15_2023),
        ("2024-02-29 23:59:59", 1_709_251_199_000),
        ("1969-12-31 23:59:58", -2_000),
        ("1900-03-01 00:00:01", -2_203_891_199_000),
    ] {
        assert_eq!(input_time_default(date), Ok(expected), "{date}");
    }
}

/// The separator, the seconds, the space before the zone and the spelling of
/// the zone do not depend on each other.
#[test]
fn every_iso_clock_takes_every_zone_spelling() {
    // 2023-11-15 and 1969-12-31, both at 09:30 in the named zone.
    for (day, midnight) in [("2023-11-15", NOV_15_2023), ("1969-12-31", -DAY_MS)] {
        for separator in ["T", " "] {
            for (seconds, seconds_ms) in [("", 0), (":00", 0), (":15", 15_000)] {
                for (zone, offset_minutes) in [
                    ("Z", 0),
                    (" Z", 0),
                    ("+0000", 0),
                    (" +0000", 0),
                    ("-00:00", 0),
                    (" +00:00", 0),
                    ("+03:00", 180),
                    (" +03:00", 180),
                    ("+0530", 330),
                    (" +0530", 330),
                    ("-0500", -300),
                    (" -0500", -300),
                    ("+05", 300),
                    (" +05", 300),
                    ("-03", -180),
                    (" -14", -840),
                    (" +00", 0),
                    (" -03:30", -210),
                    (" +1400", 840),
                    (" -14:00", -840),
                    (" UTC", 0),
                    (" GMT", 0),
                    (" GMT+8", 480),
                    (" GMT-3", -180),
                    (" UTC-05", -300),
                    (" UTC+05:30", 330),
                    (" GMT+0530", 330),
                ] {
                    let date = format!("{day}{separator}09:30{seconds}{zone}");
                    let expected = midnight + 9 * HOUR_MS + 30 * MINUTE_MS + seconds_ms
                        - offset_minutes * MINUTE_MS;
                    assert_eq!(input_time_default(&date), Ok(expected), "{date}");
                }
            }
        }
    }
}

#[test]
fn iso_months_days_and_spaced_hours_can_have_one_digit() {
    for (date, expected) in [
        ("2023-1-1", 1_672_531_200_000),
        ("2023-01-1", 1_672_531_200_000),
        ("2023-1-01", 1_672_531_200_000),
        ("2023-11-5", NOV_15_2023 - 10 * DAY_MS),
        ("2024-2-29", 1_709_164_800_000),
        ("1969-12-1", -31 * DAY_MS),
        ("2023-1-1 10:00", 1_672_567_200_000),
        ("2023-1-1T10:00:00Z", 1_672_567_200_000),
        ("2023-1-1 10:00 GMT-3", 1_672_578_000_000),
        ("2023-1-1 9:00", 1_672_563_600_000),
        ("2023-1-1 9:00:05 +0100", 1_672_560_005_000),
    ] {
        assert_eq!(input_time_default(date), Ok(expected), "{date}");
    }
}

#[test]
fn an_iso_year_and_month_is_the_first_day_of_the_month() {
    for (date, expected) in [
        ("2021-09", 1_630_454_400_000),
        ("2023-11", NOV_15_2023 - 14 * DAY_MS),
        ("2024-03", 1_709_251_200_000),
        ("1970-01", 0),
        ("1969-12", -31 * DAY_MS),
    ] {
        assert_eq!(input_time_default(date), Ok(expected), "{date}");
    }
}

#[test]
fn a_refused_date_names_the_accepted_forms() {
    let source = "//@version=6\nindicator(\"t\")\nplot(timestamp(\"2021-01-13:05:00\"))\n";
    let result = compile(source, CompileOptions::default());
    let label = &result.diagnostics[0].labels[0].message;
    // Each form that the message names is a date.
    let forms: Vec<_> = label.split('"').skip(1).step_by(2).collect();
    assert_eq!(forms.len(), 3, "{label}");
    for form in forms {
        assert!(input_time_default(form).is_ok(), "{form}");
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
int next = timestamp(dateString = use ? (bar_index % 2 == 0 ? "1970-01-02T00:00:00Z" : "01 Jan 1970 00:00:00 +0000") : "1969-12-31")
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
        "2023-11-15T00:00:00  Z",
        "2023-11-15 00:00 Z Z",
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
        // The clock has two digits in each field and one separator before it.
        // Only an hour after a space can have one digit.
        "2023-11-15T9:00",
        "2023-11-15 009:00",
        "2023-11-15 9",
        "2023-11-15 9:5",
        "2023-11-15 09:5",
        "2023-11-15 09:05:5",
        "2023-11-15 0900",
        "2023-11-15 T09:00",
        "2023-11-15T 09:00",
        "2023-11-15:09:00",
        "2023-11-15  00:00",
        "2023-11-15 24:00",
        "2023-11-15 09:60",
        "2023-02-29 10:00",
        "2023-11-15 25:00",
        "2023-11-15 00:00 ",
        "2023-11-15 00:00:00.000",
        // Not calendar dates or clock times.
        "2023-02-29",
        "2023-02-30",
        "2023-13-01",
        "2023-00-10",
        "2023-11-00",
        "2023-11-15T24:00",
        "2023-11-15T00:60",
        "2023-11-15T00:00:60",
        // Offsets outside the fixed-offset range or not two digits in each field.
        "2023-11-15T00:00:00+15:00",
        "2023-11-15T00:00:00+14:01",
        "2023-11-15T00:00:00-14:59",
        "2023-11-15T00:00:00+05:60",
        "2023-11-15 00:00 +1401",
        "2023-11-15 00:00 +0060",
        "2023-11-15 00:00 +000",
        "2023-11-15 00:00 +00000",
        "2023-11-15 00:00 0000",
        "2023-11-15 00:00 + 0000",
        "2023-11-15 00:00  +0000",
        "2023-11-15 00:00 +0000 ",
        "2023-11-15 00:00 +0000 UTC",
        "2023-11-15 00:00 +00:00:",
        "2023-11-15 00:00 +é0",
        "2023-11-15T00:00:00+5",
        "2023-11-15 00:00 -5",
        "2023-11-15T00:00:00+15",
        "2023-11-15 00:00 +05 ",
        "2023-11-15 00:00 +05:",
        "2023-11-15 00:00 05",
        "2023-11-15T00:00:00+5:00",
        "2023-11-15T00:00:00+05:00:00",
        "2023-11-15T00:00:00+",
        "2023-11-15T00:00:00UTC+5",
        // A zone name follows one space and is UTC or GMT notation.
        "2023-11-15 00:00UTC",
        "2023-11-15 00:00 UTC ",
        "2023-11-15 00:00 UTC +3",
        "2023-11-15 00:00 UTC+",
        "2023-11-15 00:00 UTC+14:01",
        "2023-11-15 00:00 UTC-15",
        "2023-11-15 00:00 utc",
        "2023-11-15 00:00 EST",
        "2023-11-15 00:00 America/New_York",
        // An offset needs a clock.
        "2023-11-15+05:00",
        "2023-11-15-05:00",
        "2023-11-15+05",
        "2023-11-15 +05",
        // Truncated, padded or unpadded fields.
        "2023-11-15T",
        "2023-11-15T00",
        "2023-11-15T00:",
        "2023-11-15T00:00:",
        "2023-11-15T00:00:00:00",
        "2023-11-15T0:00",
        // The year-month form has two month digits, no clock and no zone.
        "2023-1",
        "2023-00",
        "2023-13",
        "2023-",
        "2023-11-",
        "2023-11 00:00",
        "2023-11T00:00",
        "2023-11Z",
        "2023",
        "23-11",
        "202311",
        "2023-011-15",
        "2023-11-015",
        "2023-2-30",
        "2023-0-1",
        "2023-1-0",
        "23-11-15",
        "02023-11-15",
        "2023-11-15-",
        "2023-11-15 ",
        " 2023-11-15",
        "2023/11/15",
        "15Nov 2023",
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

#[test]
fn a_short_year_after_a_month_name_is_in_this_century_or_the_last() {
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
        ("24 Jan 01", 11_346 * DAY_MS),
        ("1 Jan 00", 10_957 * DAY_MS),
        ("1 Jan 4", 12_418 * DAY_MS),
        ("1 Jan 49", 28_855 * DAY_MS),
        ("1 Jan 50", -7_305 * DAY_MS),
        ("1 Jan 99", 10_592 * DAY_MS),
        // Zeros in front do not change the year.
        ("1 Jan 024", 19_723 * DAY_MS),
        ("1 Jan 0024", 19_723 * DAY_MS),
        ("1 Jan 0099", 10_592 * DAY_MS),
        ("1 Jan 00002024", 19_723 * DAY_MS),
    ] {
        assert_eq!(input_time_default(date), Ok(expected), "{date}");
        // Constant text that only the run computes follows the same rule.
        let source =
            format!("//@version=6\nindicator(\"t\")\nplot(timestamp(str.trim(\" {date} \")))\n");
        let data = MarketData {
            open: vec![1.],
            high: vec![1.],
            low: vec![1.],
            close: vec![1.],
            volume: vec![1.],
            ..MarketData::default()
        };
        let run = compile_and_run(
            &source,
            &data,
            CompileOptions::default(),
            &RunOptions::default(),
        );
        assert_eq!(
            run.plots[0].values,
            [Value::Float(expected as f64)],
            "{date}"
        );
    }
}

#[test]
fn other_years_keep_their_value() {
    for (date, expected) in [
        // Days from 1970-01-01 in the proleptic Gregorian calendar.
        ("1 Jan 2024", 19_723 * DAY_MS),
        ("1 Jan 1924", -16_802 * DAY_MS),
        ("1 Jan 100", -683_003 * DAY_MS),
        ("1 Jan 124", -674_238 * DAY_MS),
        ("1 Jan 12024", 3_672_148 * DAY_MS),
        ("1 Jan 275760", 99_999_744 * DAY_MS),
        ("0024-01-01", -710_762 * DAY_MS),
        ("31 Dec 9999", 2_932_896 * DAY_MS),
    ] {
        assert_eq!(input_time_default(date), Ok(expected), "{date}");
    }
}

#[test]
fn a_constant_year_has_no_sign_and_an_end() {
    for date in [
        "1 Jan +24",
        "1 Jan +2024",
        "Jan 1, +2024",
        "1 Jan -100",
        "1 Jan 275761",
        "1 Jan 99999999999999999999",
        "24-01-01",
        "+2024-01-01",
    ] {
        let codes = input_time_default(date).expect_err(date);
        assert!(codes.contains(&Some("E0204".into())), "{date}: {codes:?}");
    }
}
