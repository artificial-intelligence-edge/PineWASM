//! GC and rollback must agree on the observable part of each slot ring.
use pinewasm_compiler::{
    compile, run_program, CompileOptions, MarketData, Program, RealtimeSim, RunOptions, Tick, Value,
};

const COUNTER: &str = "type Counter
    int n = 0
    int ticks = 0
varip c = Counter.new()
if barstate.ishistory
    c := Counter.new(bar_index, 0)
c.ticks += 1
plot(c.n)
int earlier = 0
if bar_index >= 2
    prev = c[2]
    earlier := prev.n
plot(earlier)";

fn program(body: &str) -> Program {
    let source = format!("//@version=6\nindicator('History')\n{body}\n");
    let result = compile(&source, CompileOptions::default());
    assert!(result.success, "{:?}", result.diagnostics);
    result.program.unwrap()
}

fn check(p: &Program, history: usize, cap: usize, now: [f64; 3], previous: f64) {
    let chart = MarketData {
        open: vec![1.; history],
        high: vec![1.; history],
        low: vec![1.; history],
        close: vec![1.; history],
        volume: vec![1.; history],
        time: (0..history)
            .map(|i| 1000 + i64::try_from(i).unwrap() * 60_000)
            .collect(),
        ..MarketData::default()
    };
    let ticks = (0..3)
        .map(|i| Tick {
            bar_index: history,
            time: 1000 + i64::try_from(history).unwrap() * 60_000,
            open: 1.,
            high: 1.,
            low: 1.,
            close: 1.,
            volume: 1.,
            is_bar_close: i == 2,
            trading_day: None,
            time_now: None,
            standard_ohlc: None,
        })
        .collect();
    let result = run_program(
        p,
        &chart,
        &RunOptions {
            realtime: Some(RealtimeSim { ticks }),
            realtime_trace: true,
            max_collection_elements: cap,
            ..RunOptions::default()
        },
    );
    assert!(
        result.runtime_errors.is_empty(),
        "{:?}",
        result.runtime_errors
    );
    let trace = result.realtime_trace.unwrap();
    assert_eq!(trace.len(), 3);
    for (tick, expected) in trace.iter().zip(now) {
        assert_eq!(tick.values[0], Value::Float(expected));
        assert_eq!(tick.values[1], Value::Float(previous));
    }
}

#[test]
fn collection_at_bar_open_keeps_the_deepest_read_and_drops_ring_padding() {
    // A two-bar lookup has a four-cell ring. On the seventh bar the
    // fourth cell can still name a collected UDT from three bars ago.
    let p = program(COUNTER);
    for cap in [1024, 16] {
        check(&p, 6, cap, [5.; 3], 4.);
    }
}

#[test]
fn padded_history_of_varip_arrays_and_chart_points_survives_collection() {
    for (init, step, field) in [
        ("array.new_int(2, 0)", "c.set(0, c.get(0) + 1)", "get(0)"),
        ("chart.point.now(0)", "c.price += 1", "price"),
    ] {
        let p = program(&format!(
            "varip c = {init}
if barstate.ishistory
    c := {init}
{step}
plot(c.{field})
float earlier = 0
if bar_index >= 2
    prev = c[2]
    earlier := prev.{field}
plot(earlier)"
        ));
        for cap in [1024, 16] {
            check(&p, 6, cap, [2., 3., 4.], 1.);
        }
    }
}

#[test]
fn every_readable_offset_survives_before_and_after_ring_wrap() {
    for depth in [1, 2, 3, 4, 5, 7, 8, 9, 15, 16, 17] {
        let source = COUNTER
            .replace(">= 2", &format!(">= {depth}"))
            .replace("c[2]", &format!("c[{depth}]"));
        let p = program(&source);
        for bars in [depth, 2 * depth + 2, 4 * depth + 1] {
            check(&p, bars, 128, [(bars - 1) as f64; 3], (bars - depth) as f64);
        }
    }
}

#[test]
fn fresh_bars_and_replayed_ticks_keep_the_same_live_window() {
    let p = program(
        "varip c = array.new_int(2, 0)
if barstate.isnew
    c := array.from(bar_index, 0)
c.set(1, c.get(1) + 1)
plot(c.get(1))
int earlier = 0
if bar_index >= 2
    prev = c[2]
    earlier := prev.get(0)
plot(earlier)",
    );
    let ticks = (0..36_usize)
        .map(|i| Tick {
            bar_index: i / 3,
            time: 1000 + i64::try_from(i / 3).unwrap() * 60_000,
            open: 1.,
            high: 1.,
            low: 1.,
            close: 1.,
            volume: 1.,
            is_bar_close: i % 3 == 2,
            trading_day: None,
            time_now: None,
            standard_ohlc: None,
        })
        .collect();
    let result = run_program(
        &p,
        &MarketData::default(),
        &RunOptions {
            realtime: Some(RealtimeSim { ticks }),
            realtime_trace: true,
            max_collection_elements: 16,
            ..RunOptions::default()
        },
    );
    assert!(
        result.runtime_errors.is_empty(),
        "{:?}",
        result.runtime_errors
    );
    let trace = result.realtime_trace.unwrap();
    assert_eq!(trace.len(), 36);
    for (i, tick) in trace.iter().enumerate() {
        assert_eq!(tick.values[0], Value::Float((i % 3 + 1) as f64), "tick {i}");
        assert_eq!(
            tick.values[1],
            Value::Float((i / 3).saturating_sub(2) as f64),
            "tick {i}"
        );
    }
}
