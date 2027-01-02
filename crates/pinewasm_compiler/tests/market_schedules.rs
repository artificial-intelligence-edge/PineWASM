//! Regular and visible sessions can have different opens and closes.
use pinewasm_compiler::{
    compile, run_program, CompileOptions, IncrementalSession, MarketData, Program, RunOptions,
    RunResult, RuntimeErrorKind, Tick, Value,
};

const MONDAY: i64 = 19_723 * 86_400_000; // 2024-01-01
const MINUTE: i64 = 60_000;
const REG: u8 = 1;
const PRE: u8 = 2;
const POST: u8 = 4;
const FIRST: u8 = 8;
const LAST: u8 = 16;
const OPEN: u8 = 32;
const CLOSE: u8 = 64;

fn program() -> Program {
    let src = r#"//@version=6
indicator("Session periods")
phase = (session.ismarket ? 1 : 0) + (session.ispremarket ? 2 : 0) + (session.ispostmarket ? 4 : 0)
full = (session.isfirstbar ? 8 : 0) + (session.islastbar ? 16 : 0)
regular = (session.isfirstbar_regular ? 32 : 0) + (session.islastbar_regular ? 64 : 0)
plot(phase + full + regular)
plot(session.isfirstbar_regular[1] ? 1 : 0)
"#;
    let result = compile(src, CompileOptions::default());
    assert!(result.success, "{:?}", result.diagnostics);
    result.program.unwrap()
}

fn market(chart: &str, regular: &str, minutes: &[i64]) -> MarketData {
    let p = vec![10.; minutes.len()];
    let mut data = MarketData {
        open: p.clone(),
        high: p.clone(),
        low: p.clone(),
        close: p.clone(),
        volume: p,
        time: minutes.iter().map(|m| MONDAY + m * MINUTE).collect(),
        timeframe: "30".into(),
        ..MarketData::default()
    };
    data.syminfo.session_hours = chart.into();
    data.syminfo.regular_session_hours = regular.into();
    data
}

fn check(out: &RunResult, expected: &[u8]) {
    assert!(out.runtime_errors.is_empty(), "{:?}", out.runtime_errors);
    assert_eq!(out.plots[0].values.len(), expected.len());
    for (i, &flags) in expected.iter().enumerate() {
        assert_eq!(
            out.plots[0].values[i],
            Value::Float(f64::from(flags)),
            "bar {i}"
        );
        if i > 0 {
            assert_eq!(
                out.plots[1].values[i],
                Value::Float(f64::from(expected[i - 1] & OPEN != 0)),
                "history at bar {i}"
            );
        }
    }
}
fn flags(data: &MarketData, expected: &[u8]) {
    check(
        &run_program(&program(), data, &RunOptions::default()),
        expected,
    );
}

#[test]
fn overnight_chart_uses_the_weekday_on_which_it_ends() {
    // Sunday opens Monday's session. Friday evening has no Saturday session.
    let data = market(
        "1800-1700:23456",
        "0930-1600:23456",
        &[
            -420, -360, -30, 0, 540, 570, 930, 960, 990, 1020, 1080, 2040, 2340, 2400, 6840, 9720,
        ],
    );
    flags(
        &data,
        &[
            0,
            PRE | FIRST,
            PRE,
            PRE,
            PRE,
            REG | OPEN,
            REG | CLOSE,
            POST,
            POST | LAST,
            0,
            PRE | FIRST,
            REG | OPEN,
            REG,
            POST,
            0,
            PRE | FIRST,
        ],
    );
}

#[test]
fn an_overnight_regular_period_does_not_reopen_at_midnight() {
    let data = market(
        "1700-1700:23456",
        "1800-1600:23456",
        &[-420, -360, -30, 0, 930, 960, 990, 1020, 1080, 1440],
    );
    flags(
        &data,
        &[
            PRE | FIRST,
            REG | OPEN,
            REG,
            REG,
            REG | CLOSE,
            POST,
            POST | LAST,
            PRE | FIRST,
            REG | OPEN,
            REG,
        ],
    );
}

#[test]
fn lunch_breaks_do_not_close_or_restart_the_day() {
    // Include off-session rows. On Tuesday only the afternoon has a regular trade.
    let data = market(
        "0800-1130,1230-1800:23456",
        "0900-1130,1230-1500:23456",
        &[
            480, 540, 660, 690, 720, 750, 870, 900, 1050, 1920, 2130, 2190, 2340,
        ],
    );
    flags(
        &data,
        &[
            PRE | FIRST,
            REG | OPEN,
            REG,
            0,
            0,
            REG,
            REG | CLOSE,
            POST,
            POST | LAST,
            PRE | FIRST,
            0,
            REG | OPEN,
            POST,
        ],
    );

    let overnight = market(
        "1800-1130,1230-1700:23456",
        "2000-1130,1230-1600:23456",
        &[-360, -240, 0, 660, 690, 750, 930, 990],
    );
    flags(
        &overnight,
        &[
            PRE | FIRST,
            REG | OPEN,
            REG,
            REG,
            0,
            REG,
            REG | CLOSE,
            POST | LAST,
        ],
    );
}

#[test]
fn independent_pre_and_post_periods_and_full_day_charts() {
    let split = market(
        "0400-0800,0930-1600,1630-2000:23456",
        "0930-1600:23456",
        &[240, 450, 480, 570, 930, 960, 990, 1170],
    );
    flags(
        &split,
        &[
            PRE | FIRST,
            PRE,
            0,
            REG | OPEN,
            REG | CLOSE,
            0,
            POST,
            POST | LAST,
        ],
    );
    for chart in ["24x7", "0000-0000"] {
        let full = market(chart, "0900-1600", &[0, 540, 930, 1410, 1440]);
        flags(
            &full,
            &[
                PRE | FIRST,
                REG | OPEN,
                REG | CLOSE,
                POST | LAST,
                PRE | FIRST,
            ],
        );
    }
}

#[test]
fn exchange_offsets_and_host_closes_override_the_nominal_schedule() {
    // New York skips from 01:59 to 03:00 on March 10. Both are in Sunday's session.
    let day = 69 * 1440;
    let mut data = market(
        "1800-1700",
        "2000-1600",
        &[
            day - 60,
            day + 60,
            day + 390,
            day + 420,
            day + 1170,
            day + 1230,
        ],
    );
    data.syminfo.timezone = "America/New_York".into();
    flags(
        &data,
        &[PRE | FIRST, REG | OPEN, REG, REG, REG | CLOSE, POST | LAST],
    );
    let mut early = market("1800-1700:23456", "0930-1600:23456", &[-360, 570, 750]);
    early.time_close = early.time.iter().map(|t| t + 30 * MINUTE).collect();
    early
        .request_time_close
        .insert("D".into(), vec![MONDAY + 780 * MINUTE; 3]);
    flags(&early, &[PRE | FIRST, REG | OPEN, REG | CLOSE | LAST]);
}

#[test]
fn realtime_repeats_keep_the_first_and_last_flags() {
    let data = market("1800-1700:23456", "0930-1600:23456", &[-360, 570, 930]);
    let mut session = IncrementalSession::new(&program(), &data, &RunOptions::default()).unwrap();
    let mut expected = vec![PRE | FIRST, REG | OPEN, REG | CLOSE];
    for (minute, bits) in [(990, POST | LAST), (1080, PRE | FIRST)] {
        let bar_index = expected.len();
        expected.push(bits);
        for is_bar_close in [false, true] {
            let tick = Tick {
                bar_index,
                open: 10.,
                high: 10.,
                low: 10.,
                close: 10.,
                volume: 10.,
                time: MONDAY + minute * MINUTE,
                trading_day: None,
                time_now: None,
                is_bar_close,
                standard_ohlc: None,
            };
            check(&session.advance(&[tick]), &expected);
        }
    }
}

#[test]
fn inconsistent_and_ambiguous_partitions_remain_malformed() {
    for (full, core) in [
        ("0800-1130,1230-1800", "0900-1600"),
        ("0800-1800", "0900-1130,1230-1500"),
        ("0800-1300,1230-1800", "0900-1600"),
        ("1230-1800,0800-1130", "1300-1500"),
        ("0800-1800", "0900-1300,1200-1400"),
        ("1800-1700", "1700-1600"),
        ("1800-1700", "0900-1730"),
        ("1800-1700:23456", "0900-1600:2345"),
        ("1800-0700,0800-1900", "0900-1600"),
        ("24x7", "1700-1600"),
    ] {
        let error = market(full, core, &[540]).validate().unwrap_err();
        assert_eq!(
            error.kind,
            RuntimeErrorKind::MalformedMarketData,
            "{full} / {core}"
        );
    }
}

#[test]
fn a_repeated_hour_cannot_open_the_regular_session_twice() {
    // The New York clock moves back at 06:00 UTC on 2024-11-03.
    let mut data = market(
        "0000-0400:1",
        "0130-0330:1",
        &[240, 300, 330, 360, 390, 480, 510],
    );
    for stamp in &mut data.time {
        *stamp += 307 * 86_400_000;
    }
    data.syminfo.timezone = "America/New_York".into();
    flags(
        &data,
        &[
            PRE | FIRST,
            PRE,
            REG | OPEN,
            REG,
            REG,
            REG | CLOSE,
            POST | LAST,
        ],
    );
}

#[test]
fn a_final_midnight_is_the_end_of_the_visible_day() {
    let data = market("0800-0000:23456", "0900-1700:23456", &[480, 540, 990, 1410]);
    flags(&data, &[PRE | FIRST, REG | OPEN, REG | CLOSE, POST | LAST]);
}

#[test]
fn sparse_trades_cannot_create_a_close_or_restart_at_lunch() {
    // Classify twelve possible half-hour bars once. Test every nonempty
    // subset, including rows in the lunch break and outside trading hours.
    // A first flag depends on the observed trades. A last flag is attached
    // only to the bar that actually reaches the close.
    let slots = [
        (450, 0),
        (480, PRE),
        (510, PRE),
        (540, REG),
        (570, REG),
        (600, 0),
        (630, 0),
        (660, REG),
        (690, REG | CLOSE),
        (720, POST),
        (750, POST | LAST),
        (780, 0),
    ];
    let program = program();
    for selected in 1..1u32 << slots.len() {
        let mut minutes = Vec::new();
        let mut expected = Vec::new();
        let mut visible = false;
        let mut regular = false;
        for (i, (time, mut flags)) in slots.iter().copied().enumerate() {
            if selected & (1 << i) == 0 {
                continue;
            }
            if flags != 0 && !visible {
                visible = true;
                flags |= FIRST;
            }
            if flags & REG != 0 && !regular {
                regular = true;
                flags |= OPEN;
            }
            minutes.push(time);
            expected.push(flags);
        }
        let data = market(
            "0800-1000,1100-1300:23456",
            "0900-1000,1100-1200:23456",
            &minutes,
        );
        check(
            &run_program(&program, &data, &RunOptions::default()),
            &expected,
        );
    }
}
