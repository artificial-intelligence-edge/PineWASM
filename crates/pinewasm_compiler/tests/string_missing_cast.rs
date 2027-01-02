//! Empty string defaults, unavailable string values and formatting.
//! plotchar metadata checks live in a separate test.
use pinewasm_compiler::{compile_and_run, CompileOptions, MarketData, RunOptions, Value};

#[test]
fn raw_typed_missing_storage_remains_absent_while_formatting_remains_present() {
    let source = r#"//@version=6
indicator("Missing string cast")
string missing = false ? "" : na
plot(na(missing) ? 1.0 : 0.0)
plot(str.tostring(na) == "NaN" ? 1.0 : 0.0)
plot(string(12) == "12" ? 1.0 : 0.0)
plot(string("NaN") == "NaN" ? 1.0 : 0.0)
"#;
    let data = MarketData {
        open: vec![1.0; 2],
        high: vec![1.0; 2],
        low: vec![1.0; 2],
        close: vec![1.0; 2],
        volume: vec![0.0; 2],
        ..MarketData::default()
    };
    let result = compile_and_run(
        source,
        &data,
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        result.diagnostics.iter().all(|d| !d.is_error()),
        "{:?}",
        result.diagnostics
    );
    assert!(
        result.runtime_errors.is_empty(),
        "{:?}",
        result.runtime_errors
    );
    assert_eq!(result.plots.len(), 4);
    for plot in result.plots {
        assert_eq!(plot.values, vec![Value::Float(1.0); 2]);
    }
}

fn check_text_branches(source: &str, expected: &[[i32; 3]]) {
    let data = MarketData {
        open: vec![1.0; 3],
        high: vec![4.0; 3],
        low: vec![0.0; 3],
        close: vec![2.0, 3.0, 1.0],
        volume: vec![1.0; 3],
        ..MarketData::default()
    };
    let result = compile_and_run(
        source,
        &data,
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        result.diagnostics.iter().all(|d| !d.is_error()),
        "{:?}",
        result.diagnostics
    );
    assert!(
        result.runtime_errors.is_empty(),
        "{:?}",
        result.runtime_errors
    );
    assert_eq!(result.plots.len(), expected.len());
    for (plot, row) in result.plots.iter().zip(expected) {
        let values = row.map(|i| Value::Float(f64::from(i)));
        assert_eq!(plot.values, values);
    }
}

#[test]
fn omitted_string_else_is_empty_in_functions_nested_branches_and_history() {
    check_text_branches(
        r#"//@version=6
indicator("Unmatched text")
f(int b) =>
    if b == 1
        "Q"
s = if bar_index == 1
    "Q"
seriesText = f(bar_index)
nested = if bar_index == 0
    "A"
else if bar_index == 2
    "B"
plot("X" + s + "Y" == "XY" ? 1 : 0)
plot(s == "" ? 1 : 0)
plot(s != "X" ? 1 : 0)
plot(na(s) ? 1 : 0)
plot(seriesText == "" ? 1 : 0)
plot(nested == "" ? 1 : 0)
plot(s[1] == "" ? 1 : 0)
"#,
        &[
            [1, 0, 1],
            [1, 0, 1],
            [1, 1, 1],
            [1, 0, 1],
            [1, 0, 1],
            [0, 1, 0],
            [0, 1, 0],
        ],
    );
}

#[test]
fn an_implicit_else_neither_executes_its_arm_nor_leaves_a_stale_value() {
    check_text_branches(
        r#"//@version=6
indicator("No-else value slots")
var int calls = 0
s = if bar_index == 1
    calls += 1
    "Q"
plot(calls)
plot(str.length(s))
plot(str.length("[" + s + "]"))
plot(na(s) ? 1 : 0)
"#,
        &[[0, 1, 1], [0, 1, 0], [2, 3, 2], [1, 0, 1]],
    );
}

#[test]
fn omitted_string_else_follows_each_tuple_component_type() {
    check_text_branches(
        r#"//@version=6
indicator("Mixed tuple")
[s, b, n] = if bar_index == 1
    ["Q", true, 7]
[u, v, w] = switch bar_index
    1 => ["Q", true, 7]
plot(s == "" ? 1 : 0)
plot(b ? 1 : 0)
plot(na(n) ? 1 : 0)
plot(u == "" ? 1 : 0)
plot(na("X" + u + "Y") ? 1 : 0)
plot(v ? 1 : 0)
plot(na(w) ? 1 : 0)
"#,
        &[
            [1, 0, 1],
            [0, 1, 0],
            [1, 0, 1],
            [0, 0, 0],
            [1, 0, 1],
            [0, 1, 0],
            [1, 0, 1],
        ],
    );
}

#[test]
fn explicit_missing_strings_and_unmatched_switch_still_propagate() {
    check_text_branches(
        r#"//@version=6
indicator("Explicitly missing text")
string stored = false ? "" : na
string explicit = if bar_index == 1
    "Q"
else
    na
s = switch bar_index
    1 => "Q"
t = bar_index == 1 ? "Q" : string(na)
plot(na("X" + stored + "Y") ? 1 : 0)
plot(stored == "" ? 1 : 0)
plot(stored != "Q" ? 1 : 0)
plot(na("X" + explicit + "Y") ? 1 : 0)
plot(s == "" ? 1 : 0)
plot(na("X" + s + "Y") ? 1 : 0)
plot("X" + t + "Y" == "XY" ? 1 : 0)
plot(str.tostring(na) == "NaN" ? 1 : 0)
"#,
        &[
            [1, 1, 1],
            [0, 0, 0],
            [0, 0, 0],
            [1, 0, 1],
            [0, 0, 0],
            [1, 0, 1],
            [1, 0, 1],
            [1, 1, 1],
        ],
    );
}

#[test]
fn a_literal_string_initializer_matches_empty_text_and_the_literal_cast() {
    let source = r#"//@version=6
indicator("Literal missing string")
string s = na
const string c = (na)
var string held = na
varip string live = na
a = s
setting = input.string(c)
branch = if false
    "matched"
if bar_index == 1
    held := "Q"
    live += "Q"
plot(na(s) ? 1 : 0)
plot(s == "" ? 1 : 0)
plot(s != "" ? 1 : 0)
plot(s != "Q" ? 1 : 0)
plot(a == string(na) ? 1 : 0)
plot(str.length(setting))
plot("X" + s + branch + "Y" == "XY" ? 1 : 0)
plot(str.length(held))
plot(str.length(live))
log.info("X" + s + branch + "Y")
log.info("F{0}R", s)
"#;
    let result = compile_and_run(
        source,
        &MarketData {
            open: vec![1.; 3],
            high: vec![4.; 3],
            low: vec![0.; 3],
            close: vec![2., 3., 1.],
            volume: vec![1.; 3],
            ..MarketData::default()
        },
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        result.diagnostics.iter().all(|d| !d.is_error()),
        "{:?}",
        result.diagnostics
    );
    assert!(
        result.runtime_errors.is_empty(),
        "{:?}",
        result.runtime_errors
    );
    let expected = [
        [1; 3],
        [1; 3],
        [0; 3],
        [1; 3],
        [1; 3],
        [0; 3],
        [1; 3],
        [0, 1, 1],
        [0, 1, 1],
    ];
    assert_eq!(result.plots.len(), expected.len());
    for (plot, row) in result.plots.iter().zip(expected) {
        assert_eq!(plot.values, row.map(|v| Value::Float(f64::from(v))));
    }
    let messages: Vec<_> = result
        .logs
        .iter()
        .map(|entry| entry.message.as_str())
        .collect();
    assert_eq!(messages, ["XY", "FR", "XY", "FR", "XY", "FR"]);
}

#[test]
fn a_missing_string_from_an_array_or_ternary_stays_missing() {
    check_text_branches(
        r#"//@version=6
indicator("Missing values")
a = array.new_string(1)
string x = a.get(0)
string t = bar_index == 1 ? "Q" : na
plot(x == "" ? 1 : 0)
plot(x != "" ? 1 : 0)
plot(na("X" + x + "Y") ? 1 : 0)
plot(str.tostring(x) == "NaN" ? 1 : 0)
plot(t == "" ? 1 : 0)
plot(t != "" ? 1 : 0)
plot(na("X" + t + "Y") ? 1 : 0)
"#,
        &[[0; 3], [0; 3], [1; 3], [1; 3], [0; 3], [0, 1, 0], [1, 0, 1]],
    );
}
