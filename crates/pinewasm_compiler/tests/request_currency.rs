//! The currency of a request through libraries, serialized programs, prepared programs
//! and sessions.
use pinewasm_compiler::{
    compile, compile_with_libraries, run_program, CompileOptions, IncrementalSession, InputValue,
    MarketData, PreparedProgram, Program, RunOptions, RunResult, Tick,
};

const BARS: usize = 6;
const PLAIN: &str = "financial/M:A/REV/FQ";
const EUR: &str = "currency/EUR/financial/M:A/REV/FQ";
const JPY: &str = "currency/JPY/financial/M:A/REV/FQ";

/// Six bars of `M:A` in dollars. The three series start at 10, 20 and 30.
fn market() -> MarketData {
    let close: Vec<f64> = (0..BARS).map(|bar| 100.0 + bar as f64).collect();
    let mut data = MarketData {
        open: close.clone(),
        high: close.iter().map(|value| value + 1.0).collect(),
        low: close.iter().map(|value| value - 1.0).collect(),
        close,
        volume: vec![1.0; BARS],
        time: (0..BARS as i64).map(|bar| bar * 86_400_000).collect(),
        timeframe: "1D".into(),
        ..MarketData::default()
    };
    data.syminfo.tickerid = "M:A".into();
    data.syminfo.prefix = "M".into();
    data.syminfo.ticker = "A".into();
    data.syminfo.currency = "USD".into();
    for (name, first) in [(PLAIN, 10.0), (EUR, 20.0), (JPY, 30.0)] {
        let values = (0..BARS).map(|bar| first + bar as f64).collect();
        data.request_data.insert(name.into(), values);
    }
    data
}

fn program(source: &str, libraries: &[(String, String)]) -> Program {
    let result = compile_with_libraries(source, libraries, CompileOptions::default());
    assert!(result.success, "{source}: {:?}", result.diagnostics);
    result.program.unwrap()
}

fn plot(result: &RunResult, index: usize) -> Vec<f64> {
    assert!(
        result.runtime_errors.is_empty(),
        "{:?}",
        result.runtime_errors
    );
    let values = result.plots[index].values.iter();
    values
        .map(|value| serde_json::to_value(value).unwrap().as_f64())
        .map(|value| value.unwrap_or(f64::NAN))
        .collect()
}

fn from(first: f64) -> Vec<f64> {
    (0..BARS).map(|bar| first + bar as f64).collect()
}

#[test]
fn a_library_function_can_take_the_currency() {
    let library = "//@version=6\nlibrary(\"lib\")\n\
        export late(string c) => request.financial(syminfo.tickerid, \"REV\", \"FQ\", currency = c)\n\
        export fixed() => request.financial(syminfo.tickerid, \"REV\", \"FQ\", currency = currency.JPY)\n\
        export own() => request.financial(syminfo.tickerid, \"REV\", \"FQ\", currency = syminfo.currency)\n";
    let libraries = [("user/lib/1".to_owned(), library.to_owned())];
    let source = "//@version=6\nindicator(\"t\")\nimport user/lib/1 as lib\n\
        plot(lib.late(close > 102.5 ? \"EUR\" : \"USD\"))\nplot(lib.fixed())\nplot(lib.own())\nplot(lib.late(currency.EUR))\n";
    let result = run_program(
        &program(source, &libraries),
        &market(),
        &RunOptions::default(),
    );
    assert_eq!(plot(&result, 0), [10.0, 11.0, 12.0, 23.0, 24.0, 25.0]);
    assert_eq!(plot(&result, 1), from(30.0));
    assert_eq!(plot(&result, 2), from(10.0));
    assert_eq!(plot(&result, 3), from(20.0));

    let bad = source.replace("currency.EUR", "\"euro\"");
    let result = compile_with_libraries(&bad, &libraries, CompileOptions::default());
    let codes: Vec<_> = result
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.is_error())
        .map(|diagnostic| diagnostic.code.as_deref())
        .collect();
    assert_eq!(codes, [Some("E0219")]);
}

#[test]
fn each_way_to_run_a_program_gives_the_same_values_and_names() {
    let source = "//@version=6\nindicator(\"t\")\nc = input.string(\"EUR\")\n\
        plot(request.financial(\"M:A\", \"REV\", \"FQ\", currency = c))\n\
        plot(request.financial(syminfo.tickerid, \"REV\", \"FQ\", currency = currency.JPY))\n\
        plot(request.financial(\"M:A\", \"REV\", \"FQ\", currency = syminfo.currency))\n\
        plot(request.dividends(bar_index % 2 == 0 ? \"M:A\" : \"M:B\", currency = currency.EUR))\n";
    let original = program(source, &[]);
    let json = serde_json::to_string(&original).unwrap();
    let read: Program = serde_json::from_str(&json).unwrap();
    assert_eq!(read, original);
    let data = market();
    let prepared = PreparedProgram::new(read.clone()).unwrap();
    for (selected, expected) in [("EUR", 20.0), ("USD", 10.0), ("JPY", 30.0), ("EUR", 20.0)] {
        let mut options = RunOptions::default();
        options
            .inputs
            .insert(0, InputValue::String(selected.into()));
        let result = run_program(&read, &data, &options);
        assert_eq!(plot(&result, 0), from(expected), "{selected}");
        assert_eq!(plot(&result, 1), from(30.0));
        assert_eq!(plot(&result, 2), from(10.0));
        assert!(plot(&result, 3).iter().all(|value| value.is_nan()));
        let again = prepared.run_profiled(&data, &options, None);
        assert_eq!(again.requested_data, result.requested_data);
        assert_eq!(again.plots, result.plots);
        let mut names: Vec<_> = result
            .requested_data
            .iter()
            .map(|data| (data.name.as_str(), data.supplied))
            .collect();
        // The name that the input chose comes first, once.
        let first = match selected {
            "USD" => PLAIN,
            "JPY" => JPY,
            _ => EUR,
        };
        assert_eq!(names.remove(0), (first, true));
        names.retain(|name| *name != (JPY, true));
        assert_eq!(
            names,
            [
                ("currency/EUR/dividends/M:A/dividends.gross", false),
                ("currency/EUR/dividends/M:B/dividends.gross", false)
            ]
        );
    }
}

#[test]
fn a_session_keeps_the_names_of_history() {
    let source = "//@version=6\nindicator(\"t\")\n\
        plot(request.financial(syminfo.tickerid, \"REV\", \"FQ\", currency = barstate.isrealtime ? \"USD\" : \"EUR\"))\n";
    let data = market();
    let mut session =
        IncrementalSession::new(&program(source, &[]), &data, &RunOptions::default()).unwrap();
    let tick = |price: f64, is_bar_close| Tick {
        standard_ohlc: None,
        bar_index: BARS - 1,
        open: 100.0,
        high: 200.0,
        low: 50.0,
        close: price,
        volume: 1.0,
        time: (BARS as i64 - 1) * 86_400_000,
        trading_day: None,
        is_bar_close,
        time_now: None,
    };
    let result = session.advance(&[tick(110.0, false), tick(111.0, true)]);
    assert_eq!(plot(&result, 0), [20.0, 21.0, 22.0, 23.0, 24.0, 15.0]);
}

#[test]
fn a_wrong_constant_is_an_error_at_the_argument() {
    let source = "//@version=6\nindicator(\"t\")\nplot(request.financial(\"M:A\", \"REV\", \"FQ\", currency = \"usd\"))\n";
    let result = compile(source, CompileOptions::default());
    assert!(!result.success);
    let [error] = &result.diagnostics[..] else {
        panic!("{:?}", result.diagnostics)
    };
    assert_eq!(error.code.as_deref(), Some("E0219"));
    assert_eq!(
        error.message,
        "invalid `request.financial` argument `currency`: unsupported currency \"usd\", use \"USD\""
    );
    let span = error.labels[0].span;
    assert_eq!(&source[span.start as usize..span.end as usize], "\"usd\"");
}
