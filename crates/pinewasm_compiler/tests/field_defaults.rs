//! Built-in variables as defaults of the fields of a user-defined type.
//!
//! A field default is a literal or a built-in variable, never a call or another
//! expression. See <https://www.tradingview.com/pine-script-docs/language/type-system/#user-defined-types>.
//! `ta.*` variables keep state between bars, so their defaults have to be worked
//! out on every bar, whenever `Name.new()` runs.

use pinewasm_compiler::{
    compile, compile_and_run_with_libraries, compile_with_libraries, run_program, CompileOptions,
    IncrementalSession, MarketData, RunOptions, RunResult, Tick, Value,
};

const BARS: usize = 21;
/// Monday, January 1, 2024, 00:00 UTC.
const START: i64 = 1_704_067_200_000;
const DAY: i64 = 86_400_000;

/// Daily bars with whole prices and volumes that rise and fall.
fn market() -> MarketData {
    let close: Vec<f64> = (0..BARS).map(|bar| (100 + bar * 37 % 41) as f64).collect();
    let mut data = MarketData {
        open: close.iter().map(|close| close - 1.0).collect(),
        high: close.iter().map(|close| close + 3.0).collect(),
        low: close.iter().map(|close| close - 2.0).collect(),
        volume: (0..BARS).map(|bar| (10 + bar * 7 % 11) as f64).collect(),
        time: (0..BARS).map(|bar| START + bar as i64 * DAY).collect(),
        timeframe: "1D".into(),
        close,
        ..MarketData::default()
    };
    data.syminfo.session_hours = "24x7".into();
    data
}

fn plotted(run: &RunResult) -> Vec<Vec<Option<f64>>> {
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    let value = |value: &Value| match value {
        Value::Float(value) => Some(*value),
        Value::Int(value) => Some(*value as f64),
        Value::Na => None,
        other => panic!("a plot of {other:?}"),
    };
    let plots = run.plots.iter();
    plots
        .map(|plot| plot.values.iter().map(value).collect())
        .collect()
}

/// The plots of `source`, which has to compile without any diagnostic.
fn run_with(source: &str, library: Option<&str>) -> Vec<Vec<Option<f64>>> {
    let libraries: Vec<(String, String)> = library
        .map(|text| ("user/Lib/1".to_owned(), format!("//@version=6\n{text}")))
        .into_iter()
        .collect();
    let run = compile_and_run_with_libraries(
        &format!("//@version=6\n{source}"),
        &libraries,
        &market(),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        run.diagnostics.is_empty(),
        "{source}\n{:?}",
        run.diagnostics
    );
    plotted(&run)
}

fn run(source: &str) -> Vec<Vec<Option<f64>>> {
    run_with(source, None)
}

/// The codes of the errors in `source`.
fn errors(source: &str, library: Option<&str>) -> Vec<String> {
    let libraries: Vec<(String, String)> = library
        .map(|text| ("user/Lib/1".to_owned(), format!("//@version=6\n{text}")))
        .into_iter()
        .collect();
    let source = format!("//@version=6\n{source}");
    let result = compile_with_libraries(&source, &libraries, CompileOptions::default());
    let errors = result.diagnostics.iter().filter(|found| found.is_error());
    errors.filter_map(|found| found.code.clone()).collect()
}

/// `ta.obv`: the volume of each bar, added after a rise and taken off after a fall.
fn on_balance_volume(data: &MarketData) -> Vec<Option<f64>> {
    let mut total = 0.0;
    let mut values = vec![None];
    for bar in 1..data.close.len() {
        let change = data.close[bar] - data.close[bar - 1];
        if change != 0.0 {
            total += data.volume[bar] * change.signum();
        }
        values.push(Some(total));
    }
    values
}

/// `ta.tr`: the largest of the bar's range and its distances to the close before.
fn true_range(data: &MarketData) -> Vec<Option<f64>> {
    let range = |bar: usize| {
        let before = data.close[bar - 1];
        let (high, low) = (data.high[bar], data.low[bar]);
        (high - low)
            .max((high - before).abs())
            .max((low - before).abs())
    };
    (0..data.close.len())
        .map(|bar| (bar > 0).then(|| range(bar)))
        .collect()
}

fn only(values: &[Option<f64>], keep: impl Fn(usize) -> bool) -> Vec<Option<f64>> {
    let kept = values.iter().enumerate();
    kept.map(|(bar, value)| value.filter(|_| keep(bar)))
        .collect()
}

#[test]
fn a_ta_default_has_the_value_of_the_bar_wherever_new_runs() {
    let data = market();
    for (variable, values) in [
        ("ta.obv", on_balance_volume(&data)),
        ("ta.tr", true_range(&data)),
    ] {
        let plots = run(&format!(
            "indicator(\"D\")
type T
    float v = {variable}
make() => T.new()
plot(T.new().v)
float inside = na
if bar_index % 3 == 2
    inside := T.new().v
plot(inside)
float total = 0
for i = 0 to 2
    total += T.new().v
plot(total)
plot(bar_index % 4 == 1 ? make().v : na)
var first = T.new()
if bar_index == 7
    first := T.new()
plot(first.v)
var list = array.new<T>()
list.push(T.new())
plot(list.size() > 2 ? list.get(list.size() - 3).v : na)
"
        ));
        assert_eq!(plots[0], values, "{variable}");
        assert_eq!(plots[1], only(&values, |bar| bar % 3 == 2), "{variable}");
        let three = values.iter().map(|value| value.map(|value| 3.0 * value));
        assert_eq!(plots[2], three.collect::<Vec<_>>(), "{variable}");
        assert_eq!(plots[3], only(&values, |bar| bar % 4 == 1), "{variable}");
        let kept = (0..BARS).map(|bar| values[if bar < 7 { 0 } else { 7 }]);
        assert_eq!(plots[4], kept.collect::<Vec<_>>(), "{variable}");
        let earlier = (0..BARS).map(|bar| bar.checked_sub(2).and_then(|bar| values[bar]));
        assert_eq!(plots[5], earlier.collect::<Vec<_>>(), "{variable}");
    }
}

#[test]
fn every_ta_variable_may_be_a_field_default() {
    for name in [
        "accdist", "iii", "nvi", "obv", "pvi", "pvt", "tr", "vwap", "wad", "wvad",
    ] {
        let plots = run(&format!(
            "indicator(\"D\")\ntype T\n    int n = 1\n    float v = ta.{name}\nplot(T.new().v)\nplot(ta.{name})"
        ));
        assert!(plots[0].iter().any(Option::is_some), "ta.{name}");
        assert_eq!(plots[0], plots[1], "ta.{name}");
    }
}

/// The variable `ta.vwap` starts again each day, which takes statements of its own.
#[test]
fn a_field_default_of_vwap_starts_again_each_day() {
    let mut data = market();
    data.timeframe = "360".into();
    data.time = (0..BARS).map(|bar| START + bar as i64 * DAY / 4).collect();
    let library = "//@version=6\nlibrary(\"Lib\")\nexport type L\n    float v = ta.vwap\n";
    let libraries = [("user/Lib/1".to_owned(), library.to_owned())];
    let run = compile_and_run_with_libraries(
        "//@version=6\nindicator(\"D\")\nimport user/Lib/1 as lib\ntype T\n    float v = ta.vwap\n\
         plot(T.new().v)\nplot(lib.L.new().v)\nplot(ta.vwap)\nplot(hlc3)\n\
         float odd = bar_index % 2 == 1 ? T.new().v : na\nplot(odd)",
        &libraries,
        &data,
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(run.diagnostics.is_empty(), "{:?}", run.diagnostics);
    let plots = plotted(&run);
    assert_eq!(plots[0], plots[2]);
    assert_eq!(plots[1], plots[2]);
    assert_eq!(plots[4], only(&plots[2], |bar| bar % 2 == 1));
    for (bar, (vwap, price)) in plots[2].iter().zip(&plots[3]).enumerate() {
        let apart = (vwap.unwrap() - price.unwrap()).abs();
        assert_eq!(apart < 1e-9, bar % 4 == 0, "{bar}");
    }
}

#[test]
fn every_strategy_variable_may_be_a_field_default() {
    let trades = "if bar_index % 5 == 1
    strategy.entry(\"Long\", strategy.long, qty = 2)
if bar_index % 5 == 3
    strategy.close(\"Long\")
";
    for (field, names) in [
        (
            "float",
            "avg_losing_trade avg_losing_trade_percent avg_trade avg_trade_percent \
             avg_winning_trade avg_winning_trade_percent equity grossloss grossloss_percent \
             grossprofit grossprofit_percent initial_capital margin_liquidation_price \
             max_contracts_held_all max_contracts_held_long max_contracts_held_short max_drawdown \
             max_drawdown_percent max_runup max_runup_percent netprofit netprofit_percent \
             openprofit openprofit_percent opentrades.capital_held position_avg_price \
             position_size closedtrades",
        ),
        (
            "int",
            "closedtrades closedtrades.first_index eventrades losstrades opentrades wintrades",
        ),
        ("string", "account_currency position_entry_name"),
    ] {
        for name in names.split_whitespace() {
            let shown = |value: &str| match field {
                "string" => format!("str.length({value})"),
                _ => value.to_owned(),
            };
            let plots = run(&format!(
                "strategy(\"D\")\ntype T\n    {field} v = strategy.{name}\n{trades}plot({})\nplot({})",
                shown("T.new().v"),
                shown(&format!("strategy.{name}")),
            ));
            assert_eq!(plots[0], plots[1], "strategy.{name}");
        }
    }
    // The type may stand ahead of the declaration, and each `new` reads the
    // position of its own bar: an order fills at the open of the next one.
    let plots = run(&format!(
        "type T\n    float equity = strategy.equity\n    float size = strategy.position_size\n\
         strategy(\"D\", initial_capital = 500)\nvar start = T.new()\n{trades}plot(start.equity)\nplot(T.new().size)"
    ));
    assert_eq!(plots[0], vec![Some(500.0); BARS]);
    let size = |bar: usize| if matches!(bar % 5, 2 | 3) { 2.0 } else { 0.0 };
    assert_eq!(
        plots[1],
        (0..BARS).map(|bar| Some(size(bar))).collect::<Vec<_>>()
    );
}

#[test]
fn a_list_of_drawings_may_be_a_field_default() {
    for (kind, new) in [
        ("box", "box.new(bar_index, 2, bar_index + 1, 1)"),
        ("label", "label.new(bar_index, 1)"),
        ("line", "line.new(bar_index, 1, bar_index + 1, 2)"),
        (
            "linefill",
            "linefill.new(line.new(0, 1, 1, 1), line.new(0, 2, 1, 2), color.red)",
        ),
        (
            "polyline",
            "polyline.new(array.from(chart.point.from_index(0, 1), chart.point.from_index(1, 2)))",
        ),
    ] {
        let plots = run(&format!(
            "indicator(\"D\")\ntype T\n    array<{kind}> v = {kind}.all\nbefore = T.new()\nif bar_index < 4\n    {new}\nplot(before.v.size())\nplot(T.new().v.size())"
        ));
        let counts = |ahead: usize| (0..BARS).map(move |bar| Some((bar + ahead).min(4) as f64));
        assert_eq!(plots[0], counts(0).collect::<Vec<_>>(), "{kind}");
        assert_eq!(plots[1], counts(1).collect::<Vec<_>>(), "{kind}");
    }
    let plots = run("indicator(\"D\")\ntype T\n    array<table> v = table.all\nif bar_index == 2\n    table.new(position.top_left, 1, 1)\nplot(T.new().v.size())");
    let counts = (0..BARS).map(|bar| Some(f64::from(u8::from(bar >= 2))));
    assert_eq!(plots[0], counts.collect::<Vec<_>>());
}

#[test]
fn calls_and_expressions_with_these_names_stay_refused() {
    for default in [
        "float v = ta.tr(true)",
        "float v = ta.vwap(close)",
        "float v = ta.obv()",
        "float v = ta.obv[1]",
        "float v = ta.obv + 1",
        "float v = -ta.obv",
        "float v = ta.sma",
        "float v = ta.unknown",
        "int v = ta.obv",
        "float v = strategy.equity / 2",
        "float v = strategy.closedtrades.profit",
        "bool v = strategy.equity",
        "array<box> v = box.all()",
        "array<box> v = box.all[1]",
        "array<line> v = box.all",
        "array<chart.point> v = chart.point.all",
    ] {
        let source = format!("strategy(\"D\")\ntype T\n    {default}\nplot(close)");
        assert_eq!(errors(&source, None), ["E0236"], "{default}");
    }
}

#[test]
fn a_strategy_default_needs_a_strategy() {
    let default = "type T\n    float v = strategy.wintrades\n";
    // In the script itself, the default is refused where it stands.
    for source in [
        format!("indicator(\"D\")\n{default}plot(close)"),
        format!("{default}plot(close)"),
    ] {
        assert_eq!(errors(&source, None), ["E0241"], "{source}");
    }
    // Like any other read, a construction ahead of the declaration is refused.
    let early = format!("{default}x = T.new().v\nstrategy(\"D\")\nplot(x)");
    assert_eq!(errors(&early, None), ["E0241"]);
    // A library can have one. A script that uses it has to be a strategy.
    let library = format!(
        "library(\"Lib\")\nexport {default}export make() => T.new()\nexport one() => T.new(1).v"
    );
    assert!(errors(&library, None).is_empty());
    let using =
        |kind: &str, value: &str| format!("{kind}(\"D\")\nimport user/Lib/1 as lib\nplot({value})");
    for value in ["lib.T.new().v", "lib.make().v"] {
        assert_eq!(
            errors(&using("indicator", value), Some(&library)),
            ["E0241"]
        );
        let plots = run_with(&using("strategy", value), Some(&library));
        assert_eq!(plots[0], vec![Some(0.0); BARS], "{value}");
    }
    for value in ["lib.T.new(1).v", "lib.one()"] {
        let plots = run_with(&using("indicator", value), Some(&library));
        assert_eq!(plots[0], vec![Some(1.0); BARS], "{value}");
    }
    let constructed = format!("{library}\nplot(T.new().v)");
    assert_eq!(errors(&constructed, None), ["E0241"]);
}

#[test]
fn a_library_type_has_the_same_ta_default() {
    let library = "library(\"Lib\")
export type T
    float v = ta.obv
    array<line> lines = line.all
own = T.new().v
export make() => T.new()
export kept() => own";
    let plots = run_with(
        "indicator(\"D\")
import user/Lib/1 as lib
float inside = na
if bar_index % 2 == 1
    inside := lib.T.new().v
plot(inside)
plot(lib.make().v)
plot(lib.kept())
plot(lib.T.new().lines.size())",
        Some(library),
    );
    let values = on_balance_volume(&market());
    assert_eq!(plots[0], only(&values, |bar| bar % 2 == 1));
    assert_eq!(plots[1], values);
    assert_eq!(plots[2], values);
    assert_eq!(plots[3], vec![Some(0.0); BARS]);
}

/// A requested expression works the default out on the requested bars.
#[test]
fn a_requested_ta_default_uses_the_requested_bars() {
    let data = market();
    let weeks = BARS / 7;
    let week = |values: &[f64], pick: fn(&[f64]) -> f64| -> Vec<f64> {
        values.chunks(7).map(pick).collect()
    };
    let weekly = MarketData {
        close: week(&data.close, |days| days[6]),
        volume: week(&data.volume, |days| days.iter().sum()),
        ..MarketData::default()
    };
    let expected = on_balance_volume(&weekly);
    let plots = run("indicator(\"D\")
type T
    float v = ta.obv
make() =>
    made = T.new()
    made.v
plot(request.security(syminfo.tickerid, \"1W\", T.new().v))
plot(request.security(syminfo.tickerid, \"1W\", make()))");
    for plot in &plots {
        let closing: Vec<_> = (0..weeks).map(|week| plot[7 * week + 6]).collect();
        assert_eq!(closing, expected);
    }
    assert!(expected[1..].iter().all(Option::is_some));
}

/// A tick that a later one replaces leaves nothing behind in the default.
#[test]
fn live_ticks_give_the_values_of_the_finished_bars() {
    let source = "//@version=6\nindicator(\"D\")\ntype T\n    float v = ta.obv\nplot(close > open + 2 ? na : T.new().v)";
    let compiled = compile(source, CompileOptions::default());
    let program = compiled.program.expect("a program");
    let data = market();
    let whole = plotted(&run_program(&program, &data, &RunOptions::default()));
    assert_eq!(whole[0], on_balance_volume(&data));
    let mut history = data.clone();
    let history_bars = 9;
    for lane in [
        &mut history.open,
        &mut history.high,
        &mut history.low,
        &mut history.close,
        &mut history.volume,
    ] {
        lane.truncate(history_bars);
    }
    history.time.truncate(history_bars);
    let mut session =
        IncrementalSession::new(&program, &history, &RunOptions::default()).expect("a session");
    for (bar, expected) in whole[0].iter().enumerate().skip(history_bars) {
        // The first tick skips the construction, and the second has another close.
        for (close, last) in [(500.0, false), (1.0, false), (data.close[bar], true)] {
            let result = session.advance(&[Tick {
                bar_index: bar,
                open: data.open[bar],
                high: data.high[bar].max(close),
                low: data.low[bar].min(close),
                close,
                volume: data.volume[bar],
                time: data.time[bar],
                trading_day: None,
                is_bar_close: last,
                time_now: None,
                standard_ohlc: None,
            }]);
            let value = *plotted(&result)[0].last().expect("a bar");
            let before = whole[0][bar - 1].expect("a total");
            match close {
                500.0 => assert_eq!(value, None),
                1.0 => assert_eq!(value, Some(before - data.volume[bar])),
                _ => assert_eq!(value, *expected),
            }
        }
    }
}
