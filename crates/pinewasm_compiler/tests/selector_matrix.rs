//! Exact bar prices for run-fixed and per-execution security selectors.
use pinewasm_compiler::{
    compile, CompileOptions, InputValue, MarketData, PreparedProgram, Program, RunOptions, Value,
};

fn saved_program(script: &str) -> Program {
    let compiled = compile(script, CompileOptions::default());
    assert!(compiled.success, "{script}: {:?}", compiled.diagnostics);
    Program::from_json(&compiled.program.unwrap().to_json()).unwrap()
}

#[test]
fn selector_sources_use_the_feed_at_the_current_bar() {
    let src = r#"//@version=6
indicator("Feed changes")
tf = input.timeframe("60")
big = input.bool(false)
sym = input.symbol("NASDAQ:AAPL")
plot(request.security(syminfo.tickerid,tf,close))
plot(request.security(syminfo.tickerid,big ? "240" : "60",close))
plot(request.security(sym,"5",close))
plot(request.security(syminfo.tickerid,timeframe.from_seconds(timeframe.in_seconds() * 12),close))
plot(request.security(syminfo.tickerid,bar_index > 30 ? "240" : "60",close))
plot(request.security("BINANCE:" + syminfo.basecurrency + "USDT","5",close))
plot(request.security(bar_index > 30 ? "NASDAQ:AAPL" : "NASDAQ:MSFT","5",close))
float result = 0.0
for s in array.from("NASDAQ:MSFT","NASDAQ:AAPL","NASDAQ:MSFT")
    result := 1000 * result + request.security(s,"5",close)
plot(result)
"#;
    let program = saved_program(src);
    assert_eq!(
        program.header.runtime_abi_version,
        pinewasm_csil::DYNAMIC_SECURITY_ABI_VERSION
    );
    let program = PreparedProgram::new(program).unwrap();
    let close: Vec<f64> = (0..96).map(|i| 100.0 + f64::from(i)).collect();
    let mut data = MarketData {
        open: close.clone(),
        high: close.clone(),
        low: close.clone(),
        volume: vec![1.; 96],
        close,
        time: (0..96).map(|n| n * 300_000).collect(),
        timeframe: "5".into(),
        ..MarketData::default()
    };
    data.syminfo.basecurrency = "BTC".into();
    data.syminfo.tickerid = "EX:CHART".into();
    for (name, base) in [
        ("NASDAQ:AAPL", 200.0),
        ("NASDAQ:MSFT", 300.0),
        ("BINANCE:BTCUSDT", 400.0),
    ] {
        data.request_data.insert(
            format!("security/{name}/5/close"),
            (0..96).map(|i| base + f64::from(i)).collect(),
        );
    }
    for (period, big, symbol) in [
        (None, false, None),
        (Some("240"), false, Some("NASDAQ:MSFT")),
        (None, true, Some("NASDAQ:MSFT")),
        (None, false, None),
    ] {
        let mut opts = RunOptions::default();
        if let Some(period) = period {
            opts.inputs.insert(0, InputValue::String(period.into()));
        }
        if big {
            opts.inputs.insert(1, InputValue::Bool(true));
        }
        if let Some(symbol) = symbol {
            opts.inputs.insert(2, InputValue::String(symbol.into()));
        }
        let actual = program.run_profiled(&data, &opts, None);
        assert!(
            actual.runtime_errors.is_empty(),
            "{:?}",
            actual.runtime_errors
        );
        assert_eq!(actual.plots.len(), 8);
        assert_eq!(actual.bars_executed, 96);
        let feeds: Vec<_> = actual
            .requested_feeds
            .iter()
            .map(|f| (f.symbol.as_str(), f.timeframe.as_str(), f.supplied))
            .collect();
        assert_eq!(
            feeds,
            [
                ("EX:CHART", "60", true),
                ("NASDAQ:MSFT", "5", true),
                ("NASDAQ:AAPL", "5", true),
                ("EX:CHART", "240", true),
            ]
        );
        for n in 0..96 {
            let timed = |count: i32| {
                let boundary = (n + 1) / count * count;
                if boundary == 0 {
                    Value::Na
                } else {
                    Value::Float(99.0 + f64::from(boundary))
                }
            };
            let a = 200. + f64::from(n);
            let b = 300. + f64::from(n);
            let expected = [
                timed(if period.is_some() { 48 } else { 12 }),
                timed(if big { 48 } else { 12 }),
                Value::Float(if symbol.is_some() { b } else { a }),
                timed(12),
                timed(if n > 30 { 48 } else { 12 }),
                Value::Float(400. + f64::from(n)),
                Value::Float(if n > 30 { a } else { b }),
                Value::Float((b * 1000. + a) * 1000. + b),
            ];
            for (i, value) in expected.iter().enumerate() {
                assert_eq!(
                    *value,
                    actual.plots[i].values[usize::try_from(n).unwrap()],
                    "plot {i} bar {n} period {period:?} big {big} symbol {symbol:?}"
                );
            }
        }
    }
    let strict = compile(
        &src.replace(
            "indicator(\"Feed changes\")",
            "indicator(\"Feed changes\",dynamic_requests=false)",
        ),
        CompileOptions::default(),
    );
    assert!(!strict.success);
    assert!(strict
        .diagnostics
        .iter()
        .any(|d| d.code.as_deref() == Some("E0242")));
}

#[test]
fn input_overrides_select_exact_names_on_each_cached_run() {
    let script = "//@version=6
indicator('Inputs')
sym = input.symbol('X:A')
period = input.timeframe('1D')
f(s, tf) => request.security(s, tf, close)
plot(f(bar_index == 0 ? sym : 'X:B', period))
";
    let market = serde_json::from_value::<MarketData>(serde_json::json!({
        "open":[1,2],"high":[1,2],"low":[1,2],"close":[1,2],"volume":[1,1],
        "time":[0,86400000],"timeframe":"1D",
        "requestData": {
            "security/X:A/1D/close":[31,33], "security/X:B/1D/close":[45,47],
            "security/X:C/1W/close":[61,63], "security/X:B/1W/close":[75,77]
        }
    }))
    .unwrap();
    let cached = PreparedProgram::new(saved_program(script)).unwrap();
    let mut opts = RunOptions::default();
    for (sym, tf, prices) in [
        ("X:A", "1D", serde_json::json!([31.0, 47.0])),
        ("X:C", "1W", serde_json::json!([61.0, 77.0])),
        ("X:D", "1D", serde_json::json!([null, 47.0])),
    ] {
        opts.inputs.insert(0, InputValue::String(sym.into()));
        opts.inputs.insert(1, InputValue::String(tf.into()));
        let out = cached.run_profiled(&market, &opts, None);
        assert!(out.runtime_errors.is_empty(), "{:?}", out.runtime_errors);
        let names: Vec<_> = out
            .requested_feeds
            .iter()
            .map(|f| (f.symbol.as_str(), f.timeframe.as_str(), f.supplied))
            .collect();
        assert_eq!(names, [(sym, tf, sym != "X:D"), ("X:B", tf, true)]);
        assert_eq!(
            serde_json::to_value(&out).unwrap()["plots"][0]["values"],
            prices
        );
    }
    let disabled = compile(
        &script.replace("'Inputs'", "'Inputs', dynamic_requests=false"),
        CompileOptions::default(),
    );
    assert!(!disabled.success);
    assert!(disabled
        .diagnostics
        .iter()
        .any(|d| d.code.as_deref() == Some("E0242")));
}
