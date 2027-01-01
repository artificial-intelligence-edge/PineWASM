//! The built-in variables that `ta.*` works out from bar to bar, such as `ta.obv`.
//!
//! Such a variable has one value on every bar, wherever a script reads it. Code that
//! skips bars, or repeats within one, must not change what it counts.
use pinewasm_compiler::{
    compile, compile_and_run_with_libraries, CompileOptions, InputValue, MarketData,
    PreparedProgram, RunOptions, RunResult, Value,
};

type Series = Vec<Option<f64>>;
/// The value of a plot on a bar, from the values of the variable on all bars.
type Expected = fn(usize, &[Option<f64>]) -> Option<f64>;

const HOUR: i64 = 3_600_000;
const BARS: usize = 8;
const NAMES: [&str; 10] = [
    "ta.obv",
    "ta.pvt",
    "ta.accdist",
    "ta.nvi",
    "ta.pvi",
    "ta.wad",
    "ta.vwap",
    "ta.tr",
    "ta.wvad",
    "ta.iii",
];

/// Two days of four 6-hour bars.
fn market() -> MarketData {
    MarketData {
        open: vec![10.0, 10.0, 12.0, 11.0, 13.0, 12.0, 12.0, 14.0],
        high: vec![11.0, 13.0, 13.0, 14.0, 14.0, 14.0, 13.0, 16.0],
        low: vec![9.0, 10.0, 11.0, 10.0, 12.0, 10.0, 11.0, 13.0],
        close: vec![10.0, 12.0, 11.0, 13.0, 13.0, 11.0, 12.0, 15.0],
        volume: vec![4.0, 6.0, 2.0, 8.0, 5.0, 10.0, 4.0, 6.0],
        time: (0..BARS as i64).map(|bar| bar * 6 * HOUR).collect(),
        timeframe: "360".into(),
        ..MarketData::default()
    }
}

/// The bars of half a day that the chart's bars make up.
fn half_days(chart: &MarketData) -> MarketData {
    let pick = |lane: &[f64], of: fn(f64, f64) -> f64| -> Vec<f64> {
        lane.chunks(2).map(|pair| of(pair[0], pair[1])).collect()
    };
    MarketData {
        open: pick(&chart.open, |first, _| first),
        high: pick(&chart.high, f64::max),
        low: pick(&chart.low, f64::min),
        close: pick(&chart.close, |_, last| last),
        volume: pick(&chart.volume, |a, b| a + b),
        time: chart.time.iter().copied().step_by(2).collect(),
        timeframe: "720".into(),
        ..MarketData::default()
    }
}

/// The value of a variable on every bar, from its formula.
fn by_formula(name: &str, data: &MarketData) -> Series {
    let (high, low, close, volume) = (&data.high, &data.low, &data.close, &data.volume);
    let change = |bar: usize| close[bar] - close[bar - 1];
    let rate = |bar: usize| change(bar) / close[bar - 1];
    let place = |bar: usize| (2.0 * close[bar] - low[bar] - high[bar]) / (high[bar] - low[bar]);
    let sign = |value: f64| f64::from(i8::from(value > 0.0) - i8::from(value < 0.0));
    let (mut total, mut weight) = (0.0, 0.0);
    let mut index = 1.0;
    (0..close.len())
        .map(|bar| {
            let first = bar == 0;
            match name {
                "ta.obv" | "ta.pvt" | "ta.tr" if first => None,
                "ta.obv" => {
                    total += sign(change(bar)) * volume[bar];
                    Some(total)
                }
                "ta.pvt" => {
                    total += rate(bar) * volume[bar];
                    Some(total)
                }
                "ta.accdist" => {
                    total += place(bar) * volume[bar];
                    Some(total)
                }
                "ta.nvi" | "ta.pvi" => {
                    let counts = |less: bool| less == (name == "ta.nvi");
                    if !first
                        && volume[bar] != volume[bar - 1]
                        && counts(volume[bar] < volume[bar - 1])
                    {
                        index += rate(bar) * index;
                    }
                    Some(index)
                }
                "ta.wad" => {
                    if !first && change(bar) > 0.0 {
                        total += close[bar] - low[bar].min(close[bar - 1]);
                    } else if !first && change(bar) < 0.0 {
                        total += close[bar] - high[bar].max(close[bar - 1]);
                    }
                    Some(total)
                }
                "ta.vwap" => {
                    if !first && data.time[bar] / (24 * HOUR) != data.time[bar - 1] / (24 * HOUR) {
                        (total, weight) = (0.0, 0.0);
                    }
                    total += (high[bar] + low[bar] + close[bar]) / 3.0 * volume[bar];
                    weight += volume[bar];
                    Some(total / weight)
                }
                "ta.tr" => {
                    let before = close[bar - 1];
                    let reach = (high[bar] - before).abs().max((low[bar] - before).abs());
                    Some(reach.max(high[bar] - low[bar]))
                }
                "ta.wvad" => {
                    Some((close[bar] - data.open[bar]) / (high[bar] - low[bar]) * volume[bar])
                }
                "ta.iii" => Some(place(bar) / volume[bar]),
                _ => unreachable!("{name}"),
            }
        })
        .collect()
}

fn script(body: &str) -> String {
    format!("//@version=6\nindicator(\"Bar variables\")\n{body}\n")
}

fn run_with(
    source: &str,
    libraries: &[(String, String)],
    data: &MarketData,
    options: &RunOptions,
) -> RunResult {
    compile_and_run_with_libraries(source, libraries, data, CompileOptions::default(), options)
}

fn numbers(run: &RunResult, source: &str) -> Vec<Series> {
    assert!(
        run.diagnostics.is_empty(),
        "{source}\n{:?}",
        run.diagnostics
    );
    assert!(
        run.runtime_errors.is_empty(),
        "{source}\n{:?}",
        run.runtime_errors
    );
    run.plots
        .iter()
        .map(|plot| {
            let number = |value: &Value| match value {
                Value::Float(value) => Some(*value),
                Value::Int(value) => Some(*value as f64),
                _ => None,
            };
            plot.values.iter().map(number).collect()
        })
        .collect()
}

/// Every plot of a script that compiles without a diagnostic.
fn plots(source: &str) -> Vec<Series> {
    numbers(
        &run_with(source, &[], &market(), &RunOptions::default()),
        source,
    )
}

fn assert_close(found: &[Option<f64>], expected: &[Option<f64>], case: &str) {
    assert_eq!(found.len(), expected.len(), "{case}");
    for (bar, (found, expected)) in found.iter().zip(expected).enumerate() {
        let same = match (found, expected) {
            (Some(found), Some(expected)) => (found - expected).abs() < 1e-9,
            (None, None) => true,
            _ => false,
        };
        assert!(same, "{case}: bar {bar} is {found:?}, not {expected:?}");
    }
}

fn back(values: &[Option<f64>], bar: usize, offset: usize) -> Option<f64> {
    bar.checked_sub(offset).and_then(|bar| values[bar])
}

fn even(bar: usize) -> bool {
    bar % 2 == 0
}

/// Check `forms` for each variable. `X` stands for the variable in a form.
fn check(forms: &[(&str, Expected)]) {
    for name in NAMES {
        let values = by_formula(name, &market());
        for (form, expected) in forms {
            let source = script(&form.replace('X', name));
            let expected: Series = (0..BARS).map(|bar| expected(bar, &values)).collect();
            assert_close(&plots(&source)[0], &expected, &source);
        }
    }
}

/// The formulas above against values worked out by hand, and against a plain plot.
#[test]
fn the_formulas_are_those_of_the_variables() {
    for (name, values) in [
        ("ta.obv", [f64::NAN, 6.0, 4.0, 12.0, 12.0, 2.0, 6.0, 12.0]),
        ("ta.accdist", [0.0, 2.0, 0.0, 4.0, 4.0, -1.0, -1.0, 1.0]),
        ("ta.wad", [0.0, 2.0, 0.0, 3.0, 3.0, 0.0, 1.0, 4.0]),
        ("ta.tr", [f64::NAN, 3.0, 2.0, 4.0, 2.0, 4.0, 2.0, 4.0]),
    ] {
        let values = values.map(|value| (!value.is_nan()).then_some(value));
        assert_close(&by_formula(name, &market()), &values, name);
    }
    check(&[
        ("plot(X)", |bar, x| x[bar]),
        ("plot(X[1])", |bar, x| back(x, bar, 1)),
    ]);
}

#[test]
fn a_variable_has_its_value_in_code_that_skips_bars() {
    fn on_even_bars(bar: usize, x: &[Option<f64>]) -> Option<f64> {
        even(bar).then(|| x[bar]).flatten()
    }
    check(&[
        (
            "float v = na\nif bar_index % 2 == 0\n    v := X\nplot(v)",
            on_even_bars,
        ),
        ("v = if bar_index % 2 == 0\n    X\nplot(v)", on_even_bars),
        ("plot(bar_index % 2 == 0 ? X : na)", on_even_bars),
        (
            "v = switch bar_index % 2\n    0 => X\n    => na\nplot(v)",
            on_even_bars,
        ),
        (
            "f() => bar_index % 2 == 0 ? X : na\nplot(f())",
            on_even_bars,
        ),
        (
            "f() => X\nplot(bar_index % 2 == 0 ? f() : na)",
            on_even_bars,
        ),
        (
            "f() => X\ng(bool on) =>\n    if on\n        f()\nplot(g(bar_index % 2 == 0))",
            on_even_bars,
        ),
        (
            "method same(float this) => this\nplot(bar_index % 2 == 0 ? X.same() : na)",
            on_even_bars,
        ),
        (
            "f(float v = X) => v\nplot(bar_index % 2 == 0 ? f() : na)",
            on_even_bars,
        ),
        (
            "float v = na\nonce bar_index % 2 == 0 and bar_index > 3\n    v := X\nplot(v)",
            |bar, x| (bar == 4).then(|| x[4]).flatten(),
        ),
        // The first bar that reaches a `var` gives it its value.
        (
            "float v = na\nif bar_index % 3 == 2\n    var first = X\n    v := first\nplot(v)",
            |bar, x| (bar % 3 == 2).then(|| x[2]).flatten(),
        ),
        ("var first = X\nplot(first)", |_, x| x[0]),
    ]);
}

#[test]
fn a_lazy_condition_reads_the_value_of_the_bar() {
    fn flag(value: bool) -> Option<f64> {
        Some(f64::from(u8::from(value)))
    }
    fn above(value: Option<f64>, limit: f64) -> bool {
        value.is_some_and(|value| value > limit)
    }
    check(&[
        ("plot(bar_index % 2 == 0 and X > 3 ? 1 : 0)", |bar, x| {
            flag(even(bar) && above(x[bar], 3.0))
        }),
        ("plot(bar_index % 2 == 1 or X > 3 ? 1 : 0)", |bar, x| {
            flag(!even(bar) || above(x[bar], 3.0))
        }),
        (
            "plot(bar_index % 2 == 0 and (bar_index > 5 or X > 1) ? 1 : 0)",
            |bar, x| flag(even(bar) && (bar > 5 || above(x[bar], 1.0))),
        ),
        (
            "v = switch\n    bar_index % 2 == 0 => 2\n    X > 3 => 1\n    => 0\nplot(v)",
            |bar, x| {
                if even(bar) {
                    Some(2.0)
                } else {
                    flag(above(x[bar], 3.0))
                }
            },
        ),
        (
            "int v = 0\nif bar_index % 2 == 0\n    v := 2\nelse if X > 3\n    v := 1\nplot(v)",
            |bar, x| {
                if even(bar) {
                    Some(2.0)
                } else {
                    flag(above(x[bar], 3.0))
                }
            },
        ),
    ]);
    // `ta.obv` is above 3 from the second bar on, but for the sixth.
    let source = script("plot(bar_index % 2 == 0 and ta.obv > 3 ? 1 : 0)");
    assert_eq!(
        plots(&source)[0],
        [0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0].map(Some)
    );
}

#[test]
fn history_goes_back_by_bars_in_code_that_skips_bars() {
    fn before_even_bars(bar: usize, x: &[Option<f64>]) -> Option<f64> {
        even(bar).then(|| back(x, bar, 1)).flatten()
    }
    check(&[
        ("plot(bar_index % 2 == 0 ? X[1] : na)", before_even_bars),
        ("plot(bar_index % 2 == 0 ? (X)[1] : na)", before_even_bars),
        (
            "plot(bar_index % 2 == 0 ? X[bar_index > 0 ? 1 : 0] : na)",
            |bar, x| even(bar).then(|| back(x, bar, bar.min(1))).flatten(),
        ),
        (
            "f() => X[3]\nfloat v = na\nif bar_index % 2 == 0\n    v := f()\nplot(v)",
            |bar, x| even(bar).then(|| back(x, bar, 3)).flatten(),
        ),
    ]);
}

/// A `var` is initialized once, so the offset counts back from that bar. However the
/// offset is written, there is no diagnostic.
#[test]
fn history_in_a_var_initializer_counts_back_from_its_bar() {
    check(&[
        ("var v = X[1]\nplot(v)", |_, x| back(x, 0, 1)),
        ("n = input.int(1)\nvar v = X[n]\nplot(v)", |_, x| {
            back(x, 0, 1)
        }),
        ("const int N = 0\nvar v = (X)[N]\nplot(v)", |_, x| x[0]),
        ("varip v = X[bar_index % 3]\nplot(v)", |_, x| x[0]),
        (
            "f(int n) =>\n    var v = X[n]\n    v\nplot(f(0))",
            |_, x| x[0],
        ),
        (
            "n = input.int(1)\nfloat v = na\nif bar_index > 2\n    var w = X[n]\n    v := w\nplot(v)",
            |bar, x| (bar > 2).then(|| back(x, 3, 1)).flatten(),
        ),
    ]);
}

#[test]
fn a_loop_reads_the_value_of_the_bar_on_every_pass() {
    fn n(value: Option<f64>) -> f64 {
        value.unwrap_or(0.0)
    }
    check(&[
        (
            "float s = 0\nfor i = 0 to 1\n    s += nz(X[i])\nplot(s)",
            |bar, x| Some(n(x[bar]) + n(back(x, bar, 1))),
        ),
        (
            "float s = 0\nfor v in array.from(1, 2, 3)\n    s += nz(X) * v\nplot(s)",
            |bar, x| Some(n(x[bar]) * 6.0),
        ),
        (
            "f(k) => X * k\nfloat s = 0\nfor i = 1 to 3\n    s += nz(f(i))\nplot(s)",
            |bar, x| Some(n(x[bar]) * 6.0),
        ),
        (
            "int i = 0\nwhile i < 3 and X > i * 2\n    i += 1\nplot(i)",
            |bar, x| {
                Some(
                    (0..3)
                        .take_while(|i| n(x[bar]) > f64::from(*i) * 2.0)
                        .count() as f64,
                )
            },
        ),
        (
            "int s = 0\nfor i = 1 to int(math.abs(nz(X)))\n    s += 1\nplot(s)",
            |bar, x| {
                // A loop from 1 to 0 counts down.
                let end = n(x[bar]).abs().trunc();
                Some(if end == 0.0 { 2.0 } else { end })
            },
        ),
    ]);
}

/// A condition can read a `var` ahead of the `:=` that changes it, so the code that it
/// controls starts to run in the middle of the data.
#[test]
fn a_flag_that_turns_on_later_does_not_start_the_count() {
    fn after_bar_4(bar: usize, x: &[Option<f64>]) -> Option<f64> {
        (bar > 4).then(|| x[bar]).flatten()
    }
    let function = |read: &str| {
        format!("f(bool set) =>\n    var bool on = false\n{read}\n    if set\n        on := true\n    v\nplot(f(bar_index == 4))")
    };
    for name in NAMES {
        let values = by_formula(name, &market());
        let expected: Series = (0..BARS).map(|bar| after_bar_4(bar, &values)).collect();
        for form in [
            "var bool on = false\nplot(on ? X : na)\nif bar_index == 4\n    on := true".into(),
            "type T\n    bool on = false\nvar t = T.new()\nplot(t.on ? X : na)\nif bar_index == 4\n    t.on := true".into(),
            "var a = array.new<bool>(1, false)\nplot(a.get(0) ? X : na)\nif bar_index == 4\n    a.set(0, true)".into(),
            function("    v = on ? X : na"),
            function("    v = on and X > -99 ? X : na"),
            function("    v = if on\n        X"),
            function("    float v = na\n    if on\n        v := X"),
            function("    v = switch on\n        true => X\n        => na"),
            function("    float v = na\n    switch on\n        true => v := X"),
            format!("g(bool c) => c ? X : na\n{}", function("    v = g(on)")),
            "h(bool set) =>\n    var bool on = false\n    before = on\n    if set\n        on := true\n    before\nplot(h(bar_index == 4) ? X : na)".into(),
        ] {
            let source = script(&form.replace('X', name));
            assert_close(&plots(&source)[0], &expected, &source);
        }
    }
}

/// The value of a request is that of the requested bars, one step for each of them.
#[test]
fn a_requested_expression_reads_the_value_of_the_requested_bar() {
    let request = "request.security(syminfo.tickerid, \"720\", ";
    for name in NAMES {
        let values = by_formula(name, &half_days(&market()));
        // A half day is known on its second bar, and until the next one is.
        let closed = |of: &dyn Fn(usize) -> Option<f64>| -> Series {
            (0..BARS)
                .map(|bar| usize::div_ceil(bar, 2))
                .map(|closed| closed.checked_sub(1).and_then(of))
                .collect()
        };
        let on_even = closed(&|bar| even(bar).then(|| values[bar]).flatten());
        let before = closed(&|bar| even(bar).then(|| back(&values, bar, 1)).flatten());
        let both = closed(&|bar| Some(values[bar].unwrap_or(0.0) * 2.0));
        let flag = closed(&|bar| {
            Some(f64::from(u8::from(
                even(bar) && values[bar].is_some_and(|value| value > -10.0),
            )))
        });
        for (form, expected) in [
            (format!("plot({request}bar_index % 2 == 0 ? X : na))"), &on_even),
            (format!("plot({request}bar_index % 2 == 0 ? X[1] : na))"), &before),
            (format!("plot({request}bar_index % 2 == 0 and X > -10 ? 1 : 0))"), &flag),
            (
                format!("f() =>\n    float v = na\n    if bar_index % 2 == 0\n        v := X\n    v\nplot({request}f()))"),
                &on_even,
            ),
            (
                format!("f() =>\n    float s = 0\n    for i = 1 to 2\n        s += nz(X)\n    s\nplot({request}f()))"),
                &both,
            ),
            (
                format!("[v, c] = {request}[bar_index % 2 == 0 ? X : na, close])\nplot(v)"),
                &on_even,
            ),
            (
                format!("float v = na\nfor i = 0 to 1\n    v := {request}bar_index % 2 == 0 ? X : na)\nplot(v)"),
                &on_even,
            ),
            (
                format!("v = bar_index % 2 == 0 ? X : na\nplot({request}v))"),
                &on_even,
            ),
        ] {
            let source = script(&form.replace('X', name));
            assert_close(&plots(&source)[0], expected, &source);
        }
        // The chart and the request each have their own count.
        let source = format!(
            "plot(X)\nplot(bar_index % 2 == 0 ? X : na)\nplot({request}bar_index % 2 == 0 ? X : na))"
        );
        let source = script(&source.replace('X', name));
        let found = plots(&source);
        let chart = by_formula(name, &market());
        let skipped: Series = (0..BARS)
            .map(|bar| even(bar).then(|| chart[bar]).flatten())
            .collect();
        assert_close(&found[0], &chart, &source);
        assert_close(&found[1], &skipped, &source);
        assert_close(&found[2], &on_even, &source);
    }
}

#[test]
fn a_library_reads_the_value_of_the_bar() {
    for name in NAMES {
        let library = "//@version=6\nlibrary(\"L\")\n\
             bool up = bar_index % 2 == 0 and X > 3\n\
             export inside() => bar_index % 2 == 0 ? X : na\n\
             export outside() => X\n\
             export isup() => up ? 1 : 0\n"
            .replace('X', name);
        let libraries = [("a/L/1".to_owned(), library)];
        let request = "request.security(syminfo.tickerid, \"720\", L.inside())";
        let source = script(&format!(
            "import a/L/1\nplot(L.inside())\nplot(bar_index % 2 == 0 ? L.outside() : na)\nplot(L.isup())\nplot({request})"
        ));
        let found = numbers(
            &run_with(&source, &libraries, &market(), &RunOptions::default()),
            &source,
        );
        let values = by_formula(name, &market());
        let inside: Series = (0..BARS)
            .map(|bar| even(bar).then(|| values[bar]).flatten())
            .collect();
        let up: Series = inside
            .iter()
            .map(|value| Some(f64::from(u8::from(value.is_some_and(|value| value > 3.0)))))
            .collect();
        assert_close(&found[0], &inside, name);
        assert_close(&found[1], &inside, name);
        assert_close(&found[2], &up, name);
        let requested = by_formula(name, &half_days(&market()));
        assert_close(&found[3][1..3], &[requested[0]; 2], name);
        assert_close(&found[3][5..7], &[requested[2]; 2], name);
    }
}

/// The names that the variables are worked out from are the built-in ones.
#[test]
fn script_names_do_not_change_a_variable_ahead_of_the_script() {
    let source = script("hlc3 = 1.0\ntime = 5\nplot(bar_index % 2 == 0 ? ta.vwap : hlc3 + time)");
    let run = run_with(&source, &[], &market(), &RunOptions::default());
    assert!(run
        .diagnostics
        .iter()
        .all(|d| d.code.as_deref() == Some("W0006")));
    let vwap = by_formula("ta.vwap", &market());
    for (bar, value) in run.plots[0].values.iter().enumerate() {
        let expected = if even(bar) { vwap[bar].unwrap() } else { 6.0 };
        assert!(matches!(value, Value::Float(value) if (value - expected).abs() < 1e-9));
    }
}

/// A call keeps its state where it stands, also one of a variable's own name.
#[test]
fn a_call_still_counts_the_bars_on_which_it_runs() {
    for (body, codes) in [
        ("plot(close > open ? ta.obv() : na)", &["W0004"][..]),
        ("plot(close > open ? ta.tr(false) : na)", &["W0004"]),
        ("plot(close > open ? (ta.obv + 1)[1] : na)", &["W0004"]),
        (
            "n = input.int(1)\nvar v = (ta.obv + 1)[n]\nplot(v)",
            &["W0004"],
        ),
        (
            "n = input.int(1)\nvar v = ta.obv()[n]\nplot(v)",
            &["W0004", "W0004"],
        ),
        (
            "plot(close > open and ta.ema(close, 3) > 1 ? 1 : 0)",
            &["W0008"],
        ),
        (
            "float s = 0\nfor i = 0 to 1\n    s += ta.obv()\nplot(s)",
            &["E0222"],
        ),
        (
            "float s = 0\nfor i = 0 to 1\n    s += ta.tr(false)\nplot(s)",
            &["E0222"],
        ),
        ("plot(close > open ? ta.obv(close) : na)", &["E0204"]),
        ("plot(close > open ? ta.obv : na)", &[]),
        (
            "if close > open\n    max_bars_back(ta.obv, 100)\nplot(close)",
            &[],
        ),
    ] {
        let compiled = compile(&script(body), CompileOptions::default());
        let found: Vec<_> = (compiled.diagnostics.iter())
            .filter_map(|diagnostic| diagnostic.code.as_deref())
            .filter(|code| *code != "W0009")
            .collect();
        assert_eq!(found, codes, "{body}");
    }
}

/// Another symbol is refused with the message that an unconditional read gets.
#[test]
fn a_variable_of_another_symbol_stays_refused() {
    for name in NAMES {
        for read in ["X", "close > open ? X : na"] {
            let body = format!("plot(request.security(\"A:B\", \"720\", {read}))");
            let body = body.replace('X', name);
            let compiled = compile(&script(&body), CompileOptions::default());
            assert!(!compiled.success, "{body}");
            assert_eq!(
                compiled.diagnostics[0].code.as_deref(),
                Some("E0244"),
                "{body}"
            );
        }
    }
}

/// Hours of a market whose trading day the bars do not tell.
fn unsettled() -> MarketData {
    let close: Vec<f64> = (0..12).map(|bar| 10.0 + f64::from(bar)).collect();
    let mut data = MarketData {
        open: close.iter().map(|close| close - 0.5).collect(),
        high: close.iter().map(|close| close + 1.0).collect(),
        low: close.iter().map(|close| close - 1.0).collect(),
        close,
        volume: vec![1.0; 12],
        time: (0..12).map(|bar| 1_704_225_600_000 + bar * HOUR).collect(),
        timeframe: "60".into(),
        ..MarketData::default()
    };
    data.syminfo.timezone = "America/New_York".into();
    data.syminfo.session_hours = "1700-1600:23456".into();
    data
}

/// `ta.vwap` needs the day of each bar on every bar. A branch that an input turns off
/// does not ask for it, unless a condition that changes from bar to bar, a loop, or a
/// `once` is around the read as well.
#[test]
fn ta_vwap_in_skipped_code_needs_a_settled_day() {
    let show = "show = input.bool(false)\nfloat v = na\n";
    for (body, stops) in [
        ("if show\n    v := ta.vwap", false),
        ("v := show ? ta.vwap : na", false),
        ("v := show and close > ta.vwap ? 1 : 0", false),
        ("if close > open\n    v := ta.vwap", true),
        ("if close < 0\n    v := ta.vwap", true),
        ("if show\n    if close > open\n        v := ta.vwap", true),
        (
            "v := show and close > open and close > ta.vwap ? 1 : 0",
            true,
        ),
        (
            "v := show and (close > open and close > ta.vwap) ? 1 : 0",
            true,
        ),
        ("if show\n    for i = 0 to 1\n        v := ta.vwap", true),
        (
            "while show and close > ta.vwap\n    v := 1\n    break",
            true,
        ),
        ("for i = 0 to show ? int(ta.vwap) : 0\n    v := i", true),
        ("once show\n    v := ta.vwap", true),
        ("once show and close > ta.vwap\n    v := 1", true),
        // Only the request reads it, and its bars are days.
        (
            "v := request.security(syminfo.tickerid, \"1D\", close > open ? ta.vwap : na)",
            false,
        ),
        (
            "v := request.security(syminfo.tickerid, \"1D\", ta.vwap)",
            false,
        ),
    ] {
        let source = script(&format!("{show}{body}\nplot(v)"));
        let run = run_with(&source, &[], &unsettled(), &RunOptions::default());
        assert!(run.diagnostics.iter().all(|d| !d.is_error()), "{source}");
        let day = "`time(\"1D\")`: PineWASM does not group these bars into 1D buckets";
        let stopped = (run.runtime_errors.iter()).any(|error| error.message.contains(day));
        assert_eq!(stopped, stops, "{source}\n{:?}", run.runtime_errors);
    }
}

/// What runs on every bar, or only for a chosen input, calculates the variable where it
/// stands, as before. Everything else shares one calculation.
#[test]
fn only_code_that_can_miss_bars_shares_a_calculation() {
    let program = |body: &str| {
        let compiled = compile(&script(body), CompileOptions::default());
        compiled.program.expect("compile")
    };
    for (body, count) in [
        ("plot(ta.obv)\nplot(ta.obv)", 2),
        ("f() => ta.obv\nplot(f())\nvar x = ta.obv\nplot(x)", 2),
        ("show = input.bool(true)\nplot(show ? ta.obv : na)\nplot(show and ta.obv > 3 ? 1 : 0)", 2),
        ("plot(close > open ? ta.obv : na)\nplot(close < open ? ta.obv[1] : na)", 1),
        ("plot(ta.obv)\nplot(close > open ? ta.obv : na)\nif close > open\n    alert(str.tostring(ta.obv))", 2),
        ("plot(close > open ? ta.obv : na)\nplot(close > open ? ta.nvi : na)", 2),
    ] {
        assert_eq!(program(body).ta_states.len(), count, "{body}");
    }
    let compiled = |body: &str| serde_json::to_string(&program(body).functions).expect("serialize");
    // A request that is the only reader leaves nothing for the chart to do.
    let request = |read: &str| format!("plot(request.security(syminfo.tickerid, \"1W\", {read}))");
    for name in ["ta.obv", "ta.vwap"] {
        let alone = compiled(&request(&format!("close > open ? {name} : na")));
        assert!(!alone.contains("CallTa"), "{alone}");
        let both = format!("{}\nplot(close > open ? {name} : na)", request(name));
        assert!(compiled(&both).contains("CallTa"), "{both}");
    }
}

#[test]
fn a_saved_program_gives_the_same_values() {
    let source = script(
        "on = input.bool(true)\nplot(bar_index % 2 == 0 ? ta.obv : na)\nplot(bar_index % 2 == 0 and close > ta.vwap[1] ? 1 : 0)\nplot(on ? ta.nvi : na)\nplot(request.security(syminfo.tickerid, \"720\", bar_index % 2 == 0 ? ta.vwap : na))",
    );
    let compiled = compile(&source, CompileOptions::default());
    let program = compiled.program.expect("compile");
    let input = program.inputs[0].id;
    let restored = serde_json::from_str(&serde_json::to_string(&program).unwrap()).unwrap();
    let mut off = RunOptions::default();
    off.inputs.insert(input, InputValue::Bool(false));
    for options in [RunOptions::default(), off] {
        let expected = numbers(&run_with(&source, &[], &market(), &options), &source);
        for program in [&program, &restored] {
            let prepared = PreparedProgram::new(program.clone()).expect("admit");
            let run = prepared.run_profiled(&market(), &options, None);
            assert_eq!(numbers(&run, &source), expected);
        }
    }
}
