//! Request symbols and timeframes that the run works out from inputs and the
//! chart's properties.
use super::{
    compile, data_from_close, floats, monday_daily_closes, nineteen_daily_closes, run, spaced_feed,
    tick, DAY_MS,
};
use crate::{IncrementalSession, MarketData, RunOptions, RunOutcome, RuntimeErrorKind};
use pinewasm_csil::{CsilInstr, CsilProgram};
use pinewasm_hir::{request_tree::is_request_property, BuiltinSeries, InputValue};
use pretty_assertions::assert_eq;

const HEAD: &str = "//@version=6\nindicator(\"Worked out\")\n";

/// The chart `NASDAQ:AAPL` over `data`.
fn aapl(mut data: MarketData) -> MarketData {
    let info = &mut data.syminfo;
    info.prefix = "NASDAQ".into();
    info.ticker = "AAPL".into();
    info.tickerid = "NASDAQ:AAPL".into();
    data
}

/// Prices whose four lanes differ, on any time axis.
fn prices(mut data: MarketData) -> MarketData {
    for bar in 0..data.bars() {
        let close = 100.0 + ((bar * 37) % 23) as f64 * 0.5 + bar as f64 * 0.25;
        data.close[bar] = close;
        data.open[bar] = close - 0.5 + ((bar * 5) % 3) as f64 * 0.25;
        data.high[bar] = close + 1.5;
        data.low[bar] = close - 1.25;
        data.volume[bar] = 1000.0 + ((bar * 13) % 7) as f64;
    }
    data
}

/// The first `bars` five-minute bars of each of `days` days.
fn five_minutes(days: i64, bars: i64) -> MarketData {
    // 2023-11-15, a Wednesday, 00:00 UTC.
    let day = |day: i64| (0..bars).map(move |bar| 1_700_006_400_000 + day * DAY_MS + bar * 300_000);
    let times: Vec<i64> = (0..days).flat_map(day).collect();
    let mut data = spaced_feed(0, 300_000, times.len(), "5");
    data.time = times;
    aapl(prices(data))
}

fn days(bars: usize) -> MarketData {
    // 2024-01-25, a Thursday, 00:00 UTC.
    aapl(prices(spaced_feed(1_706_140_800_000, DAY_MS, bars, "1D")))
}

fn months() -> MarketData {
    // The first of each month from 2023-01 to 2024-02, without closing times.
    let times = [
        1_672_531_200_000,
        1_675_209_600_000,
        1_677_628_800_000,
        1_680_307_200_000,
        1_682_899_200_000,
        1_685_577_600_000,
        1_688_169_600_000,
        1_690_848_000_000,
        1_693_526_400_000,
        1_696_118_400_000,
        1_698_796_800_000,
        1_701_388_800_000,
        1_704_067_200_000,
        1_706_745_600_000,
    ];
    let mut data = spaced_feed(0, DAY_MS, times.len(), "1M");
    data.time = times.to_vec();
    aapl(prices(data))
}

fn with_inputs(inputs: &[(u32, InputValue)]) -> RunOptions {
    RunOptions {
        inputs: inputs.iter().cloned().collect(),
        ..RunOptions::default()
    }
}

fn text(value: &str) -> InputValue {
    InputValue::String(value.into())
}

fn plots(source: &str, data: &MarketData, options: &RunOptions) -> Vec<Vec<Option<f64>>> {
    let outcome = run(&compile(source), data, options);
    assert!(outcome.errors.is_empty(), "{source}: {:?}", outcome.errors);
    let plots = outcome.plots.iter();
    plots.map(|plot| floats(&plot.values)).collect()
}

fn plot(body: &str, data: &MarketData) -> Vec<Option<f64>> {
    plots(&format!("{HEAD}{body}\n"), data, &RunOptions::default()).remove(0)
}

/// What a host sees of a run, with the errors, but without where in the program
/// they are.
fn seen(outcome: &RunOutcome) -> String {
    let mut outcome = outcome.clone();
    for error in &mut outcome.errors {
        error.span = None;
        error.instruction_offset = None;
    }
    serde_json::to_string(&outcome).unwrap()
}

// ---------------------------------------------------------------------------
// What a tree gives
// ---------------------------------------------------------------------------

/// The trees that the requests of `program` work their timeframes out from, in
/// the order of the requests.
fn timeframe_trees(program: &CsilProgram) -> Vec<Option<String>> {
    let code = program.main().code.iter();
    code.filter_map(|instr| match instr {
        CsilInstr::ReadSecurity { timeframe_expr, .. } => Some(timeframe_expr.clone()),
        _ => None,
    })
    .collect()
}

/// Writes random strings, ints and bools that a request timeframe may hold.
struct Writer(u64);

impl Writer {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % limit
    }

    fn pick(&mut self, from: &[&str]) -> String {
        from[self.below(from.len() as u64) as usize].to_owned()
    }

    fn property(&mut self, ty: &pinewasm_hir::Type) -> String {
        let of_type: Vec<&str> = BuiltinSeries::ALL
            .into_iter()
            .filter(|series| is_request_property(*series) && series.value_type() == *ty)
            .map(BuiltinSeries::name)
            .collect();
        self.pick(&of_type)
    }

    /// An arm of a choice: `value`, or what the function `same` returns for it.
    fn arm(&mut self, same: &str, value: String) -> String {
        match self.below(3) {
            0 => format!("{same}({value})"),
            _ => value,
        }
    }

    fn string(&mut self, depth: u32) -> String {
        if depth == 0 {
            return match self.below(4) {
                0 => self.pick(&["\"\"", "\"1D\"", "\"60\"", "\"W\"", "\"NASDAQ\"", "\"é:/\""]),
                1 => self.pick(&["s0", "s1", "t0", "y0"]),
                _ => self.property(&pinewasm_hir::Type::String),
            };
        }
        let inner = depth - 1;
        match self.below(8) {
            0 => self.string(0),
            1 | 2 => format!("({} + {})", self.string(inner), self.string(inner)),
            3 => {
                let (when, then) = (self.boolean(inner), self.string(inner));
                let then = self.arm("text", then);
                match self.below(2) {
                    0 => format!("({when} ? {then} : na)"),
                    _ => format!("({when} ? na : {then})"),
                }
            }
            4 => {
                let when = self.boolean(inner);
                let (then, otherwise) = (self.string(inner), self.string(inner));
                let (then, otherwise) = (self.arm("text", then), self.arm("text", otherwise));
                format!("({when} ? {then} : {otherwise})")
            }
            5 => format!("str.tostring({})", self.int(inner)),
            _ => format!("timeframe.from_seconds({})", self.int(inner)),
        }
    }

    fn int(&mut self, depth: u32) -> String {
        if depth == 0 {
            return match self.below(4) {
                0 => self.pick(&["0", "1", "3", "7", "60", "86400", "9223372036854775807"]),
                1 => self.pick(&["n0", "n1", "n2"]),
                2 => "timeframe.in_seconds()".to_owned(),
                _ => self.property(&pinewasm_hir::Type::Int),
            };
        }
        let inner = depth - 1;
        match self.below(9) {
            0 => self.int(0),
            1..=4 => {
                let op = self.pick(&["+", "-", "*", "%"]);
                format!("({} {op} {})", self.int(inner), self.int(inner))
            }
            5 => format!("(-{})", self.int(inner)),
            6 => {
                let (when, then) = (self.boolean(inner), self.int(inner));
                let then = self.arm("number", then);
                let otherwise = match self.below(2) {
                    0 => "na".to_owned(),
                    _ => self.int(inner),
                };
                format!("({when} ? {then} : {otherwise})")
            }
            7 => {
                let function = self.pick(&["math.max", "math.min"]);
                let (a, b, c) = (self.int(inner), self.int(inner), self.int(0));
                format!("{function}({a}, {b}, {c})")
            }
            // The log evaluates this nested call. Its operand must be a
            // timeframe, even when the string under test can be arbitrary.
            _ => format!(
                "timeframe.in_seconds({} ? {} : timeframe.period)",
                self.boolean(inner),
                self.pick(&["\"30S\"", "\"240\"", "\"W\"", "\"3M\"", "na"])
            ),
        }
    }

    fn boolean(&mut self, depth: u32) -> String {
        if depth == 0 {
            return match self.below(3) {
                0 => self.pick(&["true", "false"]),
                1 => self.pick(&["b0", "b1"]),
                _ => self.property(&pinewasm_hir::Type::Bool),
            };
        }
        let inner = depth - 1;
        match self.below(8) {
            0 => self.boolean(0),
            1 | 2 => {
                let op = self.pick(&["<", "<=", ">", ">=", "==", "!="]);
                format!("({} {op} {})", self.int(inner), self.int(inner))
            }
            3 => {
                let op = self.pick(&["==", "!="]);
                format!("({} {op} {})", self.string(inner), self.string(inner))
            }
            4 => {
                let op = self.pick(&["==", "!="]);
                format!("({} {op} {})", self.boolean(inner), self.boolean(inner))
            }
            5 => format!("(not {})", self.boolean(inner)),
            6 => {
                let when = self.boolean(inner);
                let (then, otherwise) = (self.boolean(inner), self.boolean(inner));
                let otherwise = self.arm("truth", otherwise);
                format!("({when} ? {then} : {otherwise})")
            }
            _ => {
                let op = self.pick(&["and", "or"]);
                format!("({} {op} {})", self.boolean(inner), self.boolean(inner))
            }
        }
    }

    /// A choice for an input: often none, sometimes one of the wrong kind.
    fn choice(&mut self, right: &[InputValue]) -> Option<InputValue> {
        let wrong = [
            InputValue::Float(240.0),
            InputValue::Int(9),
            InputValue::Bool(true),
            text("wrong"),
        ];
        match self.below(3) {
            0 => None,
            1 => Some(right[self.below(right.len() as u64) as usize].clone()),
            _ => Some(wrong[self.below(4) as usize].clone()),
        }
    }
}

/// Each random string is worked out for a request, and logged by the script
/// itself. An int that overflows and a remainder by zero are `na` in the script
/// and stop the request, so those strings are only counted.
#[test]
fn a_request_works_out_the_string_that_the_script_has() {
    const INPUTS: &str = "s0 = input.string(\"1D\")\ns1 = input.string(\"\")\nt0 = input.timeframe(\"60\")\ny0 = input.symbol(\"NASDAQ:AAPL\")\nn0 = input.int(5)\nn1 = input.int(0)\nn2 = input.time(86400)\nb0 = input.bool(true)\nb1 = input.bool(false)\ntext(string x) => x\nnumber(int x) =>\n    y = x + 0\n    y\ntruth(bool x) =>\n    y = not x\n    not y\n";
    const LINES: usize = 16;
    let mut writer = Writer(7);
    let (mut strings, mut missing, mut unworkable) = (0, 0, 0);
    for script in 0..400 {
        // A request with an invalid constant timeframe is a compile error.
        // Keep every generated string in a dynamic selector so we can
        // compare even arbitrary text without executing that request.
        let mut source = format!("{HEAD}{INPUTS}pick = input.bool(true)\n");
        for line in 0..LINES {
            let depth = 1 + writer.below(4) as u32;
            let string = writer.string(depth);
            source.push_str(&format!(
                "x{line} = {string}\nlog.info(x{line} == x{line} ? \"<\" + x{line} + \">\" : \"na\")\n\
                 plot(bar_index < 0 ? request.security(syminfo.tickerid, pick ? x{line} : \"D\", close) : 0)\n"
            ));
        }
        let program = compile(&source);
        let mut data = [five_minutes(1, 1), days(1), months()][script % 3].clone();
        if script % 2 == 0 {
            data.syminfo.basecurrency = "BTC".into();
            data.syminfo.current_contract = "CME:ESH2024".into();
            data.syminfo.employees = Some(161_000);
            data.syminfo.kind = "stock".into();
        }
        let mut options = RunOptions::default();
        let texts = [text(""), text("240"), text("X:Y")];
        let ints = [
            InputValue::Int(-3),
            InputValue::Int(0),
            InputValue::Int(604_800),
        ];
        let bools = [InputValue::Bool(true), InputValue::Bool(false)];
        for input in 0..9 {
            let right = match input {
                0..=3 => &texts[..],
                4..=6 => &ints[..],
                _ => &bools[..],
            };
            if let Some(choice) = writer.choice(right) {
                options.inputs.insert(input, choice);
            }
        }
        let outcome = run(&program, &data, &options);
        assert!(outcome.errors.is_empty(), "{source}: {:?}", outcome.errors);
        let trees = timeframe_trees(&program);
        assert_eq!(trees.len(), LINES, "{source}");
        let mut vm = crate::Vm::new(&program, &data, &options).expect("a run");
        for (line, tree) in trees.iter().enumerate() {
            // A constant and a bare input are not worked out from a tree.
            let Some(tree) = tree else { continue };
            let own = &outcome.logs[line].message;
            match vm.worked_out_text("timeframe", tree, 0) {
                Ok((Some(string), _)) => {
                    strings += 1;
                    assert_eq!(format!("<{string}>"), *own, "x{line} of {source}");
                }
                Ok((None, _)) => {
                    missing += 1;
                    assert_eq!("na", *own, "x{line} of {source}");
                }
                Err(error) => {
                    unworkable += 1;
                    assert!(
                        error.message.ends_with("overflows, or is divided by zero"),
                        "x{line} of {source}: {error:?}"
                    );
                }
            }
        }
    }
    assert!(
        strings > 4_000 && missing > 500 && unworkable > 100,
        "{strings} strings, {missing} na, {unworkable} not worked out"
    );
}

/// The properties that a symbol or a timeframe can be built from. Each is the same
/// on every bar of a run. A new one belongs here only if that holds for it.
#[test]
fn the_request_properties_are_the_ones_fixed_for_the_run() {
    use pinewasm_hir::Type;
    let names = |ty: Type| -> Vec<&str> {
        BuiltinSeries::ALL
            .into_iter()
            .filter(|series| is_request_property(*series) && series.value_type() == ty)
            .map(BuiltinSeries::name)
            .collect()
    };
    assert_eq!(
        names(Type::String),
        [
            "timeframe.period",
            "timeframe.main_period",
            "syminfo.ticker",
            "syminfo.tickerid",
            "syminfo.basecurrency",
            "syminfo.currency",
            "syminfo.description",
            "syminfo.country",
            "syminfo.industry",
            "syminfo.sector",
            "syminfo.type",
            "syminfo.root",
            "syminfo.prefix",
            "syminfo.session",
            "syminfo.timezone",
            "syminfo.volumetype",
            "syminfo.main_tickerid",
            "syminfo.isin",
            "syminfo.current_contract",
            "syminfo.cftc_code",
        ]
    );
    assert_eq!(
        names(Type::Int),
        [
            "timeframe.multiplier",
            "syminfo.minmove",
            "syminfo.pricescale",
            "syminfo.expiration_date",
            "syminfo.employees",
            "syminfo.shareholders",
            "syminfo.shares_outstanding_total",
        ]
    );
    assert_eq!(
        names(Type::Bool),
        [
            "timeframe.isdwm",
            "timeframe.isdaily",
            "timeframe.isweekly",
            "timeframe.ismonthly",
            "timeframe.isintraday",
            "timeframe.isminutes",
            "timeframe.isseconds",
            "timeframe.isticks",
        ]
    );
    assert_eq!(names(Type::Float), Vec::<&str>::new());
    // And each is read as the script reads it, on every bar.
    let mut data = days(6);
    let info = &mut data.syminfo;
    info.employees = Some(161_000);
    info.shareholders = Some(4);
    info.shares_outstanding_total = Some(15_000_000_000);
    info.expiration_date = Some(1_735_000_000_000);
    for ty in [Type::String, Type::Int, Type::Bool] {
        for name in names(ty.clone()) {
            let symbol = match ty {
                Type::Int => format!("str.tostring({name})"),
                Type::Bool => format!("({name} ? \"yes\" : \"no\")"),
                _ => name.to_owned(),
            };
            let source = format!(
                "{HEAD}s = \"X:\" + {symbol}\nlog.info(s == s ? s : \"na\")\nplot(request.security(s, \"1D\", close))\n"
            );
            let logged = run(&compile(&source), &data, &RunOptions::default()).logs;
            let selected = &logged[0].message;
            let mut supplied = data.clone();
            let name = format!("security/{selected}/1D/close");
            supplied.request_data.insert(name, vec![7.0; 6]);
            // Without a current contract the symbol is `na`: the chart's own.
            let expected = if selected == "na" {
                supplied.close.iter().copied().map(Some).collect()
            } else {
                vec![Some(7.0); 6]
            };
            let plots = plots(&source, &supplied, &RunOptions::default());
            assert_eq!(plots[0], expected, "{source}");
        }
    }
}

// ---------------------------------------------------------------------------
// Timeframes
// ---------------------------------------------------------------------------

/// Timeframes that the run works out, each next to a literal with the same value.
#[test]
fn a_worked_out_timeframe_reads_what_the_literal_reads() {
    let (minutes, daily, monthly) = (five_minutes(21, 36), days(40), months());
    for (data, worked_out, literal) in [
        (
            &minutes,
            "timeframe.from_seconds(timeframe.in_seconds() * 12)",
            "60",
        ),
        (&minutes, "str.tostring(timeframe.multiplier * 12)", "60"),
        (
            &minutes,
            "timeframe.from_seconds(timeframe.in_seconds() * 7)",
            "35",
        ),
        (
            &minutes,
            "timeframe.from_seconds(timeframe.in_seconds() * 288)",
            "1D",
        ),
        (
            &minutes,
            "timeframe.from_seconds(timeframe.in_seconds() * 2016)",
            "1W",
        ),
        (&minutes, "timeframe.isintraday ? \"60\" : \"1M\"", "60"),
        (
            &minutes,
            "timeframe.multiplier == 5 ? \"60\" : \"1D\"",
            "60",
        ),
        (
            &minutes,
            "timeframe.in_seconds() >= 3600 ? \"1D\" : \"60\"",
            "60",
        ),
        (
            &minutes,
            "timeframe.in_seconds() < 3600 ? \"15\" : \"1D\"",
            "15",
        ),
        (
            &daily,
            "timeframe.from_seconds(timeframe.in_seconds() * 7)",
            "1W",
        ),
        (
            &daily,
            "timeframe.from_seconds(-(-timeframe.in_seconds()) * 7)",
            "1W",
        ),
        (
            &daily,
            "timeframe.from_seconds(timeframe.in_seconds(\"1M\"))",
            "1M",
        ),
        (
            &daily,
            "timeframe.isdaily and timeframe.multiplier == 1 ? \"1W\" : \"1M\"",
            "1W",
        ),
        (&daily, "not timeframe.isintraday ? \"1W\" : \"60\"", "1W"),
        (
            &daily,
            "timeframe.isweekly or timeframe.isdaily ? \"1W\" : \"60\"",
            "1W",
        ),
        (
            &daily,
            "timeframe.isdaily ? timeframe.from_seconds(604800) : na",
            "1W",
        ),
        (
            &daily,
            "timeframe.period == timeframe.from_seconds(86400) ? \"1W\" : \"1D\"",
            "1W",
        ),
        (
            &daily,
            "timeframe.from_seconds(math.max(timeframe.in_seconds(), 604800))",
            "1W",
        ),
        (
            &daily,
            "timeframe.from_seconds(math.min(timeframe.in_seconds() * 7, 9999999))",
            "1W",
        ),
        (&daily, "syminfo.type == \"crypto\" ? \"1M\" : \"1W\"", "1W"),
        (
            &monthly,
            "timeframe.from_seconds(timeframe.in_seconds() * 3)",
            "3M",
        ),
        (
            &monthly,
            "timeframe.from_seconds(timeframe.in_seconds() * 12)",
            "12M",
        ),
    ] {
        for expression in ["close", "ta.sma(close, 2)", "math.max(open, close)"] {
            for modes in [
                "",
                ", lookahead = barmerge.lookahead_on",
                ", gaps = barmerge.gaps_on",
            ] {
                let request = |timeframe: &str| {
                    plot(
                        &format!(
                            "plot(request.security(syminfo.tickerid, {timeframe}, {expression}{modes}))"
                        ),
                        data,
                    )
                };
                let expected = request(&format!("\"{literal}\""));
                assert!(expected.iter().any(Option::is_some), "{literal}");
                assert_eq!(
                    request(worked_out),
                    expected,
                    "{worked_out} {expression}{modes}"
                );
            }
        }
    }
}

/// A timeframe that names the chart's own reads the chart's bars, whether it uses
/// a property of the chart, is a literal, or is worked out from inputs.
#[test]
fn a_worked_out_timeframe_that_names_the_charts_own_reads_its_bars() {
    // Two chart bars in the same month distinguish grouping from reading
    // the original bars even when each calendar month has its true length.
    let mut monthly = months();
    monthly.time[1] = monthly.time[0] + DAY_MS;
    let own: Vec<Option<f64>> = monthly.close.iter().copied().map(Some).collect();
    let request = |timeframe: &str| {
        plot(
            &format!(
                "u = input.bool(false)\nblank = input.timeframe(\"\")\nmonth = input.timeframe(\"1M\")\nplot(request.security(syminfo.tickerid, {timeframe}, close))"
            ),
            &monthly,
        )
    };
    for timeframe in [
        "\"1M\"",
        "u ? \"12M\" : \"1M\"",
        "timeframe.from_seconds(timeframe.in_seconds(\"1M\"))",
        "timeframe.from_seconds(timeframe.in_seconds(month))",
        "u ? \"12M\" : timeframe.period",
        "timeframe.from_seconds(timeframe.in_seconds())",
        "timeframe.from_seconds(timeframe.in_seconds(\"\"))",
        "timeframe.from_seconds(timeframe.in_seconds(blank))",
        "timeframe.from_seconds(timeframe.in_seconds(u ? \"1D\" : blank))",
        "timeframe.from_seconds(math.max(timeframe.in_seconds(blank), 60) * 1)",
        "timeframe.main_period",
        "timeframe.ismonthly ? \"M\" : \"1D\"",
        "timeframe.ismonthly ? \"\" : \"1D\"",
        "timeframe.ismonthly ? na : \"1D\"",
        "timeframe.in_seconds(\"1D\") > timeframe.in_seconds() ? \"1D\" : timeframe.period",
    ] {
        assert_eq!(request(timeframe), own, "{timeframe}");
    }
    // A name of another length is not the chart's own, nor is one of the same
    // length on another calendar.
    let mut weekly = days(80);
    weekly.timeframe = "1W".into();
    for (data, timeframe, literal) in [
        (days(40), "timeframe.isdaily ? \"7D\" : \"1D\"", "\"7D\""),
        (days(40), "timeframe.isdaily ? \"1W\" : \"1D\"", "\"1W\""),
        (weekly, "timeframe.isweekly ? \"7D\" : \"1D\"", "\"7D\""),
        (
            months(),
            "timeframe.ismonthly ? \"30D\" : \"1D\"",
            "\"30D\"",
        ),
    ] {
        let request = |timeframe: &str| {
            plot(
                &format!("plot(request.security(syminfo.tickerid, {timeframe}, close))"),
                &data,
            )
        };
        assert_eq!(request(timeframe), request(literal), "{timeframe}");
        let own: Vec<Option<f64>> = data.close.iter().copied().map(Some).collect();
        assert_ne!(request(timeframe), own, "{timeframe}");
    }
}

/// `na` asks for the chart's own timeframe, by the name that the host gives it.
#[test]
fn an_na_timeframe_is_the_charts_own_for_every_symbol() {
    let mut data = days(6);
    data.timeframe = "D".into();
    for (name, value) in [
        ("security/X:Y/D/close", 5.0),
        (
            "security_expression/X:Y/D/gaps_off/lookahead_off/h1(s5:close)",
            6.0,
        ),
    ] {
        data.request_data.insert(name.into(), vec![value; 6]);
    }
    let own: Vec<Option<f64>> = data.close.iter().copied().map(Some).collect();
    for timeframe in [
        "u ? \"60\" : na",
        "timeframe.isintraday ? \"60\" : na",
        "timeframe.isintraday ? \"60\" : \"\"",
        "timeframe.isintraday ? \"60\" : timeframe.period",
    ] {
        let request = |symbol: &str, expression: &str| {
            plot(
                &format!(
                    "u = input.bool(false)\nplot(request.security({symbol}, {timeframe}, {expression}))"
                ),
                &data,
            )
        };
        assert_eq!(request("syminfo.tickerid", "close"), own, "{timeframe}");
        for symbol in ["\"X:Y\"", "u ? \"A:B\" : \"X:Y\""] {
            assert_eq!(
                request(symbol, "close"),
                vec![Some(5.0); 6],
                "{symbol} {timeframe}"
            );
            assert_eq!(
                request(symbol, "close[1]"),
                vec![Some(6.0); 6],
                "{symbol} {timeframe}"
            );
        }
    }
}

/// The host's name for a series has the string that the timeframe gives, as it has
/// a literal. A host that works the string out needs no more: it does not compare it
/// with the chart's own timeframe, of which this chart's "D" is another spelling.
#[test]
fn a_host_series_has_the_timeframe_that_the_string_gives() {
    let mut data = days(6);
    data.timeframe = "D".into();
    let expression = "gaps_off/lookahead_off/h1(s5:close)";
    for (name, value) in [
        ("security/X:Y/1D/close".to_owned(), 7.0),
        (format!("security_expression/X:Y/1D/{expression}"), 8.0),
    ] {
        data.request_data.insert(name, vec![value; 6]);
    }
    let own: Vec<Option<f64>> = data.close.iter().copied().map(Some).collect();
    for timeframe in [
        "\"1D\"",
        "timeframe.from_seconds(timeframe.in_seconds())",
        "timeframe.from_seconds(math.max(timeframe.in_seconds(), 86400))",
        "timeframe.multiplier == 1 ? \"1D\" : \"1W\"",
    ] {
        let request = |symbol: &str, expression: &str| {
            plot(
                &format!("plot(request.security({symbol}, {timeframe}, {expression}))"),
                &data,
            )
        };
        assert_eq!(request("syminfo.tickerid", "close"), own, "{timeframe}");
        for symbol in [
            "\"X:Y\"",
            "input.symbol(\"X:Y\")",
            "\"X:\" + syminfo.type + \"Y\"",
        ] {
            let price = request(symbol, "close");
            assert_eq!(price, vec![Some(7.0); 6], "{symbol} {timeframe}");
            let compound = request(symbol, "close[1]");
            assert_eq!(compound, vec![Some(8.0); 6], "{symbol} {timeframe}");
        }
    }
}

/// What cannot be worked out stops the run on the bar that reads the request. It
/// is no `na`, which would read the chart.
#[test]
fn a_string_that_cannot_be_worked_out_stops_the_run() {
    let data = days(6);
    let huge = "9223372036854775807";
    for unworkable in [
        "str.tostring(3600 % n)".to_owned(),
        "timeframe.from_seconds(timeframe.in_seconds() % n)".to_owned(),
        format!("timeframe.from_seconds(timeframe.in_seconds() * {huge})"),
        format!("str.tostring(timeframe.multiplier + {huge})"),
        format!("str.tostring(-timeframe.multiplier - {huge} - 2)"),
    ] {
        for (argument, request) in [
            (
                "timeframe",
                format!("request.security(syminfo.tickerid, {unworkable}, close)"),
            ),
            (
                "timeframe",
                format!("request.security(syminfo.tickerid, {unworkable}, close + 1)"),
            ),
            (
                "timeframe",
                format!("request.security(syminfo.tickerid, {unworkable}, math.max(close, open))"),
            ),
            (
                "timeframe",
                format!("request.security(\"X:Y\", {unworkable}, close)"),
            ),
            (
                "timeframe",
                format!("request.security(\"X:Y\", {unworkable}, close + 1)"),
            ),
            (
                "symbol",
                format!("request.security({unworkable}, \"1D\", close)"),
            ),
            (
                "symbol",
                format!("request.security({unworkable}, \"1D\", close + 1)"),
            ),
        ] {
            let source =
                format!("{HEAD}n = input.int(0)\nplot(bar_index >= 3 ? {request} : 0.0)\n");
            let outcome = run(&compile(&source), &data, &RunOptions::default());
            assert_eq!(outcome.bars_executed, 3, "{source}");
            let [error] = &outcome.errors[..] else {
                panic!("{source}: {:?}", outcome.errors);
            };
            assert_eq!(error.kind, RuntimeErrorKind::InvalidProgram, "{source}");
            assert_eq!(error.bar_index, Some(3), "{source}");
            assert_eq!(
                error.message,
                format!(
                    "`request.security` {argument} cannot be worked out: an int in it overflows, or is divided by zero"
                ),
                "{source}"
            );
        }
    }
    // Only what decides the string is worked out, as in the script.
    for (source, timeframe) in [
        ("n > 0 and 5 % n == 1 ? \"1W\" : \"2D\"", "2D"),
        ("n == 0 or 5 % n == 1 ? \"1W\" : \"2D\"", "1W"),
        ("n == 0 ? \"1W\" : str.tostring(5 % n)", "1W"),
    ] {
        let request = |timeframe: &str| {
            plot(
                &format!(
                    "n = input.int(0)\nplot(request.security(syminfo.tickerid, {timeframe}, close))"
                ),
                &days(20),
            )
        };
        assert_eq!(request(source), request(&format!("\"{timeframe}\"")));
    }
    // A selector expression over the independent byte limit, but still
    // below the Pine character limit.
    let long = "\"x\"".to_owned() + &" + s".repeat(20);
    let source =
        format!("{HEAD}s = input.string(\"y\")\nplot(request.security({long}, \"1D\", close))\n");
    let options = with_inputs(&[(0, text(&"🌲".repeat(1000)))]);
    let outcome = run(&compile(&source), &data, &options);
    assert_eq!(
        outcome.errors[0].message,
        "`request.security` symbol cannot be worked out: its text is longer than 65536 bytes"
    );
}

#[test]
fn scalar_request_string_limits_precede_flattening_and_currency_folding() {
    let mut data = days(3);
    let part = "x".repeat(pinewasm_hir::MAX_STRING_CHARS / 2);
    // These two calls would have the very same key. Only the first splits
    // the text into individually valid strings.
    data.request_data
        .insert(format!("financial/{part}/{part}/EPS/FY"), vec![7.0; 3]);
    assert_eq!(
        plot(
            &format!(r#"plot(request.financial("{part}", "{part}/EPS", "FY"))"#),
            &data
        ),
        vec![Some(7.0); 3]
    );
    let long = format!("{part}/{part}");
    data.syminfo.tickerid = long.clone();
    data.syminfo.ticker = long.clone();
    for request in [
        format!(r#"request.financial("{long}", "EPS", "FY")"#),
        format!(r#"request.financial("X", "{long}", "FY")"#),
        r#"request.financial(syminfo.ticker, "EPS", "FY")"#.into(),
        format!(r#"request.financial("{long}", "EPS", "FY", currency = "EUR")"#),
        r#"request.financial(syminfo.ticker, "EPS", "FY", currency = "EUR")"#.into(),
        format!(r#"request.financial(syminfo.ticker, "{long}", "FY", currency = c)"#),
        "request.dividends(syminfo.tickerid, dividends.gross)".into(),
        format!(r#"request.currency_rate("{long}", "{long}")"#),
    ] {
        let source = format!(
            "{HEAD}c = bar_index > 0 ? 'EUR' : 'JPY'\nplot(bar_index == 2 ? {request} : 0.0)\n"
        );
        let program = compile(&source);
        let options = RunOptions::default();
        assert!(run(&program, &days(2), &options).errors.is_empty());
        let outcome = run(&program, &data, &options);
        let [error] = &outcome.errors[..] else {
            panic!("expected a string limit error, got {:?}", outcome.errors);
        };
        assert_eq!(error.kind, RuntimeErrorKind::StringLimitExceeded);
        assert_eq!(error.bar_index, Some(2));
    }
}

#[test]
fn request_string_limits_apply_to_the_evaluated_arguments_only() {
    let data = days(3);
    let limit = pinewasm_hir::MAX_STRING_CHARS;
    let full = "x".repeat(limit);
    for request in [
        format!(r#"request.security("{full}x", "D", close)"#),
        format!(r#"request.security("{full}/x", "D", close - open)"#),
        format!(r#"request.financial("{full}x", "EPS", "FY")"#),
        format!(r#"request.dividends("{full}x", dividends.gross)"#),
        r#"request.security(s + s, "D", close)"#.into(),
        r#"request.security("X", s + s, close)"#.into(),
        r#"request.security(s + s == "X" ? "A" : "B", "D", close)"#.into(),
    ] {
        let source =
            format!("{HEAD}s = input.string(\"x\")\nplot(bar_index == 1 ? {request} : 0.0)\n");
        let program = compile(&source);
        let options = with_inputs(&[(0, text(&"x".repeat(limit / 2 + 1)))]);
        let outcome = run(&program, &data, &options);
        let [error] = &outcome.errors[..] else {
            panic!(
                "expected a single string limit error, got {:?}",
                outcome.errors
            );
        };
        assert_eq!(error.kind, RuntimeErrorKind::StringLimitExceeded);
        assert_eq!(error.bar_index, Some(1));
    }

    // Both the serialized expression and the transport key may be longer
    // than any of the individual strings in the script.
    let source = format!(
        r#"{HEAD}s = input.string("x")
plot(request.security("{full}", "D", close))
plot(request.financial("{full}", "EPS", "FY"))
plot(request.security(s == "x" ? s + s : "X", "D", close))
plot(request.security(s == "x" ? s : "{full}", "D", close))
"#
    );
    let options = with_inputs(&[(0, text(&full))]);
    let outcome = run(&compile(&source), &data, &options);
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
}

// ---------------------------------------------------------------------------
// The chart's own symbol
// ---------------------------------------------------------------------------

/// Inputs and symbols that work out to the chart's own.
const OWN: [(&str, &str); 13] = [
    (
        "other = input.bool(false)\n",
        "other ? \"X:Y\" : syminfo.tickerid",
    ),
    ("", "syminfo.prefix + \":\" + syminfo.ticker"),
    ("", "timeframe.isticks ? \"X:Y\" : syminfo.ticker"),
    ("", "timeframe.isticks ? \"X:Y\" : na"),
    ("", "timeframe.isticks ? \"X:Y\" : \"\""),
    (
        "other = input.bool(false)\n",
        "other ? \"X:Y\" : \"NASDAQ:AAPL\"",
    ),
    ("other = input.bool(false)\n", "other ? \"X:Y\" : \"AAPL\""),
    ("other = input.bool(false)\n", "other ? \"X:Y\" : na"),
    ("chosen = input.symbol(\"\")\n", "chosen"),
    ("chosen = input.symbol(\"NASDAQ:AAPL\")\n", "chosen"),
    ("chosen = input.symbol(\"AAPL\")\n", "chosen"),
    ("chosen = input.string(\"AAPL\")\n", "\"NASDAQ:\" + chosen"),
    ("", "syminfo.basecurrency + \"AAPL\""),
];

/// Bodies with `$` in place of the symbol, for every kind of value a host can
/// evaluate.
const BODIES: [&str; 20] = [
    "plot(request.security($, \"1W\", close))",
    "plot(request.security($, \"1W\", hl2))",
    "plot(request.security($, \"1W\", close, barmerge.gaps_on))",
    "plot(request.security($, input.timeframe(\"1W\"), open, lookahead = barmerge.lookahead_on))",
    "[a, b] = request.security($, timeframe.period, [close, high], barmerge.gaps_on, barmerge.lookahead_on)\nplot(a)\nplot(b)",
    "plot(request.security($, timeframe.period, close))",
    "plot(request.security($, \"\", ta.ema(close, 3)))",
    "plot(request.security($, input.timeframe(\"2D\"), close))",
    "plot(request.security($, timeframe.from_seconds(timeframe.in_seconds() * 7), close))",
    "plot(request.security($, \"1W\", ta.sma(close, 2)[1] - open, lookahead = barmerge.lookahead_on))",
    "plot(request.security($, \"1W\", close - open, gaps = barmerge.gaps_on))",
    "plot(request.security($, timeframe.isdaily ? \"1W\" : \"1D\", close / open / low))",
    "plot(request.security($, \"1W\", close - open, barmerge.gaps_on, barmerge.lookahead_on))",
    "plot(request.security($, \"1W\", 7 % 4 * 5))",
    "n = 5\nplot(request.security($, \"1W\", n[1] - 7))",
    "f(x) =>\n    y = ta.sma(x, 2)\n    y * 2 + 1\nplot(request.security($, \"1W\", f(close)))",
    "[a, b, c] = request.security($, \"1W\", [close, ta.rsi(close, 3), high - low])\nplot(a)\nplot(b)\nplot(c)",
    "[m, s, h] = request.security($, \"1W\", ta.macd(close, 2, 3, 2))\nplot(m)\nplot(s)\nplot(h)",
    "plot(request.security($, \"60\", close))",
    "plot(bar_index > 4 ? request.security($, \"60\", close + 1) : 0)",
];

/// A request whose symbol turns out to be the chart's is the one for
/// `syminfo.tickerid`: values, errors, limits and memory.
#[test]
fn a_symbol_that_turns_out_to_be_the_charts_reads_the_chart() {
    let mut data = days(40);
    let mut sessions = days(40);
    // A session whose days are not settled, so that weeks are refused.
    sessions.syminfo.timezone = "America/New_York".into();
    sessions.syminfo.session_hours = "1700-1600:12345".into();
    data.syminfo.session_hours = "24x7".into();
    let options = [
        RunOptions::default(),
        RunOptions {
            max_bars: Some(17),
            ..RunOptions::default()
        },
    ];
    for body in BODIES {
        for (declarations, symbol) in OWN {
            let source = |symbol: &str| {
                let body = body.replace('$', symbol);
                format!("{HEAD}{declarations}{body}\n")
            };
            let worked_out = compile(&source(symbol));
            let direct = compile(&source("syminfo.tickerid"));
            for data in [&data, &sessions] {
                for options in &options {
                    let outcome = run(&worked_out, data, options);
                    let expected = run(&direct, data, options);
                    assert_eq!(seen(&outcome), seen(&expected), "{}", source(symbol));
                }
            }
        }
    }
    // The bodies cover values, an error at once and one on a later bar, and a
    // session that is refused.
    let direct = |body: &str, data: &MarketData| {
        let body = body.replace('$', "syminfo.tickerid");
        let outcome = run(
            &compile(&format!("{HEAD}{body}\n")),
            data,
            &RunOptions::default(),
        );
        outcome
            .errors
            .first()
            .map(|error| (error.kind, error.bar_index))
    };
    use RuntimeErrorKind::{SecurityTimeframeBelowChart, Unsupported};
    assert_eq!(direct(BODIES[0], &data), None);
    assert_eq!(direct(BODIES[0], &sessions), Some((Unsupported, Some(0))));
    assert_eq!(
        direct(BODIES[18], &data),
        Some((SecurityTimeframeBelowChart, Some(0)))
    );
    assert_eq!(
        direct(BODIES[19], &data),
        Some((SecurityTimeframeBelowChart, Some(5)))
    );
}

/// The least limit under which `run` has no error.
fn least(mut run: impl FnMut(u64) -> bool) -> u64 {
    let (mut short, mut enough) = (0, 1 << 32);
    assert!(run(enough));
    while enough - short > 1 {
        let limit = short + (enough - short) / 2;
        if run(limit) {
            enough = limit;
        } else {
            short = limit;
        }
    }
    enough
}

#[test]
fn a_request_for_the_charts_symbol_costs_the_same_however_it_is_named() {
    let data = days(40);
    for body in &BODIES[..18] {
        let program = |symbol: &str| {
            let body = body.replace('$', symbol);
            compile(&format!("{HEAD}{body}\n"))
        };
        let limits = |program: &CsilProgram| {
            let fits = |options: RunOptions| run(program, &data, &options).errors.is_empty();
            // An optimized script keeps a copy of its instructions, which hold the
            // text of the symbol.
            let copy = program.main().budget_reference.as_ref();
            let copy = copy.map_or(0, |copy| {
                pinewasm_csil::budget_reference_allocated_bytes(copy).unwrap() as u64
            });
            [
                least(|limit| {
                    fits(RunOptions {
                        max_instructions_per_run: limit,
                        ..RunOptions::default()
                    })
                }),
                least(|limit| {
                    fits(RunOptions {
                        max_instructions_per_bar: limit,
                        ..RunOptions::default()
                    })
                }),
                least(|limit| {
                    fits(RunOptions {
                        max_vm_bytes_per_run: limit as usize,
                        ..RunOptions::default()
                    })
                }) - copy,
            ]
        };
        assert_eq!(
            limits(&program("syminfo.prefix + \":\" + syminfo.ticker")),
            limits(&program("syminfo.tickerid")),
            "{body}"
        );
    }
}

/// Live ticks give the values of a request for `syminfo.tickerid` too.
#[test]
fn live_ticks_follow_a_symbol_that_turned_out_to_be_the_charts() {
    let data = monday_daily_closes(&[100.0, 101.0, 102.0, 103.0, 104.0, 105.0, 106.0]);
    let data = aapl(data);
    let body = "plot(request.security($, \"1W\", close))\nplot(request.security($, \"1W\", low, barmerge.gaps_on))\nplot(request.security($, \"1W\", close[1], lookahead = barmerge.lookahead_on))\nplot(request.security($, timeframe.isdaily ? \"1W\" : \"1D\", ta.sma(close, 2)))\nplot(request.security($, timeframe.period, close - open))\nplot(request.security($, \"1W\", 7 % 4))";
    for (declarations, symbol) in OWN {
        let session = |symbol: &str| {
            let body = body.replace('$', symbol);
            let program = compile(&format!("{HEAD}{declarations}{body}\n"));
            let mut session =
                IncrementalSession::new(&program, &data, &RunOptions::default()).expect("session");
            let mut ticks = Vec::new();
            for bar in 7..16 {
                for (step, price) in [(0, 200.0), (1, 190.0), (2, 210.0)] {
                    let mut next = tick(bar, price + bar as f64, step == 2);
                    next.open = 195.0;
                    next.time = data.time_at(6) + (bar as i64 - 6) * DAY_MS;
                    ticks.push(seen(&session.advance(&[next])));
                }
            }
            ticks
        };
        assert_eq!(session(symbol), session("syminfo.tickerid"), "{symbol}");
    }
}

/// The name that a request asks the host for, however the script gives its symbol
/// and timeframe. The host supplies that series alone.
#[test]
fn every_form_of_a_request_asks_for_the_same_name() {
    let mut data = days(20);
    data.syminfo.basecurrency = "A/B".into();
    data.syminfo.root = "A/B:C".into();
    let symbols = [
        "\"A/B:C\"",
        "constant",
        "symbol",
        "u ? \"X:Y\" : \"A/B:C\"",
        "syminfo.basecurrency + \":C\"",
        "syminfo.root + \"\"",
    ];
    let timeframes = [
        ("\"1W\"", "1W"),
        ("week", "1W"),
        ("u ? \"1D\" : \"1W\"", "1W"),
        ("timeframe.isdaily ? \"1W\" : \"1D\"", "1W"),
        ("timeframe.period", "1D"),
        ("own", "1D"),
        ("u ? \"1W\" : na", "1D"),
        ("timeframe.isdaily ? timeframe.period : \"1W\"", "1D"),
    ];
    // A price with a merge mode has the name of an expression, and a division has a
    // slash in its name.
    let expressions = [
        ("close", "", "close"),
        (
            "close",
            ", barmerge.gaps_on",
            "gaps_on/lookahead_off/s5:close",
        ),
        (
            "close / open",
            "",
            "gaps_off/lookahead_off/b/0(s5:close,s4:open)",
        ),
        (
            "close / open / low - 1",
            ", barmerge.gaps_on, barmerge.lookahead_on",
            "gaps_on/lookahead_on/b-0(b/0(b/0(s5:close,s4:open),s3:low),c3ff0000000000000)",
        ),
    ];
    for symbol in symbols {
        for (timeframe, text) in timeframes {
            for (expression, modes, tail) in expressions {
                // The host's series of a symbol that the script writes out has no modes.
                if symbol.starts_with('"') && tail.ends_with("/s5:close") {
                    continue;
                }
                let source = format!(
                    "{HEAD}u = input.bool(false)\nsymbol = input.symbol(\"A/B:C\")\nweek = input.timeframe(\"1W\")\nown = input.timeframe(\"\")\nsimple string constant = \"A/B:C\"\nplot(request.security({symbol}, {timeframe}, {expression}{modes}))\n"
                );
                let head = if tail == "close" {
                    "security"
                } else {
                    "security_expression"
                };
                let mut data = data.clone();
                let name = format!("{head}/A/B:C/{text}/{tail}");
                data.request_data.insert(name, vec![0.5; 20]);
                assert_eq!(
                    plots(&source, &data, &RunOptions::default())[0],
                    vec![Some(0.5); 20],
                    "{source}"
                );
            }
        }
    }
}

/// A host that supplies a series under the name that the request asks for keeps
/// it, also for the chart's own symbol. Each value of a tuple has its own name.
#[test]
fn a_series_that_the_host_supplies_is_read_before_the_charts_bars() {
    let mut data = days(20);
    for (name, value) in [
        ("security/NASDAQ:AAPL/1W/close", 1.0),
        ("security//1W/close", 2.0),
        ("security/AAPL/1W/close", 3.0),
        (
            "security_expression/NASDAQ:AAPL/1W/gaps_off/lookahead_off/h1(s5:close)",
            4.0,
        ),
        (
            "security_expression/AAPL/1W/gaps_off/lookahead_off/b%1(c401c000000000000,c4010000000000000)",
            -6.75,
        ),
    ] {
        data.request_data.insert(name.into(), vec![value; 20]);
    }
    let request = |symbol: &str, expression: &str| {
        plot(
            &format!(
                "u = input.bool(false)\nplot(request.security({symbol}, \"1W\", {expression}))"
            ),
            &data,
        )
    };
    let chart = |expression: &str| request("syminfo.tickerid", expression);
    for (symbol, value) in [
        ("u ? \"X:Y\" : syminfo.tickerid", 1.0),
        ("input.symbol(\"NASDAQ:AAPL\")", 1.0),
        ("input.symbol(\"\")", 2.0),
        ("u ? \"X:Y\" : \"\"", 2.0),
        ("syminfo.basecurrency + \"AAPL\"", 3.0),
    ] {
        assert_eq!(request(symbol, "close"), vec![Some(value); 20], "{symbol}");
        // The host has no series of the opens.
        assert_eq!(request(symbol, "open"), chart("open"), "{symbol}");
    }
    assert_eq!(
        request("u ? \"X:Y\" : syminfo.tickerid", "close[1]"),
        vec![Some(4.0); 20]
    );
    // `na` has no name that a host could supply.
    assert_eq!(request("u ? \"X:Y\" : na", "close"), chart("close"));
    // An int is cut from the host's float.
    assert_eq!(
        request("syminfo.basecurrency + \"AAPL\"", "7 % 4"),
        vec![Some(-6.0); 20]
    );
    assert_eq!(request("u ? \"X:Y\" : na", "7 % 4"), chart("7 % 4"));
    let source = format!(
        "{HEAD}u = input.bool(false)\n[a, b] = request.security(u ? \"X:Y\" : syminfo.tickerid, \"1W\", [close, open])\nplot(a)\nplot(b)\n"
    );
    assert_eq!(
        plots(&source, &data, &RunOptions::default()),
        [vec![Some(1.0); 20], chart("open")]
    );
}

/// The chart's own names are compared as they are, and a symbol that the script
/// writes out is the host's, also when it is one of them.
#[test]
fn only_the_charts_exact_names_read_the_chart() {
    let data = days(20);
    let weekly = plot(
        "plot(request.security(syminfo.tickerid, \"1W\", close))",
        &data,
    );
    let missing = vec![None; 20];
    for (symbol, expected) in [
        ("u ? \"X:Y\" : \"NASDAQ:AAPL\"", &weekly),
        ("u ? \"X:Y\" : \"nasdaq:aapl\"", &missing),
        ("u ? \"X:Y\" : \"BATS:AAPL\"", &missing),
        ("u ? \"X:Y\" : \" NASDAQ:AAPL\"", &missing),
        ("u ? \"X:Y\" : \"NASDAQ\"", &missing),
        ("syminfo.tickerid + \"=\"", &missing),
        ("\"NASDAQ:AAPL\"", &missing),
        ("\"AAPL\"", &missing),
        // Constants that the compiler does not fold are no other symbols.
        ("constant", &missing),
        ("constant + \"\"", &missing),
        ("chosen", &missing),
        ("empty", &weekly),
        ("missing", &weekly),
    ] {
        for expression in ["close", "close + 0"] {
            let request = plot(
                &format!(
                    "u = input.bool(false)\nsimple string constant = \"NASDAQ:AAPL\"\nk = 1\nchosen = switch k\n    1 => \"AAPL\"\n    => \"X:Y\"\nsimple string empty = \"\"\nstring missing = na\nplot(request.security({symbol}, \"1W\", {expression}))"
                ),
                &data,
            );
            assert_eq!(&request, expected, "{symbol} {expression}");
        }
    }
    // Each of the three names on its own, where they all differ.
    let mut listed = data.clone();
    listed.syminfo.tickerid = "BATS:AAPL.N".into();
    for symbol in [
        "\"BATS:AAPL.N\"",
        "\"NASDAQ:AAPL\"",
        "\"AAPL\"",
        "\"\"",
        "na",
    ] {
        let request = plot(
            &format!("u = input.bool(false)\nplot(request.security(u ? \"X:Y\" : {symbol}, \"1W\", close))"),
            &listed,
        );
        assert_eq!(request, weekly, "{symbol}");
    }
    // A chart without metadata still knows the names that the script builds from it.
    let bare = nineteen_daily_closes();
    let weekly = plot(
        "plot(request.security(syminfo.tickerid, \"1W\", close))",
        &bare,
    );
    for symbol in [
        "syminfo.prefix + \":\" + syminfo.ticker",
        "timeframe.isdaily ? syminfo.tickerid : \"X:Y\"",
    ] {
        let request = plot(
            &format!("plot(request.security({symbol}, \"1W\", close))"),
            &bare,
        );
        assert_eq!(request, weekly, "{symbol}");
    }
}

/// The length of an empty timeframe is the chart's, so a symbol chosen by it is no
/// constant, also when the compiler does not fold the empty string.
#[test]
fn a_symbol_chosen_by_the_length_of_an_empty_timeframe_is_worked_out() {
    let mut data = days(20);
    // Not a daily chart, whose length an empty string once had by chance.
    data.timeframe = "60".into();
    for (bar, time) in data.time.iter_mut().enumerate() {
        *time = 1_700_006_400_000 + bar as i64 * 3_600_000;
    }
    let read = |symbol: &str, expression: &str| {
        plot(
            &format!(
                "blank = input.timeframe(\"\")\nsimple string held = \"\"\nsimple string hour = \"60\"\nk = 1\nchosen = switch k\n    1 => \"\"\n    => \"D\"\nspaces = switch k\n    1 => \"  \"\n    => \"D\"\nwritten = switch k\n    1 => \"60\"\n    => \"D\"\nplot(request.security({symbol}, \"240\", {expression}))"
            ),
            &data,
        )
    };
    for expression in ["close", "close + 0"] {
        let charts = read("syminfo.tickerid", expression);
        assert!(charts.iter().any(Option::is_some));
        for argument in ["", "\"\"", "blank", "held", "chosen", "spaces"] {
            let choice = format!("timeframe.in_seconds({argument}) == 3600");
            for symbol in [
                format!("{choice} ? \"NASDAQ:AAPL\" : \"X:Y\""),
                format!("{choice} ? \"AAPL\" : \"X:Y\""),
            ] {
                assert_eq!(read(&symbol, expression), charts, "{symbol} {expression}");
            }
            let other = format!("{choice} ? \"X:Y\" : \"NASDAQ:AAPL\"");
            assert_eq!(read(&other, expression), vec![None; 20], "{other}");
        }
        // The length of a written timeframe is a constant, and so is the symbol.
        for argument in ["\"60\"", "hour", "written"] {
            let symbol =
                format!("timeframe.in_seconds({argument}) == 3600 ? \"NASDAQ:AAPL\" : \"X:Y\"");
            assert_eq!(read(&symbol, expression), vec![None; 20], "{symbol}");
        }
    }
}

/// A symbol input that is the symbol itself follows the run, as the input's other
/// uses do. A host that does not follow the input supplies the series of its default.
/// That one is read when there is none for the choice, also when the choice is the
/// chart's own symbol, and on a timeframe below the chart's.
#[test]
fn a_symbol_input_reads_the_symbol_that_the_run_chooses() {
    let supplied = |symbols: &[(&str, f64)]| {
        let mut data = days(20);
        for (symbol, value) in symbols {
            for name in [
                format!("security/{symbol}/1W/close"),
                format!("security/{symbol}/60/close"),
                format!("security_expression/{symbol}/1W/gaps_off/lookahead_off/h1(s5:close)"),
                format!("security_expression/{symbol}/60/gaps_off/lookahead_off/h1(s5:close)"),
            ] {
                data.request_data.insert(name, vec![*value; 20]);
            }
        }
        data
    };
    let both = supplied(&[("X:Y", 5.0), ("A/B", 9.0)]);
    let chosen = supplied(&[("A/B", 9.0)]);
    let host = |value: f64| vec![Some(value); 20];
    for expression in ["close", "close[1]"] {
        let request = |data: &MarketData, timeframe: &str, options: &RunOptions| {
            let source = format!(
                "{HEAD}s = input.symbol(\"X:Y\")\nplot(request.security(s, \"{timeframe}\", {expression}))\n"
            );
            plots(&source, data, options).remove(0)
        };
        let choice = |symbol: &str| with_inputs(&[(0, text(symbol))]);
        for timeframe in ["1W", "60"] {
            let default = request(&both, timeframe, &RunOptions::default());
            assert_eq!(default, host(5.0), "{expression} {timeframe}");
            // A choice of the wrong kind leaves the default, as in the script.
            let wrong = with_inputs(&[(0, InputValue::Int(3))]);
            assert_eq!(request(&both, timeframe, &wrong), host(5.0));
            for data in [&both, &chosen] {
                assert_eq!(request(data, timeframe, &choice("A/B")), host(9.0));
            }
            for symbol in ["C:D", "NASDAQ:AAPL", "AAPL", ""] {
                assert_eq!(
                    request(&both, timeframe, &choice(symbol)),
                    host(5.0),
                    "{expression} {timeframe} {symbol:?}"
                );
            }
            let missing = request(&chosen, timeframe, &choice("C:D"));
            assert_eq!(missing, vec![None; 20], "{expression} {timeframe}");
        }
        let chart = plot(
            &format!("plot(request.security(syminfo.tickerid, \"1W\", {expression}))"),
            &chosen,
        );
        for symbol in ["NASDAQ:AAPL", "AAPL", ""] {
            assert_eq!(request(&chosen, "1W", &choice(symbol)), chart, "{symbol:?}");
        }
    }
}

/// The series of an input's default stands in for the symbol that the run selects
/// only while no request asks for that series itself. A host that follows the inputs
/// supplies it for such a request alone.
#[test]
fn a_default_does_not_stand_in_when_a_request_asks_for_its_series() {
    let supplied = |names: &[&str]| {
        let mut data = days(20);
        for name in names {
            data.request_data.insert((*name).into(), vec![5.0; 20]);
        }
        data
    };
    let price = "security/X:Y/1W/close";
    let compound = "security_expression/X:Y/1W/gaps_off/lookahead_off/h1(s5:close)";
    let head = "a = input.symbol(\"X:Y\")\nb = input.symbol(\"C:D\")\nn = input.int(0)\n";
    for (expression, name) in [("close", price), ("close[1]", compound)] {
        let run = |other: &str, a: &str, names: &[&str]| {
            let source = format!(
                "{HEAD}{head}plot(request.security(a, \"1W\", {expression}))\nplot({other})\n"
            );
            let options = with_inputs(&[(0, text(a)), (1, text("X:Y"))]);
            plots(&source, &supplied(names), &options)
        };
        let chart = plot(
            &format!("plot(request.security(syminfo.tickerid, \"1W\", {expression}))"),
            &days(20),
        );
        let (host, missing) = (vec![Some(5.0); 20], vec![None; 20]);
        for other in [
            format!("request.security(b, \"1W\", {expression})"),
            format!("request.security(\"X:Y\", \"1W\", {expression})"),
            format!("request.security(n == 0 ? \"X:Y\" : \"C:D\", \"1W\", {expression})"),
            format!("request.security(b, timeframe.isdaily ? \"1W\" : \"1D\", {expression})"),
        ] {
            for (a, expected) in [("NASDAQ:AAPL", &chart), ("", &chart), ("E:F", &missing)] {
                let plots = run(&other, a, &[name]);
                assert_eq!(&plots[0], expected, "{a:?} {other}");
                assert_eq!(plots[1], host, "{a:?} {other}");
            }
        }
        // These ask for other series, or cannot be worked out, and never run.
        for other in [
            format!("request.security(b, \"1D\", {expression})"),
            "request.security(b, \"1W\", open)".to_owned(),
            format!("request.security(input.symbol(\"Y:Z\"), \"1W\", {expression})"),
            format!("bar_index < 0 ? request.security(b, str.tostring(5 % n), {expression}) : 0.0"),
        ] {
            for a in ["NASDAQ:AAPL", "", "E:F"] {
                assert_eq!(run(&other, a, &[name])[0], host, "{a:?} {other}");
            }
        }
    }
    // The names that the requests ask for count against the memory limit once.
    let long = "L".repeat(500);
    let names = [
        "security/E:F/1W/close".to_owned(),
        "security/E:F/1W/open".to_owned(),
        format!("security/{long}/1W/close"),
    ];
    let program = compile(&format!(
        "{HEAD}a = input.symbol(\"X:Y\")\nplot(request.security(a, \"1W\", close))\nplot(request.security(a, \"1W\", open))\nplot(request.security(\"{long}\", \"1W\", close))\n"
    ));
    let data = supplied(&[price, "security/X:Y/1W/open"]);
    let bytes = |a: &str| {
        least(|limit| {
            let options = RunOptions {
                max_vm_bytes_per_run: limit as usize,
                ..with_inputs(&[(0, text(a))])
            };
            run(&program, &data, &options).errors.is_empty()
        })
    };
    let counted: usize = names.iter().map(String::len).sum();
    assert_eq!(bytes("E:F") - bytes("X:Y"), counted as u64);
}

/// A length that the script calculates from inputs keeps its default in the name of
/// another symbol's series. A run that reads such a series neither checks the length
/// of the inputs nor reserves memory for it. On the chart's bars the length follows
/// the inputs, and one out of its range stops the run on the bar that reads the
/// request. For `syminfo.tickerid` only the length of `ta.ema`, and one in an expression
/// that runs as a program, wait for that bar. The others stop the run ahead of it.
#[test]
fn a_calculated_length_counts_only_when_the_chart_is_read() {
    let data = days(40);
    for (call, name) in [
        ("ta.sma(close, n - 5)", "t6:ta.sma:5(s5:close)"),
        ("ta.change(close, n - 5)", "t9:ta.change:5(s5:close)"),
        ("ta.ema(close, n - 5)", "t6:ta.ema:5(s5:close)"),
        ("ta.rsi(close, n - 5)", "t6:ta.rsi:5(s5:close)"),
        ("ta.wma(close, n - 5)", "t6:ta.wma:5(s5:close)"),
        ("ta.vwma(close, n - 5)", "t7:ta.vwma:5(s5:close)"),
        ("ta.hma(close, n - 5)", "t6:ta.hma:5(s5:close)"),
        ("ta.atr(n - 5)", "t6:ta.atr:5(c0000000000000000)"),
    ] {
        let program = |symbol: &str| {
            compile(&format!(
                "{HEAD}n = input.int(10)\ns = input.symbol(\"X:Y\")\nplot(bar_index >= 3 ? request.security({symbol}, \"1W\", {call}) : 0.0)\n"
            ))
        };
        let options =
            |symbol: &str, n: i64| with_inputs(&[(0, InputValue::Int(n)), (1, text(symbol))]);
        let mut supplied = data.clone();
        let name = format!("security_expression/X:Y/1W/gaps_off/lookahead_off/{name}");
        supplied.request_data.insert(name, vec![42.0; 40]);
        for symbol in ["s", "timeframe.isdaily ? s : \"A:B\""] {
            let worked_out = program(symbol);
            assert_eq!(worked_out.ta_input_bindings, [], "{call}");
            assert_eq!(worked_out.ta_input_formulas, [], "{call}");
            // Another symbol: a length out of range, and the longest one.
            let mut bytes = Vec::new();
            for n in [10, 5, -5, 100_005] {
                let options = options("X:Y", n);
                let outcome = run(&worked_out, &supplied, &options);
                assert_eq!(outcome.errors, [], "{call} {n}");
                assert_eq!(
                    floats(&outcome.plots[0].values)[3..],
                    vec![Some(42.0); 37],
                    "{call} {n}"
                );
                bytes.push(least(|limit| {
                    let options = RunOptions {
                        max_vm_bytes_per_run: limit as usize,
                        ..options.clone()
                    };
                    run(&worked_out, &supplied, &options).errors.is_empty()
                }));
            }
            assert_eq!(bytes, vec![bytes[0]; 4], "{call}");
            // The chart's symbol: the length that the inputs give.
            let direct = program("syminfo.tickerid");
            for n in [10, 8] {
                let options = options("NASDAQ:AAPL", n);
                let outcome = run(&worked_out, &data, &options);
                assert_eq!(
                    seen(&outcome),
                    seen(&run(&direct, &data, &options)),
                    "{call} {n}"
                );
            }
            let outcome = run(&worked_out, &data, &options("NASDAQ:AAPL", 5));
            let error = &outcome.errors[0];
            assert_eq!(error.kind, RuntimeErrorKind::InvalidTaLength, "{call}");
            assert_eq!(error.bar_index, Some(3), "{call}");
            let function = call.split('(').next().unwrap();
            assert_eq!(
                error.message,
                format!(
                    "request.security {function} calculated length 0 from inputs {{0}} is out of range"
                )
            );
            let outcome = run(&direct, &data, &options("NASDAQ:AAPL", 5));
            let error = &outcome.errors[0];
            assert_eq!(error.kind, RuntimeErrorKind::InvalidTaLength, "{call}");
            let waits = function == "ta.ema";
            assert_eq!(error.bar_index, waits.then_some(3), "{call}");
        }
    }
    let program = compile(&format!(
        "{HEAD}n = input.int(10)\nplot(bar_index >= 3 ? request.security(syminfo.tickerid, \"1W\", ta.highest(high, n - 5)) : 0.0)\n"
    ));
    assert_eq!(program.request_programs.len(), 1);
    let error = run(&program, &data, &with_inputs(&[(0, InputValue::Int(5))]))
        .errors
        .remove(0);
    assert_eq!(error.kind, RuntimeErrorKind::InvalidTaLength);
    assert_eq!(error.bar_index, Some(3));
}

// ---------------------------------------------------------------------------
// Stored programs
// ---------------------------------------------------------------------------

fn hex(text: &str) -> String {
    text.bytes().map(|byte| format!("{byte:02x}")).collect()
}

/// `program` with every selector and timeframe tree passed through `change`.
fn rewritten(mut program: CsilProgram, change: impl Fn(&str) -> String) -> CsilProgram {
    for instr in &mut program.functions[0].code {
        match instr {
            CsilInstr::ReadSecurity {
                selector,
                timeframe_expr,
                ..
            }
            | CsilInstr::ReadSecurityExpr {
                selector,
                timeframe_expr,
                ..
            } => {
                for text in [selector, timeframe_expr].into_iter().flatten() {
                    *text = change(text);
                }
            }
            CsilInstr::ReadRequest { selector, .. } => *selector = change(selector),
            _ => {}
        }
    }
    program
}

/// A tree that a program should not hold stops the run with a reason. It never
/// reads another symbol or timeframe instead.
#[test]
fn a_malformed_tree_stops_the_run() {
    let data = days(6);
    let deep = |levels: usize| {
        let nested = "{\"kind\":\"unary\",\"op\":\"neg\",\"operand\":".repeat(levels);
        format!("{nested}{{\"kind\":\"na\"}}{}", "}".repeat(levels))
    };
    let call = |function: &str, args: &str| {
        format!("{{\"kind\":\"call\",\"function\":\"{function}\",\"args\":[{args}]}}")
    };
    let (na, one) = (
        "{\"kind\":\"na\"}",
        "{\"kind\":\"value\",\"value\":{\"Int\":1}}",
    );
    for (tree, why) in [
        (
            call("syminfo.mintick", ""),
            "this runtime does not know `syminfo.mintick` with 0 argument(s) in it",
        ),
        (
            call("bar_index", ""),
            "this runtime does not know `bar_index` with 0 argument(s) in it",
        ),
        (
            call("str.upper", na),
            "this runtime does not know `str.upper` with 1 argument(s) in it",
        ),
        (
            call("str.tostring", &format!("{one},{na}")),
            "this runtime does not know `str.tostring` with 2 argument(s) in it",
        ),
        (
            "{\"kind\":\"input\",\"input\":9}".into(),
            "input 9 is not a string, an int or a bool input",
        ),
        (
            "{\"kind\":\"input\",\"input\":0}".into(),
            "input 0 is not a string, an int or a bool input",
        ),
        (one.into(), "it gives int, not a string"),
        (
            "{\"kind\":\"value\",\"value\":{\"Float\":1.5}}".into(),
            "it holds a constant that is not a string, an int or a bool",
        ),
        (
            format!("{{\"kind\":\"binary\",\"op\":\"div\",\"lhs\":{one},\"rhs\":{one}}}"),
            "it divides, which gives a float",
        ),
        (
            format!("{{\"kind\":\"binary\",\"op\":\"add\",\"lhs\":{one},\"rhs\":{{\"kind\":\"value\",\"value\":{{\"String\":\"x\"}}}}}}"),
            "it mixes values of different types",
        ),
        (
            "{\"kind\":\"now\"}".into(),
            "its tree is malformed, or nested more than 127 levels deep",
        ),
        (
            deep(127),
            "its tree is malformed, or nested more than 127 levels deep",
        ),
    ] {
        for (argument, body) in [
            (
                "timeframe",
                "plot(request.security(syminfo.tickerid, timeframe.isdaily ? \"1W\" : \"1D\", close))",
            ),
            (
                "timeframe",
                "plot(request.security(\"X:Y\", timeframe.isdaily ? \"1W\" : \"1D\", close + 1))",
            ),
            (
                "symbol",
                "plot(request.security(timeframe.isdaily ? \"X:Y\" : \"A:B\", \"1D\", close))",
            ),
            (
                "symbol",
                "plot(request.security(timeframe.isdaily ? \"X:Y\" : \"A:B\", \"1D\", close + 1))",
            ),
        ] {
            let source = format!("{HEAD}f = input.float(1.5)\n{body}\n");
            let program = rewritten(compile(&source), |text| {
                let Some((before, after)) = text.split_once("@run_expr+") else {
                    return text.to_owned();
                };
                let rest = after.find('/').map_or("", |at| &after[at..]);
                format!("{before}@run_expr+{}{rest}", hex(&tree))
            });
            let outcome = run(&program, &data, &RunOptions::default());
            assert_eq!(outcome.errors.len(), 1, "{tree} {body}");
            assert_eq!(
                outcome.errors[0].message,
                format!("`request.security` {argument} cannot be worked out: {why}"),
                "{tree} {body}"
            );
        }
    }
    // One level less is a tree that gives something.
    let source = format!(
        "{HEAD}plot(request.security(syminfo.tickerid, timeframe.isdaily ? \"1W\" : \"1D\", close))\n"
    );
    let program = rewritten(compile(&source), |_| {
        format!("@run_expr+{}", hex(&deep(126)))
    });
    let outcome = run(&program, &data, &RunOptions::default());
    assert_eq!(outcome.errors, []);
    for text in ["@run_expr+7", "@run_expr+zz", "timeframe"] {
        let program = rewritten(compile(&source), |_| text.into());
        let outcome = run(&program, &data, &RunOptions::default());
        assert_eq!(
            outcome.errors[0].kind,
            RuntimeErrorKind::InvalidProgram,
            "{text}"
        );
    }
}

/// Neither does a symbol that a program should not hold. The validator refuses
/// most of these programs before they run.
#[test]
fn a_malformed_symbol_stops_the_run() {
    let source = format!(
        "{HEAD}n = input.int(1)\ns = input.symbol(\"X:Y\")\nplot(close * n)\nlog.info(s)\n"
    );
    let program = compile(&source);
    let mut vm = crate::Vm::new(&program, &days(3), &RunOptions::default()).expect("a run");
    for (selector, input, why) in [
        (
            "security/A:B/1D/close",
            Some(1),
            "the program does not name the default of its input",
        ),
        (
            "dividends/X:Y",
            Some(1),
            "the program does not name the default of its input",
        ),
        (
            "security/X:Y/1D/close",
            Some(0),
            "input 0 is not a string input",
        ),
        (
            "security/X:Y/1D/close",
            Some(9),
            "input 9 is not a string input",
        ),
        (
            "security/@basecurrency+5/1D/close",
            None,
            "its text is not in hex",
        ),
        (
            "security/@basecurrency+ff/1D/close",
            None,
            "its text is not in hex",
        ),
    ] {
        let error = vm
            .read_host_series(selector, input, None, 0)
            .expect_err(selector);
        assert_eq!(error.kind, RuntimeErrorKind::InvalidProgram, "{selector}");
        assert_eq!(
            error.message,
            format!("`request.security` symbol cannot be worked out: {why}"),
            "{selector}"
        );
    }
}

/// A program from an older compiler reads the chart for a price of a symbol that
/// is worked out to be the chart's. For a compound expression it holds only the
/// host's name, and reads `na` as before.
#[test]
fn a_program_from_before_abi_6_still_runs() {
    let data = days(20);
    let source = |expression: &str| {
        format!(
            "{HEAD}u = input.bool(false)\nplot(request.security(u ? \"X:Y\" : \"NASDAQ:AAPL\", \"1W\", {expression}))\n"
        )
    };
    let mut plain = compile(&source("close"));
    assert_eq!(plain.header.runtime_abi_version, 6);
    plain.header.runtime_abi_version = 0;
    pinewasm_csil::validate(&plain).expect("the program as an older compiler wrote it");
    let weekly = plot(
        "plot(request.security(syminfo.tickerid, \"1W\", close))",
        &data,
    );
    let outcome = run(&plain, &data, &RunOptions::default());
    assert_eq!(floats(&outcome.plots[0].values), weekly);

    let mut compound = compile(&source("close + 1"));
    assert_eq!(compound.header.runtime_abi_version, 6);
    for instr in &mut compound.functions[0].code {
        if let CsilInstr::ReadSecurityExpr {
            selector: Some(selector),
            ..
        } = instr
        {
            *instr = CsilInstr::ReadRequest {
                func: pinewasm_hir::RequestFunc::SecurityExpression,
                selector: selector.clone(),
            };
        }
    }
    compound.functions[0].budget_reference = None;
    compound.header.runtime_abi_version = 0;
    pinewasm_csil::validate(&compound).expect("the program as an older compiler wrote it");
    let outcome = run(&compound, &data, &RunOptions::default());
    assert_eq!(outcome.errors, []);
    assert_eq!(floats(&outcome.plots[0].values), vec![None; 20]);
    let mut supplied = data.clone();
    supplied.request_data.insert(
        "security_expression/NASDAQ:AAPL/1W/gaps_off/lookahead_off/b+0(s5:close,c3ff0000000000000)"
            .into(),
        vec![8.0; 20],
    );
    let outcome = run(&compound, &supplied, &RunOptions::default());
    assert_eq!(floats(&outcome.plots[0].values), vec![Some(8.0); 20]);
}

/// The linked modules run a request through the same code, one instruction at a
/// time, and take the decision with them.
#[test]
fn a_host_site_reads_the_chart_for_the_charts_own_symbol() {
    let source = format!(
        "{HEAD}s = input.symbol(\"\")\nplot(request.security(s, timeframe.period, close))\nplot(request.security(s, timeframe.period, close - open))\n"
    );
    let program = std::sync::Arc::new(compile(&source));
    let options = std::sync::Arc::new(RunOptions::default());
    let data = prices(data_from_close(&[1.0; 5]));
    let expected = plots(&source, &data, &options);
    let sites: Vec<usize> = (0..)
        .zip(&program.main().code)
        .filter(|(_, instr)| {
            matches!(
                instr,
                CsilInstr::ReadSecurity { .. } | CsilInstr::ReadSecurityExpr { .. }
            )
        })
        .map(|(pc, _)| pc)
        .collect();
    let mut state = crate::AotVmState::new(&program, data, &options, 5);
    crate::request_resolutions::take();
    for bar in 0..5 {
        let mut vm = crate::Vm::from_aot_state(&program, &options, 5, bar, &mut state);
        let mut budget = u64::MAX;
        for (site, expected) in sites.iter().zip(&expected) {
            vm.exec_host_site(*site, &mut budget).expect("the request");
            let value = vm.stack.pop().map(|value| floats(&[value]));
            assert_eq!(value, Some(vec![expected[bar]]), "bar {bar}");
        }
        vm.into_aot_state(&mut state);
    }
    // A timeframe and a symbol for each of the two.
    assert_eq!(crate::request_resolutions::take(), 4);
}
