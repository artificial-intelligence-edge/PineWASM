//! `array.sort`, `array.sort_indices` and the `array.binary_search` family
//! over arrays of user-defined objects, which compare one field of each object
//! (<https://www.tradingview.com/pine-script-docs/language/arrays/#sorting-arrays-of-user-defined-types>).

use pinewasm_compiler::{
    compile, compile_and_run, compile_and_run_with_libraries, CompileOptions, MarketData,
    RealtimeSim, RunOptions, RunResult, RuntimeErrorKind, Tick, Value,
};

const ENTRY: &str = "type Entry\n    int val\n    float score\n    string name\n    int id\n";

/// `keys(xs)` writes the ids of the objects in order.
const KEYS: &str = "keys(xs) =>\n    string text = \"\"\n    for e in xs\n        text += str.tostring(e.id)\n    text\n";

fn source(body: &str) -> String {
    format!("//@version=6\nindicator(\"sort fields\")\n{ENTRY}{KEYS}{body}\nplot(close)\n")
}

fn data(bars: usize) -> MarketData {
    MarketData {
        open: vec![10.0; bars],
        high: vec![11.0; bars],
        low: vec![9.0; bars],
        close: vec![10.0; bars],
        volume: vec![1.0; bars],
        timeframe: "1D".into(),
        ..MarketData::default()
    }
}

fn checked(result: RunResult, body: &str) -> RunResult {
    assert!(
        !result
            .diagnostics
            .iter()
            .any(pinewasm_compiler::Diagnostic::is_error),
        "{body}: {:?}",
        result.diagnostics
    );
    result
}

fn run(body: &str) -> RunResult {
    let options = RunOptions::default();
    let result = compile_and_run(&source(body), &data(1), CompileOptions::default(), &options);
    checked(result, body)
}

/// The messages that `body` logs on one bar.
fn logged(body: &str) -> Vec<String> {
    let result = run(body);
    assert!(
        result.runtime_errors.is_empty(),
        "{body}: {:?}",
        result.runtime_errors
    );
    result
        .logs
        .iter()
        .map(|entry| entry.message.clone())
        .collect()
}

fn rejected(body: &str, code: &str, text: &str) {
    let result = compile(&source(body), CompileOptions::default());
    let errors: Vec<_> = result.diagnostics.iter().filter(|d| d.is_error()).collect();
    assert!(
        !result.success
            && errors.len() == 1
            && errors[0].code.as_deref() == Some(code)
            && errors[0].message.contains(text),
        "{body}: {:?}",
        result.diagnostics
    );
}

/// Ids 1 to 5. `val` has two equal pairs, `score` one missing value, `name`
/// one missing and one empty text.
const FIVE: &str = "xs = array.from(\
     Entry.new(7, 2.5, \"pear\", 1), \
     Entry.new(2, na, \"fig\", 2), \
     Entry.new(7, -1.0, \"\", 3), \
     Entry.new(2, 9.0, na, 4), \
     Entry.new(5, 0.5, \"apple\", 5))\n";

#[test]
fn sorts_by_int_float_and_string_fields_in_both_orders() {
    for (arguments, expected) in [
        // Equal keys keep their order in both directions.
        ("order.ascending, \"val\"", "24513"),
        ("order.descending, \"val\"", "13524"),
        // A missing key is the greatest one, and so is an empty text.
        ("order.ascending, \"score\"", "35142"),
        ("order.descending, \"score\"", "24153"),
        ("order.ascending, \"name\"", "52134"),
        ("order.descending, \"name\"", "34125"),
        ("order.ascending, 1", "35142"),
        ("order.descending, 2", "34125"),
    ] {
        let body = format!(
            "{FIVE}before = keys(xs)\n\
             ids = array.sort_indices(xs, {arguments})\n\
             string text = \"\"\n\
             for i in ids\n    text += str.tostring(xs.get(i).id)\n\
             log.info(text)\n\
             log.info(keys(xs) == before ? \"kept\" : \"changed\")\n\
             array.sort(xs, {arguments})\n\
             log.info(keys(xs))"
        );
        assert_eq!(logged(&body), [expected, "kept", expected], "{arguments}");
    }
}

#[test]
fn defaults_names_and_methods_select_the_same_order() {
    for call in [
        "array.sort(xs)",
        "array.sort(xs, order.ascending)",
        "array.sort(xs, order.ascending, 0)",
        "array.sort(xs, sort_field = \"val\")",
        "array.sort(sort_field = 0, id = xs)",
        "xs.sort()",
        "xs.sort(sort_field = \"val\")",
        "xs.sort(order.ascending, \"val\")",
        "xs.sort(order.ascending, field)",
    ] {
        let body = format!("const string field = \"val\"\n{FIVE}{call}\nlog.info(keys(xs))");
        assert_eq!(logged(&body), ["24513"], "{call}");
    }
    for call in [
        "xs.sort(order.descending)",
        "xs.sort(order = order.descending, sort_field = 0)",
        "xs.sort(close > open ? order.ascending : order.descending)",
    ] {
        assert_eq!(
            logged(&format!("{FIVE}{call}\nlog.info(keys(xs))")),
            ["13524"],
            "{call}"
        );
    }
    let indices = format!("{FIVE}log.info(str.tostring(xs.sort_indices(sort_field = \"id\", order = order.descending)))");
    assert_eq!(logged(&indices), ["[4, 3, 2, 1, 0]"]);
}

#[test]
fn searches_an_array_that_is_sorted_by_the_field() {
    let sorted = "xs = array.from(Entry.new(2, 0.5, \"a\", 1), Entry.new(4, 1.5, \"b\", 2), \
                  Entry.new(4, 1.5, \"b\", 3), Entry.new(9, 3.0, \"d\", 4))\n";
    for (arguments, exact, left, right) in [
        ("4, \"val\"", "1", "1", "2"),
        ("9", "3", "3", "3"),
        ("5, 0", "-1", "2", "3"),
        ("1", "-1", "0", "0"),
        ("10, sort_field = \"val\"", "-1", "3", "3"),
        // An int is compared with a float field as a float.
        ("3, \"score\"", "3", "3", "3"),
        ("1.5, 1", "1", "1", "2"),
        ("\"b\", \"name\"", "1", "1", "2"),
        ("\"c\", \"name\"", "-1", "2", "3"),
        // A missing value matches nothing.
        ("na, \"score\"", "-1", "-1", "-1"),
        ("\"\", \"name\"", "-1", "-1", "-1"),
    ] {
        let body = format!(
            "{sorted}log.info(str.tostring(array.binary_search(xs, {arguments})))\n\
             log.info(str.tostring(array.binary_search_leftmost(xs, {arguments})))\n\
             log.info(str.tostring(xs.binary_search_rightmost({arguments})))"
        );
        assert_eq!(logged(&body), [exact, left, right], "{arguments}");
    }
    // Missing keys are after every other one, where an ascending sort puts them.
    let missing = format!(
        "{FIVE}xs.sort(sort_field = \"score\")\n\
         log.info(str.tostring(xs.binary_search(9.0, \"score\")))\n\
         log.info(str.tostring(xs.binary_search_rightmost(100.0, \"score\")))"
    );
    assert_eq!(logged(&missing), ["3", "4"]);
}

#[test]
fn integers_beyond_the_float_range_compare_exactly() {
    let body = "xs = array.from(Entry.new(9007199254740993, id = 1), Entry.new(9007199254740992, id = 2))\n\
                xs.sort()\n\
                log.info(keys(xs))\n\
                log.info(str.tostring(xs.binary_search(9007199254740993)))";
    assert_eq!(logged(body), ["21", "1"]);
}

/// A sort moves the references. The objects, other references to them and
/// other names of the array all see the same thing.
#[test]
fn a_sort_moves_references() {
    let body = "a = Entry.new(7, id = 1)\n\
                xs = array.from(a, Entry.new(2, id = 2), a)\n\
                other = xs\n\
                copy = xs.copy()\n\
                xs.sort()\n\
                a.id := 9\n\
                log.info(keys(xs) + \" \" + keys(other) + \" \" + keys(copy))";
    assert_eq!(logged(body), ["299 299 929"]);
}

#[test]
fn empty_and_single_arrays_are_accepted() {
    let body = "xs = array.new<Entry>()\n\
                xs.sort()\n\
                log.info(str.tostring(xs.sort_indices().size()))\n\
                log.info(str.tostring(xs.binary_search(1)))\n\
                xs.push(Entry.new(id = 1))\n\
                xs.sort(order.descending, \"name\")\n\
                log.info(keys(xs))";
    assert_eq!(logged(body), ["0", "-1", "1"]);
}

#[test]
fn a_missing_object_or_array_is_an_error() {
    for call in [
        "array.sort(xs)",
        "i = array.sort_indices(xs, order.descending, \"name\")",
        "i = array.binary_search(xs, 1)",
        "i = array.binary_search_leftmost(xs, na, \"score\")",
        "i = array.binary_search_rightmost(xs, 1)",
    ] {
        let result = run(&format!(
            "xs = array.from(Entry.new(1))\nxs.push(na)\n{call}"
        ));
        let error = result.runtime_errors.first().expect(call);
        assert_eq!(error.kind, RuntimeErrorKind::NaFieldAccess, "{call}");
        assert!(
            error.message.contains("from an na object"),
            "{}",
            error.message
        );
        let result = run(&format!("array<Entry> xs = na\n{call}"));
        assert_eq!(
            result.runtime_errors[0].kind,
            RuntimeErrorKind::NaMethodReceiver,
            "{call}"
        );
    }
}

#[test]
fn unusable_fields_are_rejected() {
    for (call, code, text) in [
        (
            "xs.sort(order.ascending, \"missing\")",
            "E0234",
            "is not a field",
        ),
        ("xs.sort(order.ascending, 4)", "E0234", "out of range"),
        ("xs.sort(order.ascending, -1)", "E0234", "non-negative"),
        (
            "xs.sort(order.ascending, 1.0)",
            "E0234",
            "const int or const string",
        ),
        (
            "xs.sort(sort_field = input.string(\"val\"))",
            "E0234",
            "must be const",
        ),
        (
            "i = xs.sort_indices(sort_field = bar_index)",
            "E0234",
            "must be const",
        ),
        (
            "i = xs.binary_search(1, \"missing\")",
            "E0234",
            "is not a field",
        ),
        (
            "i = xs.binary_search(1, \"name\")",
            "E0234",
            "must be string",
        ),
        ("i = xs.binary_search(1.5)", "E0234", "must be int"),
        ("i = xs.binary_search()", "E0204", ""),
        ("xs.sort(order.ascending, 0, 1)", "E0204", ""),
        ("xs.sort(\"val\")", "E0234", ""),
        ("xs.sort(field = 0)", "E0228", "no parameter named"),
        // The other arrays take no field.
        (
            "array.from(2, 1).sort(order.ascending, 0)",
            "E0235",
            "sort_field",
        ),
        (
            "i = array.from(\"b\").sort_indices(sort_field = 0)",
            "E0235",
            "sort_field",
        ),
        (
            "i = array.from(1).binary_search(1, 0)",
            "E0235",
            "sort_field",
        ),
        (
            "i = array.from(\"b\").binary_search(\"b\")",
            "E0235",
            "numeric array",
        ),
    ] {
        rejected(
            &format!("xs = array.from(Entry.new(1))\n{call}"),
            code,
            text,
        );
    }
    // Only int, float and string fields can be compared. The default field is
    // the first one, whatever its type is.
    for (field, value) in [
        ("color shade", "color.red"),
        ("bool on", "true"),
        ("Kind kind", "Kind.a"),
        ("array<int> list", "na"),
        ("Entry child", "na"),
    ] {
        let declared = format!(
            "enum Kind\n    a\n    b\ntype Row\n    {field}\n    int val\nxs = array.from(Row.new({value}, 1))\n"
        );
        rejected(&format!("{declared}xs.sort()"), "E0234", "cannot sort");
        let accepted = compile(
            &source(&format!("{declared}xs.sort(sort_field = \"val\")")),
            CompileOptions::default(),
        );
        assert!(accepted.success, "{field}: {:?}", accepted.diagnostics);
    }
    // Built-in objects are not user-defined types.
    for array in [
        "array.new<line>()",
        "array.new<label>()",
        "array.from(chart.point.now(close))",
    ] {
        rejected(
            &format!("xs = {array}\nxs.sort()"),
            "E0235",
            "numeric array",
        );
        rejected(
            &format!("xs = {array}\ni = xs.binary_search(1)"),
            "E0235",
            "numeric array",
        );
    }
}

#[test]
fn types_of_a_library_are_sorted_in_and_out_of_it() {
    let library = (
        "acme/Rows/1".to_owned(),
        "//@version=6\nlibrary(\"Rows\")\n\
                 export type Row\n    string name\n    int rank\n\
                 export sorted(array<Row> rows) =>\n    copy = rows.copy()\n    copy.sort(order.descending, \"rank\")\n    copy\n"
            .to_owned(),
    );
    let main = "//@version=6\nindicator(\"main\")\nimport acme/Rows/1 as r\n\
                rows = array.from(r.Row.new(\"b\", 1), r.Row.new(\"a\", 3), r.Row.new(\"c\", 2))\n\
                ranked = r.sorted(rows)\n\
                rows.sort()\n\
                show(array<r.Row> xs) => xs.get(0).name + xs.get(1).name + xs.get(2).name\n\
                log.info(show(ranked) + show(rows) + str.tostring(ranked.binary_search(3, \"rank\")))\n\
                plot(close)\n";
    let result = compile_and_run_with_libraries(
        main,
        &[library],
        &data(1),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    let result = checked(result, main);
    assert!(
        result.runtime_errors.is_empty(),
        "{:?}",
        result.runtime_errors
    );
    // The search needs an ascending array; this one is descending.
    assert_eq!(result.logs[0].message, "acbabc-1");
}

/// Two types can have fields of the same name at different places.
#[test]
fn a_field_name_is_looked_up_in_the_type_of_the_array() {
    let body = "type Other\n    string name\n    int val\n\
                xs = array.from(Entry.new(2, id = 1), Entry.new(1, id = 2))\n\
                ys = array.from(Other.new(\"x\", 2), Other.new(\"y\", 1))\n\
                xs.sort(sort_field = \"val\")\n\
                ys.sort(sort_field = \"val\")\n\
                log.info(keys(xs) + ys.get(0).name)";
    assert_eq!(logged(body), ["21y"]);
}

/// A library type can have the name of a drawing type. It is a user-defined
/// type, and the fields of the drawing do not count.
#[test]
fn a_library_type_named_like_a_drawing_is_sorted_by_its_own_fields() {
    let library = (
        "acme/Shapes/1".to_owned(),
        "//@version=6\nlibrary(\"Shapes\")\nexport type line\n    string tag\n    int rank\n"
            .to_owned(),
    );
    let script = |call: &str| {
        format!(
            "//@version=6\nindicator(\"main\")\nimport acme/Shapes/1 as s\n\
             xs = array.from(s.line.new(\"b\", 1), s.line.new(\"a\", 2))\n\
             {call}\nlog.info(xs.get(0).tag)\nplot(close)\n"
        )
    };
    let run = |call: &str| {
        compile_and_run_with_libraries(
            &script(call),
            std::slice::from_ref(&library),
            &data(1),
            CompileOptions::default(),
            &RunOptions::default(),
        )
    };
    for (call, first) in [
        ("xs.sort()", "a"),
        ("xs.sort(order.descending, \"rank\")", "a"),
        ("xs.sort(sort_field = 1)", "b"),
    ] {
        assert_eq!(checked(run(call), call).logs[0].message, first, "{call}");
    }
    let unknown = run("xs.sort(sort_field = \"x1\")");
    assert!(
        unknown
            .diagnostics
            .iter()
            .any(|d| d.code.as_deref() == Some("E0234")),
        "{:?}",
        unknown.diagnostics
    );
}

/// Every call costs the number of elements, as for the other arrays and for
/// `matrix.sort`.
#[test]
fn the_comparison_work_is_charged() {
    let spent = |call: &str, elements: usize| {
        let body = format!("xs = array.new<Entry>({elements}, Entry.new(1))\n{call}");
        let fits = |limit: u64| {
            let options = RunOptions {
                max_instructions_per_bar: limit,
                ..RunOptions::default()
            };
            let result = compile_and_run(
                &source(&body),
                &data(1),
                CompileOptions::default(),
                &options,
            );
            match checked(result, &body).runtime_errors.first() {
                None => true,
                Some(error) => {
                    assert_eq!(error.kind, RuntimeErrorKind::InstructionLimitExceeded);
                    false
                }
            }
        };
        let (mut low, mut high) = (0, 100_000);
        while low + 1 < high {
            let middle = u64::midpoint(low, high);
            if fits(middle) {
                high = middle;
            } else {
                low = middle;
            }
        }
        high
    };
    // The array constructor costs its size as well.
    let base = spent("", 5000) - spent("", 1000);
    assert_eq!(base, 4000);
    for call in [
        "xs.sort()",
        "i = xs.sort_indices()",
        "i = xs.binary_search(1)",
    ] {
        assert_eq!(spent(call, 5000) - spent(call, 1000), 8000, "{call}");
    }
}

#[test]
fn a_realtime_tick_sorts_the_confirmed_order_again() {
    // Each tick of the open bar starts from the order that the last closed
    // bar left. The key of object 1 follows the price of the tick.
    let body =
        "var xs = array.from(Entry.new(5, id = 1), Entry.new(6, id = 2), Entry.new(7, id = 3))\n\
                before = xs.get(0).id\n\
                if barstate.isrealtime\n    e = xs.get(0)\n    e.val := int(close)\n    xs.sort()\n\
                plot(before * 1000 + xs.get(0).id * 100 + xs.get(1).id * 10 + xs.get(2).id)";
    let last = |prices: &[f64]| {
        let ticks = prices
            .iter()
            .enumerate()
            .map(|(place, close)| Tick {
                bar_index: 1,
                open: 10.0,
                high: 11.0,
                low: 1.0,
                close: *close,
                volume: 1.0,
                time: 1_700_000_060_000,
                trading_day: None,
                time_now: None,
                is_bar_close: place + 1 == prices.len(),
                standard_ohlc: None,
            })
            .collect();
        let options = RunOptions {
            realtime: Some(RealtimeSim { ticks }),
            ..RunOptions::default()
        };
        let result = compile_and_run(&source(body), &data(1), CompileOptions::default(), &options);
        let result = checked(result, body);
        assert!(
            result.runtime_errors.is_empty(),
            "{:?}",
            result.runtime_errors
        );
        result.plots[0].values.last().cloned()
    };
    assert_eq!(last(&[1.0]), Some(Value::Float(1123.0)));
    assert_eq!(last(&[9.0]), Some(Value::Float(1231.0)));
    // An earlier tick that moved object 1 to the end leaves no trace.
    assert_eq!(last(&[9.0, 1.0]), last(&[1.0]));
    assert_eq!(last(&[1.0, 9.0, 1.0, 9.0]), last(&[9.0]));
}

#[test]
fn field_errors_name_the_declared_type_and_mark_the_field() {
    let library = "//@version=6\nlibrary(\"L\")\nexport type T\n    int n\n    bool b\n".to_owned();
    let libraries = [("me/L/1".to_owned(), library)];
    for (call, text, marked) in [
        (
            "a.sort(sort_field = \"zz\")",
            "`zz` is not a field of `T`",
            "\"zz\"",
        ),
        (
            "a.sort(sort_field = \"b\")",
            "cannot sort `T` by `b`",
            "\"b\"",
        ),
        (
            "i = a.binary_search(1, 1)",
            "cannot search `T` by `b`",
            "1)",
        ),
        ("a.sort(order.ascending, 9)", "out of range for `T`", "9"),
    ] {
        let script = format!("//@version=6\nindicator(\"T\")\nimport me/L/1 as l\na = array.from(l.T.new(1, true))\n{call}\nplot(1)\n");
        let result = pinewasm_compiler::compile_with_libraries(
            &script,
            &libraries,
            CompileOptions::default(),
        );
        let errors: Vec<_> = result.diagnostics.iter().filter(|d| d.is_error()).collect();
        assert_eq!(errors.len(), 1, "{call}: {:?}", result.diagnostics);
        assert!(
            errors[0].message.contains(text),
            "{call}: {}",
            errors[0].message
        );
        let start = errors[0].primary_span().expect("a span").start as usize;
        assert!(
            script[start..].starts_with(marked),
            "{call}: {}",
            &script[start..]
        );
    }
}

#[test]
fn an_untyped_missing_field_is_reported_once() {
    rejected(
        "xs = array.from(Entry.new(1))\nxs.sort(sort_field = na)",
        "E0220",
        "na",
    );
}
