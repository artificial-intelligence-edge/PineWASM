//! A library imported under the name of a built-in namespace (`import me/M/1 as math`):
//! what it exports takes the place of the built-ins with the same names.

use pinewasm_compiler::{
    compile_and_run_with_libraries, compile_with_libraries, CompileOptions, MarketData, RunOptions,
    RunResult, Value,
};

const INDICATOR: &str = "indicator(\"T\")";

fn library(name: &str, source: &str) -> (String, String) {
    (
        format!("me/{name}/1"),
        format!("//@version=6\nlibrary(\"{name}\")\n{source}\n"),
    )
}

fn script(declaration: &str, alias: &str, body: &str) -> String {
    format!("//@version=6\n{declaration}\nimport me/M/1 as {alias}\n{body}\n")
}

/// Close is 1, 2, 3, 4. Each bar is 2 high with its close in the middle.
fn data() -> MarketData {
    let close = vec![1.0, 2.0, 3.0, 4.0];
    MarketData {
        open: close.clone(),
        high: close.iter().map(|value| value + 1.0).collect(),
        low: close.iter().map(|value| value - 1.0).collect(),
        close,
        volume: vec![1.0; 4],
        ..MarketData::default()
    }
}

fn run_script(source: &str, libraries: &[(String, String)]) -> RunResult {
    let run = compile_and_run_with_libraries(
        source,
        libraries,
        &data(),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    let compiled = run.compile.as_ref().expect("a compile result");
    assert!(compiled.success, "{source}\n{:?}", run.diagnostics);
    assert!(
        run.runtime_errors.is_empty(),
        "{source}\n{:?}",
        run.runtime_errors
    );
    run
}

/// The value of each bar in each plot, `None` for `na`.
fn plots(run: &RunResult) -> Vec<Vec<Option<f64>>> {
    let number = |value: &Value| match value {
        Value::Float(value) => Some(*value),
        Value::Int(value) => Some(*value as f64),
        Value::Na => None,
        other => panic!("not a number: {other:?}"),
    };
    let values = run.plots.iter().map(|plot| &plot.values);
    values
        .map(|bars| bars.iter().map(number).collect())
        .collect()
}

/// Each plot has the same value on every bar.
fn check(alias: &str, exports: &str, body: &str, expected: &[f64]) {
    check_in(INDICATOR, alias, exports, body, expected);
}

fn check_in(declaration: &str, alias: &str, exports: &str, body: &str, expected: &[f64]) {
    let source = script(declaration, alias, body);
    let run = run_script(&source, &[library("M", exports)]);
    let bars: Vec<_> = expected.iter().map(|value| vec![Some(*value); 4]).collect();
    assert_eq!(plots(&run), bars, "{source}\n{exports}");
}

fn errors(alias: &str, exports: &str, body: &str) -> Vec<String> {
    let source = script(INDICATOR, alias, body);
    let libraries = [library("M", exports)];
    let compiled = compile_with_libraries(&source, &libraries, CompileOptions::default());
    assert!(!compiled.success && compiled.program.is_none(), "{source}");
    let errors = compiled.diagnostics.iter().filter(|d| d.is_error());
    errors
        .map(|d| format!("{}: {}", d.code.as_deref().unwrap_or(""), d.message))
        .collect()
}

const MATH: &str = "export round(float x) => x * 100\nexport twice(float x) => x * 2";

#[test]
fn a_library_function_replaces_the_built_in_of_its_alias() {
    let body = "plot(math.round(2.5))\nplot(math.round(x = 0.5))\nplot(math.twice(3))\nplot(math.max(1, 2))\nplot(math.pi)";
    check(
        "math",
        MATH,
        body,
        &[250.0, 50.0, 6.0, 2.0, std::f64::consts::PI],
    );
}

#[test]
fn other_aliases_and_private_functions_replace_nothing() {
    check(
        "m",
        MATH,
        "plot(m.round(2.5))\nplot(math.round(2.7))",
        &[250.0, 3.0],
    );
    let private = "round(float x) => x * 100\nexport twice(float x) => round(x)";
    check(
        "math",
        private,
        "plot(math.round(2.7))\nplot(math.twice(3))",
        &[3.0, 300.0],
    );
    check(
        "math",
        "method round(float x) => x * 100\nexport twice(float x) => x * 2",
        "plot(math.round(2.7))",
        &[3.0],
    );
}

#[test]
fn stateful_and_tuple_built_ins_are_replaced() {
    let exports = "export sma(float s, int n) => 777.0\nexport macd(float s, int a, int b, int c) => [1.0, 2.0, 3.0]\nexport vwap(float x) => x * 2";
    let source = script(
        INDICATOR,
        "ta",
        "plot(ta.sma(close, 2))\nplot(ta.ema(close, 1))\n\
         [a, b, c] = ta.macd(close, 12, 26, 9)\nplot(a + b * 10 + c * 100)\n\
         [d, e, f] = (ta.macd(close, 12, 26, 9))\nplot(d + e * 10 + f * 100)\n\
         g() => ta.macd(close, 12, 26, 9)\n[h, i, j] = g()\nplot(h + i * 10 + j * 100)\n\
         [k, l, m] = request.security(syminfo.tickerid, timeframe.period, ta.macd(close, 12, 26, 9))\nplot(k + l * 10 + m * 100)\n\
         r() => request.security(syminfo.tickerid, timeframe.period, ta.macd(close, 12, 26, 9))\n[n, o, p] = r()\nplot(n + o * 10 + p * 100)\n\
         plot(ta.vwap(3.0))",
    );
    let constant = |value: f64| vec![Some(value); 4];
    assert_eq!(
        plots(&run_script(&source, &[library("M", exports)])),
        [
            constant(777.0),
            vec![Some(1.0), Some(2.0), Some(3.0), Some(4.0)],
            constant(321.0),
            constant(321.0),
            constant(321.0),
            constant(321.0),
            constant(321.0),
            constant(6.0),
        ]
    );
    let two_targets = errors("ta", exports, "[a, b] = ta.macd(close, 12, 26, 9)\nplot(a)");
    assert!(two_targets[0].starts_with("E0225"), "{two_targets:?}");
}

/// Without parentheses the name is the built-in variable.
#[test]
fn a_bare_name_keeps_the_built_in_variable() {
    let source = script(
        INDICATOR,
        "ta",
        "plot(ta.tr(3.0))\nplot(ta.tr)\nplot(ta.vwap)",
    );
    let exports = [library(
        "M",
        "export tr(float x) => x * 2\nexport vwap(float x) => x * 2",
    )];
    let plain = format!("//@version=6\n{INDICATOR}\nplot(6)\nplot(ta.tr)\nplot(ta.vwap)\n");
    let replaced = plots(&run_script(&source, &exports));
    assert_eq!(replaced, plots(&run_script(&plain, &[])));
    // The first bar has no close before it.
    assert_eq!(replaced[1][1..], [Some(2.0); 3]);
}

#[test]
fn an_exported_method_replaces_the_function_form() {
    let method = "export method sum(array<float> id) => 55.0";
    let body = "a = array.from(1.0, 2.0)\nplot(array.sum(a))\nplot(a.sum())\nplot(array.size(a))";
    check("array", method, body, &[55.0, 55.0, 2.0]);
    // A plain function is no method of the array.
    let function = "export sum(array<float> id) => 55.0";
    check("array", function, body, &[55.0, 3.0, 2.0]);
    // There is no way back to the built-in for another receiver.
    let other = errors("array", method, "plot(array.sum(array.from(1, 2)))");
    assert_eq!(
        other,
        ["E0243: library `array` has no exported method `sum` for array<int>"]
    );
    let named = errors("array", method, "plot(array.sum(id = array.from(1.0)))");
    assert!(
        named[0].contains("pass its receiver as the first argument"),
        "{named:?}"
    );
}

#[test]
fn a_call_that_does_not_fit_is_an_error_and_not_the_built_in() {
    let count = errors("math", MATH, "plot(math.round(2.7, 1))");
    assert_eq!(count, ["E0224: `round` expects 1 argument(s), found 2"]);
    let name = errors("math", MATH, "plot(math.round(number = 2.7))");
    assert!(name[0].starts_with("E0228"), "{name:?}");
    let ty = errors(
        "math",
        "export round(string x) => 1",
        "plot(math.round(2.7))",
    );
    assert!(ty[0].starts_with("E0205"), "{ty:?}");
}

#[test]
fn exported_overloads_are_chosen_by_their_parameters() {
    let exports =
        "export abs(int x) => 1\nexport abs(string x) => 2\nexport sign(float x) => \"s\"";
    check(
        "math",
        exports,
        "plot(math.abs(5))\nplot(math.abs(\"a\"))",
        &[1.0, 2.0],
    );
    // The built-in `math.sign` would make this argument an int.
    let user = "f(int x) => 1\nf(string x) => 2\nplot(f(math.sign(3)))";
    check("math", exports, user, &[2.0]);
}

/// `for ... in` is no call in the script: the calls that it becomes stay built-ins.
#[test]
fn for_in_loops_do_not_use_the_library() {
    check(
        "array",
        "export size(array<float> a) => 1\nexport get(array<float> a, int i) => 9.0",
        "a = array.from(1.0, 2.0, 3.0)\ns = 0.0\nfor x in a\n    s += x\nplot(s)\n\
         t = 0.0\nfor [i, x] in a\n    t += i * x\nplot(t)\n\
         plot(array.size(a))\nplot(array.get(a, 0))\nplot(a.size())",
        &[6.0, 8.0, 1.0, 9.0, 3.0],
    );
    check(
        "map",
        "export size(map<string, float> m) => 1\nexport keys(map<string, float> m) => array.from(\"zz\")\nexport values(map<string, float> m) => array.from(1.0)\nexport get(map<string, float> m, string k) => 50.0",
        "m = map.new<string, float>()\nm.put(\"a\", 1.0)\nm.put(\"b\", 2.0)\ns = 0.0\nfor [k, v] in m\n    s += v\nplot(s)\n\
         t = 0.0\nfor [k, v] in m\n    t += v\n    m.put(k, v)\nplot(t)\nplot(map.get(m, \"a\"))",
        &[3.0, 3.0, 50.0],
    );
    let matrix = "m = matrix.new<float>(2, 2, 3.0)\nm.set(0, 0, 1.0)\ns = 0.0\nfor r in m\n    s += r.sum()\nplot(s)\n\
         array<float> kept = na\nfor r in m\n    kept := r\nplot(kept.sum())\n";
    check(
        "matrix",
        "export rows(matrix<float> m) => 1\nexport columns(matrix<float> m) => 1\nexport get(matrix<float> m, int r, int c) => 7.0\nexport row(matrix<float> m, int r) => array.from(7.0)",
        &format!("{matrix}plot(matrix.rows(m))"),
        &[10.0, 6.0, 1.0],
    );
    check(
        "array",
        "export new_float(int n) => array.from(5.0, 5.0)\nexport clear(array<float> a) => 1\nexport push(array<float> a, float x) => 1",
        &format!("{matrix}plot(array.new_float(3).size())"),
        &[10.0, 6.0, 2.0],
    );
}

#[test]
fn a_changed_map_still_stops_the_loop() {
    let source = script(
        INDICATOR,
        "runtime",
        "m = map.new<string, float>()\nm.put(\"a\", 1.0)\nm.put(\"b\", 2.0)\nfor [k, v] in m\n    m.put(k + \"x\", v)\nplot(runtime.error(\"a\"))",
    );
    let run = compile_and_run_with_libraries(
        &source,
        &[library("M", "export error(string s) => 5.0")],
        &data(),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        run.compile.is_some_and(|c| c.success),
        "{:?}",
        run.diagnostics
    );
    assert_eq!(run.runtime_errors.len(), 1);
}

/// The compiler reuses the array of a row, or reads a map's values late, only where it
/// knows what the calls in the loop do.
#[test]
fn loops_make_no_assumption_about_a_library_function() {
    check(
        "array",
        "export last(array<float> a) => a",
        "m = matrix.new<float>(2, 2, 0.0)\nm.set(0, 0, 1.0)\nm.set(1, 0, 3.0)\narray<float> kept = na\nfor [i, r] in m\n    q = array.last(r)\n    if i == 0\n        kept := q\nplot(kept.get(0))",
        &[1.0],
    );
    check(
        "map",
        "export contains(map<string, float> m, string k) =>\n    m.put(\"b\", 99.0)\n    true",
        "m = map.new<string, float>()\nm.put(\"a\", 1.0)\nm.put(\"b\", 2.0)\ns = 0.0\nfor [k, v] in m\n    if map.contains(m, k)\n        s += v\nplot(s)",
        &[3.0],
    );
}

#[test]
fn arguments_keep_their_order() {
    let changing = "a = array.from(1.0, 2.0)\ng() =>\n    a.push(1.0)\n    a.size()\n";
    check(
        "math",
        "export pow(float x, float y) => x * 10 + y",
        &format!("{changing}plot(math.pow(a.size(), g()))"),
        &[23.0],
    );
    check(
        "input",
        "export foo(float x, float y) => x * 10 + y",
        &format!("{changing}plot(input.foo(a.size(), g()))\nplot(input.float(4.5))"),
        &[23.0, 4.5],
    );
    // The call itself changes what an operand before it read.
    check(
        "ta",
        "export sma(array<float> a) =>\n    a.push(1.0)\n    a.size()",
        "a = array.from(1.0, 2.0)\nplot(a.size() * 100 + ta.sma(a))",
        &[203.0],
    );
    // A constructor with type arguments is always the built-in.
    check(
        "array",
        "export new(int n) => array.from(1.0)",
        "type P\n    float q\na = array.from(1.0, 2.0)\ng() =>\n    a.push(1.0)\n    P.new(1.0)\nb = array.new<P>(a.size(), g())\nplot(b.size())",
        &[2.0],
    );
}

/// `array.new<float>()` is no call of `new_float`, and scripts cannot even write
/// `matrix.new_float()` or `map.new_string_float()`.
#[test]
fn a_constructor_with_type_arguments_is_always_the_built_in() {
    check(
        "array",
        "export new_float(int n, float v) => array.from(v * 7)\nexport new_int(int n) => 1\nexport new(int n) => 1",
        "type P\n    float q\na = array.new<float>(2, 1.0)\nplot(a.sum())\nplot(array.new_float(2, 1.0).sum())\n\
         var b = array.new<int>(3, 7)\nplot(b.size())\nf() => array.new<int>(4, 7)\nplot(f().size())\n\
         [c] = array.new<float>(5)\n[d] = array.new<P>(6)\nplot(c.size() * 10 + d.size())",
        &[2.0, 7.0, 3.0, 4.0, 56.0],
    );
    check(
        "matrix",
        "export new_int(int n) => n",
        "plot(matrix.new<int>(2, 3, 1).columns())",
        &[3.0],
    );
    check(
        "map",
        "export new_string_float() => 5",
        "m = map.new<string, float>()\nm.put(\"a\", 4.0)\nplot(m.get(\"a\"))",
        &[4.0],
    );
    // The argument that changes the array comes after the one that reads it.
    check(
        "array",
        "export new_int(int n, int v) => array.from(1)",
        "a = array.from(1.0, 2.0)\ng() =>\n    a.push(1.0)\n    a.size()\nb = array.new<int>(a.size(), g())\nplot(b.size() * 10 + b.get(0))",
        &[23.0],
    );
}

#[test]
fn a_built_in_that_is_not_exported_can_be_destructured() {
    let exports = [library("M", "export twice(float x) => x * 2")];
    let source = script(INDICATOR, "ta", "[a] = ta.sma(close, 2)\nplot(a)");
    let average = vec![None, Some(1.5), Some(2.5), Some(3.5)];
    assert_eq!(plots(&run_script(&source, &exports)), [average]);
    let nested = "f() => [close, open]\n[a, b] = request.security_lower_tf(syminfo.tickerid, \"1\", f())\nplot(a.size() + b.size())";
    let source = script(INDICATOR, "request", nested);
    let compiled = compile_with_libraries(&source, &exports, CompileOptions::default());
    assert!(compiled.success, "{:?}", compiled.diagnostics);
}

/// A library that exports no `point` leaves the built-in type alone.
#[test]
fn the_type_chart_point_stays_reachable() {
    let body = "type Q\n    chart.point p\nf(chart.point p) => p.price\nmethod g(chart.point p) => p.price * 10\n\
                chart.point p = chart.point.new(1, 2, 3.0)\narray<chart.point> a = array.new<chart.point>()\na.push(p)\n\
                q = Q.new(p)\nplot(f(p) + p.g())\nplot(a.first().price + q.p.price)";
    check(
        "chart",
        "export twice(float x) => x * 2",
        body,
        &[33.0, 6.0],
    );
    let private = "type point\n    float v\nexport twice(float x) => x * 2";
    check("chart", private, body, &[33.0, 6.0]);
    check(
        "chart",
        "export type point\n    float v",
        "chart.point p = chart.point.new(7.0)\nplot(p.v)",
        &[7.0],
    );
    check(
        "chart",
        "export enum point\n    a\n    b",
        "chart.point p = chart.point.b\nplot(p == chart.point.b ? 1 : 0)",
        &[1.0],
    );
}

/// As with any alias, a variable or a type of the script comes before the library.
#[test]
fn a_variable_or_type_with_the_name_of_the_alias_comes_first() {
    check(
        "ta",
        "export max(float x = 50) => x",
        "f(array<float> ta) => ta.max()\nplot(f(array.from(1.0, 2.0)))\nplot(ta.max())\nta = array.from(3.0, 4.0)\nplot(ta.max())",
        &[2.0, 50.0, 4.0],
    );
    check(
        "line",
        "export get_y1(float x = 50) => x",
        "line = line.new(0, 1.0, 1, 2.0)\nplot(line.get_y1())",
        &[1.0],
    );
    // A number has no built-in methods, so only a method of the script comes first.
    check(
        "math",
        "export abs(float x = 1) => x * 3\nexport sign(float x = 1) => x * 5",
        "method abs(int x) => x * 1000\nmath = 3\nplot(math.abs())\nplot(math.sign())",
        &[3000.0, 5.0],
    );
    // The method changes the array after the operand before it has read the size.
    check(
        "array",
        "export insert(int i = 0, float x = 0) => x",
        "array = array.from(1.0, 2.0)\nb = array\ng() =>\n    b.push(9.0)\n    7.0\narray.insert(b.size(), g())\nplot(b.get(2))",
        &[7.0],
    );
    check(
        "ticker",
        "export new(float x) => x * 2\nexport copy(float x) => x * 2",
        "type ticker\n    float a\nt = ticker.new(3.0)\nplot(t.a)\nplot(ticker.copy(t).a)",
        &[3.0, 3.0],
    );
}

/// A type with the name of the alias has `new` and `copy`. For every other exported
/// name, an alias such as `ta` gives what any other alias gives, never the built-in.
#[test]
fn a_type_with_the_name_of_the_alias_does_not_bring_the_built_in_back() {
    let exports = "export macd(float a, int b, int c, int d) => [1.0, 2.0, 3.0]\nexport sma(float a, int b) => 5.0\nexport entry(string a, string b) => 5.0";
    let ty = |alias: &str| format!("type {alias}\n    float a\n");
    for alias in ["ta", "qq"] {
        let tuple = format!(
            "{}[a, b, c] = {alias}.macd(close, 2, 3, 4)\nplot(a)\nplot(b)\nplot(c)",
            ty(alias)
        );
        check(alias, exports, &tuple, &[1.0, 2.0, 3.0]);
        let requested = format!("{}[a, b, c] = request.security(syminfo.tickerid, \"D\", {alias}.macd(close, 2, 3, 4))\nplot(a)\nplot(b)\nplot(c)", ty(alias));
        check(alias, exports, &requested, &[1.0, 2.0, 3.0]);
        let scalar = format!("{}plot({alias}.sma(close, 2))", ty(alias));
        let message = format!("E0237: type `{alias}` has no method `sma`");
        assert_eq!(errors(alias, exports, &scalar), [message]);
    }
    for alias in ["strategy", "qq"] {
        let source = script(
            "strategy(\"T\")",
            alias,
            &format!("{}{alias}.entry(\"a\", strategy.long)", ty(alias)),
        );
        let libraries = [library("M", exports)];
        let compiled = compile_with_libraries(&source, &libraries, CompileOptions::default());
        let messages: Vec<_> = compiled.diagnostics.iter().map(|d| &d.message).collect();
        assert!(!compiled.success, "{source}");
        assert_eq!(messages, [&format!("type `{alias}` has no method `entry`")]);
    }
}

#[test]
fn a_method_call_on_a_built_in_value_does_not_go_through_the_alias() {
    check(
        "math",
        MATH,
        "method half(float x) => x / 2\nplot(math.pi.half())\nplot(math.pi.half() - (math.pi).half())",
        &[std::f64::consts::FRAC_PI_2, 0.0],
    );
    // The library's enum comes before the constant `strategy.direction.long`.
    check_in(
        "strategy(\"T\")",
        "strategy",
        "export enum direction\n    long\nexport method code(direction d) => 4",
        "plot(strategy.direction.long.code())",
        &[4.0],
    );
}

#[test]
fn namespaces_with_their_own_dispatch_are_replaced_too() {
    for namespace in ["line", "label", "box", "table", "linefill", "polyline"] {
        check(
            namespace,
            "export twice(float x) => x * 2\nexport new(float x) => x * 3\nexport delete(float x) => x * 5",
            &format!("plot({namespace}.twice(3))\nplot({namespace}.new(3))\nplot({namespace}.delete(3))"),
            &[6.0, 9.0, 15.0],
        );
    }
    check(
        "line",
        "export get_x1(float x) => x * 2",
        "l = line.new(0, 7.0, 1, 8.0)\nplot(line.get_y1(l))\nplot(line.get_x1(3))",
        &[7.0, 6.0],
    );
    check(
        "footprint",
        "export delta(float x) => x * 2\nexport get_row_by_price(float x, float y) => x + y",
        "plot(footprint.delta(3))\nplot(footprint.get_row_by_price(1, 2))",
        &[6.0, 3.0],
    );
    check(
        "volume_row",
        "export delta(float x) => x * 2",
        "plot(volume_row.delta(3))",
        &[6.0],
    );
    check(
        "input",
        "export color(float x) => x * 2",
        "plot(input.color(3))",
        &[6.0],
    );
}

#[test]
fn a_replaced_request_is_an_ordinary_call() {
    check_in(
        "indicator(\"T\", dynamic_requests = false)",
        "request",
        "export foo(float x) => x * 2\nexport security(float x) => [x, x * 3]\nexport security_lower_tf(float x) => [x, x * 5]",
        "x = 0.0\nif close > 0\n    x := request.foo(3)\nplot(x)\n[a, b] = request.security(2)\nplot(a + b)\n[c, d] = request.security_lower_tf(2)\nplot(c + d)",
        &[6.0, 8.0, 12.0],
    );
}

#[test]
fn statements_run_the_library_function() {
    let source = script(
        "strategy(\"T\")",
        "strategy",
        "strategy.entry(\"a\", 1.0)\nstrategy.close_all()\nplot(math.abs(strategy.position_size))",
    );
    let exports = [library("M", "export entry(string id, float x) => x")];
    let run = run_script(&source, &exports);
    assert_eq!(plots(&run), [vec![Some(0.0); 4]]);
    let source = script(
        INDICATOR,
        "log",
        "f() =>\n    log.info(\"a\")\nf()\nplot(log.info(\"a\"))\nplot(f())",
    );
    let run = run_script(&source, &[library("M", "export info(string s) => 5.0")]);
    assert_eq!(plots(&run), [[Some(5.0); 4], [Some(5.0); 4]]);
    assert!(run.logs.is_empty());
}

/// The compiler looks at some arguments before it analyzes them.
#[test]
fn an_argument_does_not_take_its_type_or_range_from_the_built_in() {
    check(
        "array",
        "export get(array<chart.point> a, int i) => i + 0",
        "pts = array.new<chart.point>()\npts.push(chart.point.from_index(1, 1.0))\nl = label.new(array.get(pts, 2), 5.0)\nplot(l.get_x())\nplot(l.get_y())",
        &[2.0, 5.0],
    );
    let source = script(
        INDICATOR,
        "ta",
        "var n = 0\nx = n == 0 ? close : ta.valuewhen(true, close, -1)\nif bar_index == 2\n    n := 1\nplot(x)",
    );
    let exports = [library(
        "M",
        "export valuewhen(bool c, float s, int o) => 5.0",
    )];
    assert_eq!(
        plots(&run_script(&source, &exports)),
        [[Some(1.0), Some(2.0), Some(3.0), Some(5.0)]]
    );
    // `math.max(2, 3)` is 1 here, so the average is the close itself.
    let source = script(
        INDICATOR,
        "math",
        "plot(ta.sma(close, math.max(2, 3)))\nn = math.max(2, 3)\nplot(ta.sma(close, n))",
    );
    let close = [Some(1.0), Some(2.0), Some(3.0), Some(4.0)];
    let exports = [library("M", "export max(int a, int b) => 1")];
    assert_eq!(plots(&run_script(&source, &exports)), [close, close]);
}

/// An alias belongs to the source that has the import.
#[test]
fn an_alias_counts_only_in_its_own_source() {
    let n = library("N", "export sma(float s, int n) => 777.0");
    let m = library(
        "M",
        "import me/N/1 as ta\ng = ta.sma(close, 2)\nexport f(float x) => ta.sma(x, 2)\nexport h() => g",
    );
    let source = script(
        INDICATOR,
        "lib",
        "plot(lib.f(close))\nplot(lib.h())\nplot(ta.sma(close, 2))",
    );
    let average = vec![None, Some(1.5), Some(2.5), Some(3.5)];
    let constant = vec![Some(777.0); 4];
    assert_eq!(
        plots(&run_script(&source, &[n.clone(), m])),
        [constant.clone(), constant.clone(), average.clone()]
    );
    let m = library("M", "export f(float x) => ta.sma(x, 2)");
    let source = script(
        INDICATOR,
        "lib",
        "import me/N/1 as ta\nplot(ta.sma(close, 2))\nplot(lib.f(close))",
    );
    assert_eq!(plots(&run_script(&source, &[n, m])), [constant, average]);
}

#[test]
fn types_and_enums_of_the_library_stay_reachable() {
    check(
        "ta",
        "export type Foo\n    float q\nexport method foo(Foo f) => f.q",
        "z = ta.Foo.new(7.0)\nplot(z.q)\nplot(ta.foo(z))",
        &[7.0, 7.0],
    );
    check_in(
        "strategy(\"T\")",
        "strategy",
        "export enum direction\n    long\n    up",
        "plot(strategy.direction.long == strategy.direction.up ? 1 : 0)",
        &[0.0],
    );
}

/// A script means the same whatever the alias is: with an alias that is no namespace,
/// and as long as the other one so that all positions agree, the program is equal. So
/// saved programs and live bars need no tests of their own.
#[test]
fn the_name_of_the_alias_does_not_change_the_program() {
    let scalar = "export sma(float s, int n) => s * n\nexport abs(float s) => s * 3\nexport flag() => true\nexport change() => true\nexport cross(float a) => close > a\nexport rsi(float a) => 1";
    let count = "export abs() =>\n    var x = 0\n    x += 1\n    x";
    for (alias, exports, body) in [
        ("ta", scalar, "plot(@.sma(close, 2))\nplot(@.sma(n = 2, s = close)[1])"),
        ("ta", scalar, "@.sma(close, 2)\nif close > 2\n    @.sma(close, 3)\nplot(1)"),
        ("ta", scalar, "x = if close > 2\n    @.sma(close, 2)\nplot(x)\ny = switch\n    @.change() => @.sma(close, 5000000)\n    => 0\nplot(y)"),
        ("ta", scalar, "s = 0.0\nfor i = 1 to 3\n    s += @.sma(close, i)\nwhile @.sma(s, 1) < 100\n    s += 10\nplot(s)"),
        ("ta", scalar, "f(x, y = @.sma(2, 3)) => @.sma(x, 2) + y\nplot(f(1))\nf(2)"),
        ("ta", scalar, "plot(request.security(syminfo.tickerid, \"D\", @.sma(close, 2)))"),
        // A value that changes only where a library function says so.
        ("ta", scalar, "var n = 2\nif @.rsi(close) > 5\n    n := 3\nplot(ta.wma(close, n))"),
        ("ta", scalar, "var n = 2\nif @.cross(2)\n    n := 3\nplot(ta.wma(close, n))"),
        ("ta", scalar, "f() =>\n    var n = 2\n    if @.change()\n        n := 3\n    ta.wma(close, n)\nplot(f())"),
        ("math", scalar, "math = 3\nplot(math + @.abs(2))"),
        ("math", count, "var n = 2\nif @.abs() == 3\n    n := 3\nplot(ta.sma(close, n))"),
        ("str", "export length(string s) => 100\nexport tostring(float x) => \"abcd\"", "plot(@.length(\"a\"))\nplot(str.pos(\"xabcd\", @.tostring(1)))"),
        ("color", "export new(float x) => x * 2\nexport rgb(float x) => x * 3", "plot(@.new(2) + @.rgb(2), color = color.red)"),
        ("array", "export new_float(int n) => 1\nexport push(float x) => 1", "a = array.new<float>(2, close)\nvar b = array.new<int>(3)\nplot(a.sum() + b.size() + @.push(1))\nm = map.new<string, float>()\nm.put(\"a\", 1)\nfor [k, v] in m\n    c = array.new<float>(1, v)\n    c.clear()"),
        ("ta", "export max(float x = 5) => x", "@ = array.from(1.0, 2.0)\ng() =>\n    @.push(9.0)\n    1.0\nplot(@.max() + g() * @.max())"),
        ("timeframe", "export change(string s) => 5", "plot(@.change(\"D\"))\nplot(timeframe.multiplier)"),
        ("array", "export from(float a, float b) => array.from(a, b, 5.0)", "plot(@.from(1.0, 2.0).size())\nplot(@.from(1.0, 2.0).sum())"),
    ] {
        let name = "q".repeat(alias.len());
        let [replaced, neutral] = [alias, name.as_str()].map(|alias| {
            let source = script(INDICATOR, alias, &body.replace('@', alias));
            let libraries = [library("M", exports)];
            let compiled = compile_with_libraries(&source, &libraries, CompileOptions::default());
            assert!(compiled.success, "{source}\n{:?}", compiled.diagnostics);
            serde_json::to_string(&compiled.program).expect("a program")
        });
        // A variable with the name of the alias keeps its name.
        let neutral = neutral.replace(&format!("\"{name}\""), &format!("\"{alias}\""));
        assert_eq!(replaced, neutral, "{alias}: {body}");
    }
    // Both refuse the same scripts.
    for alias in ["ta", "qq"] {
        let body =
            format!("var int n = 2\nif {alias}.change()\n    n := 3\nplot(ta.linreg(close, 2, n))");
        assert!(
            errors(alias, scalar, &body)[0].starts_with("E0219"),
            "{alias}"
        );
    }
}

/// The errors of a script or library compiled with `libraries`.
fn all_errors(source: &str, libraries: &[(String, String)]) -> Vec<String> {
    let compiled = compile_with_libraries(source, libraries, CompileOptions::default());
    let errors = compiled.diagnostics.iter().filter(|d| d.is_error());
    errors
        .map(|d| format!("{}: {}", d.code.as_deref().unwrap_or(""), d.message))
        .collect()
}

/// An export may not create an input or, without dynamic requests, a request. A
/// library function that replaces one of these built-ins is neither.
#[test]
fn checks_of_exports_follow_the_alias() {
    let inner = library(
        "K",
        "export price(float x) => x * 2\nexport security(float x) => x * 3",
    );
    let declared = |alias: &str, body: &str| {
        format!("//@version=6\nlibrary(\"M\", dynamic_requests = false)\nimport me/K/1 as {alias}\n{body}\n")
    };
    let main = script(INDICATOR, "m", "plot(m.f(5))");
    for (alias, body, expected) in [
        ("input", "export f(float x) => input.price(x)", 10.0),
        ("request", "export f(float x) => request.security(x)", 15.0),
    ] {
        let source = declared(alias, body);
        let inner = [inner.clone()];
        assert_eq!(all_errors(&source, &inner), [""; 0], "{source}");
        let libraries = [("me/M/1".to_string(), source), inner[0].clone()];
        assert_eq!(plots(&run_script(&main, &libraries)), [[Some(expected); 4]]);
    }
    // What the library does not export stays the built-in.
    for (alias, body, code) in [
        (
            "input",
            "export f(float x) => input.float(1.0) + x",
            "E0243",
        ),
        ("k", "export f(float x) => input.int(1) + x", "E0243"),
        (
            "request",
            "export f(float x) => request.security_lower_tf(syminfo.tickerid, \"1\", x).size()",
            "E0242",
        ),
    ] {
        let source = declared(alias, body);
        let found = all_errors(&source, std::slice::from_ref(&inner));
        assert_eq!(found.len(), 1, "{source}: {found:?}");
        assert!(found[0].starts_with(code), "{source}: {found:?}");
    }
}

/// A record and a library may both have the name of a drawing.
#[test]
fn a_record_and_a_library_may_share_the_name_of_a_drawing() {
    let exports = "export get_x1(float x) => x * 10\nexport copy(float x) => x * 100\nexport mk() => line.new(0, 5, 1, 6)\nexport y(line x) => x.get_y1()";
    check(
        "line",
        exports,
        "a = line.copy(3.0)\nplot(a)\nplot(line.get_x1(2))\nplot(line.y(line.mk()))\nplot(line.new(0, 7, 1, 8).get_y1())",
        &[300.0, 20.0, 5.0, 7.0],
    );
    let record = "type line\n    float n\n";
    check(
        "line",
        exports,
        &format!("{record}a = line.new(3)\nb = line.copy(a)\nb.n := 4\nplot(a.n)\nplot(b.n)\nplot(line.all.size())"),
        &[3.0, 4.0, 0.0],
    );
    // As with any alias, the type has no other function.
    assert_eq!(
        errors("line", exports, &format!("{record}plot(line.get_x1(2))")),
        ["E0237: type `line` has no method `get_x1`"]
    );
}

/// A function that nothing calls means the same functions as one that is called.
#[test]
fn an_uncalled_function_follows_the_alias() {
    let exports = "export round(float x, string s) => x\nexport get_x1(float x) => x\nexport plot(float x) => x\nexport entry(float x) => x";
    for (alias, call) in [
        ("math", "math.round(x, \"a\")"),
        ("math", "math.abs(x)"),
        ("math", "math.missing(x)"),
        ("line", "line.get_x1(x)"),
        ("line", "line.missing(x)"),
        ("line", "line.all.size()"),
        ("line", "line.all.missing()"),
        ("strategy", "strategy.entry(x)"),
        ("chart", "chart.point.missing(x)"),
        ("ta", "ta.missing(x)"),
        ("footprint", "footprint.plot(x)"),
    ] {
        let uncalled = format!("f(float x) => {call}\nplot(close)");
        let called = format!("f(float x) => {call}\nplot(f(close))");
        let found =
            |body: &str| all_errors(&script(INDICATOR, alias, body), &[library("M", exports)]);
        assert_eq!(found(&uncalled), found(&called), "{alias}: {call}");
    }
    let typed = "type line\n    float n\nf(float x) => line.get_x1(x)\nplot(close)";
    assert_eq!(
        errors("line", exports, typed),
        ["E0237: type `line` has no method `get_x1`"]
    );
}

/// A typed parameter of such a function is `series` unless the function needs it to
/// be `simple`, as in any other function.
#[test]
fn a_typed_parameter_of_the_function_has_the_usual_qualifier() {
    let ema = "export abs(int n) => ta.ema(close, n)";
    check("math", ema, "plot(math.abs(1) - close)", &[0.0]);
    let refused = errors("math", ema, "plot(math.abs(bar_index + 1))");
    assert_eq!(refused.len(), 1, "{refused:?}");

    let pass = "export abs(int n) => n\nexport sign(simple int n) => n";
    check(
        "math",
        pass,
        "plot(ta.ema(close, math.sign(1)) - close)",
        &[0.0],
    );
    let refused = errors("math", pass, "plot(ta.ema(close, math.abs(1)))");
    assert_eq!(refused.len(), 1, "{refused:?}");
}

/// The compiler works out `str.lower("A")` as the function of the library.
#[test]
fn a_constant_text_comes_from_the_library_function() {
    let exports = "export lower(string s) => \"own\"\nexport upper(string s) => s + \"x\"";
    let source = script(INDICATOR, "str", "plot(close, str.lower(\"A\"))");
    let run = run_script(&source, &[library("M", exports)]);
    assert_eq!(run.plots[0].title.as_deref(), Some("own"));
    let refused = errors("str", exports, "plot(close, str.upper(\"A\"))");
    assert_eq!(refused.len(), 1, "{refused:?}");
}
