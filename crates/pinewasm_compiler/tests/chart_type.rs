//! A host names the chart type of the bars it supplies. All seven `chart.is_*`
//! values follow from that one name, and nothing else in a run changes.
use pinewasm_compiler::{
    compile, compile_with_libraries, run_program, CompileOptions, IncrementalSession, MarketData,
    Program, RunOptions, Tick, Value,
};
use serde_json::json;

/// Each option value and the only predicate that is true for it.
const TYPES: [(&str, &str); 7] = [
    ("standard", "chart.is_standard"),
    ("heikinashi", "chart.is_heikinashi"),
    ("renko", "chart.is_renko"),
    ("kagi", "chart.is_kagi"),
    ("linebreak", "chart.is_linebreak"),
    ("pointfigure", "chart.is_pnf"),
    ("range", "chart.is_range"),
];

fn options(chart_type: &str) -> CompileOptions {
    serde_json::from_value(json!({ "chartType": chart_type })).unwrap()
}

fn market() -> MarketData {
    MarketData {
        open: vec![1.0, 2.0, 3.0],
        high: vec![3.0, 4.0, 5.0],
        low: vec![0.5, 1.5, 2.5],
        close: vec![2.0, 3.0, 4.0],
        volume: vec![10.0, 20.0, 30.0],
        time: vec![1_700_000_000_000, 1_700_000_060_000, 1_700_000_120_000],
        ..MarketData::default()
    }
}

fn source(body: &str) -> String {
    format!("//@version=6\nindicator(\"Chart type\")\n{body}\n")
}

fn program(source: &str, options: CompileOptions) -> Program {
    let result = compile(source, options);
    assert!(result.success, "{source}\n{:?}", result.diagnostics);
    result.program.unwrap()
}

fn plots(program: &Program) -> Vec<Vec<f64>> {
    let result = run_program(program, &market(), &RunOptions::default());
    assert!(
        result.runtime_errors.is_empty(),
        "{:?}",
        result.runtime_errors
    );
    result
        .plots
        .iter()
        .map(|plot| {
            plot.values
                .iter()
                .map(|value| match value {
                    Value::Float(value) => *value,
                    Value::Int(value) => *value as f64,
                    other => panic!("unexpected {other:?}"),
                })
                .collect()
        })
        .collect()
}

/// Plots every predicate, in the order of [`TYPES`].
fn all_predicates() -> String {
    source(
        &TYPES
            .map(|(_, predicate)| format!("plot({predicate} ? 1 : 0)"))
            .join("\n"),
    )
}

#[test]
fn each_chart_type_makes_exactly_its_own_predicate_true() {
    for (chosen, _) in TYPES {
        let expected: Vec<_> = TYPES
            .iter()
            .map(|(name, _)| vec![if *name == chosen { 1.0 } else { 0.0 }; 3])
            .collect();
        assert_eq!(
            plots(&program(&all_predicates(), options(chosen))),
            expected,
            "{chosen}"
        );
    }
}

#[test]
fn an_omitted_chart_type_is_the_standard_chart() {
    let expected = program(&all_predicates(), options("standard"));
    assert_eq!(plots(&expected)[0], [1.0; 3]);
    for omitted in [json!({}), json!({ "chartType": null })] {
        let options: CompileOptions = serde_json::from_value(omitted).unwrap();
        assert_eq!(options, CompileOptions::default());
        assert_eq!(program(&all_predicates(), options), expected);
    }
}

#[test]
fn an_unknown_chart_type_is_refused() {
    for wrong in [
        json!(""),
        json!("Renko"),
        json!("heikin-ashi"),
        json!("candles"),
        json!("pnf"),
        json!("chart.is_renko"),
        json!(1),
        json!(true),
        json!(["renko"]),
    ] {
        let result = serde_json::from_value::<CompileOptions>(json!({ "chartType": wrong }));
        assert!(result.is_err(), "{wrong}");
    }
    let message =
        serde_json::from_value::<CompileOptions>(json!({ "chartType": "candles" })).unwrap_err();
    let message = message.to_string();
    for (name, _) in TYPES {
        assert!(message.contains(&format!("`{name}`")), "{message}");
    }
}

#[test]
fn chart_type_options_survive_a_json_round_trip() {
    for (name, _) in TYPES {
        let json = serde_json::to_value(options(name)).unwrap();
        assert_eq!(json["chartType"], name);
        assert_eq!(
            serde_json::from_value::<CompileOptions>(json).unwrap(),
            options(name)
        );
    }
}

#[test]
fn every_way_to_read_a_predicate_sees_the_chart_type() {
    // Bars are 0, 1 and 2. Boolean history before the first bar is false.
    let cases: &[(&str, [f64; 3])] = &[
        ("plot(chart.is_renko[1] ? 1 : 0)", [0.0, 1.0, 1.0]),
        (
            "lag = input.int(2)\nplot(chart.is_renko[lag] ? 1 : 0)",
            [0.0, 0.0, 1.0],
        ),
        (
            "simple bool renko = chart.is_renko\nplot(not renko ? 0 : 1)",
            [1.0; 3],
        ),
        (
            "score(simple bool on) => on ? 7 : 3\nplot(score(on=chart.is_renko) + score(chart.is_standard))",
            [10.0; 3],
        ),
        (
            "float x = 0\nif chart.is_standard\n    x := open\nelse if chart.is_renko\n    x := close\nplot(x)",
            [2.0, 3.0, 4.0],
        ),
        (
            "x = switch\n    chart.is_kagi => 1\n    chart.is_renko => 2\n    => 3\nplot(x)",
            [2.0; 3],
        ),
        (
            "int n = 0\nfor i = 1 to 3\n    if chart.is_renko\n        n += i\nplot(n)",
            [6.0; 3],
        ),
        (
            "kinds() => [chart.is_renko, chart.is_standard]\n[a, b] = kinds()\nplot((a ? 1 : 0) + (b ? 2 : 0))",
            [1.0; 3],
        ),
        (
            "var int seen = 0\nif chart.is_renko\n    seen += 1\nplot(seen)",
            [1.0, 2.0, 3.0],
        ),
        (
            "plot(request.security(syminfo.tickerid, timeframe.period, chart.is_renko ? close : open))",
            [2.0, 3.0, 4.0],
        ),
    ];
    for (body, expected) in cases {
        let actual = plots(&program(&source(body), options("renko")));
        assert_eq!(actual, [expected.to_vec()], "{body}");
    }
    let strategy =
        "//@version=6\nstrategy(\"Chart type\")\nplot(chart.is_renko ? 1 : 0)\nplot(chart.is_standard ? 1 : 0)\n";
    assert_eq!(
        plots(&program(strategy, options("renko"))),
        [vec![1.0; 3], vec![0.0; 3]]
    );
}

#[test]
fn an_imported_library_sees_the_chart_type() {
    let libraries = [(
        "Test/Kinds/1".to_string(),
        "//@version=6\nlibrary(\"Kinds\")\nexport kind() =>\n    chart.is_linebreak ? 5 : chart.is_standard ? 1 : 0\n"
            .to_string(),
    )];
    let text = source("import Test/Kinds/1 as kinds\nplot(kinds.kind())");
    for (options, expected) in [
        (options("linebreak"), 5.0),
        (options("range"), 0.0),
        (CompileOptions::default(), 1.0),
    ] {
        let result = compile_with_libraries(&text, &libraries, options);
        assert!(result.success, "{:?}", result.diagnostics);
        assert_eq!(plots(&result.program.unwrap()), [[expected; 3]]);
    }
}

#[test]
fn a_chart_type_changes_neither_the_bars_nor_other_scripts() {
    let text = source(
        "plot(open)\nplot(high)\nplot(low)\nplot(close)\nplot(volume)\nplot(color.r(chart.bg_color))",
    );
    let expected = program(&text, CompileOptions::default());
    for (name, _) in TYPES {
        assert_eq!(program(&text, options(name)), expected, "{name}");
    }
    let bars = market();
    assert_eq!(
        plots(&expected),
        [
            bars.open,
            bars.high,
            bars.low,
            bars.close,
            bars.volume,
            vec![255.0; 3]
        ]
    );
}

#[test]
fn strategy_orders_fill_at_the_supplied_bars_for_every_chart_type() {
    // The order from bar 0 fills at the open of bar 1, which is 2.
    for standard_ohlc in [false, true] {
        let text = format!(
            "//@version=6\nstrategy(\"Chart type\", fill_orders_on_standard_ohlc={standard_ohlc})\nif bar_index == 0\n    strategy.entry(\"L\", strategy.long)\nplot(nz(strategy.opentrades.entry_price(0)))\n"
        );
        for (name, _) in TYPES {
            let compiled = compile(&text, options(name));
            assert!(
                compiled.diagnostics.is_empty(),
                "{:?}",
                compiled.diagnostics
            );
            assert_eq!(
                plots(&compiled.program.unwrap()),
                [[0.0, 2.0, 2.0]],
                "{name}, {standard_ohlc}"
            );
        }
    }
}

#[test]
fn chart_type_and_chart_colors_are_independent() {
    let text = source(
        "plot(chart.is_kagi ? 1 : 0)\nplot(color.r(chart.bg_color))\nplot(color.g(chart.fg_color))",
    );
    for (extra, expected) in [
        (json!({}), [1.0, 255.0, 0.0]),
        (json!({ "chartBackground": [16, 17, 18] }), [1.0, 16.0, 0.0]),
        (
            json!({ "chartForeground": [210, 211, 212] }),
            [1.0, 255.0, 211.0],
        ),
    ] {
        let mut value = extra;
        value["chartType"] = json!("kagi");
        let options = serde_json::from_value(value).unwrap();
        assert_eq!(
            plots(&program(&text, options)),
            expected.map(|value| vec![value; 3])
        );
    }
}

#[test]
fn a_chart_type_does_not_leak_into_the_next_compilation() {
    let before = program(&all_predicates(), CompileOptions::default());
    let renko = program(&all_predicates(), options("renko"));
    assert_ne!(before, renko);
    assert_eq!(
        program(&all_predicates(), CompileOptions::default()),
        before
    );
}

#[test]
fn a_predicate_stays_a_simple_host_value_for_every_chart_type() {
    // A const parameter takes no host value, whatever the value is.
    let constant = source("const bool fixed = chart.is_range\nplot(fixed ? 1 : 0)");
    // A request may not depend on a host value without dynamic requests.
    let request = "//@version=6\nindicator(\"Chart type\", dynamic_requests=false)\nx = if chart.is_range\n    request.security(syminfo.tickerid, \"1W\", close)\nelse\n    close\nplot(x)\n";
    for text in [constant.as_str(), request] {
        let expected = compile(text, CompileOptions::default());
        assert!(!expected.success, "{text}");
        for (name, _) in TYPES {
            let actual = compile(text, options(name));
            assert_eq!(actual.diagnostics, expected.diagnostics, "{name}\n{text}");
        }
    }
}

#[test]
fn a_saved_program_and_live_ticks_keep_the_chart_type() {
    let compiled = program(&all_predicates(), options("heikinashi"));
    let saved: Program = serde_json::from_str(&serde_json::to_string(&compiled).unwrap()).unwrap();
    assert_eq!(plots(&saved), plots(&compiled));

    let tick: Tick = serde_json::from_value(json!({
        "barIndex": 3, "open": 4.0, "high": 6.0, "low": 3.5, "close": 5.0,
        "volume": 40.0, "time": 1_700_000_180_000_i64, "isBarClose": true,
    }))
    .unwrap();
    let mut session =
        IncrementalSession::new(&saved, &market(), &RunOptions::default()).expect("session");
    let live = session.advance(&[tick]);
    assert!(live.runtime_errors.is_empty(), "{:?}", live.runtime_errors);
    for (plot, (name, _)) in live.plots.iter().zip(TYPES) {
        let expected = if name == "heikinashi" { 1.0 } else { 0.0 };
        assert_eq!(plot.values.last(), Some(&Value::Float(expected)), "{name}");
        assert_eq!(plot.values.len(), 4);
    }
}
