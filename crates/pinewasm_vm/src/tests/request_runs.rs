//! The engines of request programs that a session keeps between live ticks
//! share its limits. They are given up before the script goes without, and a
//! session does what a run over the same bars does.
use super::{compile, data_from_close};
use crate::{run, IncrementalSession, MarketData, RunOptions, Tick};

/// Each tick writes a long log entry, which takes memory for good.
const SOURCE: &str = "//@version=6\n\
    indicator(\"Kept\")\n\
    plot(request.security(syminfo.tickerid, \"2D\", nz(ta.highest(high, 100))))\n\
    plot(request.security(syminfo.tickerid, \"3D\", nz(ta.highest(high, 100))))\n\
    if barstate.isrealtime\n    \
        log.info(str.repeat(\"0123456789\", 300))\n";

#[test]
fn kept_request_programs_never_push_a_session_past_its_memory_limit() {
    let program = compile(SOURCE);
    let closes: Vec<f64> = (0..300).map(|bar| f64::from(bar % 17)).collect();
    let data = data_from_close(&closes);
    let start = |limit: usize| {
        let options = RunOptions {
            max_vm_bytes_per_run: limit,
            ..RunOptions::default()
        };
        IncrementalSession::new(&program, &data, &options)
    };
    let tick = |close: f64| Tick {
        bar_index: closes.len(),
        open: 1.0,
        high: 20.0,
        low: 0.0,
        close,
        volume: 1.0,
        time: data.time_at(closes.len() - 1) + crate::MS_PER_DAY,
        trading_day: None,
        time_now: None,
        is_bar_close: false,
        standard_ohlc: None,
    };
    // Room for the script, both engines and a few entries.
    let default = RunOptions::default().max_vm_bytes_per_run;
    let roomy = start(default).expect("a session");
    let used = roomy.vm.bytes_reserved + roomy.vm.request_runs.bytes();
    let limit = used + 20_000;
    let mut session = start(limit).expect("a session");
    let mut kept = vec![session.vm.request_runs.checked_len()];
    for at in 0..10 {
        let live = session.advance(&[tick(f64::from(at % 5))]);
        assert!(live.errors.is_empty(), "tick {at}: {:?}", live.errors);
        let held = session.vm.bytes_reserved + session.vm.request_runs.bytes();
        assert!(held <= limit, "tick {at}: {held} of {limit} bytes");
        kept.push(session.vm.request_runs.checked_len());
    }
    assert_eq!(kept[..3], [2, 2, 2]);
    // They are given up one at a time, while the entries take more and more.
    assert!(kept.contains(&1), "{kept:?}");
    let falls = kept.is_sorted_by(|before, after| before >= after);
    assert!(falls, "{kept:?}");
}

#[test]
fn kept_request_programs_share_the_elements_of_the_script() {
    // Each request holds 500 elements. A run over the history needs room for one
    // at a time, and so does the session.
    let array = "a = array.new_float(500)\n    a.set(0, close)\n    a.get(0)";
    let program = compile(&format!(
        "//@version=6\nindicator(\"Kept\")\nf() =>\n    var float last = na\n    var {array}\nplot(request.security(syminfo.tickerid, \"2D\", f()))\nplot(request.security(syminfo.tickerid, \"3D\", f()))\n"
    ));
    let closes: Vec<f64> = (0..30).map(f64::from).collect();
    let data = data_from_close(&closes);
    for (limit, kept) in [(900, 1), (1_100, 2)] {
        let options = RunOptions {
            max_collection_elements: limit,
            ..RunOptions::default()
        };
        let mut session = IncrementalSession::new(&program, &data, &options).expect("a session");
        for close in [40.0, 41.0, 42.0] {
            let live = session.advance(&[Tick {
                bar_index: closes.len(),
                open: 1.0,
                high: 50.0,
                low: 0.0,
                close,
                volume: 1.0,
                time: data.time_at(closes.len() - 1) + crate::MS_PER_DAY,
                trading_day: None,
                time_now: None,
                is_bar_close: false,
                standard_ohlc: None,
            }]);
            assert!(live.errors.is_empty(), "{limit}: {:?}", live.errors);
            assert_eq!(session.vm.request_runs.checked_len(), kept, "{limit}");
        }
    }
}

/// Where memory holds all engines but one, a tick runs one program from its first bar,
/// and not every program.
#[test]
fn a_tick_starts_only_the_programs_anew_that_memory_does_not_hold() {
    const REQUESTS: usize = 6;
    let requests: String = (0..REQUESTS)
        .map(|at| {
            format!("plot(request.security(syminfo.tickerid, \"2D\", nz(ta.highest(high, 9)) + {at}))\n")
        })
        .collect();
    let program = compile(&format!("//@version=6\nindicator(\"Kept\")\n{requests}"));
    let closes: Vec<f64> = (0..400).map(|bar| f64::from(bar % 17)).collect();
    let data = data_from_close(&closes);
    let start = |limit: usize| {
        let options = RunOptions {
            max_vm_bytes_per_run: limit,
            ..RunOptions::default()
        };
        IncrementalSession::new(&program, &data, &options).expect("a session")
    };
    // What a tick costs, once the engines are the ones that ticks leave.
    let cost = |limit: usize, kept: usize| {
        let mut session = start(limit);
        let mut used = 0;
        for at in 0..8 {
            let before = session.vm.instructions_remaining;
            let live = session.advance(&[tick(&data, closes.len(), f64::from(at), false)]);
            assert!(live.errors.is_empty(), "{limit}: {:?}", live.errors);
            used = before - session.vm.instructions_remaining;
            assert_eq!(
                session.vm.request_runs.checked_len(),
                kept,
                "{limit}, tick {at}"
            );
        }
        used
    };
    let roomy = start(RunOptions::default().max_vm_bytes_per_run).vm;
    let engine = roomy.request_runs.bytes() / REQUESTS;
    // The first tick appends a bar to the script and to every engine.
    let room = |engines: usize| roomy.bytes_reserved + engines * engine + engine / 2;
    let [all, but_one, but_two, one] =
        [REQUESTS, REQUESTS - 1, REQUESTS - 2, 1].map(|kept| cost(room(kept), kept));
    let program_anew = (one - all) / (REQUESTS as u64 - 1);
    assert!(program_anew > 1_000, "{program_anew}");
    let anew = |used: u64| (used - all + program_anew / 2) / program_anew;
    assert_eq!([anew(but_one), anew(but_two)], [1, 2]);
    // A bar that opens takes memory for the script and for every engine. The engines
    // make room for that one after another as well.
    let mut session = start(room(REQUESTS));
    let bars = closes.len()..closes.len() + 70;
    let kept = bars.map(|bar| {
        let live = session.advance(&[tick(&data, bar, 1.0, true)]);
        assert!(live.errors.is_empty(), "bar {bar}: {:?}", live.errors);
        session.vm.request_runs.checked_len()
    });
    let mut kept: Vec<usize> = kept.collect();
    let falls = kept.is_sorted_by(|before, after| before >= after);
    assert!(falls, "{kept:?}");
    kept.dedup();
    assert_eq!(kept, [6, 5, 4, 3, 2, 1]);
}

/// A program that runs out of memory starts again when a kept engine has made room. What it
/// did until then counts too, its instructions and its strings.
#[test]
fn a_program_that_starts_again_for_want_of_memory_is_charged_for_both_runs() {
    const HISTORY: usize = 30;
    const LIVE: usize = 11;
    // Each bar of `f` runs a loop and makes a string. The live bars before the last one do
    // not read the request, so the last one has `f` run all of them. The other request is
    // not read again, and its engine can go.
    let program = compile(
        "//@version=6\nindicator(\"Kept\")\nf() =>\n    s = 0\n    for i = 1 to 500\n        s += i % 3\n    s + str.length(str.repeat(\"x\", 1000))\nfloat v = na\nif not barstate.isrealtime or close > 40\n    v := request.security(syminfo.tickerid, \"1D\", f())\nif not barstate.isrealtime\n    v += request.security(syminfo.tickerid, \"2D\", nz(ta.highest(high, 9)))\nplot(v)\n",
    );
    let data = data_from_close(&[1.0; HISTORY]);
    // The memory that is held before the last tick, and what this tick uses.
    let last_tick = |limit: usize| {
        let options = RunOptions {
            max_vm_bytes_per_run: limit,
            ..RunOptions::default()
        };
        let mut session = IncrementalSession::new(&program, &data, &options).expect("a session");
        let last = HISTORY + LIVE - 1;
        for bar in HISTORY..last {
            let live = session.advance(&[tick(&data, bar, 1.0, true)]);
            assert!(live.errors.is_empty(), "{limit}: {:?}", live.errors);
        }
        let held = session.vm.bytes_reserved + session.vm.request_runs.bytes();
        let instructions = session.vm.instructions_remaining;
        let strings = session.vm.string_bytes_allocated;
        let live = session.advance(&[tick(&data, last, 45.0, false)]);
        assert!(live.errors.is_empty(), "{limit}: {:?}", live.errors);
        let instructions = instructions - session.vm.instructions_remaining;
        (
            held,
            instructions,
            session.vm.string_bytes_allocated - strings,
        )
    };
    let (held, instructions, strings) = last_tick(RunOptions::default().max_vm_bytes_per_run);
    let (per_bar, text) = (instructions / LIVE as u64, strings / LIVE);
    let mut bars = Vec::new();
    for limit in (held..held + 2_500).step_by(50) {
        let (_, instructions, strings) = last_tick(limit);
        assert_eq!(strings % text, 0, "{limit}");
        bars.push(strings / text);
        let ran = (instructions + per_bar / 2) / per_bar;
        assert_eq!(ran, (strings / text) as u64, "{limit}");
    }
    bars.dedup();
    // The engine goes on where the script's own bar has taken the room of the other one, and
    // where there is room for all of them. Between the two it stops before one of its live
    // bars, and starts again.
    let again = (0..LIVE).map(|stopped| stopped + HISTORY + LIVE);
    let expected: Vec<usize> = [LIVE].into_iter().chain(again).chain([LIVE]).collect();
    assert_eq!(bars, expected);
}

/// The instructions of each of `ticks` ticks on the first live bar after `bars` bars of
/// history, whose close goes above and below the open in turn.
fn costs_of_ticks(source: &str, bars: usize, ticks: usize, elements: usize) -> Vec<u64> {
    costs_of_ticks_of(&compile(source), source, bars, ticks, elements)
}

fn costs_of_ticks_of(
    program: &pinewasm_csil::CsilProgram,
    source: &str,
    bars: usize,
    ticks: usize,
    elements: usize,
) -> Vec<u64> {
    let closes: Vec<f64> = (0..bars).map(|bar| (bar % 17) as f64).collect();
    let data = data_from_close(&closes);
    let options = RunOptions {
        max_collection_elements: elements,
        ..RunOptions::default()
    };
    let mut session = IncrementalSession::new(program, &data, &options).expect("a session");
    let costs = (0..ticks).map(|at| {
        let before = session.vm.instructions_remaining;
        let close = [5.0, 0.5][at % 2];
        let live = session.advance(&[tick(&data, bars, close, false)]);
        assert!(live.errors.is_empty(), "{source}\n{:?}", live.errors);
        before - session.vm.instructions_remaining
    });
    costs.collect()
}

/// A script that first reads its requests on a live bar has them work out on each tick
/// anew how many collection elements the script leaves. That starts no program anew
/// unless it could have changed what the program did.
#[test]
fn a_tick_that_changes_the_elements_of_the_script_starts_no_program_anew() {
    const BARS: usize = 900;
    let sources = |function: &str, own: &str| {
        format!("//@version=6\nindicator(\"Kept\")\n{function}{own}float s = 0\nif barstate.isrealtime\n    s := request.security(syminfo.tickerid, \"1D\", f(close)) + request.security(syminfo.tickerid, \"2D\", f(open))\nplot(s)\n")
    };
    let plain = "f(float x) => nz(ta.highest(x, 9))\n";
    let window = "f(float x) =>\n    var a = array.new_float(0)\n    a.push(x)\n    if a.size() > 20\n        a.shift()\n    a.max()\n";
    let garbage = "f(float x) =>\n    t = array.new_float(100, x)\n    t.max()\n";
    let default = RunOptions::default().max_collection_elements;
    for own in [
        "if close > open\n    label.new(bar_index, high, \"up\")\n",
        "own = array.new_float(close > open ? 9 : 4)\n",
    ] {
        for (function, elements) in [
            (plain, default),
            (plain, 40),
            (window, default),
            (window, 200),
            (garbage, default),
            (garbage, 100_000),
            (garbage, 65_536),
        ] {
            let costs = costs_of_ticks(&sources(function, own), BARS, 6, elements);
            // The first tick runs both programs from their first bar.
            let most = costs[1..].iter().max().copied().unwrap_or_default();
            assert!(
                costs[0] > 5 * most,
                "{elements} elements: {costs:?} for\n{function}{own}"
            );
        }
    }
}

/// The garbage of the kept engines makes room before one of them is given up. Each of
/// these holds 100 elements after its bar and up to 100 times as many before.
#[test]
fn the_garbage_of_kept_engines_is_freed_before_an_engine_is_given_up() {
    const REQUESTS: usize = 5;
    let requests: String = (0..REQUESTS)
        .map(|at| format!("plot(request.security(syminfo.tickerid, \"1D\", f(close, {at})))\n"))
        .collect();
    for made in [
        "t = array.new_float(100, x)",
        "float s = 0\n    for i = 1 to 100\n        g = array.new_float(100, x)\n        s += g.size()\n    t = array.new_float(100, x)",
    ] {
        let source = format!("//@version=6\nindicator(\"Kept\")\nf(float x, int k) =>\n    {made}\n    t.max() + k\n{requests}");
        let roomy = costs_of_ticks(&source, 700, 4, 4_000_000);
        for elements in [20_000, 60_000] {
            let costs = costs_of_ticks(&source, 700, 4, elements);
            assert_eq!(costs, roomy, "{elements} elements for\n{made}");
        }
    }
}

/// The next tick on the bar starts from what `varip` fields and objects hold. That is not
/// always reachable once the bar has run, so making room has to leave it alone.
#[test]
fn making_room_keeps_what_the_rollback_of_a_kept_engine_reads() {
    const REQUESTS: usize = 5;
    const GARBAGE: &str = "    float s = 0\n    for i = 1 to 100\n        g = array.new_float(100, x)\n        s += g.size()\n";
    let requests: String = (0..REQUESTS)
        .map(|at| format!("plot(request.security(syminfo.tickerid, \"1D\", f(close, {at})))\n"))
        .collect();
    let new = "array.new_float(100, x)";
    for (types, body) in [
        // The object of the bar's start is replaced on each tick.
        (
            "type Box\n    array<float> v\n",
            format!("    var Box b = Box.new({new})\n    b := Box.new({new})\n{GARBAGE}    b.v.max() + k\n"),
        ),
        (
            "type Box\n    array<float> v\n",
            format!("    var bs = array.from(Box.new({new}))\n    bs.set(0, Box.new({new}))\n{GARBAGE}    b = bs.get(0)\n    b.v.max() + k\n"),
        ),
        // An object made on the tick goes back to the array it was made with.
        (
            "type Inner\n    array<float> v\ntype Box\n    Inner inner\n",
            format!("    var Box b = Box.new(na)\n    b.inner := Inner.new({new})\n    b.inner.v := {new}\n{GARBAGE}    b.inner.v.max() + k\n"),
        ),
        // Only the first value of `leaf` leads to the first value of its `v`.
        (
            "type Leaf\n    array<float> v\ntype Inner\n    Leaf leaf\ntype Box\n    Inner inner\n",
            format!("    var Box b = Box.new(na)\n    b.inner := Inner.new(Leaf.new({new}))\n    b.inner.leaf.v := {new}\n    b.inner.leaf := Leaf.new({new})\n{GARBAGE}    b.inner.leaf.v.max() + k\n"),
        ),
    ] {
        let source = format!("//@version=6\nindicator(\"Kept\")\n{types}f(float x, int k) =>\n{body}{requests}");
        let mut program = compile(&source);
        costs_of_ticks_of(&program, &source, 700, 4, 20_000);
        mark_the_field_of_box(&mut program);
        let roomy = costs_of_ticks_of(&program, &source, 700, 4, 4_000_000);
        let tight = costs_of_ticks_of(&program, &source, 700, 4, 20_000);
        assert_eq!(tight, roomy, "{source}");
    }
}

/// Mark the one field of `Box` as `varip` in the programs of the requests. The compiler
/// refuses such an object in a requested expression, but a stored program can have one.
fn mark_the_field_of_box(program: &mut pinewasm_csil::CsilProgram) {
    let mut marked = 0;
    for request in &mut program.request_programs {
        for ty in &mut request.program.object_types {
            if ty.name == "Box" {
                ty.varip_fields = vec![true];
                request.program.header.runtime_abi_version =
                    pinewasm_csil::VARIP_FIELDS_ABI_VERSION;
                marked += 1;
            }
        }
    }
    assert!(marked > 0);
}

/// A tick at `close` on bar `bar` of daily bars.
fn tick(data: &MarketData, bar: usize, close: f64, is_bar_close: bool) -> Tick {
    Tick {
        bar_index: bar,
        open: 1.0,
        high: 50.0,
        low: 0.0,
        close,
        volume: 1.0,
        time: data.time_at(0) + bar as i64 * crate::MS_PER_DAY,
        trading_day: None,
        time_now: None,
        is_bar_close,
        standard_ohlc: None,
    }
}

/// At every element limit a session stops on the tick, and with the error, that a run
/// over the same bars has. A program may hold what the script left when it first read
/// the request, whatever the script and the other programs hold by now. Between ticks
/// the script and the kept engines stay within the limit together.
#[test]
fn a_session_reaches_the_element_limit_where_a_run_over_the_same_bars_does() {
    let push = "f(float x) =>\n    var a = array.new_float(0)\n    a.push(x)\n    a.size()\n";
    let request = |what: &str| format!("request.security(syminfo.tickerid, \"1D\", f({what}))");
    let one = format!("plot({})\n", request("close"));
    let two = format!("{one}plot({})\n", request("open"));
    let own = "var own = array.new_float(0)\nown.push(close)\nplot(own.size())\n";
    let shrinks =
        "var own = array.new_float(15)\nif bar_index == 3\n    own.clear()\nplot(own.size())\n";
    let garbage = "g = array.new_float(7)\nplot(g.size())\n";
    // Programs that leave garbage, which counts until it is collected.
    let wasteful = "h(float x) =>\n    var a = array.new_float(2)\n    t = array.new_float(int(x) % 3 + 1)\n    a.set(0, t.size())\n    a.sum()\n";
    let waste = |what: &str| request(what).replace("f(", "h(");
    let two_waste = format!(
        "{wasteful}plot({})\nplot({})\n",
        waste("close"),
        waste("open")
    );
    // The first live bar reads the requests first. The script then holds another number
    // of elements after each of its ticks.
    let varies = format!("{wasteful}varies = array.new_float(int(close) % 7 + 1)\nfloat y = na\nif bar_index >= {HISTORY}\n    y := {} + {}\nplot(y)\n", waste("close"), waste("high"));
    // A tick of bar 14 reads the request first, and the next one undoes that. The first
    // read is then on bar 17, where the script holds more.
    let undone = format!("{own}float x = na\nif bar_index > 16 or bar_index == 14 and close > 5\n    x := {}\nplot(x)\n", request("close"));
    let mut stops = 0;
    for code in [
        one.clone(),
        two.clone(),
        format!("{one}{own}"),
        format!("{own}{two}"),
        format!("{shrinks}{two}"),
        format!("{garbage}{two}"),
        two_waste.clone(),
        format!("{own}{two_waste}"),
        varies.clone(),
        format!("{own}{varies}"),
        undone,
    ] {
        for limit in 4..=BARS * 2 + 2 {
            stops += usize::from(stops_as_a_run_does(&format!("{push}{code}"), limit));
        }
    }
    assert!(stops > 80, "{stops}");
}

/// The bars of history of [`stops_as_a_run_does`], and all of its bars.
const HISTORY: usize = 12;
const BARS: usize = 26;

/// Run `code` in a session with `limit` collection elements, over a history and two ticks
/// on each bar after it. After each tick it has to have the error and the values of a run
/// over the same bars. Between ticks the script and the kept engines have to stay within
/// the limit together. Returns whether a tick reaches the limit.
fn stops_as_a_run_does(code: &str, limit: usize) -> bool {
    let program = compile(&format!("//@version=6\nindicator(\"Kept\")\n{code}"));
    let closes: Vec<f64> = (0..BARS).map(|bar| (bar % 5) as f64).collect();
    let mut data = data_from_close(&closes);
    for bar in HISTORY..BARS {
        (data.open[bar], data.high[bar], data.low[bar]) = (1.0, 50.0, 0.0);
    }
    let options = RunOptions {
        max_collection_elements: limit,
        ..RunOptions::default()
    };
    let history = data.first_bars(HISTORY);
    let Ok(mut session) = IncrementalSession::new(&program, &history, &options) else {
        let errors = run(&program, &history, &options).errors;
        assert!(!errors.is_empty(), "{limit}: {code}");
        return false;
    };
    let held = |vm: &crate::Vm| vm.heap.live_elements() + vm.request_runs.elements();
    assert!(held(&session.vm) <= limit, "{limit}: {code}");
    let ticks = (HISTORY..BARS).flat_map(|bar| [(bar, 9.0), (bar, data.close[bar])]);
    for (at, (bar, close)) in ticks.enumerate() {
        let live = session.advance(&[tick(&data, bar, close, at % 2 == 1)]);
        let mut same = data.first_bars(bar + 1);
        same.close[bar] = close;
        let fresh = run(&program, &same, &options);
        let at = format!("{limit}, tick {at} on bar {bar} of\n{code}");
        let error = |run: &crate::RunOutcome| {
            let error = run.errors.first();
            error.map(|error| (error.kind, error.message.clone()))
        };
        assert_eq!(error(&live), error(&fresh), "{at}");
        if !live.errors.is_empty() {
            return true;
        }
        assert!(held(&session.vm) <= limit, "{at}");
        for (live, fresh) in live.plots.iter().zip(&fresh.plots) {
            assert_eq!(live.values[bar], fresh.values[bar], "{at}");
        }
    }
    false
}

/// Each tick of the first live bar changes how many elements the script leaves a program
/// that is first read there. The program goes on only where the new number, from its first
/// bar on, would have changed nothing.
#[test]
fn a_program_starts_anew_where_another_number_of_elements_would_have_counted() {
    for (steps, above, below, limit, stops) in [
        // It has held more, now and long ago.
        ("a = array.new_float(20)", 1, 15, 30, true),
        (
            "a = array.new_float(bar_index == 3 ? 100000 : 0)\n    b = array.new_float(bar_index == 3 ? 4000 : 0)",
            1,
            3_001,
            106_001,
            true,
        ),
        // Its garbage would have been collected on an earlier bar, and leave room.
        (
            "a = array.new_float(2)\n    b = array.new_float(bar_index >= 12 and x < 5 ? 16 : 0)",
            1,
            21,
            61,
            false,
        ),
        // Its garbage is collected on the same bars, the second time on the live bar.
        (
            "a = array.new_float(82)\n    b = array.new_float(bar_index >= 12 and x < 5 ? 450 : 0)",
            9,
            38,
            1_000,
            false,
        ),
        // Many objects had it collected already, so it waits until the limit is near.
        (
            "for i = 1 to 500\n        e = array.new_float(0)\n    a = array.new_float(20)\n    b = array.new_float(bar_index == 14 ? 900 : 0)",
            10,
            40,
            1_000,
            true,
        ),
        // It keeps 94 of 100 or 98 elements, which are both 96 when rounded. With 100 that is
        // too many for the rounded number, so its garbage waits longer than with 98.
        (
            "var a = array.new_float(94)\n    b = array.new_float(bar_index >= 12 and x < 5 ? 3 : 1)",
            1,
            3,
            101,
            false,
        ),
    ] {
        let code = format!("f(float x) =>\n    {steps}\n    x + a.size()\nfloat y = 0\nif bar_index >= {HISTORY}\n    own = array.new_float(close > 5 ? {above} : {below})\n    y := own.size() + request.security(syminfo.tickerid, \"1D\", f(close))\nplot(y)\n");
        assert_eq!(stops_as_a_run_does(&code, limit), stops, "{code}");
    }
}

/// A collection visits everything that a program keeps and charges no instructions. So the
/// next one is due when a good part of the room that is left has been used, also where the
/// program keeps nearly all that it may. Were it due at what the program keeps, every bar
/// would collect.
#[test]
fn a_program_that_keeps_nearly_all_elements_is_not_collected_on_every_bar() {
    // Around the number at which the exact limit decides instead of the rounded one:
    // 966,080 of 1,000,000 elements, 96,608 of 100,000 and 984 of 1,000.
    for (limit, kept) in [
        (1_000_000, [900_000, 966_080, 966_081, 983_040, 990_000]),
        (100_000, [80_000, 96_608, 96_609, 98_304, 99_000]),
        (1_000, [500, 984, 985, 990, 996]),
    ] {
        for kept in kept {
            let arrays: String = (0..=kept / 90_000)
                .map(|at| {
                    let size = if at == 0 { kept % 90_000 } else { 90_000 };
                    format!("    var a{at} = array.new_float({size}, 0.0)\n")
                })
                .collect();
            let program = compile(&format!("//@version=6\nindicator(\"Kept\")\nf(float x) =>\n{arrays}    x\nplot(request.security(syminfo.tickerid, \"1D\", f(close)))\n"));
            let data = data_from_close(&[1.0; 6]);
            let options = RunOptions {
                max_collection_elements: limit,
                ..RunOptions::default()
            };
            let session = IncrementalSession::new(&program, &data, &options).expect("a session");
            let [[held, allowed, due]] = session.vm.request_runs.garbage_due()[..] else {
                panic!("{kept} of {limit}: one engine is kept");
            };
            assert_eq!((held, allowed), (kept, limit));
            assert!(
                due > held && due - held >= (limit - held) / 4 && due <= limit,
                "{kept} of {limit}: due at {due}"
            );
        }
    }
}

/// The program holds one element more on each bar. A run works all bars out at its first
/// read, and a session on each tick that reads the request.
#[test]
fn a_session_goes_on_until_the_tick_that_reads_the_request() {
    let program = compile("//@version=6\nindicator(\"Kept\")\nf() =>\n    var a = array.new_float(0)\n    a.push(close)\n    a.size()\nfloat x = na\nif bar_index % 4 == 1\n    x := request.security(syminfo.tickerid, \"1D\", f())\nplot(x)\n");
    let closes = vec![2.0; 20];
    let data = data_from_close(&closes);
    let options = RunOptions {
        max_collection_elements: 14,
        ..RunOptions::default()
    };
    let history = data.first_bars(12);
    let mut session = IncrementalSession::new(&program, &history, &options).expect("a session");
    let mut stops = Vec::new();
    for bar in 12..18 {
        let live = session.advance(&[tick(&data, bar, 2.0, true)]);
        let fresh = run(&program, &data.first_bars(bar + 1), &options);
        for (of, outcome) in [("session", live), ("run", fresh)] {
            if let Some(error) = outcome.errors.first() {
                assert!(error.message.contains("bar 14: collection"), "{error:?}");
                stops.push((of, bar));
            }
        }
    }
    let run_stops = (14..18).map(|bar| ("run", bar));
    let expected = run_stops
        .clone()
        .take(3)
        .chain([("session", 17), ("run", 17)]);
    assert!(stops.iter().copied().eq(expected), "{stops:?}");
}

/// A tick that changes nothing but the clock runs a requested bar again only for
/// a program that reads `timenow`.
#[test]
fn a_tick_without_a_trade_runs_only_a_program_that_reads_the_clock() {
    let closes = vec![10.0; 40];
    let mut data = data_from_close(&closes);
    data.open.fill(10.0);
    data.high.fill(10.0);
    data.low.fill(10.0);
    data.volume.fill(0.0);
    for (value, runs_again) in [("close", false), ("timenow", true)] {
        // 500 rounds a run.
        let program = compile(&format!(
            "//@version=6\nindicator(\"Clock\")\nf() =>\n    float sum = 0\n    for i = 1 to 500\n        sum += i\n    sum + {value}\nplot(request.security(syminfo.tickerid, \"20D\", f()))\n"
        ));
        let mut session =
            IncrementalSession::new(&program, &data, &RunOptions::default()).expect("a session");
        let mut used = Vec::new();
        for bar in 40..45 {
            let before = session.vm.instructions_remaining;
            let live = session.advance(&[Tick {
                bar_index: bar,
                open: 10.0,
                high: 10.0,
                low: 10.0,
                close: 10.0,
                volume: 0.0,
                time: data.time_at(39) + (bar as i64 - 39) * crate::MS_PER_DAY,
                trading_day: None,
                time_now: None,
                is_bar_close: true,
                standard_ohlc: None,
            }]);
            assert!(live.errors.is_empty(), "{value}: {:?}", live.errors);
            used.push(before - session.vm.instructions_remaining);
        }
        // The first tick opens a requested bar, which is not new on the second.
        assert!(
            used[..2].iter().all(|&used| used > 500),
            "{value}: {used:?}"
        );
        let again = used[2..].iter().all(|&used| used > 500);
        let kept = used[2..].iter().all(|&used| used < 200);
        assert_eq!(
            (again, kept),
            (runs_again, !runs_again),
            "{value}: {used:?}"
        );
    }
}

/// No tick changes a requested bar that is over. If one ever did, the kept run
/// would hold the state of the old bar, so it is given up.
#[test]
fn a_kept_run_goes_on_only_while_the_bars_before_its_last_are_the_same() {
    let program = compile("//@version=6\nindicator(\"Kept\")\nplot(request.security(syminfo.tickerid, \"2D\", nz(ta.cum(close))))\n");
    let closes: Vec<f64> = (0..30).map(f64::from).collect();
    let data = data_from_close(&closes);
    let mut session =
        IncrementalSession::new(&program, &data, &RunOptions::default()).expect("a session");
    let mut sums = Vec::new();
    for close in [100.0, 200.0, 300.0] {
        let live = session.advance(&[Tick {
            bar_index: closes.len(),
            open: 1.0,
            high: 500.0,
            low: 0.0,
            close,
            volume: 1.0,
            time: data.time_at(closes.len() - 1) + crate::MS_PER_DAY,
            trading_day: None,
            time_now: None,
            is_bar_close: false,
            standard_ohlc: None,
        }]);
        assert!(live.errors.is_empty(), "{:?}", live.errors);
        sums.push(super::floats(&live.plots[0].values)[closes.len()].expect("a sum") - close);
        // The close of the second requested bar, once the first tick has run.
        session.vm.data.close[3] = 1_003.0;
    }
    assert_eq!(sums, [225.0, 1_225.0, 1_225.0]);
}

/// A read must not visit all other kept engines. Print tick times for a
/// scaling check, but assert on deterministic work and values on shared CI.
#[test]
fn live_ticks_with_thousands_of_kept_requests() {
    let measure = |count: usize| {
        let requests = "x += request.security(t, \"5D\", nz(bar_index + 1))\n".repeat(count);
        let program = compile(&format!(
            "//@version=6\nindicator(\"Kept\")\nt = syminfo.tickerid\nfloat x = 0.0\n{requests}plot(x)\n"
        ));
        let data = data_from_close(&[1.0; 20]);
        let mut session = IncrementalSession::new(&program, &data, &RunOptions::default()).unwrap();
        let mut elapsed = Vec::new();
        let before = session.vm.instructions_remaining;
        let mut values = Vec::new();
        for price in [1.0, 2.0, 3.0] {
            let now = std::time::Instant::now();
            let samples = session
                .advance_samples(&[tick(&data, 20, price, false)])
                .unwrap();
            elapsed.push(now.elapsed());
            assert_eq!(session.vm.request_runs.checked_len(), count);
            // A second pressure check stops at the first checked entry.
            // Count host visits separately from the script's instructions.
            assert!(session.vm.request_runs.count_collection_visits() <= count);
            assert_eq!(session.vm.request_runs.count_collection_visits(), 1);
            let [crate::Value::Float(value)] = samples[0].values[..] else {
                panic!("expected one numeric sum");
            };
            assert!(value > 0.0);
            values.push(value / count as f64);
        }
        elapsed.sort_unstable();
        eprintln!("{count} requests, median tick {:?}", elapsed[1]);
        (values, before - session.vm.instructions_remaining)
    };
    let (small, work) = measure(1_000);
    let (large, more_work) = measure(4_000);
    assert_eq!(small, large);
    assert!(more_work <= 4 * work);
}
