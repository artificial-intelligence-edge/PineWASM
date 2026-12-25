//! `ta.macd` in a `request.security` expression.
//!
//! The secondary context has no tuple TA node, so the front end rewrites
//! `[m, s, h] = request.security(..., ta.macd(...))` into the `ta.ema` trees
//! that define MACD. These tests pin which forms the rewrite serves, which
//! keep their refusals, and that the interpreter gives the rewritten form the
//! same bits as the hand-written `ta.ema` form and as the chart's own
//! `ta.macd`, `na` holes in the feed included. The standalone module's side is
//! in `pinewasm_aot/tests/request_ta_macd.rs`.

use pinewasm_compiler::{compile, compile_and_run, CompileOptions, MarketData, RunOptions, Value};

/// The error diagnostics of `body` under a v6 indicator header, as
/// `(code, message)` pairs.
fn errors(body: &str) -> Vec<(String, String)> {
    let source = format!("//@version=6\nindicator(\"M\")\n{body}");
    compile(&source, CompileOptions::all())
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.is_error())
        .map(|diagnostic| {
            (
                diagnostic.code.clone().unwrap_or_default(),
                diagnostic.message.clone(),
            )
        })
        .collect()
}

fn assert_compiles(body: &str) {
    let errors = errors(body);
    assert!(errors.is_empty(), "{body}\n{errors:?}");
}

fn assert_refused(body: &str, code: &str, message: &str) {
    let errors = errors(body);
    assert!(
        errors.iter().any(|(c, m)| c == code && m == message),
        "{body}\nexpected {code} `{message}`, got {errors:?}"
    );
}

#[test]
fn the_direct_request_form_compiles() {
    for body in [
        "[m, s, h] = request.security(syminfo.tickerid, \"240\", ta.macd(close, 12, 26, 9))\nplot(m)\nplot(s)\nplot(h)\n",
        "[m, s, h] = request.security(syminfo.tickerid, \"240\", (ta.macd(close, 12, 26, 9)))\nplot(m)\n",
        "[m, s, h] = request.security(syminfo.tickerid, \"240\", ta.macd(source = hl2, fastlen = 5, slowlen = 35, siglen = 5))\nplot(h)\n",
        "[m, s, h] = request.security(syminfo.tickerid, \"D\", ta.macd(ta.sma(close, 3), 3, 10, 16), lookahead = barmerge.lookahead_on)\nplot(s)\n",
        "[m, s, h] = request.security(syminfo.tickerid, timeframe.period, ta.macd(close[1], 12, 26, 9))\nplot(m)\n",
        "tf = input.timeframe(\"240\", \"TF\")\n[m, s, h] = request.security(syminfo.tickerid, tf, ta.macd(close, 12, 26, 9))\nplot(m)\n",
    ] {
        assert_compiles(body);
    }
}

#[test]
fn another_symbol_follows_the_hand_written_form() {
    // The rewrite gives the same trees as the hand-written `ta.ema` form, so
    // a request for another symbol compiles exactly when that form does.
    assert_compiles(
        "[m, s, h] = request.security(\"NASDAQ:AAPL\", \"D\", ta.macd(close, 12, 26, 9))\nplot(m)\n",
    );
    assert_compiles(
        "m = request.security(\"NASDAQ:AAPL\", \"D\", ta.ema(close, 12) - ta.ema(close, 26))\nplot(m)\n",
    );
}

#[test]
fn other_macd_forms_keep_their_refusals() {
    const TUPLE_TA: &str =
        "`request.security` tuple TA expression cannot be evaluated in the secondary context";
    const COMPOUND: &str = "`request.security` compound expression uses a construct the secondary higher-timeframe context cannot evaluate";
    // A chart-level MACD component read through a request.
    assert_refused(
        "[m, s, h] = ta.macd(close, 12, 26, 9)\nx = request.security(syminfo.tickerid, \"240\", m)\nplot(x)\n",
        "E0244",
        COMPOUND,
    );
    // A helper that destructures `ta.macd`.
    assert_refused(
        "f() =>\n    [m, s, h] = ta.macd(close, 12, 26, 9)\n    m - s\nx = request.security(syminfo.tickerid, \"240\", f())\nplot(x)\n",
        "E0244",
        "request.security scalar function body cannot be evaluated in the secondary context",
    );
    // A helper that returns the `ta.macd` tuple. Its call belongs to the
    // requested bars, so it must not run on the chart's bars instead.
    for helper in [
        "f() => ta.macd(close, 12, 26, 9)\n",
        "f() =>\n    if close > open\n        ta.macd(close, 12, 26, 9)\n    else\n        [0.0, 0.0, 0.0]\n",
        "g() => ta.macd(close, 12, 26, 9)\nf() => g()\n",
    ] {
        assert_refused(
            &format!("{helper}[m, s, h] = request.security(syminfo.tickerid, \"240\", f())\nplot(m)\n"),
            "E0244",
            "request.security tuple function body cannot be evaluated in the secondary context",
        );
    }
    // A helper that only runs one, as a statement.
    assert_refused(
        "f() =>\n    ta.macd(close, 12, 26, 9)\n    close\nx = request.security(syminfo.tickerid, \"240\", f())\nplot(x)\n",
        "E0244",
        "request.security scalar function body cannot be evaluated in the secondary context",
    );
    // Other tuple TA calls are not rewritten.
    assert_refused(
        "[a, b, c] = request.security(syminfo.tickerid, \"240\", ta.bb(close, 20, 2))\nplot(a)\n",
        "E0244",
        TUPLE_TA,
    );
    // A source the secondary context cannot evaluate keeps the compound
    // refusal.
    assert_refused(
        "[m, s, h] = request.security(syminfo.tickerid, \"240\", ta.macd(close > open ? close : open, 12, 26, 9))\nplot(m)\n",
        "E0244",
        COMPOUND,
    );
    // A scalar request cannot hold the tuple.
    assert_refused(
        "x = request.security(syminfo.tickerid, \"240\", ta.macd(close, 12, 26, 9))\nplot(x)\n",
        "E0225",
        "`ta.macd` returns a tuple; destructure it with `[a, b, c] = ta.macd(...)`",
    );
}

#[test]
fn input_lengths_are_refused_with_the_ema_form_as_the_way_out() {
    const MESSAGE: &str =
        "`request.security` `ta.macd` lengths must be constants in the secondary context";
    for args in [
        "close, input.int(12, \"Fast\"), 26, 9",
        "close, 12, input.int(26, \"Slow\"), 9",
        "close, 12, 26, input.int(9, \"Signal\")",
    ] {
        assert_refused(
            &format!(
                "[m, s, h] = request.security(syminfo.tickerid, \"240\", ta.macd({args}))\nplot(m)\n"
            ),
            "E0244",
            MESSAGE,
        );
    }
    // The hand-written form the message points to accepts an input length.
    assert_compiles(concat!(
        "fast = input.int(12, \"Fast\")\n",
        "line = request.security(syminfo.tickerid, \"240\", ta.ema(close, fast) - ta.ema(close, 26))\n",
        "plot(line)\n",
    ));
}

/// The label under an input-length refusal names the way out only where it
/// exists: the hand-written `ta.ema` form takes input lengths on the chart's
/// own symbol, but a request for another symbol refuses input-selected values
/// in either form.
#[test]
fn the_input_length_hint_depends_on_the_symbol() {
    let label = |symbol: &str| {
        let source = format!(
            "//@version=6\nindicator(\"M\")\n[m, s, h] = request.security({symbol}, \"D\", ta.macd(close, input.int(12, \"F\"), 26, 9))\nplot(m)\n"
        );
        compile(&source, CompileOptions::all())
            .diagnostics
            .iter()
            .find(|diagnostic| diagnostic.code.as_deref() == Some("E0244"))
            .and_then(|diagnostic| diagnostic.labels.first())
            .map(|label| label.message.clone())
            .unwrap_or_default()
    };
    assert!(
        label("syminfo.tickerid").contains("accept input lengths"),
        "{}",
        label("syminfo.tickerid")
    );
    let external = label("\"NASDAQ:AAPL\"");
    assert!(
        external.contains("another symbol cannot take input lengths"),
        "{external}"
    );
    // The hand-written form is refused for another symbol too.
    assert!(!errors(concat!(
        "fast = input.int(12, \"Fast\")\n",
        "line = request.security(\"NASDAQ:AAPL\", \"D\", ta.ema(close, fast) - ta.ema(close, 26))\n",
        "plot(line)\n",
    ))
    .is_empty());
}

/// A deterministic walk on one-hour bars with `na` closes at about 3% of bars
/// (never at bar 0), when `holes` is set.
fn feed(n: usize, holes: bool) -> MarketData {
    let mut state = 0x2545_F491_4F6C_DD1D_u64;
    let mut price = 100.0_f64;
    let mut close = Vec::with_capacity(n);
    for i in 0..n {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        price = (price + ((state % 2001) as f64 - 1000.0) / 500.0).max(1.0);
        close.push(if holes && i > 0 && state % 33 == 0 {
            f64::NAN
        } else {
            price
        });
    }
    MarketData {
        open: close
            .iter()
            .map(|c| if c.is_nan() { 100.0 } else { *c })
            .collect(),
        high: close
            .iter()
            .map(|c| if c.is_nan() { 101.0 } else { c + 1.0 })
            .collect(),
        low: close
            .iter()
            .map(|c| if c.is_nan() { 99.0 } else { c - 1.0 })
            .collect(),
        volume: vec![1.0; n],
        time: (0..n as i64)
            .map(|i| 1_700_006_400_000 + i * 3_600_000)
            .collect(),
        timeframe: "60".into(),
        close,
        ..MarketData::default()
    }
}

/// A plot cell's exact bits, or `None` for `na`.
fn bits(value: &Value) -> Option<u64> {
    match value {
        Value::Float(x) if !x.is_nan() => Some(x.to_bits()),
        Value::Int(x) => Some((*x as f64).to_bits()),
        _ => None,
    }
}

/// The nine-plot comparison script: the requested `ta.macd`, the requested
/// hand-written `ta.ema` form, and the chart's own `ta.macd`.
fn comparison_script(timeframe: &str, (fast, slow, signal): (u32, u32, u32)) -> String {
    let line = format!("(ta.ema(close, {fast}) - ta.ema(close, {slow}))");
    format!(
        concat!(
            "//@version=6\nindicator(\"M\")\n",
            "[m, s, h] = request.security(syminfo.tickerid, \"{tf}\", ta.macd(close, {f}, {sl}, {sg}))\n",
            "em = request.security(syminfo.tickerid, \"{tf}\", {line})\n",
            "es = request.security(syminfo.tickerid, \"{tf}\", ta.ema({line}, {sg}))\n",
            "eh = request.security(syminfo.tickerid, \"{tf}\", {line} - ta.ema({line}, {sg}))\n",
            "[cm, cs, ch] = ta.macd(close, {f}, {sl}, {sg})\n",
            "plot(m)\nplot(s)\nplot(h)\nplot(em)\nplot(es)\nplot(eh)\nplot(cm)\nplot(cs)\nplot(ch)\n",
        ),
        tf = timeframe,
        f = fast,
        sl = slow,
        sg = signal,
        line = line,
    )
}

#[test]
fn the_interpreter_gives_the_rewrite_the_bits_of_the_ema_form_and_of_the_chart_macd() {
    for holes in [false, true] {
        let data = feed(3_000, holes);
        if holes {
            assert!(data.close.iter().filter(|c| c.is_nan()).count() > 50);
        }
        for lengths in [(12, 26, 9), (5, 35, 5), (3, 10, 16)] {
            for timeframe in ["60", "240"] {
                let source = comparison_script(timeframe, lengths);
                let outcome = compile_and_run(
                    &source,
                    &data,
                    CompileOptions::all(),
                    &RunOptions::default(),
                );
                assert!(
                    !outcome
                        .diagnostics
                        .iter()
                        .any(pinewasm_compiler::Diagnostic::is_error),
                    "{:?}",
                    outcome.diagnostics
                );
                assert!(
                    outcome.runtime_errors.is_empty(),
                    "{:?}",
                    outcome.runtime_errors
                );
                let lane = |plot: usize| -> Vec<Option<u64>> {
                    outcome.plots[plot].values.iter().map(bits).collect()
                };
                let what = format!("{lengths:?} on {timeframe}, holes={holes}");
                for (component, name) in ["line", "signal", "histogram"].iter().enumerate() {
                    let requested = lane(component);
                    assert_eq!(
                        requested,
                        lane(component + 3),
                        "{what}: {name} vs ta.ema form"
                    );
                    // A request on the chart's own timeframe reads the chart's
                    // bars, so it must equal the chart's own engine MACD.
                    if timeframe == "60" {
                        assert_eq!(
                            requested,
                            lane(component + 6),
                            "{what}: {name} vs chart ta.macd"
                        );
                    }
                    // Warm-up `na`, then values.
                    assert_eq!(requested[0], None, "{what}: {name} at bar 0");
                    assert!(
                        requested.iter().filter(|cell| cell.is_some()).count() > 500,
                        "{what}: {name} must carry values"
                    );
                }
            }
        }
    }
}
