extern crate std;

use super::*;
use std::format;
use std::string::String;
use std::vec::Vec;

#[test]
fn the_pinned_release_is_the_one_embedded() {
    #[cfg(feature = "bundled")]
    assert_eq!(jiff_tzdb::VERSION, Some(TZDATA_VERSION));
}

#[test]
fn fixed_offsets_keep_the_forms_pinewasm_accepts() {
    for (text, offset) in [
        ("UTC", 0),
        ("GMT", 0),
        (" UTC ", 0),
        ("UTC+0", 0),
        ("UTC-5", -5 * 3600),
        ("UTC+05:30", 5 * 3600 + 30 * 60),
        ("GMT+0530", 5 * 3600 + 30 * 60),
        ("+05:30", 5 * 3600 + 30 * 60),
        ("-3", -3 * 3600),
        ("UTC+14:59", 14 * 3600 + 59 * 60),
        ("UTC-14:59", -(14 * 3600 + 59 * 60)),
    ] {
        assert_eq!(parse_fixed(text), Some(offset), "{text:?}");
    }
    for text in [
        "",
        "  ",
        "America/New_York",
        "EST",
        "UTC+15",
        "UTC+5:60",
        "UTC5",
        "UTC+",
        "UTC+123",
        "UTC+1:2:3",
        "utc",
        "UTC+٥",
    ] {
        assert_eq!(parse_fixed(text), None, "{text:?}");
    }
}

#[cfg(feature = "bundled")]
mod bundled {
    use super::*;
    use jiff::tz::TimeZone as JiffZone;
    use jiff::Timestamp;

    fn jiff_zone_pair(name: &str) -> (TimeZone<'static>, JiffZone) {
        let (canonical, tzif) = bundled_tzif(name).expect(name);
        let ours = TimeZone::Rules(Zone::from_tzif(tzif).unwrap_or_else(|| panic!("{name}")));
        let theirs = JiffZone::tzif(canonical, tzif).unwrap_or_else(|e| panic!("{name}: {e}"));
        (ours, theirs)
    }

    fn their_offset(zone: &JiffZone, second: i64) -> i32 {
        zone.to_offset(Timestamp::from_second(second).unwrap())
            .seconds()
    }

    /// Seconds since 1970 of 00:00 UTC on 1 January of `year`.
    fn year_start(year: i64) -> i64 {
        days_from_civil(year, 1, 1) * DAY
    }

    #[test]
    fn every_bundled_zone_reads() {
        let names: Vec<&str> = bundled_names().collect();
        assert!(names.len() > 500, "{}", names.len());
        for name in names {
            assert!(
                matches!(resolve(name), Some(TimeZone::Rules(_) | TimeZone::Fixed(_))),
                "{name}"
            );
        }
    }

    #[test]
    fn offsets_match_jiff_on_the_bundled_tzif() {
        let low = year_start(1850);
        let high = year_start(2101);
        let mut checked = 0_u64;
        for name in bundled_names() {
            let (ours, theirs) = jiff_zone_pair(name);
            // Every transition jiff reports, one second either side.
            let mut instants: Vec<i64> = theirs
                .following(Timestamp::from_second(low).unwrap())
                .map(|transition| transition.timestamp().as_second())
                .take_while(|second| *second < high)
                .flat_map(|second| [second - 1, second, second + 1])
                .collect();
            // And the middle of each month.
            for year in 1850..2101 {
                for month in 1..=12 {
                    instants.push(days_from_civil(year, month, 15) * DAY + 12 * 3600);
                }
            }
            for second in instants {
                assert_eq!(
                    ours.offset_at(second),
                    their_offset(&theirs, second),
                    "{name} at {second}"
                );
                let instant = Timestamp::from_second(second).unwrap();
                let info = theirs.to_offset_info(instant);
                assert_eq!(
                    bundled_abbreviation(name, second),
                    Some(info.abbreviation()),
                    "zone designation for {name} at {second}"
                );
                checked += 1;
            }
        }
        assert!(checked > 1_000_000, "{checked}");
    }

    #[test]
    fn local_times_resolve_as_an_independent_reader_resolves_them() {
        use jiff::civil::DateTime;
        let low = year_start(1900);
        let high = year_start(2101);
        for name in bundled_names() {
            let (ours, theirs) = jiff_zone_pair(name);
            let transitions: Vec<(i64, i32, i32)> = theirs
                .following(Timestamp::from_second(low).unwrap())
                .map(|transition| transition.timestamp().as_second())
                .take_while(|second| *second < high)
                .map(|second| {
                    (
                        second,
                        their_offset(&theirs, second - 1),
                        their_offset(&theirs, second),
                    )
                })
                .collect();
            for (second, before, after) in transitions {
                if before == after {
                    // Only the daylight-saving flag changes (Nuuk, October
                    // 2023), so every wall-clock reading near it occurs
                    // once. `jiff` resolves some of these to an instant that
                    // does not read back as the same wall clock; the
                    // round-trip test below covers them instead.
                    continue;
                }
                // Wall-clock readings across the change: inside a gap or
                // overlap, at its edges, and an hour either side.
                let edge_before = second + i64::from(before);
                let edge_after = second + i64::from(after);
                for local in [
                    edge_before - 3600,
                    edge_before - 1,
                    edge_before,
                    edge_before + 1,
                    (edge_before + edge_after) / 2,
                    edge_after - 1,
                    edge_after,
                    edge_after + 1,
                    edge_after + 3600,
                ] {
                    let civil: DateTime = Timestamp::from_second(local)
                        .unwrap()
                        .to_zoned(JiffZone::UTC)
                        .datetime();
                    let expected = theirs
                        .to_ambiguous_timestamp(civil)
                        .compatible()
                        .unwrap()
                        .as_second();
                    assert_eq!(
                        ours.utc_from_local(local),
                        expected,
                        "{name} at local {local}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_wall_clock_reading_that_occurs_reads_back_as_itself() {
        // Every local reading outside a gap names an instant whose offset
        // turns it back into the same reading.
        let low = year_start(1900);
        let high = year_start(2101);
        for name in bundled_names() {
            let (ours, theirs) = jiff_zone_pair(name);
            let changes: Vec<i64> = theirs
                .following(Timestamp::from_second(low).unwrap())
                .map(|transition| transition.timestamp().as_second())
                .take_while(|second| *second < high)
                .collect();
            for second in changes {
                for delta in [-7200, -3601, -1, 0, 1, 3599, 7200] {
                    let utc = second + delta;
                    let local = utc + i64::from(ours.offset_at(utc));
                    let back = ours.utc_from_local(local);
                    assert_eq!(
                        back + i64::from(ours.offset_at(back)),
                        local,
                        "{name} at {utc}"
                    );
                }
            }
        }
    }

    #[test]
    fn new_york_follows_its_clock_changes() {
        let zone = resolve("America/New_York").unwrap();
        // 2024-03-10 07:00 UTC: 02:00 EST becomes 03:00 EDT.
        let spring = days_from_civil(2024, 3, 10) * DAY + 7 * 3600;
        assert_eq!(zone.offset_at(spring - 1), -5 * 3600);
        assert_eq!(zone.offset_at(spring), -4 * 3600);
        // 2024-11-03 06:00 UTC: 02:00 EDT becomes 01:00 EST.
        let autumn = days_from_civil(2024, 11, 3) * DAY + 6 * 3600;
        assert_eq!(zone.offset_at(autumn - 1), -4 * 3600);
        assert_eq!(zone.offset_at(autumn), -5 * 3600);
        // 02:30 on 10 March never happens: it reads as 03:30 EDT.
        let local = days_from_civil(2024, 3, 10) * DAY + 2 * 3600 + 1800;
        assert_eq!(zone.utc_from_local(local), spring + 1800);
        // 01:30 on 3 November happens twice: the earlier, EDT.
        let local = days_from_civil(2024, 11, 3) * DAY + 3600 + 1800;
        assert_eq!(zone.utc_from_local(local), autumn - 1800);
        // The footer rule, decades past the last explicit transition.
        let summer_2090 = days_from_civil(2090, 7, 1) * DAY;
        assert_eq!(zone.offset_at(summer_2090), -4 * 3600);
    }

    #[test]
    fn a_zone_that_never_changed_its_offset_is_that_fixed_offset() {
        assert_eq!(resolve("Etc/UTC"), Some(TimeZone::Fixed(0)));
        assert_eq!(resolve("utc"), Some(TimeZone::Fixed(0)));
        assert_eq!(resolve("Etc/GMT+5"), Some(TimeZone::Fixed(-5 * 3600)));
        // Tokyo keeps UTC+9 today but kept other offsets before 1952.
        assert!(matches!(resolve("Asia/Tokyo"), Some(TimeZone::Rules(_))));
        assert!(matches!(
            resolve("America/New_York"),
            Some(TimeZone::Rules(_))
        ));
    }

    #[test]
    fn names_resolve_without_regard_to_case_and_unknown_ones_do_not() {
        assert!(resolve("america/new_york").is_some());
        assert!(resolve(" Asia/Tokyo ").is_some());
        assert_eq!(resolve("UTC-5"), Some(TimeZone::Fixed(-5 * 3600)));
        for name in ["", "America/NewYork", "Mars/Olympus", "UTC+15", "New York"] {
            assert_eq!(resolve(name), None, "{name:?}");
        }
    }
}

#[test]
fn malformed_tzif_is_refused_and_never_panics() {
    // Truncations and single-byte corruptions of a real zone.
    #[cfg(feature = "bundled")]
    {
        let (_, tzif) = bundled_tzif("Europe/Berlin").unwrap();
        for end in 0..tzif.len() {
            if let Some(zone) = Zone::from_tzif(&tzif[..end]) {
                let _ = zone.offset_at(0);
            }
        }
        let mut copy: Vec<u8> = tzif.to_vec();
        for at in 0..copy.len() {
            let original = copy[at];
            for value in [0, 0xFF, b'\n', original.wrapping_add(1)] {
                copy[at] = value;
                if let Some(zone) = Zone::from_tzif(&copy) {
                    for second in [i64::MIN, -1, 0, 1, 1_700_000_000, i64::MAX] {
                        let _ = zone.offset_at(second);
                        let _ = TimeZone::Rules(zone).utc_from_local(second);
                    }
                }
            }
            copy[at] = original;
        }
    }
    assert_eq!(Zone::from_tzif(b""), None);
    assert_eq!(Zone::from_tzif(b"TZif"), None);
}

#[test]
fn posix_rules_parse_the_forms_tzif_footers_use() {
    for rule in [
        "EST5EDT,M3.2.0,M11.1.0",
        "<+0545>-5:45",
        "AEST-10AEDT,M10.1.0,M4.1.0/3",
        "<-03>3<-02>,M3.2.0/-2,M11.1.0/-1",
        "IST-2IDT,M3.4.4/26,M10.5.0",
        "EST5EDT,0/0,J365/25",
        "XXX3YYY,J60,300/1:30:15",
    ] {
        assert!(Posix::parse(rule.as_bytes()).is_some(), "{rule}");
    }
    let mut bad: Vec<String> = [
        "",
        "E5",
        "EST",
        "EST5EDT",
        "EST5EDT,M13.1.0,M11.1.0",
        "EST5EDT,M3.6.0,M11.1.0",
        "EST5EDT,J0,J365",
        "EST5EDT,366,1",
        "EST25",
        "EST5EDT,M3.2.0,M11.1.0,",
        "<AB>5",
    ]
    .iter()
    .map(|s| String::from(*s))
    .collect();
    bad.push(format!("EST5EDT,M3.2.0/{},M11.1.0", 168));
    for rule in &bad {
        assert!(Posix::parse(rule.as_bytes()).is_none(), "{rule}");
    }
}

#[test]
fn civil_dates_round_trip() {
    for days in (-1_000_000..1_000_000).step_by(997) {
        let (year, month, day) = civil_from_days(days);
        assert_eq!(days_from_civil(year, month, day), days);
    }
    assert_eq!(civil_from_days(0), (1970, 1, 1));
    assert_eq!(
        days_from_civil(2024, 2, 29) + 1,
        days_from_civil(2024, 3, 1)
    );
    assert_eq!(weekday_of(days_from_civil(2024, 1, 25)), 4);
}

/// The one period of `hours`.
fn day_session(hours: &str) -> DaySession {
    match session_shape(hours) {
        Some(SessionShape::SinglePeriod(session)) => session,
        other => panic!("{hours}: {other:?}"),
    }
}

#[test]
fn a_session_with_one_period_keeps_its_hours_and_days() {
    assert!(session_shape("0930-1600").is_some_and(SessionShape::within_one_day));
    assert_eq!(
        session_shape("0900-1130,1230-1500"),
        Some(SessionShape::SeveralPeriods(TradingDay {
            open_minute: 540,
            close_minute: 900,
            days: 0b111_1111,
            week: None,
        }))
    );
    assert_eq!(
        session_shape("0930-1600,0930-1600"),
        Some(SessionShape::SeveralPeriods(TradingDay {
            open_minute: 570,
            close_minute: 960,
            days: 0b111_1111,
            week: None,
        }))
    );
    for hours in [
        "24x7",
        "0000-0000",
        "1700-1600",
        "0930-0000",
        "1700-1700",
        "",
    ] {
        let shape = session_shape(hours).expect(hours);
        assert!(!shape.within_one_day(), "{hours}: {shape:?}");
    }
    // Digit 1 is Sunday.
    assert_eq!(day_session("0930-1600:1").hours.days, 0b000_0001);
    assert_eq!(day_session("0930-1600:23456").hours.days, 0b011_1110);
    assert_eq!(day_session("0930-1600").hours.days, 0b111_1111);
}

/// Widths in minutes against the open and close minute of the bucket that
/// holds each bar of a `0930-1600` day, worked out by walking the buckets.
#[test]
fn buckets_start_at_the_sessions_open_and_end_at_its_close() {
    const MINUTE: i64 = 60_000;
    let session = day_session("0930-1600:23456");
    for offset in [0, -5 * 3600, 5 * 3600 + 1800, 14 * 3600, -(14 * 3600)] {
        let zone = TimeZone::Fixed(offset);
        // Thursday 2024-01-04, local midnight.
        let midnight = 19_726 * 86_400_000 - i64::from(offset) * 1000;
        for width in [1, 7, 15, 45, 60, 90, 240, 389, 390, 391, 720, 1439] {
            let (mut open, close) = (570, 960);
            while open < close {
                let end = (open + width).min(close);
                let expected = SessionBucket {
                    open_ms: midnight + open * MINUTE,
                    close_ms: midnight + end * MINUTE,
                };
                for time in [
                    expected.open_ms,
                    expected.open_ms + 1,
                    (expected.open_ms + expected.close_ms) / 2,
                    expected.close_ms - 1,
                ] {
                    assert_eq!(
                        session.bucket(&zone, time, width * MINUTE),
                        Ok(expected),
                        "offset {offset}, width {width}, time {time}"
                    );
                }
                open = end;
            }
            for outside in [570 * MINUTE - 1, 960 * MINUTE, 0, 1439 * MINUTE] {
                assert_eq!(
                    session.bucket(&zone, midnight + outside, width * MINUTE),
                    Err(SessionMiss::Outside)
                );
                assert!(!session.holds(&zone, midnight + outside), "{outside}");
            }
        }
        assert!(session.holds(&zone, midnight + 570 * MINUTE));
        assert!(session.holds(&zone, midnight + 960 * MINUTE - 1));
        // Saturday and Sunday do not trade; Monday does.
        let noon = midnight + 720 * MINUTE;
        for (days, trades) in [(1, true), (2, false), (3, false), (4, true)] {
            let bucket = session.bucket(&zone, noon + days * 86_400_000, 60 * MINUTE);
            assert_eq!(bucket.is_ok(), trades, "{days} days after Thursday");
            assert_eq!(session.holds(&zone, noon + days * 86_400_000), trades);
        }
    }
}

#[test]
fn buckets_at_extreme_times_and_widths_do_not_panic() {
    let session = day_session("0000-2359");
    for time in [i64::MIN, i64::MIN + 1, -1, 0, 1, i64::MAX - 1, i64::MAX] {
        for width in [i64::MIN, -1, 0, 1, 60_000, i64::MAX] {
            for offset in [0, i32::MIN, i32::MAX, -18_000] {
                let _ = session.bucket(&TimeZone::Fixed(offset), time, width);
            }
        }
    }
}

/// Every bucket of a day, by its number, is the one that holds its own open;
/// the day and number of a bar lead back to its bucket.
#[test]
fn buckets_are_numbered_from_the_open_of_each_day() {
    const MINUTE: i64 = 60_000;
    let session = day_session("0930-1600:23456");
    let zone = TimeZone::Fixed(-5 * 3600);
    let thursday = 19_726;
    for (width, per_day) in [(5, 78), (60, 7), (45, 9), (240, 2), (390, 1), (720, 1)] {
        assert_eq!(session.buckets_per_day(width * MINUTE), per_day, "{width}");
        for index in 0..per_day {
            let bucket = session
                .bucket_on(&zone, thursday, index, width * MINUTE)
                .expect("a trading day");
            for time in [bucket.open_ms, bucket.close_ms - 1] {
                assert_eq!(session.bucket(&zone, time, width * MINUTE), Ok(bucket));
                assert_eq!(
                    session.position(&zone, time, width * MINUTE),
                    (thursday, index)
                );
            }
        }
        // One past the last bucket is after the close.
        assert_eq!(
            session.bucket_on(&zone, thursday, per_day, width * MINUTE),
            Err(SessionMiss::Outside)
        );
    }
    // Thursday, Friday, the weekend, Monday.
    let trades: Vec<bool> = (0..5)
        .map(|day| session.hours.trades_on(thursday + day))
        .collect();
    assert_eq!(trades, [true, true, false, false, true]);
}

#[test]
fn trading_days_are_counted_by_weekday() {
    // Against a walk over the calendar, for every set of weekdays.
    for days in 1..128_u8 {
        let digits: String = (1..=7_u8)
            .filter(|digit| days >> (digit - 1) & 1 == 1)
            .map(|digit| char::from(b'0' + digit))
            .collect();
        let session = day_session(&format!("0930-1600:{digits}"));
        let trading: Vec<i64> = (19_600..19_900)
            .filter(|day| session.hours.trades_on(*day))
            .collect();
        let from = trading.len() / 2;
        for (place, day) in trading.iter().enumerate() {
            let steps = place as i64 - from as i64;
            assert_eq!(
                session.hours.after(trading[from], steps),
                *day,
                "{digits}: {steps}"
            );
            if steps >= 0 {
                assert_eq!(
                    session.trading_days_between(trading[from], *day),
                    steps,
                    "{digits}"
                );
            }
        }
        // From any day, one without trading too, the count ends on a day that
        // trades.
        for start in 19_750..19_757_i64 {
            let after = trading.partition_point(|day| *day <= start);
            let before = trading.partition_point(|day| *day < start);
            assert_eq!(session.hours.after(start, 0), start);
            for steps in 1..=20_usize {
                assert_eq!(
                    session.hours.after(start, steps as i64),
                    trading[after + steps - 1],
                    "{digits}: {steps} after {start}"
                );
                assert_eq!(
                    session.hours.after(start, -(steps as i64)),
                    trading[before - steps],
                    "{digits}: {steps} before {start}"
                );
            }
        }
        // A day without trading may be the end of the count.
        assert_eq!(
            session.trading_days_between(trading[from], trading[from] + 700),
            100 * i64::from(days.count_ones())
        );
    }
}

#[cfg(feature = "bundled")]
#[test]
fn buckets_follow_the_clock_of_their_own_date() {
    const MINUTE: i64 = 60_000;
    let zone = resolve("America/New_York").expect("a zone");
    let session = day_session("0930-1600:23456");
    // The clocks changed on Sunday 2024-03-10 and Sunday 2024-11-03. Friday
    // before and Monday after: 09:30 is another instant, and each day's
    // buckets start there.
    for (time, open, close) in [
        (
            1_709_908_200_000_i64,
            1_709_908_200_000_i64,
            1_709_911_800_000_i64,
        ),
        (1_709_930_700_000, 1_709_929_800_000, 1_709_931_600_000),
        (1_710_163_800_000, 1_710_163_800_000, 1_710_167_400_000),
        (1_730_490_300_000, 1_730_489_400_000, 1_730_491_200_000),
        (1_730_730_600_000, 1_730_730_600_000, 1_730_734_200_000),
    ] {
        assert_eq!(
            session.bucket(&zone, time, 60 * MINUTE),
            Ok(SessionBucket {
                open_ms: open,
                close_ms: close
            }),
            "{time}"
        );
        let (day, index) = session.position(&zone, time, 60 * MINUTE);
        assert_eq!(
            session
                .bucket_on(&zone, day, index, 60 * MINUTE)
                .map(|b| b.open_ms),
            Ok(open),
            "{time}"
        );
    }
    // A session that holds the changed hour has no buckets on that day only.
    let night = day_session("0100-0900");
    for (time, miss) in [
        (1_709_967_600_000_i64, None),
        (1_710_050_400_000, Some(SessionMiss::ClockChange)),
        (1_710_140_400_000, None),
    ] {
        let bucket = night.bucket(&zone, time, 60 * MINUTE);
        assert_eq!(bucket.err(), miss, "{time}: {bucket:?}");
    }
}

#[cfg(feature = "bundled")]
#[test]
fn a_session_the_clock_repeats_has_no_settled_buckets_on_that_day() {
    const MINUTE: i64 = 60_000;
    let zone = resolve("America/New_York").expect("a zone");
    // Sunday 3 November 2024: the hour from 01:00 came twice, first at 05:00
    // UTC. The hours before and after it came once.
    let sunday = days_from_civil(2024, 11, 3);
    for (hours, twice) in [
        ("0100-0200", true),
        ("0130-0145", true),
        // Opens twice and closes once: the first opening already has none.
        ("0130-0900", true),
        ("0000-0059", false),
        ("0000-0100", false),
        ("0200-0300", false),
        ("0930-1600", false),
    ] {
        let session = day_session(hours);
        assert_eq!(session.opens_twice(&zone, sunday), twice, "{hours}");
        let bucket = session.bucket_on(&zone, sunday, 0, 15 * MINUTE);
        let miss = twice.then_some(SessionMiss::ClockChange);
        assert_eq!(bucket.err(), miss, "{hours}");
        for day in [sunday - 1, sunday + 1] {
            assert!(!session.opens_twice(&zone, day), "{hours}");
            assert!(session.bucket_on(&zone, day, 0, 15 * MINUTE).is_ok());
        }
    }
    // The hour from 02:00 on 10 March 2024 never came: nothing opens twice.
    let march = days_from_civil(2024, 3, 10);
    for hours in ["0100-0200", "0200-0300", "0300-0400"] {
        assert!(!day_session(hours).opens_twice(&zone, march), "{hours}");
        assert!(!day_session(hours).closes_twice(&zone, march), "{hours}");
    }
}

#[cfg(feature = "bundled")]
#[test]
fn a_clock_that_goes_back_over_the_close_reads_it_twice() {
    let zone = resolve("America/New_York").expect("a zone");
    let sunday = days_from_civil(2024, 11, 3);
    for (hours, twice) in [
        ("0000-0130", true),
        ("0000-0200", true),
        // The last moment is 00:59:59.999, which came once.
        ("0000-0100", false),
        ("0000-0101", true),
        ("0200-0300", false),
        ("0930-1600", false),
    ] {
        let session = day_session(hours);
        assert_eq!(session.closes_twice(&zone, sunday), twice, "{hours}");
        for day in [sunday - 1, sunday + 1] {
            assert!(!session.closes_twice(&zone, day), "{hours}");
        }
    }
    // In Cairo the last hour of Thursday 31 October 2024 came twice.
    let zone = resolve("Africa/Cairo").expect("a zone");
    let thursday = days_from_civil(2024, 10, 31);
    assert!(day_session("0000-2359").closes_twice(&zone, thursday));
    assert!(!day_session("0000-2300").closes_twice(&zone, thursday));
}

#[test]
fn a_daily_bar_is_dated_by_the_last_period_of_its_session() {
    for (hours, end) in [
        (" 0930-1600:23456 ", Some(960)),
        ("0930-1600 ", Some(960)),
        ("0900-1130,1230-1500:23456", Some(900)),
        // The evening before opens the trading day.
        ("2100-2300,0900-1130,1330-1500:23456", Some(900)),
        ("", None),
        ("24x7", None),
        ("0000-0000", None),
        ("0000-0000:23456", Some(1440)),
        ("1700-1600", None),
        ("0900-1130,2200-0200", None),
        ("0900-1130,", None),
        ("0900-1130:8", None),
    ] {
        let daily = session_shape(hours).and_then(SessionShape::daily_hours);
        assert_eq!(daily.map(|day| day.close_minute), end, "{hours:?}");
    }
}

#[cfg(feature = "bundled")]
#[test]
fn a_daily_bar_covers_the_same_day_however_it_is_stamped() {
    // The open can be in the evening before.
    for (zone, hours, open) in [
        ("America/New_York", "0930-1600:23456", 570),
        // Ends at 20:00, which is past midnight in UTC.
        ("America/New_York", "0400-2000:23456", 240),
        ("Europe/London", "0800-1630:23456", 480),
        ("Asia/Kolkata", "0915-1530:23456", 555),
        ("Asia/Tokyo", "0900-1130,1230-1500:23456", 540),
        ("Asia/Shanghai", "2100-2300,0900-1130,1330-1500:23456", -180),
        ("Pacific/Auckland", "1000-1645:23456", 600),
        ("UTC-11", "0930-1600", 570),
    ] {
        let zone = resolve(zone).expect(zone);
        let daily = session_shape(hours).and_then(SessionShape::daily_hours);
        let daily = daily.expect(hours);
        let end = daily.close_minute;
        let at = |day: i64, minute: i64| zone.utc_from_local(day * 86_400 + minute * 60) * 1000;
        // A year and a half, with every clock change in it.
        for day in 20_400..20_950 {
            let last = at(day, i64::from(end) - 1);
            for stamp in [day * DAY_MS, at(day, 0), at(day, open), last] {
                assert_eq!(daily.date_of(&zone, stamp), day, "{hours}: {stamp}");
            }
            // Once the day has ended, a bar can only be the next one's.
            let ended = at(day, i64::from(end));
            if ended.rem_euclid(DAY_MS) != 0 {
                assert_eq!(daily.date_of(&zone, ended), day + 1, "{hours}");
            }
        }
    }
}

/// `YYYY-MM-DD` as days since 1970-01-01.
#[cfg(feature = "bundled")]
fn date(text: &str) -> i64 {
    let number = |range: std::ops::Range<usize>| text[range].parse::<i64>().expect("digits");
    days_from_civil(number(0..4), number(5..7), number(8..10))
}

/// `YYYY-MM-DD HH:MM` on the clock of `zone`, as epoch milliseconds.
#[cfg(feature = "bundled")]
fn at(zone: &TimeZone<'_>, text: &str) -> i64 {
    let number = |range: std::ops::Range<usize>| text[range].parse::<i64>().expect("digits");
    let seconds = date(text) * DAY + number(11..13) * 3600 + number(14..16) * 60;
    zone.utc_from_local(seconds) * 1000
}

#[cfg(feature = "bundled")]
fn zone(name: &str) -> TimeZone<'static> {
    resolve(name).expect("a time zone")
}

#[cfg(feature = "bundled")]
const WEEK_MS: i64 = 7 * DAY_MS;

/// Weekly and monthly bars, without any supplied close. The columns are the
/// session, the exchange, the chart, and then on the exchange's clock where the bar
/// opens and closes, the date that groups it, and where the next bar opens.
#[cfg(feature = "bundled")]
const CALENDAR_BARS: &str = "
1700-1700:23456 | America/New_York | 1W | 2024-01-07 17:00 | 2024-01-12 17:00 | 2024-01-12 | 2024-01-14 17:00
1700-1600:23456 | America/Chicago | 1W | 2024-01-07 17:00 | 2024-01-12 16:00 | 2024-01-12 | 2024-01-14 17:00
1700-1700:23456 | America/New_York | 1M | 2024-01-31 17:00 | 2024-02-29 17:00 | 2024-02-29 | 2024-02-29 17:00
1700-0000:23456 | America/New_York | 1W | 2024-01-08 17:00 | 2024-01-13 00:00 | 2024-01-12 | 2024-01-15 17:00

Monday's trading day opens on Friday evening.
2100-0230,0900-1500:23456 | Asia/Shanghai | 1W | 2024-01-05 21:00 | 2024-01-12 15:00 | 2024-01-12 | 2024-01-12 21:00
2100-0230,0900-1500:23456 | Asia/Shanghai | 1M | 2024-03-29 21:00 | 2024-04-30 15:00 | 2024-04-30 | 2024-04-30 21:00

The session opens at 00:00 UTC, which is an instant here and not a date.
0900-0830:23456 | Asia/Tokyo | 1W | 2024-01-21 09:00 | 2024-01-26 08:30 | 2024-01-26 | 2024-01-28 09:00
0900-0830:23456 | Asia/Tokyo | 1M | 2024-02-29 09:00 | 2024-03-29 08:30 | 2024-03-29 | 2024-03-31 09:00
2000-1700:23456 | America/New_York | 1W | 2024-10-27 20:00 | 2024-11-01 17:00 | 2024-11-01 | 2024-11-03 20:00

Two periods within one day.
0900-1130,1230-1500:23456 | Asia/Tokyo | 1W | 2024-01-08 09:00 | 2024-01-12 15:00 | 2024-01-12 | 2024-01-15 09:00
0900-1130,1230-1500:23456 | Asia/Tokyo | 1M | 2024-06-03 09:00 | 2024-06-28 15:00 | 2024-06-28 | 2024-07-01 09:00

One period: stamped at its open, at 00:00 UTC, on the Sunday or the Saturday
before it, and on a Tuesday after a holiday.
0930-1600:23456 | America/New_York | 1W | 2024-01-08 09:30 | 2024-01-12 16:00 | 2024-01-12 | 2024-01-15 09:30
0930-1600:23456 | America/New_York | 1W | 2024-01-07 19:00 | 2024-01-12 16:00 | 2024-01-12 | 2024-01-14 19:00
0930-1600:23456 | America/New_York | 1W | 2024-01-07 00:00 | 2024-01-12 16:00 | 2024-01-12 | 2024-01-14 00:00
0930-1600:23456 | America/New_York | 1M | 2024-06-01 00:00 | 2024-06-28 16:00 | 2024-06-28 | 2024-07-01 00:00
0930-1600:23456 | America/New_York | 1W | 2024-01-02 09:30 | 2024-01-05 16:00 | 2024-01-05 | 2024-01-08 09:30

The week starts on Sunday, also when that was a holiday.
1000-1500:12345 | Asia/Riyadh | 1W | 2024-01-07 10:00 | 2024-01-11 15:00 | 2024-01-11 | 2024-01-14 10:00
1000-1500:12345 | Asia/Riyadh | 1W | 2024-01-08 10:00 | 2024-01-11 15:00 | 2024-01-11 | 2024-01-14 10:00
1000-1500:12345 | Asia/Riyadh | 2W | 2024-01-07 10:00 | 2024-01-18 15:00 | 2024-01-18 | 2024-01-21 10:00

Around the clock, on some days and on all.
0000-0000:23456 | UTC | 1W | 2024-01-08 00:00 | 2024-01-13 00:00 | 2024-01-12 | 2024-01-15 00:00
24x7 | America/New_York | 1M | 2024-01-31 19:00 | 2024-02-29 19:00 | 2024-02-29 | 2024-02-29 19:00
24x7 | America/New_York | 1M | 2024-02-01 00:00 | 2024-03-01 00:00 | 2024-02-29 | 2024-03-01 00:00
24x7 | Asia/Tokyo | 1M | 2024-03-01 09:00 | 2024-04-01 09:00 | 2024-03-31 | 2024-04-01 09:00
24x7 | Europe/London | 1M | 2024-09-01 01:00 | 2024-10-01 01:00 | 2024-09-30 | 2024-10-01 01:00
24x7 | UTC | 1W | 2024-01-07 00:00 | 2024-01-14 00:00 | 2024-01-13 | 2024-01-14 00:00

No session is declared.
 | America/New_York | 1W | 2024-01-07 19:00 | 2024-01-14 19:00 | 2024-01-14 | 2024-01-14 19:00
 | America/New_York | 1W | 2024-01-07 17:00 | 2024-01-14 17:00 | 2024-01-14 | 2024-01-14 17:00
 | UTC | 1M | 2024-02-01 00:00 | 2024-03-01 00:00 | 2024-02-29 | 2024-03-01 00:00
 | UTC | 1W | 2024-01-08 14:30 | 2024-01-15 14:30 | 2024-01-14 | 2024-01-15 14:30
 | UTC | 1M | 2024-01-02 14:30 | 2024-02-01 14:30 | 2024-01-31 | 2024-02-01 14:30

Blocks of weeks count from the first Monday of the year, and the last one is
short. A host can count its blocks from another week, and from Sunday.
24x7 | UTC | 2W | 2024-01-01 00:00 | 2024-01-15 00:00 | 2024-01-14 | 2024-01-15 00:00
24x7 | UTC | 2W | 2024-12-30 00:00 | 2025-01-06 00:00 | 2025-01-05 | 2025-01-06 00:00
24x7 | UTC | 2W | 2024-01-08 00:00 | 2024-01-22 00:00 | 2024-01-21 | 2024-01-22 00:00
24x7 | UTC | 4W | 2024-02-05 00:00 | 2024-03-04 00:00 | 2024-03-03 | 2024-03-04 00:00
24x7 | UTC | 2W | 2024-01-07 00:00 | 2024-01-21 00:00 | 2024-01-20 | 2024-01-21 00:00
";

#[cfg(feature = "bundled")]
#[test]
fn a_calendar_bar_ends_with_the_last_session_of_its_period() {
    let mut rows = 0;
    for row in CALENDAR_BARS.lines().filter(|row| row.contains('|')) {
        let cells: std::vec::Vec<&str> = row.split('|').map(str::trim).collect();
        let [hours, name, chart, open, close, last, next] = cells[..] else {
            panic!("{row}");
        };
        let zone = zone(name);
        let shape = session_shape(hours).expect("a session");
        let (count, unit) = chart.split_at(chart.len() - 1);
        let count = count.parse().expect("a number");
        let period = match unit {
            "W" => CalendarPeriod::Weeks(count),
            _ => CalendarPeriod::Months(count),
        };
        let (width, open) = (count * WEEK_MS, at(&zone, open));
        let closes = shape.chart_close(&zone, open, width, Some(period));
        assert_eq!(closes, Some(at(&zone, close)), "close of {row}");
        let last_date = shape.last_date(&zone, open, period);
        assert_eq!(last_date, date(last), "last date of {row}");
        let opens = shape.next_open(&zone, open, Some(period));
        assert_eq!(opens, Some(at(&zone, next)), "next open of {row}");
        rows += 1;
    }
    assert_eq!(rows, 35);
}

/// Whatever the session, the zone and the stamp, a bar closes after its open,
/// at most four days before the next bar opens and never after it. Its last date
/// comes before the next bar's, and the projected open is the real one.
#[cfg(feature = "bundled")]
#[test]
fn every_calendar_bar_closes_between_its_open_and_the_next_one() {
    use CalendarPeriod::{Months, Weeks};
    let sessions = [
        "",
        "24x7",
        "0000-0000:23456",
        "0930-1600:23456",
        "0900-1130,1230-1500:23456",
        "1700-1700:23456",
        "1700-1600:23456",
        "2000-1700:23456",
        "2100-0230,0900-1500:23456",
        "1000-1700:12345",
        "0900-1500,2100-0230:23456",
    ];
    let zones = [
        "UTC",
        "America/New_York",
        "Europe/London",
        "Asia/Tokyo",
        "Australia/Sydney",
        "Asia/Riyadh",
    ];
    for hours in sessions {
        let shape = session_shape(hours).expect("a session");
        let trading = shape.trading_day();
        // Days by which weeks start before Monday. A market that trades every day
        // can count them from Sunday.
        let shifts: &[i64] = match trading.map(TradingDay::first_weekday) {
            None => &[0, 1],
            Some(first) => &[1 - first.expect("closed days")],
        };
        for (name, &shift) in zones
            .iter()
            .flat_map(|name| shifts.iter().map(move |s| (name, s)))
        {
            let zone = zone(name);
            for period in [Weeks(1), Weeks(3), Months(1), Months(3)] {
                // The first dates of the periods from 2023 on.
                let mut starts = std::vec![match period {
                    Weeks(_) => days_from_civil(2023, 1, 2) - shift,
                    Months(_) => days_from_civil(2023, 1, 1),
                }];
                while starts.len() < 40 {
                    let day = *starts.last().expect("a date");
                    starts.push(match period {
                        Weeks(weeks) => {
                            week_end(week_bucket_of_day(day + shift, weeks), weeks) - shift
                        }
                        Months(months) => month_start(day, months),
                    });
                }
                let first = |day: i64| trading.map_or(day, |hours| hours.after(day - 1, 1));
                let stamps: [&dyn Fn(i64) -> i64; 3] = [
                    // The session's open, or local midnight without one.
                    &|day| match trading {
                        Some(hours) => hours.opens_on(&zone, first(day)).expect("an open"),
                        None => zone.utc_from_local(day * DAY) * 1000,
                    },
                    // The date as 00:00 UTC.
                    &|day| first(day) * DAY_MS,
                    // 17:00 on the evening before, for hours that are not known.
                    &|day| zone.utc_from_local((day - 1) * DAY + 17 * 3600) * 1000,
                ];
                let kinds = if trading.is_none() { 3 } else { 2 };
                for (kind, stamp) in stamps[..kinds].iter().enumerate() {
                    for pair in starts.windows(2) {
                        let (open, next) = (stamp(pair[0]), stamp(pair[1]));
                        let label = format!("{hours:?} {name} stamp {kind}, day {}", pair[0]);
                        let close = shape.chart_close(&zone, open, WEEK_MS, Some(period));
                        let close = close.expect("a close");
                        assert!(close > open, "{label}: closes {close}, opens {open}");
                        // A stamp of 00:00 UTC can lie before the real open.
                        let real = if kind == 1 {
                            stamps[0](pair[1]).max(next)
                        } else {
                            next
                        };
                        // 00:00 UTC can be local midnight or the session's open too,
                        // and one bar cannot tell which of them its feed keeps to
                        // when the clock changes.
                        let offset = |time: i64| zone.offset_at(time / 1000);
                        let instant = offset(open) == 0 || stamps[0](pair[0]) == open;
                        if kind == 1 && instant && offset(open) != offset(next) {
                            continue;
                        }
                        assert!(close <= real, "{label}: closes {close}, next {real}");
                        assert!(next - close <= 4 * DAY_MS, "{label}: closes {close}");
                        let opens = shape.next_open(&zone, open, Some(period));
                        assert_eq!(opens, Some(next), "{label}");
                        let last = shape.last_date(&zone, open, period);
                        assert!((first(pair[0])..pair[1]).contains(&last), "{label}: {last}");
                    }
                }
            }
        }
    }
}

/// Daily bars without a supplied close: the session, the exchange, and the instants at
/// which the bar opens and closes. Another implementation of the IANA rules gave
/// the instants.
#[cfg(feature = "bundled")]
const DAILY_BARS: &str = "
One period, stamped at its open, at local midnight and at 00:00 UTC.
0930-1600:23456 | America/New_York | 1709908200000 | 1709931600000
0930-1600:23456 | America/New_York | 1709874000000 | 1709931600000
0930-1600:23456 | America/New_York | 1709856000000 | 1709931600000
1000-1600:23456 | Australia/Sydney | 1705276800000 | 1705294800000

The clock changes between two bars.
0930-1600:23456 | America/New_York | 1710163800000 | 1710187200000
0930-1600:23456 | America/New_York | 1730467800000 | 1730491200000
0930-1600:23456 | America/New_York | 1730730600000 | 1730754000000

The clock changes inside the session, which lasts 21, 24 and 25 hours.
0100-2300 | America/New_York | 1710050400000 | 1710126000000
0100-2300 | America/New_York | 1730606400000 | 1730692800000
0930-0000 | America/New_York | 1730606400000 | 1730696400000

The session ends after 00:00 UTC, so that a stamp of 00:00 UTC comes before
the close of the bar before it.
0400-2000:23456 | America/New_York | 1704790800000 | 1704848400000
0400-2000:23456 | America/New_York | 1704776400000 | 1704848400000
0400-2000:23456 | America/New_York | 1704758400000 | 1704848400000
0400-2000:23456 | America/New_York | 1705050000000 | 1705107600000
0400-2000:23456 | America/New_York | 1705035600000 | 1705107600000
0400-2000:23456 | America/New_York | 1705017600000 | 1705107600000
0400-2000:23456 | America/New_York | 1720512000000 | 1720569600000
0400-2000:23456 | America/New_York | 1720497600000 | 1720569600000
0400-2000:23456 | America/New_York | 1720483200000 | 1720569600000
0400-2000:23456 | America/New_York | 1720771200000 | 1720828800000
0400-2000:23456 | America/New_York | 1720756800000 | 1720828800000
0400-2000:23456 | America/New_York | 1720742400000 | 1720828800000
1700-0000:23456 | America/New_York | 1704758400000 | 1704862800000

A day outside the weekdays, and a stamp exactly at a close.
0930-1600:23456 | America/New_York | 1709994600000 | 1710018000000
0930-0000:23456 | America/New_York | 1709994600000 | 1710046800000
0930-1600:23456 | America/New_York | 1709845200000 | 1709931600000

Two periods within one day.
0900-1130,1230-1500:23456 | Asia/Tokyo | 1709510400000 | 1709532000000
0900-1130,1230-1500:23456 | Asia/Tokyo | 1709478000000 | 1709532000000

The evening before opens the trading day. Friday evening opens Monday's.
1700-1600:23456 | America/Chicago | 1709506800000 | 1709589600000
1700-1600:23456 | America/Chicago | 1709532000000 | 1709589600000
1700-1600:23456 | America/Chicago | 1710108000000 | 1710190800000
1700-1700 | America/New_York | 1710021600000 | 1710104400000
0900-0830:23456 | Asia/Tokyo | 1705795200000 | 1705879800000
2100-0230,0900-1500:23456 | Asia/Shanghai | 1704373200000 | 1704438000000
2100-0230,0900-1500:23456 | Asia/Shanghai | 1704459600000 | 1704697200000
2100-2300,0900-1500:23456 | Asia/Shanghai | 1704373200000 | 1704438000000
2100-2300,0900-1500:23456 | Asia/Shanghai | 1704459600000 | 1704697200000
2100-2300,0900-1130,1330-1500:23456 | Asia/Shanghai | 1704373200000 | 1704438000000
2100-2300,0900-1130,1330-1500:23456 | Asia/Shanghai | 1704459600000 | 1704697200000
";

#[cfg(feature = "bundled")]
#[test]
fn a_daily_bar_ends_with_its_session() {
    let mut rows = 0;
    for row in DAILY_BARS.lines().filter(|row| row.contains('|')) {
        let cells: Vec<&str> = row.split('|').map(str::trim).collect();
        let [hours, name, open, close] = cells[..] else {
            panic!("{row}");
        };
        let shape = session_shape(hours).expect("a session");
        let open: i64 = open.parse().expect("an instant");
        let closes = shape.chart_close(&zone(name), open, DAY_MS, None);
        assert_eq!(closes, Some(close.parse().expect("an instant")), "{row}");
        // The bar still reaches a whole day.
        let reaches = shape.span_end(&zone(name), open, DAY_MS, None);
        assert_eq!(reaches, Some(open + DAY_MS), "{row}");
        rows += 1;
    }
    assert_eq!(rows, 39);
}

/// Without hours that name the end of the day, and in a fixed width of several
/// days, a bar lasts its nominal time.
#[test]
fn a_bar_without_a_known_end_of_day_lasts_its_width() {
    let zone = TimeZone::Fixed(-5 * 3600);
    // 09:30 and 17:00 on the clock of the zone, and 00:00 UTC.
    for open in [1_709_908_200_000, 1_709_589_600_000, 1_709_856_000_000] {
        for hours in [
            "",
            "24x7",
            "0000-0000",
            "0000-0000:23456",
            "0900-1500,2100-0230",
        ] {
            let shape = session_shape(hours).expect("a session");
            let close = shape.chart_close(&zone, open, DAY_MS, None);
            assert_eq!(close, Some(open + DAY_MS), "{hours:?}");
        }
        for hours in ["0930-1600:23456", "0900-1130,1230-1500", "1700-1600"] {
            let shape = session_shape(hours).expect("a session");
            for days in [2, 7, 30] {
                let close = shape.chart_close(&zone, open, days * DAY_MS, None);
                assert_eq!(close, Some(open + days * DAY_MS), "{hours}, {days}D");
            }
        }
    }
    // Near the ends of the range there is a close whenever a whole day fits.
    for hours in [
        "0930-1600:23456",
        "0900-1130,1230-1500",
        "1700-1600:1",
        "24x7",
    ] {
        let shape = session_shape(hours).expect("a session");
        for back in [0, 1, DAY_MS - 1, DAY_MS, 3 * DAY_MS, 9 * DAY_MS] {
            for open in [i64::MIN + back, i64::MAX - back] {
                let close = shape.chart_close(&zone, open, DAY_MS, None);
                assert_eq!(close.is_some(), open.checked_add(DAY_MS).is_some());
                assert!(close.is_none_or(|close| close > open), "{hours}, {open}");
            }
        }
    }
}

/// The evening of a closed day opens the next trading day, also when each period
/// lies within one day. So the bar after Friday evening's opens on Monday evening.
#[cfg(feature = "bundled")]
#[test]
fn the_day_after_a_friday_evening_opens_on_monday_evening() {
    let zone = zone("Asia/Shanghai");
    for (hours, open, next) in [
        (
            "2100-0230,0900-1500:23456",
            "2024-01-05 21:00",
            "2024-01-08 21:00",
        ),
        (
            "2100-2300,0900-1500:23456",
            "2024-01-05 21:00",
            "2024-01-08 21:00",
        ),
        (
            "2100-2300,0900-1500:23456",
            "2024-01-03 21:00",
            "2024-01-04 21:00",
        ),
        // A day that starts and ends on one date. An exchange can trade on a
        // Saturday that its session leaves out.
        ("0930-1600:23456", "2024-01-06 09:30", "2024-01-08 09:30"),
        ("0930-0000:23456", "2024-01-06 09:30", "2024-01-08 09:30"),
    ] {
        let shape = session_shape(hours).expect("a session");
        let opens = shape.next_open(&zone, at(&zone, open), None);
        assert_eq!(opens, Some(at(&zone, next)), "{hours} from {open}");
    }
}

/// In every zone and for each stamp of a day, the bar ends when the exchange's
/// clock reads the end of the session, after its open and not after the next bar's.
#[cfg(feature = "bundled")]
#[test]
fn every_daily_bar_ends_at_the_close_on_the_exchanges_clock() {
    let sessions = [
        "0930-1600:23456",
        "0400-2000",
        "0900-1130,1230-1500:23456",
        "2100-2300,0900-1500:23456",
        "1700-1600:23456",
        "1700-1700",
    ];
    let mut read = 0;
    for name in bundled_names() {
        let zone = zone(name);
        let clock = |time: i64| time.div_euclid(1000) + i64::from(zone.offset_at(time / 1000));
        for hours in sessions {
            let shape = session_shape(hours).expect("a session");
            let trading = shape.trading_day().expect("hours");
            // Two years, on every weekday.
            for day in (19_723..20_454)
                .step_by(5)
                .filter(|&day| trading.trades_on(day))
            {
                let ends = day * DAY + i64::from(trading.close_minute) * 60;
                let stamps = [
                    trading.opens_on(&zone, day).expect("an open"),
                    zone.utc_from_local(day * DAY) * 1000,
                    day * DAY_MS,
                ];
                for (style, open) in stamps.into_iter().enumerate() {
                    let label = format!("{hours} {name} day {day} stamp {style}");
                    // 00:00 UTC can be the open of another trading day, or come after
                    // the session.
                    if style == 2 && (trading.opens_at(clock(open) * 1000) || clock(open) >= ends) {
                        continue;
                    }
                    let close = shape.chart_close(&zone, open, DAY_MS, None);
                    let close = close.expect("a close");
                    assert!(close > open, "{label}: {close}");
                    // The clock can skip the time of the close.
                    let skipped = clock(zone.utc_from_local(ends) * 1000) != ends;
                    assert!(clock(close) == ends || skipped, "{label}: {close}");
                    let instant = style < 2 || clock(open) * 1000 == open;
                    let next = shape.next_open(&zone, open, None).expect("an open");
                    assert!(close <= next || !instant, "{label}: {close}, {next}");
                    read += 1;
                }
            }
        }
    }
    assert!(read > 500_000, "{read}");
}

/// A feed can have a bar of its own for a day that the session leaves out, such as
/// the short Sunday of a currency feed whose bars start at midnight. The bar ends on
/// its own date, before the next one opens.
#[cfg(feature = "bundled")]
#[test]
fn a_daily_bar_on_a_closed_day_ends_on_its_own_date() {
    let sessions = [
        "0930-1600:23456",
        "2100-2300,0900-1500:23456",
        "1700-1600:23456",
        "1700-1700:23456",
        "1800-1700:23456",
    ];
    let mut read = 0;
    for name in bundled_names() {
        let zone = zone(name);
        let clock = |time: i64| time.div_euclid(1000) + i64::from(zone.offset_at(time / 1000));
        let midnight = |day: i64| zone.utc_from_local(day * DAY) * 1000;
        for hours in sessions {
            let shape = session_shape(hours).expect("a session");
            let trading = shape.trading_day().expect("hours");
            // Two years of Saturdays and Sundays.
            for day in (19_723..20_454).filter(|&day| !trading.trades_on(day)) {
                let ends = day * DAY + i64::from(trading.close_minute) * 60;
                for open in [midnight(day), day * DAY_MS] {
                    // Where 00:00 UTC is local midnight, it counts as a local time.
                    let utc = open == day * DAY_MS && clock(open) != day * DAY;
                    let label = format!("{hours} {name} day {day} utc {utc}");
                    // 00:00 UTC can be the open of another trading day, or come after
                    // the session.
                    if utc && (trading.opens_at(clock(open) * 1000) || clock(open) >= ends) {
                        continue;
                    }
                    let close = shape.chart_close(&zone, open, DAY_MS, None);
                    let close = close.expect("a close");
                    let skipped = clock(zone.utc_from_local(ends) * 1000) != ends;
                    assert!(close > open, "{label}: {close}");
                    assert!(clock(close) == ends || skipped, "{label}: {close}");
                    // Monday's bar comes after Sunday's.
                    if trading.trades_on(day + 1) && (utc || clock(open) == day * DAY) {
                        let monday = if utc {
                            open + DAY_MS
                        } else {
                            midnight(day + 1)
                        };
                        assert!(utc || close <= monday, "{label}: {close}");
                        let next = shape.next_open(&zone, open, None);
                        assert_eq!(next, Some(monday), "{label}");
                    }
                    read += 1;
                }
            }
        }
    }
    assert!(read > 100_000, "{read}");
}

#[test]
fn a_dated_trading_week_follows_the_new_first_day() {
    let hours = day_session("1;1000-1500:12345#20251231/2;1000-1500:23456");
    let monday = days_from_civil(2026, 1, 5);
    let calendar = SessionShape::SinglePeriod(hours).week_calendar();
    assert_eq!(calendar.bounds(monday - 1, 1), (monday - 1, monday));
    assert_eq!(calendar.bounds(monday, 1), (monday, monday + 7));
    assert_eq!(calendar.bounds(monday + 6, 1), (monday, monday + 7));
    for day in (monday - 36)..(monday + 36) {
        let trades = |d: i64| (d - monday + i64::from(d < monday)).rem_euclid(7) < 5;
        assert_eq!(hours.hours.trades_on(day), trades(day));
        for steps in -20_i64..=20 {
            let mut expected = day;
            for _ in 0..steps.unsigned_abs() {
                expected += steps.signum();
                while !trades(expected) {
                    expected += steps.signum();
                }
            }
            assert_eq!(hours.hours.after(day, steps), expected, "{day} {steps}");
            if steps >= 0 {
                assert_eq!(hours.trading_days_between(day, expected), steps);
            }
        }
        for weeks in [1, 2, 3, 8] {
            let (start, end) = calendar.bounds(day, weeks);
            assert!(start <= day && day < end);
            assert_eq!(calendar.bounds(start - 1, weeks).1, start);
            assert_eq!(calendar.bounds(end, weeks).0, end);
        }
    }
}

#[test]
fn explicit_weeks_require_a_valid_anchor_and_switch() {
    let sunday = days_from_civil(2025, 1, 5);
    for spec in ["1;1000-1500", "1;1000-1500:12345", "1000-1500:12345"] {
        let cal = session_shape(spec).unwrap().week_calendar();
        assert_eq!(cal.bounds(sunday, 1), (sunday, sunday + 7), "{spec}");
    }
    for invalid in [
        "0;1000-1500",
        "8;1000-1500",
        "1;1000-1500:23456",
        "1;2400-1500",
        "1;1700-1600",
        "1;24x7",
        "1;1000-1500#20260229/2;1000-1500",
        "1;1000-1500#20260105/2;0930-1500",
        "1;1000-1500#20260105/1000-1500",
        "1;1000-1500#20260105/2;1000-1500#20270101/1;1000-1500",
    ] {
        assert!(session_shape(invalid).is_none(), "{invalid}");
        assert!(plain_sessions(invalid).is_none(), "{invalid}");
    }
    let monday = days_from_civil(2026, 1, 5);
    let (one, other) = ("1000-1500:12345", "1000-1500:23456");
    for (spec, plain) in [
        (String::from(one), (one, None)),
        (format!(" 1;{one} "), (one, None)),
        (
            format!("1;{one}#20260101/2;{other}"),
            (one, Some((monday, other))),
        ),
    ] {
        assert_eq!(plain_sessions(&spec), Some(plain), "{spec}");
    }
}
