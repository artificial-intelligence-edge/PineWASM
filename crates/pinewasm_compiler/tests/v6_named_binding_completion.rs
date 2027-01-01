//! The built-ins that bind only positionally also accept their parameter
//! names: the ten type casts (`x`), `timestamp` (each overload's names,
//! including `dateString`), `alertcondition` (skipping `title` by name),
//! `str.format_time` (skipping `format` by name), `log.*` (`message`, or
//! `formatString` with its values), the numbered names of the built-ins that
//! repeat their last parameter (`arg0`, `number0`) and the
//! `footprint.*`/`volume_row.*` accessors (`id`, `price`). Every named form must
//! behave exactly like its positional form, and an unknown name is still
//! rejected. The one exception is a value that must be known at compile time.
use pinewasm_compiler::{compile, compile_and_run, CompileOptions, MarketData, RunOptions};

fn source(body: &str) -> String {
    format!("//@version=6\nindicator(\"Named binding\")\n{body}\n")
}

fn market() -> MarketData {
    let bars = 4;
    MarketData {
        open: vec![10.0, 11.0, 12.0, 13.0],
        high: vec![12.0, 13.0, 14.0, 15.0],
        low: vec![9.0, 10.0, 11.0, 12.0],
        close: vec![11.0, 12.0, 11.5, 14.0],
        volume: vec![100.0; bars],
        time: (0..bars as i64)
            .map(|i| 1_700_000_000_000 + i * 86_400_000)
            .collect(),
        ..MarketData::default()
    }
}

/// Compile and run `body`, requiring success and no runtime error. Bodies
/// compare a named form with its positional form inside the script and raise
/// `runtime.error` on any difference, so a passing run is the equivalence.
fn assert_runs(body: &str) -> pinewasm_compiler::RunResult {
    let result = compile_and_run(
        &source(body),
        &market(),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    let compile = result.compile.as_ref().expect("compile result");
    assert!(compile.success, "{body}\n{:?}", compile.diagnostics);
    assert!(
        result.runtime_errors.is_empty(),
        "{body}\n{:?}",
        result.runtime_errors
    );
    assert_eq!(result.bars_executed, 4, "{body}");
    result
}

fn assert_rejected(body: &str, code: &str) {
    let result = compile(&source(body), CompileOptions::default());
    assert!(!result.success, "unexpectedly accepted: {body}");
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.is_error() && d.code.as_deref() == Some(code)),
        "{body}: expected {code}, got {:?}",
        result.diagnostics
    );
}

#[test]
fn scalar_casts_bind_x_by_name() {
    assert_runs(
        "a = int(x = 7.9)\n\
         b = float(x = 7)\n\
         c = bool(x = 1)\n\
         d = color(x = color.red)\n\
         e = string(x = 12)\n\
         if a != int(7.9) or b != float(7) or c != bool(1) or d != color(color.red) or e != string(12)\n\
         \x20   runtime.error(\"named cast differs\")\n\
         plot(a + b)",
    );
}

#[test]
fn drawing_casts_bind_x_by_name() {
    assert_runs(
        "var line ln = line(x = na)\n\
         var label lb = label(x = na)\n\
         var box bx = box(x = na)\n\
         var table tb = table(x = na)\n\
         var linefill lf = linefill(x = na)\n\
         l2 = line(x = line.new(bar_index, close, bar_index + 1, close))\n\
         plot(na(ln) and na(lb) and na(bx) and na(tb) and na(lf) and not na(l2) ? 1 : 0)",
    );
}

#[test]
fn casts_reject_other_names_and_extra_arguments() {
    assert_rejected("plot(float(value = 1))", "E0228");
    assert_rejected("plot(float(1, 2))", "E0204");
    assert_rejected("plot(float())", "E0204");
}

#[test]
fn timestamp_binds_each_overloads_names() {
    assert_runs(
        "a = timestamp(year = 2024, month = 3, day = 9)\n\
         b = timestamp(day = 9, month = 3, year = 2024, minute = 5)\n\
         c = timestamp(timezone = \"UTC+2\", year = 2024, month = 3, day = 9, hour = 1)\n\
         d = timestamp(\"UTC+2\", year = 2024, month = 3, day = 9, hour = 1)\n\
         e = timestamp(dateString = \"27 Dec 2024 09:30 -0500\")\n\
         if a != timestamp(2024, 3, 9) or b != timestamp(2024, 3, 9, 0, 5) or c != timestamp(\"UTC+2\", 2024, 3, 9, 1) or d != c or e != timestamp(\"27 Dec 2024 09:30 -0500\")\n\
         \x20   runtime.error(\"named timestamp differs\")\n\
         plot(a)",
    );
}

#[test]
fn timestamp_timezone_form_takes_optional_clock_fields() {
    // `hour`, `minute` and `second` are optional in the timezone form too,
    // defaulting to 0.
    assert_runs(
        "a = timestamp(\"UTC+2\", 2024, 3, 9)\n\
         if a != timestamp(\"UTC+2\", 2024, 3, 9, 0, 0, 0)\n\
         \x20   runtime.error(\"omitted clock fields differ\")\n\
         plot(a)",
    );
}

#[test]
fn timestamp_rejects_names_from_another_overload_or_unknown_names() {
    // `date_string` is not a parameter name; the parameter is `dateString`.
    assert_rejected(
        "plot(timestamp(date_string = \"27 Dec 2024 09:30 -0500\"))",
        "E0228",
    );
    assert_rejected("plot(timestamp(year = 2024, month = 3, dia = 9))", "E0228");
    assert_rejected("plot(timestamp(year = 2024, month = 3))", "E0204");
}

#[test]
fn timestamp_names_fix_the_overload_and_its_argument_types() {
    // The names select the overload; a value of the wrong type is rejected
    // rather than reinterpreted as another overload's fields.
    assert_rejected(
        "plot(timestamp(timezone = 2024, year = 3, month = 9, day = 1))",
        "E0205",
    );
    assert_rejected(
        "plot(timestamp(timezone = 2024, year = 3, month = 9))",
        "E0204",
    );
    assert_rejected(
        "plot(timestamp(year = \"UTC+1\", month = 2024, day = 3, hour = 9))",
        "E0205",
    );
    assert_rejected(
        "plot(timestamp(year = \"27 Dec 2024 09:30 -0500\"))",
        "E0204",
    );
    assert_rejected(
        "plot(timestamp(timezone = \"27 Dec 2024 09:30 -0500\"))",
        "E0204",
    );
    assert_rejected("plot(timestamp(dateString = 2024))", "E0205");
}

#[test]
fn timestamp_arity_errors_analyze_each_argument_once() {
    for call in [
        "plot(timestamp(year = undefined_x, month = 3))",
        "plot(timestamp(undefined_x, 3))",
    ] {
        let result = compile(&source(call), CompileOptions::default());
        let unknown = result
            .diagnostics
            .iter()
            .filter(|d| d.code.as_deref() == Some("E0201"))
            .count();
        assert_eq!(unknown, 1, "{call}: {:?}", result.diagnostics);
    }
}

#[test]
fn alertcondition_skips_title_by_name() {
    let named = assert_runs(
        "alertcondition(close > open, message = \"up\")\n\
         plot(close)",
    );
    let positional = assert_runs(
        "alertcondition(close > open, \"\", \"up\")\n\
         plot(close)",
    );
    assert_eq!(named.alerts, positional.alerts);
    assert!(
        !named.alerts.is_empty(),
        "the condition fires on rising bars"
    );
    assert_rejected("alertcondition(close > open, text = \"up\")", "E0228");
    assert_rejected("alertcondition(title = \"t\")", "E0204");
}

#[test]
fn str_format_time_skips_format_by_name() {
    assert_runs(
        "a = str.format_time(time, timezone = \"UTC\")\n\
         b = str.format_time(time, \"yyyy-MM-dd'T'HH:mm:ssZ\", \"UTC\")\n\
         c = str.format_time(time = time, format = \"yyyy\", timezone = \"UTC\")\n\
         if a != b or c != str.format_time(time, \"yyyy\", \"UTC\")\n\
         \x20   runtime.error(\"named format_time differs\")\n\
         plot(close)",
    );
}

#[test]
fn log_functions_accept_either_overload_name() {
    let named = assert_runs(
        "log.info(formatString = \"bar {0}\")\n\
         log.warning(message = \"plain\")\n\
         plot(close)",
    );
    let positional = assert_runs(
        "log.info(\"bar {0}\")\n\
         log.warning(\"plain\")\n\
         plot(close)",
    );
    assert_eq!(named.logs, positional.logs);
    assert_rejected("log.info(text = \"x\")\nplot(close)", "E0228");
}

/// The messages of the log lines of the first bar.
fn first_bar_logs(body: &str) -> Vec<String> {
    let logs = assert_runs(body).logs;
    let first = logs.iter().filter(|entry| entry.bar == 0);
    first.map(|entry| entry.message.clone()).collect()
}

#[test]
fn log_values_bind_by_numbered_name() {
    for function in ["log.info", "log.warning", "log.error"] {
        let messages = first_bar_logs(&format!(
            "{function}(formatString = \"{{0}}-{{1}}\", arg0 = 1, arg1 = \"x\")\n\
             {function}(\"{{0}}-{{1}}\", arg0 = 2, arg1 = \"y\")\n\
             {function}(\"{{0}}-{{1}}\", 3, arg1 = true)\n\
             {function}(arg1 = 5, formatString = \"{{0}}-{{1}}\", arg0 = 4)\n\
             {function}(\"{{0}}\", arg0 = close)\n\
             plot(close)"
        ));
        assert_eq!(
            messages,
            ["1-x", "2-y", "3-true", "4-5", "11"],
            "{function}"
        );
    }
}

#[test]
fn str_format_values_bind_by_numbered_name() {
    let messages = first_bar_logs(
        "log.info(str.format(\"{0}-{1}\", arg0 = 1, arg1 = \"x\"))\n\
         log.info(str.format(arg2 = 3, arg0 = 1, formatString = \"{2}{1}{0}\", arg1 = 2))\n\
         log.info(str.format(\"{0}{1}{2}\", 7, 8, arg2 = 9))\n\
         log.info(str.format(\"{0}\", arg = 6))\n\
         log.info(str.format(\"{0}{1}\", arg1 = 5, arg = 4))\n\
         plot(close)",
    );
    assert_eq!(messages, ["1-x", "321", "789", "6", "45"]);
}

#[test]
fn numeric_and_array_values_bind_by_numbered_name() {
    let messages = first_bar_logs(
        "log.info(str.tostring(math.max(number0 = 1, number1 = 2, number2 = 3)))\n\
         log.info(str.tostring(math.min(5, 4, number3 = 2, number2 = 3)))\n\
         log.info(str.tostring(math.avg(1, number1 = 2, number2 = 6)))\n\
         log.info(str.tostring(array.from(arg0 = 1, arg1 = 2)))\n\
         log.info(str.tostring(array.from(arg2 = 3, arg1 = 2, arg0 = 1.5)))\n\
         log.info(str.tostring(array.from(7, 8, arg2 = 9)))\n\
         log.info(str.tostring(array.from(arg0 = na, arg1 = 2.5)))\n\
         log.info(\"{0}{1}\", arg1 = array.from(arg0 = 4), arg0 = \"a\")\n\
         plot(close)",
    );
    assert_eq!(
        messages,
        [
            "3",
            "2",
            "3",
            "[1, 2]",
            "[1.5, 2, 3]",
            "[7, 8, 9]",
            "[NaN, 2.5]",
            "a[4]"
        ]
    );
}

#[test]
fn numbered_names_compile_to_the_positional_form() {
    for (named, positional) in [
        (
            "log.info(formatString = \"{0}{1}\", arg1 = high, arg0 = close)",
            "log.info(\"{0}{1}\", close, high)",
        ),
        (
            "plot(str.length(str.format(\"{0}{1}\", arg1 = high, arg0 = close)))",
            "plot(str.length(str.format(\"{0}{1}\", close, high)))",
        ),
        (
            "plot(math.max(open, number2 = high, number1 = close))",
            "plot(math.max(open, close, high))",
        ),
        (
            "plot(array.size(array.from(arg1 = high, arg0 = close)))",
            "plot(array.size(array.from(close, high)))",
        ),
    ] {
        let csil = |body: &str| {
            let body = format!("{body}\nplot(close)");
            let result = compile(&source(&body), CompileOptions::all());
            assert!(result.success, "{body}\n{:?}", result.diagnostics);
            let text = result.csil_text.expect("CSIL text");
            // Each line ends with the source range, which differs.
            let code = text.lines().map(|line| line.split(" ; ").next().unwrap());
            code.map(str::trim_end).collect::<Vec<_>>().join("\n")
        };
        assert_eq!(csil(named), csil(positional), "{named}");
    }
}

/// Named values run in the order of the parameters, like all named arguments.
#[test]
fn numbered_values_run_in_parameter_order() {
    let messages = first_bar_logs(
        "array<string> seen = array.new<string>()\n\
         note(string label) =>\n\
         \x20   array.push(seen, label)\n\
         \x20   label\n\
         log.info(arg1 = note(\"c\"), arg0 = note(\"b\"), formatString = note(\"a\") + \"{0}{1}\")\n\
         text = str.format(arg1 = note(\"f\"), arg0 = note(\"e\"), formatString = note(\"d\") + \"{0}{1}\")\n\
         letters = array.from(arg1 = note(\"h\"), arg0 = note(\"g\"))\n\
         log.info(text + array.join(letters, \"\"))\n\
         log.info(array.join(seen, \"\"))\n\
         plot(close)",
    );
    assert_eq!(messages, ["abc", "defgh", "abcdefgh"]);
}

fn error_messages(body: &str) -> Vec<String> {
    let result = compile(&source(body), CompileOptions::default());
    let errors = result.diagnostics.iter().filter(|d| d.is_error());
    errors
        .map(|d| format!("{} {}", d.code.as_deref().unwrap_or_default(), d.message))
        .collect()
}

#[test]
fn numbered_names_must_be_consecutive_known_and_unique() {
    for (call, expected) in [
        (
            "log.info(\"{1}\", arg1 = 1)",
            "E0204 `log.info` is missing a value for parameter `arg0`",
        ),
        // Only the first missing value is reported.
        (
            "log.info(\"{5}\", 1, arg5 = 1)",
            "E0204 `log.info` is missing a value for parameter `arg1`",
        ),
        (
            "log.error(arg0 = 1)",
            "E0204 `log.error` is missing a value for parameter `formatString`",
        ),
        (
            "log.info(\"{0}\", 1, arg0 = 2)",
            "E0228 `log.info` argument `arg0` is bound more than once",
        ),
        (
            "log.info(\"{0}\", arg00 = 1)",
            "E0228 `log.info` has no parameter named `arg00`",
        ),
        // A format string and 31 values are the limit.
        (
            "log.info(\"{0}\", arg31 = 1)",
            "E0228 `log.info` has no parameter named `arg31`",
        ),
        (
            "log.warning(message = \"{0}\", arg0 = 1)",
            "E0204 `log.warning` expects (message) or (formatString, arg0, ...)",
        ),
        (
            "log.info(message = \"a\", formatString = \"b\")",
            "E0204 `log.info` expects (message) or (formatString, arg0, ...)",
        ),
        (
            "log.info(\"{1}\", arg0 = 1, arg1 = color.red)",
            "E0205 `log.info` substitution argument must be a number, bool, string, or an array of them, found color",
        ),
        (
            "x = str.format(\"{1}\", arg1 = 1)",
            "E0204 `str.format` is missing a value for parameter `arg0`",
        ),
        (
            "x = str.format(\"{0}\", arg0 = 1, arg0 = 2)",
            "E0228 `str.format` argument `arg0` is bound more than once",
        ),
        (
            "x = str.format(\"{0}\", arg0 = 1, arg = 2)",
            "E0228 `str.format` argument `arg` is bound more than once",
        ),
        (
            "x = str.format(\"{0}\", arg = 1, arg0 = 2)",
            "E0228 `str.format` argument `arg0` is bound more than once",
        ),
        (
            "x = str.format(\"{0}\", 1, arg = 2)",
            "E0228 `str.format` argument `arg` is bound more than once",
        ),
        (
            "x = str.format(\"{1}\", arg0 = 1, arg1 = color.red)",
            "E0205 `str.format` argument `arg1` must be int, float, bool, string, or an array of them, found color",
        ),
        (
            "x = math.max(1, 2, number3 = 3)",
            "E0204 `math.max` is missing a value for parameter `number2`",
        ),
        (
            "x = math.max(1, 2, number10 = 3)",
            "E0228 `math.max` has no parameter named `number10`",
        ),
        (
            "x = math.max(1, 2, \"3\")",
            "E0205 `math.max` argument `number2` must be int or float, found string",
        ),
        (
            "x = array.from(arg1 = 1)",
            "E0204 `array.from` is missing a value for parameter `arg0`",
        ),
        (
            "x = array.from(value = 1)",
            "E0228 `array.from` has no parameter named `value`",
        ),
    ] {
        assert_eq!(error_messages(&format!("{call}\nplot(close)")), [expected]);
    }
}

/// A different number is no correction for a number past the limit. A misspelled
/// name still gets its suggestion.
#[test]
fn a_number_past_the_limit_gets_no_suggestion() {
    for (call, suggestion) in [
        ("log.info(\"a\", arg31 = 1)", None),
        ("x = str.format(\"a\", arg32 = 1)", None),
        ("x = array.from(arg255 = 1)", None),
        ("x = math.max(1, 2, number10 = 3)", None),
        (
            "x = math.max(1, nmber1 = 2)",
            Some("did you mean `number1`?"),
        ),
        (
            "log.info(formatStrin = \"a\")",
            Some("did you mean `formatString`?"),
        ),
    ] {
        assert_eq!(first_note(call), suggestion.map(String::from), "{call}");
    }
}

fn first_note(body: &str) -> Option<String> {
    let result = compile(
        &source(&format!("{body}\nplot(close)")),
        CompileOptions::default(),
    );
    assert!(!result.success, "unexpectedly accepted: {body}");
    result.diagnostics[0].notes.first().cloned()
}

/// A value that must be known at compile time is not read from a call with
/// argument names. The error says so. A value that the `ta` call can read when it
/// runs gives the same results in both forms.
#[test]
fn fixed_arguments_need_calls_without_names() {
    for (named, positional, callee) in [
        (
            "max_bars_back(close, math.min(number0 = 5, number1 = 3))",
            "max_bars_back(close, math.min(5, 3))",
            "math.min",
        ),
        (
            "max_bars_back(close, 1 + math.abs(number = -2))",
            "max_bars_back(close, 1 + math.abs(-2))",
            "math.abs",
        ),
    ] {
        assert_runs(&format!("{positional}\nplot(close)"));
        assert_rejected(named, "E0219");
        assert_eq!(
            first_note(named),
            Some(format!(
                "`{callee}` is calculated at compile time only when its arguments have no names"
            )),
            "{named}"
        );
    }
    // Names are not the reason for these errors.
    for call in [
        "plot(ta.rsi(close, bar_index + 1))",
        "plot(ta.rsi(close, math.max(number0 = bar_index, number1 = 1)))",
    ] {
        assert_eq!(first_note(call), None, "{call}");
    }
    let plots = |call: &str| {
        let body = format!("n = input.int(3)\nplot({call})");
        format!("{:?}", assert_runs(&body).plots)
    };
    for (named, positional) in [
        (
            "ta.rsi(close, math.max(1, 2, number2 = 3))",
            "ta.rsi(close, math.max(1, 2, 3))",
        ),
        (
            "ta.stdev(close, 1 + nz(source = 2))",
            "ta.stdev(close, 1 + nz(2))",
        ),
        (
            "ta.sma(close, math.max(n, 1, number2 = 2))",
            "ta.sma(close, math.max(n, 1, 2))",
        ),
        (
            "ta.change(close, math.max(number0 = 1, number1 = 2))",
            "ta.change(close, math.max(1, 2))",
        ),
        (
            "ta.sar(-(float(x = -0.02)), 0.02, 0.2)",
            "ta.sar(-(float(-0.02)), 0.02, 0.2)",
        ),
    ] {
        assert_eq!(plots(named), plots(positional), "{named}");
    }
}

#[test]
fn footprint_accessors_bind_id_and_price_by_name() {
    // Without footprint data in the run the rows are `na`, and reading a field of an
    // `na` row is a runtime error, so the row accessors are compiled only.
    assert_runs(
        "fp = request.footprint(100)\n\
         a = footprint.buy_volume(id = fp)\n\
         row = footprint.get_row_by_price(price = close, id = fp)\n\
         if na(a) != na(footprint.buy_volume(fp)) or na(row) != na(footprint.get_row_by_price(fp, close))\n\
         \x20   runtime.error(\"named footprint access differs\")\n\
         plot(close)",
    );
    let rows = compile(
        &source(
            "fp = request.footprint(100)\n\
             row = footprint.get_row_by_price(id = fp, price = close)\n\
             plot(not na(row) ? volume_row.total_volume(id = row) : na)",
        ),
        CompileOptions::default(),
    );
    assert!(rows.success, "{:?}", rows.diagnostics);
    assert_rejected(
        "fp = request.footprint(100)\nplot(footprint.delta(fp_id = fp))",
        "E0228",
    );
}

#[test]
fn matrix_fill_skips_bounds_by_name() {
    assert_runs(
        "named = matrix.new<float>(3, 3, 0)\n\
         matrix.fill(named, 1.0, to_row = 1)\n\
         matrix.fill(named, 2.0, from_row = 1, to_column = 1)\n\
         positional = matrix.new<float>(3, 3, 0)\n\
         matrix.fill(positional, 1.0, 0, 1)\n\
         matrix.fill(positional, 2.0, 1, 3, 0, 1)\n\
         diff = 0.0\n\
         for r = 0 to 2\n\
         \x20   for c = 0 to 2\n\
         \x20       diff += math.abs(matrix.get(named, r, c) - matrix.get(positional, r, c))\n\
         if diff != 0 or matrix.get(named, 0, 2) != 1.0 or matrix.get(named, 2, 0) != 2.0 or matrix.get(named, 2, 1) != 0.0\n\
         \x20   runtime.error(\"named matrix.fill differs\")\n\
         plot(close)",
    );
}
