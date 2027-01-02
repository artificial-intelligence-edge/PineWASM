//! The `currency` argument of `request.dividends`, `request.earnings` and
//! `request.financial`.
use super::{compile, data_from_close, floats, run, security_error_codes, tick};
use crate::{
    IncrementalSession, MarketData, RealtimeSim, RunOptions, RunOutcome, RuntimeErrorKind,
};
use pinewasm_csil::{validate, CsilInstr, CsilProgram, DYNAMIC_REQUEST_ABI_VERSION};
use pinewasm_hir::{CurrencyOperand, InputValue, RequestFunc};

const HEAD: &str = "//@version=6\nindicator('Currency')\n";
const BARS: usize = 6;
/// The same text on every bar, which the compiler does not know.
const LATE: &str = "late(string s) => bar_index < 0 ? 'X' : s\n";

fn script(body: &str) -> CsilProgram {
    compile(&format!("{HEAD}{body}\n"))
}

/// Six bars of a chart of `NASDAQ:AAPL` in dollars, and a series for each name:
/// `base * 10 + bar`.
fn market(series: &[(&str, f64)]) -> MarketData {
    let mut data = data_from_close(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
    data.syminfo.tickerid = "NASDAQ:AAPL".into();
    data.syminfo.prefix = "NASDAQ".into();
    data.syminfo.ticker = "AAPL".into();
    data.syminfo.currency = "USD".into();
    for (name, base) in series {
        data.request_data.insert((*name).into(), ramp(*base));
    }
    data
}

fn ramp(base: f64) -> Vec<f64> {
    (0..BARS).map(|bar| base * 10.0 + bar as f64).collect()
}

fn values(base: f64) -> Vec<Option<f64>> {
    ramp(base).into_iter().map(Some).collect()
}

fn executed(body: &str, data: &MarketData) -> RunOutcome {
    let outcome = run(&script(body), data, &RunOptions::default());
    assert!(outcome.errors.is_empty(), "{body}: {:?}", outcome.errors);
    outcome
}

fn plotted(body: &str, data: &MarketData) -> Vec<Option<f64>> {
    floats(&executed(body, data).plots[0].values)
}

fn names(outcome: &RunOutcome) -> Vec<(&str, bool)> {
    let data = outcome.requested_data.iter();
    data.map(|data| (data.name.as_str(), data.supplied))
        .collect()
}

fn is_dynamic(program: &CsilProgram) -> bool {
    let mut code = program.functions.iter().flat_map(|f| &f.code);
    code.any(|instr| matches!(instr, CsilInstr::ReadDynamicRequest { .. }))
}

fn selectors(program: &CsilProgram) -> Vec<&str> {
    let code = program.functions.iter().flat_map(|f| &f.code);
    code.filter_map(|instr| match instr {
        CsilInstr::ReadRequest { selector, .. } => Some(selector.as_str()),
        _ => None,
    })
    .collect()
}

/// The run stops at `bar`, and the message has all `parts`.
fn stops(outcome: &RunOutcome, bar: u32, parts: &[&str]) {
    let error = outcome.errors.first().expect("an error");
    assert_eq!(error.kind, RuntimeErrorKind::Unsupported, "{error:?}");
    assert_eq!(error.bar_index, Some(bar), "{error:?}");
    for part in parts {
        assert!(error.message.contains(part), "{part}: {error:?}");
    }
}

#[test]
fn a_currency_reads_its_own_series() {
    for (call, plain) in [
        (
            "financial('X:Y', 'REV', 'FQ', barmerge.gaps_off, false, CUR)",
            "financial/X:Y/REV/FQ",
        ),
        (
            "financial('X:Y', 'REV', 'FQ', currency = CUR)",
            "financial/X:Y/REV/FQ",
        ),
        (
            "financial(syminfo.tickerid, 'REV', 'FQ', currency = CUR)",
            "financial/NASDAQ:AAPL/REV/FQ",
        ),
        (
            "financial(syminfo.ticker, 'REV', 'FQ', currency = CUR)",
            "financial/AAPL/REV/FQ",
        ),
        (
            "dividends('X:Y', dividends.net, barmerge.gaps_off, barmerge.lookahead_off, false, CUR)",
            "dividends/X:Y/dividends.net",
        ),
        (
            "dividends(currency = CUR, ticker = 'X:Y')",
            "dividends/X:Y/dividends.gross",
        ),
        (
            "earnings(syminfo.tickerid, currency = CUR)",
            "earnings/NASDAQ:AAPL/earnings.actual",
        ),
        (
            "earnings('X:Y', earnings.estimate, currency = CUR)",
            "earnings/X:Y/earnings.estimate",
        ),
    ] {
        let eur = format!("currency/EUR/{plain}");
        let data = market(&[(plain, 1.0), (&eur, 2.0)]);
        for currency in ["currency.EUR", "'EUR'", "input.string('EUR')", "late('EUR')"] {
            let body = format!("{LATE}plot(request.{})", call.replace("CUR", currency));
            let outcome = executed(&body, &data);
            assert_eq!(floats(&outcome.plots[0].values), values(2.0), "{body}");
            assert_eq!(names(&outcome), [(&*eur, true)], "{body}");
        }
        // The control: without a currency, the plain series.
        let body = format!("plot(request.{})", call.replace("CUR", "currency.NONE"));
        assert_eq!(plotted(&body, &data), values(1.0), "{body}");
    }
}

#[test]
fn a_missing_currency_is_na_and_never_another_series() {
    let data = market(&[
        ("financial/NASDAQ:AAPL/REV/FQ", 1.0),
        ("currency/JPY/financial/NASDAQ:AAPL/REV/FQ", 3.0),
        ("currency_rate/USD/EUR", 4.0),
    ]);
    for currency in ["currency.EUR", "input.string('EUR')", "late('EUR')"] {
        let body = format!(
            "{LATE}plot(request.financial(syminfo.tickerid, 'REV', 'FQ', currency = {currency}))"
        );
        let outcome = executed(&body, &data);
        assert_eq!(floats(&outcome.plots[0].values), [None; BARS], "{body}");
        assert_eq!(
            names(&outcome),
            [("currency/EUR/financial/NASDAQ:AAPL/REV/FQ", false)],
            "{body}"
        );
    }
}

#[test]
fn no_currency_and_the_charts_own_keep_the_program() {
    for (symbol, currencies) in [
        ("'X:Y'", &["currency.NONE", "'NONE'", "none"][..]),
        (
            "syminfo.tickerid",
            &["currency.NONE", "syminfo.currency", "own"],
        ),
        ("syminfo.ticker", &["syminfo.currency", "own"]),
    ] {
        for currency in currencies {
            let source = |argument: &str| {
                format!("none = currency.NONE\nown = syminfo.currency\nplot(request.financial({symbol}, 'REV', 'FQ'{argument}))")
            };
            let with = script(&source(&format!(", currency = {currency}")));
            let without = script(&source(""));
            assert_eq!(with.functions[0].code, without.functions[0].code);
            assert_eq!(with.header, without.header, "{symbol} {currency}");
            assert_eq!(with.header.runtime_abi_version, 0, "{symbol} {currency}");
        }
    }
    // Also with an identifier that changes, and through a parameter.
    let source = |argument: &str| {
        format!("x = close > 2 ? 'A' : 'B'\nplot(request.financial(syminfo.tickerid, x, 'FQ'{argument}))")
    };
    for currency in ["currency.NONE", "syminfo.currency"] {
        assert_eq!(
            script(&source(&format!(", currency = {currency}"))).functions[0].code,
            script(&source("")).functions[0].code
        );
    }
    let program = script(
        "f(c) => request.financial(syminfo.tickerid, 'REV', 'FQ', currency = c)\nplot(f(syminfo.currency))",
    );
    assert_eq!(selectors(&program), ["financial_chart_tickerid/REV/FQ"]);
}

#[test]
fn a_computed_none_reads_the_plain_series() {
    let data = market(&[
        ("financial/X:Y/REV/FQ", 1.0),
        ("currency/NONE/financial/X:Y/REV/FQ", 2.0),
        ("currency/USD/financial/X:Y/REV/FQ", 3.0),
    ]);
    for currency in ["late('NONE')", "late(none)", "input.string('NONE')"] {
        let body = format!(
            "{LATE}none = currency.NONE\nplot(request.financial('X:Y', 'REV', 'FQ', currency = {currency}))"
        );
        assert!(is_dynamic(&script(&body)), "{body}");
        assert_eq!(plotted(&body, &data), values(1.0), "{body}");
    }
}

#[test]
fn the_charts_currency_on_the_charts_symbol_reads_the_plain_series() {
    for symbol in ["NASDAQ:AAPL", "AAPL", ""] {
        let plain = format!("financial/{symbol}/REV/FQ");
        let data = market(&[(&plain, 1.0)]);
        for symbol in [format!("'{symbol}'"), format!("late('{symbol}')")] {
            for currency in [
                "currency.USD",
                "'USD'",
                "syminfo.currency",
                "input.string('USD')",
                "late('USD')",
            ] {
                let body = format!(
                    "{LATE}plot(request.financial({symbol}, 'REV', 'FQ', currency = {currency}))"
                );
                let outcome = executed(&body, &data);
                assert_eq!(floats(&outcome.plots[0].values), values(1.0), "{body}");
                assert!(
                    names(&outcome).iter().all(|name| *name == (&*plain, true)),
                    "{body}"
                );
            }
        }
    }
    let data = market(&[("dividends/NASDAQ:AAPL/dividends.gross", 1.0)]);
    let body = "plot(request.dividends(syminfo.tickerid, currency = currency.USD))";
    let outcome = executed(body, &data);
    assert_eq!(floats(&outcome.plots[0].values), values(1.0));
    assert!(names(&outcome).is_empty());
}

#[test]
fn the_charts_currency_on_another_symbol_is_qualified() {
    let data = market(&[
        ("financial/X:Y/REV/FQ", 1.0),
        ("currency/USD/financial/X:Y/REV/FQ", 2.0),
    ]);
    for symbol in ["'X:Y'", "late('X:Y')"] {
        for currency in [
            "currency.USD",
            "syminfo.currency",
            "input.string('USD')",
            "late('USD')",
        ] {
            let body = format!(
                "{LATE}plot(request.financial({symbol}, 'REV', 'FQ', currency = {currency}))"
            );
            let outcome = executed(&body, &data);
            assert_eq!(floats(&outcome.plots[0].values), values(2.0), "{body}");
            assert_eq!(
                names(&outcome),
                [("currency/USD/financial/X:Y/REV/FQ", true)]
            );
        }
        // Without a currency, the app answers in the symbol's own.
        let body = format!("{LATE}plot(request.financial({symbol}, 'REV', 'FQ'))");
        assert_eq!(plotted(&body, &data), values(1.0));
    }
}

#[test]
fn one_program_follows_each_run() {
    let mut data = market(&[
        ("financial/NASDAQ:AAPL/REV/FQ", 1.0),
        ("currency/EUR/financial/NASDAQ:AAPL/REV/FQ", 2.0),
        ("currency/USD/financial/NASDAQ:AAPL/REV/FQ", 3.0),
        ("currency/EUR/financial/X:Y/REV/FQ", 4.0),
        ("financial/X:Y/REV/FQ", 5.0),
    ]);
    let own = script(
        "plot(request.financial(syminfo.tickerid, 'REV', 'FQ', currency = currency.EUR))\n\
         plot(request.financial('NASDAQ:AAPL', 'REV', 'FQ', currency = syminfo.currency))",
    );
    assert_eq!(
        selectors(&own),
        [
            "currency/EUR/financial_chart_tickerid/REV/FQ",
            "currency_chart/financial/NASDAQ:AAPL/REV/FQ"
        ]
    );
    assert!(!is_dynamic(&own));
    let mut at = |ticker: &str, currency: &str| {
        data.syminfo.tickerid = ticker.into();
        (data.syminfo.prefix, data.syminfo.ticker) = {
            let (prefix, name) = ticker.split_once(':').unwrap();
            (prefix.into(), name.into())
        };
        data.syminfo.currency = currency.into();
        let outcome = run(&own, &data, &RunOptions::default());
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        [0, 1].map(|plot| floats(&outcome.plots[plot].values))
    };
    assert_eq!(at("NASDAQ:AAPL", "USD"), [values(2.0), values(1.0)]);
    assert_eq!(at("NASDAQ:AAPL", "EUR"), [values(1.0), values(1.0)]);
    assert_eq!(at("X:Y", "USD"), [values(4.0), values(3.0)]);
    assert_eq!(at("X:Y", "EUR"), [values(5.0), values(2.0)]);
}

#[test]
fn fixed_and_changing_forms_give_the_same_name() {
    // The chart's ticker id, the requested symbol, the metric, the currency, and
    // the name. The chart is in dollars.
    for (chart, symbol, metric, currency, name) in [
        ("M:A", "M:A", "REV", "USD", "financial/M:A/REV/FQ"),
        (
            "M:A",
            "M:A",
            "REV",
            "EUR",
            "currency/EUR/financial/M:A/REV/FQ",
        ),
        (
            "M:A",
            "M:B",
            "REV",
            "USD",
            "currency/USD/financial/M:B/REV/FQ",
        ),
        ("M:A", "M:B", "REV", "NONE", "financial/M:B/REV/FQ"),
        // Slashes in the metric or in the symbol.
        ("M:A", "M:A", "P/E", "USD", "financial/M:A/P/E/FQ"),
        (
            "M:A",
            "M:A",
            "P/E",
            "EUR",
            "currency/EUR/financial/M:A/P/E/FQ",
        ),
        (
            "A",
            "A/B",
            "REV",
            "USD",
            "currency/USD/financial/A/B/REV/FQ",
        ),
        ("A/B", "A/B", "REV", "USD", "financial/A/B/REV/FQ"),
        (
            "A/B",
            "A",
            "B/REV",
            "USD",
            "currency/USD/financial/A/B/REV/FQ",
        ),
    ] {
        let mut data = market(&[(name, 1.0)]);
        data.syminfo.tickerid = chart.into();
        data.syminfo.prefix = "M".into();
        data.syminfo.ticker = chart.trim_start_matches("M:").into();
        for (symbol, metric, currency) in [
            (
                format!("'{symbol}'"),
                format!("'{metric}'"),
                format!("'{currency}'"),
            ),
            (
                format!("late('{symbol}')"),
                format!("'{metric}'"),
                format!("'{currency}'"),
            ),
            (
                format!("'{symbol}'"),
                format!("late('{metric}')"),
                format!("'{currency}'"),
            ),
            (
                format!("'{symbol}'"),
                format!("'{metric}'"),
                format!("late('{currency}')"),
            ),
            (
                format!("late('{symbol}')"),
                format!("late('{metric}')"),
                format!("late('{currency}')"),
            ),
        ] {
            let body = format!(
                "{LATE}plot(request.financial({symbol}, {metric}, 'FQ', currency = {currency}))"
            );
            assert_eq!(plotted(&body, &data), values(1.0), "chart {chart}: {body}");
        }
        if chart == symbol {
            for (symbol, currency) in [
                ("syminfo.tickerid", format!("'{currency}'")),
                ("syminfo.tickerid", format!("late('{currency}')")),
                (
                    "syminfo.tickerid",
                    if currency == "USD" {
                        "syminfo.currency".into()
                    } else {
                        format!("'{currency}'")
                    },
                ),
            ] {
                let body = format!(
                    "{LATE}plot(request.financial({symbol}, '{metric}', 'FQ', currency = {currency}))"
                );
                assert_eq!(plotted(&body, &data), values(1.0), "chart {chart}: {body}");
            }
        }
    }
}

/// The codes of the public reference, by hand.
const CODES: [&str; 56] = [
    "AED", "ARS", "AUD", "BDT", "BHD", "BRL", "BTC", "CAD", "CHF", "CLP", "CNY", "COP", "CZK",
    "DKK", "EGP", "ETH", "EUR", "GBP", "HKD", "HUF", "IDR", "ILS", "INR", "ISK", "JPY", "KES",
    "KRW", "KWD", "LKR", "MAD", "MXN", "MYR", "NGN", "NOK", "NONE", "NZD", "PEN", "PHP", "PKR",
    "PLN", "QAR", "RON", "RSD", "RUB", "SAR", "SEK", "SGD", "THB", "TND", "TRY", "TWD", "USD",
    "USDT", "VES", "VND", "ZAR",
];

#[test]
fn each_code_is_accepted_and_nothing_else() {
    use std::fmt::Write;
    let mut body = String::new();
    for code in CODES {
        for value in [format!("currency.{code}"), format!("'{code}'")] {
            writeln!(
                body,
                "_ = request.financial('X:Y', 'REV', 'FQ', currency = {value})"
            )
            .unwrap();
        }
    }
    body.push_str("plot(close)");
    let program = script(&body);
    let expected: Vec<_> = CODES
        .iter()
        .flat_map(|code| {
            let plain = "financial/X:Y/REV/FQ";
            let name = match *code {
                "NONE" => plain.to_owned(),
                code => format!("currency/{code}/{plain}"),
            };
            [name.clone(), name]
        })
        .collect();
    assert_eq!(selectors(&program), expected);
    // The same codes when the run gives them.
    let list = CODES.map(|code| format!("'{code}'")).join(", ");
    let body = format!(
        "for code in array.from({list})\n    request.financial('X:Y', 'REV', 'FQ', currency = code)\nplot(close)"
    );
    let outcome = executed(&body, &market(&[]));
    assert_eq!(outcome.requested_data.len(), CODES.len());

    for bad in [
        "usd", "", "EURO", "EUR ", " EUR", "EUR/USD", "nonsense", "EU1", "dop",
    ] {
        for call in [
            "financial('X:Y', 'REV', 'FQ', currency = c)",
            "financial('X:Y', 'REV', 'FQ', barmerge.gaps_off, true, c)",
            "dividends(syminfo.tickerid, currency = c)",
            "earnings(close > 2 ? 'A' : 'B', currency = c)",
        ] {
            let source = format!("{HEAD}c = '{bad}'\nplot(request.{call})\n");
            assert_eq!(security_error_codes(&source), ["E0219"], "{source}");
            let source = format!(
                "{HEAD}plot(request.{})\n",
                call.replace("= c)", &format!("= '{bad}')"))
                    .replace(" c)", &format!(" '{bad}')"))
            );
            assert_eq!(security_error_codes(&source), ["E0219"], "{source}");
        }
        for value in [format!("late('{bad}')"), format!("input.string('{bad}')")] {
            let body =
                format!("{LATE}plot(request.financial('X:Y', 'REV', 'FQ', currency = {value}))");
            let outcome = run(&script(&body), &market(&[]), &RunOptions::default());
            stops(&outcome, 0, &["request.financial", "`currency`"]);
        }
    }
}

#[test]
fn a_computed_currency_that_is_no_code_stops_the_run() {
    let data = market(&[("currency/EUR/financial/X:Y/REV/FQ", 1.0)]);
    for (bad, shown) in [
        ("'nonsense'", "\"nonsense\""),
        ("na", "is na"),
        ("'eur'", "\"eur\""),
    ] {
        for symbol in ["'X:Y'", "bar_index == 3 ? na : 'X:Y'"] {
            for ignore in ["", ", ignore_invalid_symbol = true"] {
                let body = format!(
                    "c = bar_index == 3 ? {bad} : 'EUR'\nplot(request.financial({symbol}, 'REV', 'FQ'{ignore}, currency = c))"
                );
                let outcome = run(&script(&body), &data, &RunOptions::default());
                stops(&outcome, 3, &["request.financial", "`currency`", shown]);
                assert_eq!(
                    floats(&outcome.plots[0].values)[..3],
                    values(1.0)[..3],
                    "{body}"
                );
            }
        }
    }
    // An input: its default and its override.
    let program = script(
        "c = input.string('EUR')\nplot(request.financial('X:Y', 'REV', 'FQ', currency = c))",
    );
    let with = |text: &str| {
        let mut options = RunOptions::default();
        options.inputs.insert(0, InputValue::String(text.into()));
        run(&program, &data, &options)
    };
    assert_eq!(floats(&with("EUR").plots[0].values), values(1.0));
    assert_eq!(
        names(&with("JPY")),
        [("currency/JPY/financial/X:Y/REV/FQ", false)]
    );
    stops(&with("EURO"), 0, &["\"EURO\""]);
    // A long text does not fill the message.
    let body =
        "c = str.repeat('z', 5000 + bar_index)\nplot(request.dividends('X:Y', currency = c))";
    let outcome = run(&script(body), &data, &RunOptions::default());
    stops(&outcome, 0, &["request.dividends", "zzz..."]);
    assert!(outcome.errors[0].message.len() < 300);
    // A call that does not run checks nothing.
    let body = "c = str.tostring(close)\nv = 1.0\nif close < 0\n    v := request.earnings('X:Y', currency = c)\nplot(v)";
    assert_eq!(plotted(body, &data)[5], Some(1.0));
}

/// A code of three capital letters needs no constant of `currency.*`.
#[test]
fn a_code_outside_the_constants_reads_its_own_series() {
    let name = "currency/DOP/financial/X:Y/REV/FQ";
    for currency in ["'DOP'", "input.string('DOP')", "late('DOP')"] {
        let body =
            format!("{LATE}plot(request.financial('X:Y', 'REV', 'FQ', currency = {currency}))");
        let plain = ("financial/X:Y/REV/FQ", 2.0);
        for (series, expected) in [
            (vec![plain, (name, 1.0)], values(1.0)),
            (vec![plain], vec![None; BARS]),
        ] {
            let outcome = executed(&body, &market(&series));
            assert_eq!(floats(&outcome.plots[0].values), expected, "{currency}");
            assert_eq!(names(&outcome), [(name, series.len() == 2)], "{currency}");
        }
    }
    for call in ["dividends", "earnings"] {
        let program = script(&format!("plot(request.{call}('X:Y', currency = 'DOP'))"));
        let selectors = selectors(&program);
        assert!(selectors[0].starts_with("currency/DOP/"), "{selectors:?}");
    }
}

#[test]
fn an_unlisted_currency_of_the_chart_is_accepted() {
    let mut data = market(&[
        ("financial/NASDAQ:AAPL/REV/FQ", 1.0),
        ("currency/GBX/financial/X:Y/REV/FQ", 2.0),
    ]);
    let plot = |symbol: &str, currency: &str| {
        script(&format!(
            "{LATE}plot(request.financial({symbol}, 'REV', 'FQ', currency = {currency}))"
        ))
    };
    let own = ["'NASDAQ:AAPL'", "syminfo.tickerid", "late('NASDAQ:AAPL')"];
    let changing = "late(syminfo.currency)";
    for chart in ["GBX", "A/B", ""] {
        data.syminfo.currency = chart.into();
        for symbol in own {
            for currency in ["syminfo.currency", changing] {
                let outcome = run(&plot(symbol, currency), &data, &RunOptions::default());
                assert!(
                    outcome.errors.is_empty(),
                    "{chart} {symbol}: {:?}",
                    outcome.errors
                );
                assert_eq!(floats(&outcome.plots[0].values), values(1.0));
            }
        }
        for symbol in ["'X:Y'", "late('X:Y')"] {
            for currency in ["syminfo.currency", changing] {
                let outcome = run(&plot(symbol, currency), &data, &RunOptions::default());
                match chart {
                    "GBX" => assert_eq!(floats(&outcome.plots[0].values), values(2.0)),
                    "" => stops(&outcome, 0, &["`currency`", "`syminfo.currency`"]),
                    _ => stops(&outcome, 0, &["`currency`", "\"A/B\""]),
                }
            }
        }
    }
    // The text of the chart's currency: an input can hold any, but the compiler does
    // not know the chart that an unusual constant would be right for.
    for chart in ["GBX", "GBp"] {
        data.syminfo.currency = chart.into();
        let program = plot("syminfo.tickerid", &format!("input.string('{chart}')"));
        let outcome = run(&program, &data, &RunOptions::default());
        assert_eq!(floats(&outcome.plots[0].values), values(1.0));
    }
    let source =
        format!("{HEAD}plot(request.financial(syminfo.tickerid, 'REV', 'FQ', currency = 'GBp'))\n");
    assert_eq!(security_error_codes(&source), ["E0219"]);
    data.syminfo.currency = "GBX".into();
    let outcome = run(
        &plot("syminfo.tickerid", "'GBX'"),
        &data,
        &RunOptions::default(),
    );
    assert_eq!(floats(&outcome.plots[0].values), values(1.0));
    data.syminfo.currency = String::new();
    // The omitted argument names no currency, so it needs none from the chart.
    let program = script("plot(request.financial('NASDAQ:AAPL', 'REV', 'FQ'))");
    let outcome = run(&program, &data, &RunOptions::default());
    assert_eq!(floats(&outcome.plots[0].values), values(1.0));
    // With a missing symbol that is ignored, the chart's empty currency is no error.
    let body = "plot(request.financial(bar_index < 0 ? '' : na, 'REV', 'FQ', ignore_invalid_symbol = true, currency = syminfo.currency))";
    assert_eq!(plotted(body, &data), [None; BARS]);
}

#[test]
fn types_and_static_rules() {
    let codes = |head: &str, currency: &str| {
        security_error_codes(&format!(
            "//@version=6\nindicator('T'{head})\ns = close > 2 ? 'EUR' : 'USD'\nplot(request.financial('X:Y', 'REV', 'FQ', currency = {currency}))\n"
        ))
    };
    for value in ["5", "close", "true", "color.red"] {
        assert_eq!(codes("", value), ["E0205"], "{value}");
    }
    assert_eq!(codes("", "na"), ["E0242"]);
    let fixed = ", dynamic_requests = false";
    assert_eq!(codes(fixed, "s"), ["E0242"]);
    let program = compile(
        "//@version=6\nindicator('T', dynamic_requests = false)\nc = input.string('EUR')\nplot(request.financial('X:Y', 'REV', 'FQ', currency = c))\n",
    );
    let mut options = RunOptions::default();
    options.inputs.insert(0, InputValue::String("JPY".into()));
    let data = market(&[("currency/JPY/financial/X:Y/REV/FQ", 3.0)]);
    let outcome = run(&program, &data, &options);
    assert_eq!(floats(&outcome.plots[0].values), values(3.0));
}

#[test]
fn arguments_run_once_in_the_order_of_the_parameters() {
    let data = market(&[("currency/EUR/financial/A/B/C", 1.0)]);
    let list =
        "a = array.from('A', 'B', 'C', 'EUR', 'x')\ntake() =>\n    v = array.shift(a)\n    v\n";
    for call in [
        "request.financial(array.shift(a), array.shift(a), array.shift(a), currency = array.shift(a))",
        "request.financial(take(), take(), take(), currency = take())",
        "request.financial(currency = take(), period = take(), financial_id = take(), symbol = take())",
        "request.financial(take(), array.shift(a), take(), barmerge.gaps_off, false, take())",
        "request.financial(array.shift(a), take(), array.shift(a), ignore_invalid_symbol = input.bool(true), currency = array.shift(a))",
    ] {
        let outcome = executed(&format!("{list}plot({call})\nplot(array.size(a))"), &data);
        assert_eq!(floats(&outcome.plots[0].values)[0], Some(10.0), "{call}");
        assert_eq!(floats(&outcome.plots[1].values)[0], Some(1.0), "{call}");
        assert_eq!(names(&outcome), [("currency/EUR/financial/A/B/C", true)]);
    }
}

#[test]
fn ignore_invalid_symbol_is_kept_when_only_the_currency_changes() {
    let data = market(&[("currency/EUR/financial/A/B/C", 1.0)]);
    for currency in ["late('EUR')", "currency.EUR", "input.string('EUR')"] {
        let body = |ignore: &str| {
            format!("{LATE}string s = bar_index == 2 ? na : 'A'\nplot(request.financial(s, 'B', 'C'{ignore}, currency = {currency}))")
        };
        let outcome = executed(&body(", ignore_invalid_symbol = true"), &data);
        let mut expected = values(1.0);
        expected[2] = None;
        assert_eq!(floats(&outcome.plots[0].values), expected);
        for ignore in ["", ", ignore_invalid_symbol = false"] {
            let outcome = run(&script(&body(ignore)), &data, &RunOptions::default());
            stops(&outcome, 2, &["`symbol` is na"]);
        }
        // The flag has no effect on a symbol that is there.
        let body = format!("{LATE}plot(request.financial('A', 'B', 'C', ignore_invalid_symbol = true, currency = {currency}))");
        assert_eq!(plotted(&body, &data), values(1.0));
    }
}

#[test]
fn loops_functions_and_history_read_the_currency_of_each_call() {
    let data = market(&[
        ("financial/NASDAQ:AAPL/REV/FQ", 1.0),
        ("currency/EUR/financial/NASDAQ:AAPL/REV/FQ", 2.0),
        ("currency/JPY/financial/NASDAQ:AAPL/REV/FQ", 3.0),
    ]);
    let call = "request.financial(syminfo.tickerid, 'REV', 'FQ', currency = c)";
    for (body, expected) in [
        (
            format!("t = 0.0\nfor c in array.from('EUR', 'JPY', 'USD')\n    t := t * 100 + {call}\nplot(t)"),
            203_010.0,
        ),
        // A loop that changes the currency below the call.
        (
            format!("c = 'EUR'\nt = 0.0\nfor i = 0 to 1\n    t := t * 100 + {call}\n    c := 'JPY'\nplot(t)"),
            2030.0,
        ),
        (
            format!("c = syminfo.currency\nt = 0.0\nfor i = 0 to 1\n    t := t * 100 + {call}\n    c := 'JPY'\nplot(t)"),
            1030.0,
        ),
        (
            format!("c = syminfo.currency\nif close > 0\n    c := 'EUR'\nplot({call})"),
            20.0,
        ),
        (
            format!("f(string c) => {call}\nplot(f('EUR') * 100 + f(syminfo.currency))"),
            2010.0,
        ),
        (
            format!("f(string c) =>\n    [{call}, c]\n[v, n] = f(close > 0 ? 'JPY' : 'EUR')\nplot(v)"),
            30.0,
        ),
        (
            format!("c = switch\n    close > 0 => 'JPY'\n    => 'EUR'\nplot({call})"),
            30.0,
        ),
    ] {
        assert_eq!(plotted(&body, &data)[0], Some(expected), "{body}");
    }
    // A persistent currency has the value of the bar.
    for start in ["syminfo.currency", "'USD'"] {
        let body = format!("var c = {start}\nplot({call})\nif bar_index == 2\n    c := 'EUR'");
        assert_eq!(
            plotted(&body, &data),
            [10.0, 11.0, 12.0, 23.0, 24.0, 25.0].map(Some)
        );
    }
    let turns = "c = bar_index % 2 == 0 ? 'EUR' : 'USD'\n";
    assert_eq!(
        plotted(&format!("{turns}plot({call}[1])"), &data)[..4],
        [None, Some(20.0), Some(11.0), Some(22.0)]
    );
    assert_eq!(
        plotted(&format!("c = currency.EUR\nv = {call}\nplot(v[2])"), &data)[..3],
        [None, None, Some(20.0)]
    );
}

#[test]
fn names_are_listed_once_and_in_order() {
    let body = "c = bar_index == 0 ? 'JPY' : 'EUR'\n\
                plot(request.financial('A', 'B', 'C', currency = currency.EUR))\n\
                plot(request.financial('A', 'B', 'C', currency = c))\n\
                plot(request.financial('A', 'B', 'C', currency = currency.EUR))\n\
                plot(request.financial('A', 'B', 'C'))";
    let mut data = market(&[("financial/A/B/C", 1.0)]);
    let outcome = executed(body, &data);
    let eur = "currency/EUR/financial/A/B/C";
    let jpy = "currency/JPY/financial/A/B/C";
    assert_eq!(names(&outcome), [(eur, false), (jpy, false)]);
    assert_eq!(
        serde_json::to_value(&outcome.requested_data).unwrap(),
        serde_json::json!([{"name": eur, "supplied": false}, {"name": jpy, "supplied": false}])
    );
    data.request_data.insert(eur.into(), ramp(2.0));
    let outcome = executed(body, &data);
    assert_eq!(names(&outcome), [(eur, true), (jpy, false)]);
    assert_eq!(floats(&outcome.plots[0].values), values(2.0));
    assert_eq!(floats(&outcome.plots[1].values)[..2], [None, Some(21.0)]);
    assert_eq!(floats(&outcome.plots[3].values), values(1.0));
}

/// The outcome of `body` with a live bar after five historical ones, which a session
/// gives too.
fn live(body: &str, data: &MarketData) -> RunOutcome {
    let ticks = vec![tick(5, 9.0, false), tick(5, 9.5, true)];
    let options = RunOptions {
        realtime: Some(RealtimeSim {
            ticks: ticks.clone(),
        }),
        ..RunOptions::default()
    };
    let program = script(body);
    let once = run(&program, data, &options);
    let mut session = IncrementalSession::new(&program, data, &options).unwrap();
    let advanced = session.advance(&ticks);
    assert_eq!(once.errors, advanced.errors, "{body}");
    assert_eq!(once.requested_data, advanced.requested_data, "{body}");
    if once.errors.is_empty() {
        let last = |outcome: &RunOutcome| floats(&outcome.plots[0].values)[5];
        assert_eq!(last(&once), last(&advanced), "{body}");
    }
    once
}

#[test]
fn a_live_bar_reads_supplied_data_and_stops_without_it() {
    let own = "financial/NASDAQ:AAPL/REV/FQ";
    let eur = "currency/EUR/financial/NASDAQ:AAPL/REV/FQ";
    let data = market(&[(own, 1.0), (eur, 2.0)]);
    let first_live = |currency: &str| {
        format!("{LATE}plot(barstate.isrealtime ? request.financial(syminfo.tickerid, 'REV', 'FQ', currency = {currency}) : 0)")
    };
    // With fixed identifiers, a series that the app supplied is there.
    for (currency, expected) in [
        ("currency.EUR", 25.0),
        ("input.string('EUR')", 25.0),
        ("late('EUR')", 25.0),
        ("currency.USD", 15.0),
        ("syminfo.currency", 15.0),
        ("input.string('USD')", 15.0),
        ("late('USD')", 15.0),
    ] {
        let outcome = live(&first_live(currency), &data);
        assert!(
            outcome.errors.is_empty(),
            "{currency}: {:?}",
            outcome.errors
        );
        assert_eq!(
            floats(&outcome.plots[0].values)[5],
            Some(expected),
            "{currency}"
        );
        assert!(outcome.requested_data.is_empty(), "{currency}");
    }
    // One that it did not supply can no longer be listed.
    for currency in ["currency.JPY", "input.string('JPY')", "late('JPY')"] {
        let outcome = live(&first_live(currency), &data);
        stops(
            &outcome,
            5,
            &["realtime", "`currency/JPY/financial/NASDAQ:AAPL/REV/FQ`"],
        );
        assert!(outcome.requested_data.is_empty());
        // History that asked for it told the app.
        for history in ["currency.JPY", "late('JPY')"] {
            let body = format!(
                "{}\nplot(request.financial(syminfo.tickerid, 'REV', 'FQ', currency = {history}))",
                first_live(currency)
            );
            let outcome = live(&body, &data);
            assert!(outcome.errors.is_empty(), "{body}: {:?}", outcome.errors);
            assert_eq!(floats(&outcome.plots[0].values)[5], None);
            assert_eq!(outcome.requested_data.len(), 1);
        }
    }
    // An identifier that changes keeps the rule for changing identifiers.
    let body = "plot(request.financial(barstate.isrealtime ? syminfo.tickerid : 'A', 'REV', 'FQ', currency = currency.EUR))";
    stops(&live(body, &data), 5, &[eur]);
    // A fixed plain name keeps its own.
    let outcome = live(
        "plot(barstate.isrealtime ? request.financial('A', 'B', 'C') : 0)",
        &data,
    );
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
}

/// A plain name with fixed identifiers is `na` when it is missing, as the same call
/// without a currency gives, however the compiler reads the call.
#[test]
fn a_live_bar_reads_a_missing_plain_series_as_na() {
    let first_live = |symbol: &str, currency: &str| {
        format!("{LATE}plot(barstate.isrealtime ? request.financial({symbol}, 'REV', 'FQ'{currency}) : 0)")
    };
    // The second symbol has a slash, so a constant currency is an operand too.
    for (ticker, slash) in [("AAPL", false), ("A/B", true)] {
        let mut data = market(&[]);
        data.syminfo.tickerid = format!("NASDAQ:{ticker}");
        data.syminfo.ticker = ticker.into();
        let written = format!("'NASDAQ:{ticker}'");
        assert_eq!(
            is_dynamic(&script(&first_live(&written, ", currency = 'USD'"))),
            slash
        );
        for symbol in [&written, "syminfo.tickerid"] {
            for currency in [
                "",
                ", currency = 'USD'",
                ", currency = syminfo.currency",
                ", currency = input.string('USD')",
                ", currency = late('USD')",
                ", currency = late('NONE')",
            ] {
                let body = first_live(symbol, currency);
                let outcome = live(&body, &data);
                assert!(outcome.errors.is_empty(), "{body}: {:?}", outcome.errors);
                assert_eq!(floats(&outcome.plots[0].values)[5], None, "{body}");
                assert!(outcome.requested_data.is_empty(), "{body}");
            }
            // The series in another currency is new to the app.
            for currency in [", currency = 'EUR'", ", currency = late('EUR')"] {
                let outcome = live(&first_live(symbol, currency), &data);
                let name = format!("`currency/EUR/financial/NASDAQ:{ticker}/REV/FQ`");
                stops(&outcome, 5, &["realtime", &name]);
            }
        }
    }
    // An identifier that is known only in the run keeps the rule for those.
    let body = first_live("late('NASDAQ:AAPL')", ", currency = 'USD'");
    let outcome = live(&body, &market(&[]));
    stops(&outcome, 5, &["`financial/NASDAQ:AAPL/REV/FQ`"]);
}

#[test]
fn the_length_and_the_number_of_names_are_limited() {
    let limit = pinewasm_hir::MAX_REQUEST_KEY_BYTES;
    let at = |bytes: usize, currency: &str| {
        let body = format!(
            "s = str.repeat('é', 32000) + str.repeat('x', {})\nplot(request.financial(s, 'B', 'C', currency = {currency}))",
            bytes - 64_000
        );
        run(&script(&body), &market(&[]), &RunOptions::default())
    };
    // `currency/EUR/` takes 13 bytes, `financial//B/C` 14.
    for (currency, room) in [("currency.EUR", limit - 27), ("currency.NONE", limit - 14)] {
        let outcome = at(room, currency);
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        assert_eq!(outcome.requested_data[0].name.len(), limit);
        stops(&at(room + 1, currency), 0, &["65536 bytes"]);
    }
    // A fixed name is not put together in the run. Only the memory limit counts it.
    let symbol = "é".repeat(limit / 2);
    let body = format!("plot(request.financial('{symbol}', 'B', 'C', currency = 'EUR'))");
    let outcome = executed(&body, &market(&[]));
    let name = format!("currency/EUR/financial/{symbol}/B/C");
    assert_eq!(names(&outcome), [(&*name, false)]);
    let body = "for i = 0 to LAST\n    request.financial(str.tostring(i), 'B', 'C', currency = currency.EUR)\nplot(request.financial('A', 'B', 'C', currency = currency.EUR))";
    let at = |last: &str| {
        run(
            &script(&body.replace("LAST", last)),
            &market(&[]),
            &RunOptions::default(),
        )
    };
    let outcome = at("4094");
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(outcome.requested_data.len(), 4096);
    stops(&at("4095"), 0, &["4096 distinct"]);
}

#[test]
fn new_names_and_long_texts_are_charged() {
    let data = market(&[]);
    let least = |program: &CsilProgram, options: &dyn Fn(usize) -> RunOptions| {
        let (mut short, mut enough) = (0, 1 << 26);
        while enough - short > 1 {
            let middle = usize::midpoint(short, enough);
            if run(program, &data, &options(middle)).errors.is_empty() {
                enough = middle;
            } else {
                short = middle;
            }
        }
        enough
    };
    let memory = |max_vm_bytes_per_run| RunOptions {
        max_vm_bytes_per_run,
        ..RunOptions::default()
    };
    // A fixed name is stored for its call, and two more times in the list.
    let fixed = |currency: &str| {
        script(&format!(
            "plot(request.financial('A', '{}', 'C', currency = currency.{currency}))",
            "b".repeat(1000)
        ))
    };
    let more = least(&fixed("EUR"), &memory) - least(&fixed("NONE"), &memory);
    assert!((2000..2600).contains(&more), "{more}");
    // Every byte of the currency counts before it is looked up.
    let needed = |currency: &str| {
        let program = script(&format!(
            "long = str.repeat('A', 3000)\nshort = str.repeat('A', 9)\nplot(request.financial('A', 'B', 'C', currency = {currency}))"
        ));
        let mut budgets = 1..20_000;
        budgets.find(|max_instructions_per_bar| {
            let options = RunOptions {
                max_instructions_per_bar: *max_instructions_per_bar,
                ..RunOptions::default()
            };
            run(&program, &data, &options).errors[0].kind == RuntimeErrorKind::Unsupported
        })
    };
    let more = needed("long").unwrap() - needed("short").unwrap();
    assert_eq!(more, 3000 - 9);
}

#[test]
fn a_program_that_names_a_currency_requires_its_runtime_version() {
    let fixed = script("plot(request.financial('A', 'B', 'C', currency = currency.EUR))");
    let chart = script("plot(request.financial('A', 'B', 'C', currency = syminfo.currency))");
    let changing = script("plot(request.financial('A', 'B', 'C', currency = input.string('EUR')))");
    let price = script("x = close > 2 ? 'A' : 'B'\nplot(request.security(x, '1D', close))\nplot(request.financial('A', 'B', 'C', currency = currency.EUR))");
    for program in [&fixed, &chart, &changing, &price] {
        assert_eq!(
            program.header.runtime_abi_version,
            DYNAMIC_REQUEST_ABI_VERSION
        );
        validate(program).unwrap();
        for abi in [0, 6, 7] {
            let mut older = program.clone();
            older.header.runtime_abi_version = abi;
            assert!(validate(&older).is_err(), "{abi}");
        }
        // The program survives its JSON.
        let json = serde_json::to_string(program).unwrap();
        let read: CsilProgram = serde_json::from_str(&json).unwrap();
        assert_eq!(&read, program);
    }
}

#[test]
fn malformed_currencies_are_refused() {
    let fixed = script("plot(request.financial('A', 'B', 'C', currency = currency.EUR))");
    let forged = |func: RequestFunc, text: &str| {
        let mut program = fixed.clone();
        for instr in &mut program.functions[0].code {
            if let CsilInstr::ReadRequest { func: of, selector } = instr {
                (*of, *selector) = (func, text.into());
            }
        }
        validate(&program).is_ok()
    };
    let financial = RequestFunc::Financial;
    for text in [
        "currency/EUR/financial/A/B/C",
        "currency_chart/financial/A/B/C",
        "currency/EUR/financial_chart_ticker/B/C",
        "currency_chart/financial_chart_tickerid/B/C/D",
    ] {
        assert!(forged(financial, text), "{text}");
    }
    for text in [
        "currency/",
        "currency/EUR",
        "currency/EUR/",
        "currency/NONE/financial/A/B/C",
        "currency/eur/financial/A/B/C",
        "currency//financial/A/B/C",
        "currency/EUR/financial",
        "currency/EUR/financial/A/B",
        "currency/EUR/financial/A/B/C/D",
        "currency/EUR/dividends/A/B/C",
        "currency/EUR/financial_chart/B/C",
        "currency/EUR/currency/USD/financial/A/B/C",
        "currency_chart/currency_chart/financial/A/B/C",
        "currency_chart/",
        // Only a program without a currency has a plain selector.
        "financial/A/B/C",
    ] {
        assert!(!forged(financial, text), "{text}");
    }
    assert!(forged(RequestFunc::Dividends, "currency/EUR/dividends/A/B"));
    assert!(!forged(RequestFunc::Splits, "currency/EUR/splits/A/B"));
    assert!(!forged(
        RequestFunc::SecurityExpression,
        "currency/EUR/financial/A/B/C"
    ));

    // A price has no currency, whatever version the program declares.
    let changing = "plot(request.financial(input.string('A'), 'B', 'C', currency = currency.EUR))";
    for price in ["close", "close + open"] {
        let program = script(&format!(
            "{changing}\nplot(request.security(input.symbol('A'), '1D', {price}))"
        ));
        validate(&program).unwrap();
        for abi in [0, 6, 8] {
            let mut forged = program.clone();
            forged.header.runtime_abi_version = abi;
            let mut found = false;
            for instr in &mut forged.functions[0].code {
                if let CsilInstr::ReadSecurity { selector, .. }
                | CsilInstr::ReadSecurityExpr { selector, .. } = instr
                {
                    *selector = Some("currency/EUR/financial_chart_tickerid/B/C".into());
                    found = true;
                }
            }
            assert!(found, "{price}");
            assert!(validate(&forged).is_err(), "{price} {abi}");
        }
    }

    // Only a function with a currency can have it as an operand.
    let mut program = script(changing);
    for instr in &mut program.functions[0].code {
        if let CsilInstr::ReadDynamicRequest { currency, .. } = instr {
            *currency = CurrencyOperand::Absent;
        }
    }
    assert!(validate(&program).is_err());
    let mut program =
        script("plot(request.dividends(input.string('A'), 'B', currency = currency.EUR))");
    for instr in &mut program.functions[0].code {
        if let CsilInstr::ReadDynamicRequest { func, .. } = instr {
            *func = RequestFunc::Splits;
        }
    }
    assert!(validate(&program).is_err());
}

#[test]
fn a_program_without_a_currency_operand_has_no_field_for_it() {
    let program = script("plot(request.financial(input.string('A'), 'B', 'C'))");
    let json = serde_json::to_string(&program).unwrap();
    assert!(
        json.contains(r#"{"ReadDynamicRequest":{"func":"financial"}}"#),
        "{json}"
    );
    assert_eq!(serde_json::from_str::<CsilProgram>(&json).unwrap(), program);
    let program = script("plot(request.financial('A', 'B', 'C', currency = input.string('EUR')))");
    let json = serde_json::to_string(&program).unwrap();
    assert!(
        json.contains(r#""currency":"given_for_fixed_identifiers""#),
        "{json}"
    );
}

#[test]
fn the_neighbors_do_not_change() {
    for (call, selector) in [
        ("splits('A', splits.numerator)", "splits/A/splits.numerator"),
        ("economic('US', 'GDP')", "economic/US/GDP"),
        ("currency_rate('EUR', 'USD')", "currency_rate/EUR/USD"),
        ("seed('s', 'A', close)", "seed/s/A"),
    ] {
        let program = script(&format!("plot(request.{call})"));
        assert_eq!(selectors(&program), [selector]);
        assert_eq!(program.header.runtime_abi_version, 0, "{call}");
    }
    // `request.currency_rate` takes any text, as before.
    let program = script("plot(request.currency_rate('eur', 'nonsense'))");
    assert_eq!(selectors(&program), ["currency_rate/eur/nonsense"]);
    for (currency, codes) in [("currency.EUR", &["E0242"][..]), ("currency.NONE", &[])] {
        let source = format!(
            "{HEAD}plot(request.security(syminfo.tickerid, '1D', close, currency = {currency}))\n"
        );
        assert_eq!(security_error_codes(&source), codes);
    }
    for func in [
        RequestFunc::Splits,
        RequestFunc::Economic,
        RequestFunc::CurrencyRate,
        RequestFunc::Seed,
    ] {
        assert!(!func.param_names().contains(&"currency"));
    }
}

/// A later feature raises the version of the program and keeps the currency.
#[test]
fn a_currency_works_in_a_calculation_window() {
    let data = market(&[
        ("currency/EUR/dividends/NASDAQ:AAPL/F", 3.0),
        ("dividends/NASDAQ:AAPL/F", 1.0),
    ]);
    for code in ["'EUR'", "late('EUR')", "'USD'"] {
        let program = compile(&format!(
            "//@version=6\nindicator('Currency', calc_bars_count = 2)\n{LATE}plot(request.dividends(syminfo.tickerid, 'F', currency = {code}))\n"
        ));
        assert_eq!(
            program.header.runtime_abi_version,
            pinewasm_csil::CALCULATED_BARS_ABI_VERSION
        );
        let outcome = run(&program, &data, &RunOptions::default());
        assert!(outcome.errors.is_empty(), "{code}: {:?}", outcome.errors);
        let base = if code == "'USD'" { 1.0 } else { 3.0 };
        let plot = floats(&outcome.plots[0].values);
        assert_eq!(plot[4..], values(base)[4..], "{code}");
        assert_eq!(plot[..4], [None; 4]);
    }
}
