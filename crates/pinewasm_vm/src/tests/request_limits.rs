//! `calc_bars_count` where a history bar runs more than once, and what the counts cost.
use super::{compile, data_from_close, floats, run};
use crate::{CsilProgram, IncrementalSession, MarketData, RunOptions, Tick};

/// Monday, January 1, 2024, 00:00 UTC.
const START: i64 = 1_704_067_200_000;
const KEY: &str = "security_lower_tf/syminfo.tickerid/60/Close";

/// The days `days`, counted from a Monday, with a range of 2 around rising closes.
fn chart(days: std::ops::Range<usize>) -> MarketData {
    let close: Vec<f64> = days.clone().map(|day| (day + 1) as f64).collect();
    MarketData {
        high: close.iter().map(|close| close + 1.0).collect(),
        low: close.iter().map(|close| close - 1.0).collect(),
        time: days
            .map(|day| START + day as i64 * crate::MS_PER_DAY)
            .collect(),
        timeframe: "1D".into(),
        ..data_from_close(&close)
    }
}

fn plots(program: &CsilProgram, data: &MarketData) -> Vec<Vec<Option<f64>>> {
    let outcome = run(program, data, &RunOptions::default());
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    let plots = outcome.plots.iter();
    plots.map(|plot| floats(&plot.values)).collect()
}

/// While the ticks of a history bar are replayed, a request sees no later bar. The window
/// still ends with the history, and does not move along with the replay. The oracle is
/// a request without a count on a chart that starts with the window.
#[test]
fn replayed_history_ticks_do_not_move_the_window() {
    let source = |flags: &str, count: &str| {
        let r = |timeframe: &str, bars: usize, expression: &str| {
            let count = if count.is_empty() {
                String::new()
            } else {
                format!(", calc_bars_count = {bars}")
            };
            format!("plot(request.security(syminfo.tickerid, {timeframe}, {expression}{count}))\n")
        };
        compile(&format!(
            "//@version=6\nstrategy(\"Replay\"{flags})\nf() =>\n    var float t = 0\n    t += close\n    t\n{}{}{}{}",
            r("\"1W\"", 1, "close"),
            r("\"1W\"", 1, "f() + bar_index"),
            r("\"1D\"", 7, "ta.sma(close, 2)"),
            r("\"\"", 7, "f() + high"),
        ))
    };
    for flags in [
        "",
        ", calc_on_every_history_tick = true",
        ", calc_on_every_history_tick = true, calc_on_order_fills = true",
    ] {
        let counted = plots(&source(flags, "yes"), &chart(0..28));
        let whole = plots(&source(flags, ""), &chart(21..28));
        for (at, (counted, whole)) in counted.iter().zip(&whole).enumerate() {
            assert_eq!(counted[..21], [None; 21], "plot {at}{flags}");
            assert_eq!(counted[21..], whole[..], "plot {at}{flags}");
            assert!(whole[6].is_some());
        }
    }
}

/// The same with the rows of `request.security_lower_tf`, which a replay shows whole.
#[test]
fn replayed_history_ticks_keep_the_intrabar_window() {
    let mut data = chart(0..6);
    let rows = (0..6).map(|bar| vec![f64::from(bar), f64::from(bar) + 0.5]);
    data.security_lower_tf_data
        .insert(KEY.into(), rows.collect());
    for flags in ["", ", calc_on_every_history_tick = true"] {
        let program = compile(&format!("//@version=6\nstrategy(\"Rows\"{flags})\nx = request.security_lower_tf(syminfo.tickerid, \"60\", close, calc_bars_count = 3)\ny = request.security_lower_tf(syminfo.tickerid, \"60\", bar_index, calc_bars_count = 3)\nplot(x.sum())\nplot(y.size())\nplot(y.size() > 0 ? y.last() : -1.0)\n"));
        let plots = plots(&program, &data);
        assert_eq!(
            plots[1],
            [0.0, 0.0, 0.0, 0.0, 1.0, 2.0].map(Some),
            "{flags}"
        );
        assert_eq!(plots[2], [-1.0, -1.0, -1.0, -1.0, 0.0, 2.0].map(Some));
        assert_eq!(plots[0][4..], [Some(4.5), Some(10.5)]);
    }
}

/// A count that a live bar states first is noted again on each tick of the bar. The memory
/// for it is reserved once.
#[test]
fn a_count_reserves_its_memory_once() {
    let mut data = chart(0..10);
    data.security_lower_tf_data
        .insert(KEY.into(), vec![vec![1.0, 2.0]; 11]);
    let program = compile("//@version=6\nindicator(\"Live\")\nfloat x = na\nif barstate.isrealtime\n    x := request.security(syminfo.tickerid, \"1W\", close, calc_bars_count = 1) + request.security_lower_tf(syminfo.tickerid, \"60\", close, calc_bars_count = 3).size()\nplot(x)\n");
    let options = RunOptions::default();
    let mut session = IncrementalSession::new(&program, &data, &options).expect("a session");
    let mut reserved = Vec::new();
    for at in 0..3_000 {
        let tick = Tick {
            standard_ohlc: None,
            bar_index: 10,
            open: 1.0,
            high: 90.0,
            low: 0.0,
            close: f64::from(at % 80),
            volume: 1.0,
            time: START + 10 * crate::MS_PER_DAY,
            trading_day: None,
            is_bar_close: false,
            time_now: None,
        };
        let run = session.advance(&[tick]);
        assert!(run.errors.is_empty(), "{:?}", run.errors);
        reserved.push(session.vm.bytes_reserved);
    }
    assert_eq!(reserved[1], reserved[2_999]);
}

/// Finding the window costs one unit for each row, and it is found once.
#[test]
fn a_window_spends_the_instructions_of_the_script() {
    let mut data = chart(0..5_000);
    let rows = vec![Vec::new(); 5_000];
    data.security_lower_tf_data.insert(KEY.into(), rows);
    let used = |count: &str| -> u64 {
        let program = compile(&format!("//@version=6\nindicator(\"Rows\")\nx = request.security_lower_tf(syminfo.tickerid, \"60\", close + 0{count})\nplot(x.size())\n"));
        let runs = |limit: u64| {
            let options = RunOptions {
                max_instructions_per_run: limit,
                ..RunOptions::default()
            };
            run(&program, &data, &options).errors.is_empty()
        };
        let (mut fails, mut enough) = (0_u64, 1 << 24);
        while enough - fails > 1 {
            let middle = fails + (enough - fails) / 2;
            if runs(middle) {
                enough = middle;
            } else {
                fails = middle;
            }
        }
        enough
    };
    // The count itself is two instructions on each bar.
    assert_eq!(used(", calc_bars_count = 5") - used(""), 5_000 + 2 * 5_000);
}
