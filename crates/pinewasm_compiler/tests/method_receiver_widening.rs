//! An `int` receiver of a `float` method. In the function form `half(n)` the
//! receiver is the first argument, so it widens as an `int` argument of a plain
//! function does, unless a method on `int` can take the call. The dot form
//! `n.half()` needs a method on `int`. Expected values are written by hand.

use pinewasm_compiler::{
    compile_and_run_with_libraries, compile_with_libraries, CompileOptions, MarketData, RunOptions,
    Value,
};

const LIB: &str = r#"//@version=6
library("L")
export method half(float x) => x / 2
export method pair(float x, float k) => [x / k, x * k]
export method lift(float x) =>
    y = x
    y += 0.5
    y
export method scale(int x) => x * 100
export method both(float x) => x + 0.5
method both(int x) => x * 100
method hidden(float x) => x / 2
export inside(int n) => half(n) + n.both()
export method area(int x, int y) => x * y
export method rate(int x, int y) => x * y
export method rate(float x) => x / 2
export type Box
    int k
export method boxed(int x, Box b) => x + b.k
export zero() => 42
"#;

fn libs() -> Vec<(String, String)> {
    vec![("me/L/1".to_owned(), LIB.to_owned())]
}

/// Every plot of `body` over three bars that close at 10, 20 and 30.
fn plots(body: &str) -> Vec<Vec<Value>> {
    let closes = vec![10.0, 20.0, 30.0];
    let market = MarketData {
        open: closes.clone(),
        high: closes.clone(),
        low: closes.clone(),
        close: closes,
        volume: vec![1.0; 3],
        ..MarketData::default()
    };
    let run = compile_and_run_with_libraries(
        &format!("//@version=6\nindicator(\"Receivers\")\n{body}"),
        &libs(),
        &market,
        CompileOptions::default(),
        &RunOptions::default(),
    );
    let compiled = run.compile.as_ref().expect("the script was compiled");
    assert!(compiled.success, "{body}\n{:?}", run.diagnostics);
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    run.plots.iter().map(|plot| plot.values.clone()).collect()
}

/// Asserts that each plot of `body` has the listed values on the three bars.
fn assert_plots(body: &str, expected: &[[f64; 3]]) {
    let expected: Vec<Vec<Value>> = expected
        .iter()
        .map(|values| values.map(Value::Float).to_vec())
        .collect();
    assert_eq!(plots(body), expected, "{body}");
}

/// Asserts that `body` is refused with exactly these codes and messages.
fn assert_refused(body: &str, expected: &[(&str, &str)]) {
    let source = format!("//@version=6\nindicator(\"Receivers\")\n{body}");
    let compiled = compile_with_libraries(&source, &libs(), CompileOptions::default());
    assert!(!compiled.success, "{body}");
    let found: Vec<(&str, &str)> = compiled
        .diagnostics
        .iter()
        .map(|d| (d.code.as_deref().unwrap_or(""), d.message.as_str()))
        .collect();
    assert_eq!(found, expected, "{body}");
}

#[test]
fn an_int_receiver_reaches_a_float_method_in_the_function_form() {
    assert_plots(
        r"type P
    int k
method half(float x) => x / 2
n = 5
i = input.int(7)
p = P.new(9)
xs = array.from(3, 4)
plot(half(3))
plot(half(n))
plot(half(n + 2))
plot(half(bar_index))
plot(half(i))
plot(half(p.k))
plot(half(xs.first()))
plot(half(xs.size()).half())
plot(half(dayofweek.tuesday))
",
        &[
            [1.5; 3],
            [2.5; 3],
            [3.5; 3],
            [0.0, 0.5, 1.0],
            [3.5; 3],
            [4.5; 3],
            [1.5; 3],
            [0.5; 3],
            [1.5; 3],
        ],
    );
}

#[test]
fn a_widened_receiver_is_a_float_inside_the_method() {
    // Inside the body the receiver is a `float`: it picks `float` overloads,
    // starts a `float` variable and fills an `array<float>`.
    assert_plots(
        r"kind(int x) => 1
kind(float x) => 2
method kindOf(int x) => 1
method kindOf(float x) => 2
method lift(float x) =>
    y = x
    y += 0.5
    y
method inner(float x) => kind(x) * 10 + x.kindOf()
method boxed(float x) =>
    values = array.from(x)
    values.push(0.25)
    values.sum()
n = 3
plot(lift(n))
plot(lift(bar_index))
plot(inner(n))
plot(inner(bar_index))
plot(boxed(n))
",
        &[[3.5; 3], [0.5, 1.5, 2.5], [22.0; 3], [22.0; 3], [3.25; 3]],
    );
}

#[test]
fn an_int_method_wins_over_a_float_method() {
    // Also when the `int` method is imported and the `float` one is local. Both forms
    // reach an `int` method.
    assert_plots(
        r"import me/L/1 as L
method f(float x) => x / 2
method f(int x) => x + 10
method scale(float x) => x / 2
n = 3
plot(n.f())
plot(f(n))
plot(bar_index.f())
plot(close.f())
plot(n.scale())
plot(L.scale(n))
plot(close.scale())
",
        &[
            [13.0; 3],
            [13.0; 3],
            [10.0, 11.0, 12.0],
            [5.0, 10.0, 15.0],
            [300.0; 3],
            [300.0; 3],
            [5.0, 10.0, 15.0],
        ],
    );
}

#[test]
fn a_float_method_takes_the_call_that_no_int_method_can_take() {
    // By argument count, name or type, and also when the `int` method is
    // imported. `kind(n, f())` learns the type of `f()` by evaluating it once.
    assert_plots(
        r"import me/L/1 as L
method sc(int x, int y) => x * y
method sc(float x) => x / 2
method per(int x, string s) => 1.0
method per(float x, float y) => x / y
method named(int x, int a) => 1.0
method named(float x, int b) => x / b
method area(float x) => x / 2
method kind(int x, string s) => 1.0
method kind(int x, bool b) => 2.0
method kind(float x, float y) => x / y
method two(int x, int y) => [x, y]
method two(float x) => [x / 2, x * 2]
var seen = array.new<int>()
f() =>
    seen.push(1)
    2.0
n = 5
[a, b] = two(n)
plot(sc(5))
plot(sc(n))
plot(sc(bar_index))
plot(per(n, 2.0))
plot(named(n, b = 2))
plot(area(n))
plot(L.rate(n))
plot(kind(n, f()))
plot(seen.size())
plot(a * 100 + b)
",
        &[
            [2.5; 3],
            [2.5; 3],
            [0.0, 0.5, 1.0],
            [2.5; 3],
            [2.5; 3],
            [2.5; 3],
            [2.5; 3],
            [2.5; 3],
            [1.0, 2.0, 3.0],
            [260.0; 3],
        ],
    );
}

#[test]
fn an_int_method_that_can_take_the_call_still_wins() {
    // The `float` methods would take each of these calls too. A parameter type
    // written with an import alias, or a library's own type, is a match.
    assert_plots(
        r"import me/L/1 as L
enum Side
    up
method sc(int x, float y) => 1.0
method sc(float x, float y) => 2.0
method at(int x, L.Box b) => 1.0
method at(float x, b) => 2.0
method on(int x, Side s) => 1.0
method on(float x, s) => 2.0
method of(int x, array<int> xs) => 1.0
method of(float x, xs) => 2.0
method boxed(float x, b) => 2.0
n = 5
box1 = L.Box.new(1)
xs = array.from(1, 2)
plot(sc(n, 2))
plot(sc(n, ta.sma(close, 1)))
plot(at(n, box1))
plot(on(n, Side.up))
plot(of(n, xs))
plot(boxed(n, box1))
",
        &[[1.0; 3], [1.0; 3], [1.0; 3], [1.0; 3], [1.0; 3], [6.0; 3]],
    );
}

#[test]
fn an_int_receiver_reaches_a_library_method() {
    // A private `int` method is not the importer's, but the library's own
    // body calls it: inside(5) = 2.5 + 500.
    assert_plots(
        r"import me/L/1 as L
n = 5
plot(L.half(n))
plot(L.half(bar_index))
plot(L.lift(n))
plot(L.lift(5))
plot(L.both(n))
plot(L.inside(n))
",
        &[
            [2.5; 3],
            [0.0, 0.5, 1.0],
            [5.5; 3],
            [5.5; 3],
            [5.5; 3],
            [502.5; 3],
        ],
    );
}

#[test]
fn a_widened_receiver_returns_a_tuple() {
    assert_plots(
        r"import me/L/1 as L
method split(float x, float k = 2) => [x / k, x * k]
n = 5
[a, b] = split(n)
[c, d] = split(n, k = 4)
[e, f] = split(bar_index)
[g, h] = L.pair(n, 2)
plot(a * 100 + b)
plot(c * 100 + d)
plot(e * 100 + f)
plot(g * 100 + h)
",
        &[[260.0; 3], [145.0; 3], [0.0, 52.0, 104.0], [260.0; 3]],
    );
}

#[test]
fn a_widened_receiver_is_evaluated_once_and_in_order() {
    // Each call has its own state, and a method in an arm that is not taken
    // does not run.
    assert_plots(
        r"values = array.from(7, 5, 2)
method join(float x, float y) => x * 10 + y
method take(float x) =>
    t = values.pop()
    t
method total(float x) =>
    var sum = 0.0
    sum += x / 2
    sum
n = 1
plot(join(values.pop(), values.pop()))
plot(false ? take(n) : values.size())
plot(values.size() * 10 + take(n))
plot(total(n))
plot(total(bar_index))
",
        &[
            [25.0; 3],
            [1.0; 3],
            [17.0; 3],
            [0.5, 1.0, 1.5],
            [0.0, 0.5, 1.5],
        ],
    );
}

#[test]
fn computed_arguments_of_a_widened_receiver_run_in_parameter_order() {
    // `f()` pops first, whichever way the arguments are written, and its type
    // picks the overload: 3 * 10 + 2. The `int` method cannot take the string.
    assert_plots(
        r#"method p(float x, int a, int b) => a * 10 + b
method p(float x, float a, int b) => a * 100 + b
method q(int x, float s) => 1.0
method q(int x, bool s) => 2.0
method q(float x, string s, int b) => str.length(s) * 10 + b
xs = array.from(1, 2, 3)
ys = array.from(1, 2, 3)
zs = array.from(1, 2, 3)
f(array<int> v) => v.pop()
word(array<int> v) => str.repeat("a", v.pop())
n = 5
plot(p(n, f(xs), xs.pop()))
plot(p(bar_index, b = ys.pop(), a = f(ys)))
plot(q(n, b = zs.pop(), s = word(zs)))
"#,
        &[[32.0; 3], [32.0; 3], [32.0; 3]],
    );
}

#[test]
fn a_missing_int_receiver_stays_missing() {
    let values = plots("method half(float x) => x / 2\nint n = na\nplot(half(n))\n");
    assert_eq!(values, vec![vec![Value::Na; 3]]);
}

#[test]
fn an_import_alias_keeps_its_functions_over_an_int_receiver() {
    // `L` is an import and an `int` variable. `L.zero()` calls the library, and
    // `zero(L)` the method with the variable.
    assert_plots(
        "import me/L/1 as L\nmethod zero(float x) => x / 2\nL = 5\nplot(L.zero())\nplot(zero(L))\n",
        &[[42.0; 3], [2.5; 3]],
    );
    // A library method takes its receiver as the first argument: 3 / 2.
    assert_plots(
        "import me/L/1 as L\nmethod half(float x, float y) => x + y\nL = 5\nplot(L.half(3.0))\n",
        &[[1.5; 3]],
    );
}

#[test]
fn the_dot_form_needs_a_method_on_int() {
    let methods = "method half(float x) => x / 2\nmethod sc(int x, int y) => x * y\nmethod sc(float x) => x / 2\nn = 5\n";
    for (body, code, message) in [
        ("plot(n.half())", "E0202", "unknown function `n.half`"),
        (
            "plot(bar_index.half())",
            "E0202",
            "unknown function `bar_index.half`",
        ),
        (
            "plot((n + 2).half())",
            "E0237",
            "type `int` has no method `half`",
        ),
        (
            "plot(array.from(3, 4).first().half())",
            "E0237",
            "type `int` has no method `half`",
        ),
        (
            "[a, b] = n.half()\nplot(a + b)",
            "E0202",
            "unknown function `n.half`",
        ),
        // An imported method is not reached either.
        (
            "import me/L/1 as L\nplot(n.lift())",
            "E0202",
            "unknown function `n.lift`",
        ),
        // The `int` method is the only one that the call can mean.
        (
            "plot(n.sc())",
            "E0224",
            "`sc` expects 2 argument(s), found 1",
        ),
    ] {
        assert_refused(&format!("{methods}{body}\n"), &[(code, message)]);
    }
}

#[test]
fn only_an_int_widens_and_only_to_float() {
    let half = "method half(float x) => x / 2\n";
    for (body, code, message) in [
        (
            "b = true\nplot(b.half())",
            "E0202",
            "unknown function `b.half`",
        ),
        (
            "plot(half(true))",
            "E0237",
            "type `bool` has no method `half`",
        ),
        (
            "plot(half(\"a\"))",
            "E0237",
            "type `string` has no method `half`",
        ),
        (
            "method up(int x) => x + 1\nplot(close.up())",
            "E0202",
            "unknown function `close.up`",
        ),
        (
            "method mid(array<float> x) => x.avg()\nxs = array.from(1, 2)\nplot(xs.mid())",
            "E0235",
            "unknown method `mid` on array<int>",
        ),
        (
            "method mid(array<float> x) => x.avg()\nplot(mid(array.from(1, 2)))",
            "E0237",
            "type `array<int>` has no method `mid`",
        ),
        (
            "import me/L/1 as L\nn = 5\nplot(n.hidden())",
            "E0202",
            "unknown function `n.hidden`",
        ),
        (
            "import me/L/1 as L\nplot(L.half(true))",
            "E0243",
            "library `L` has no exported method `half` for bool",
        ),
    ] {
        assert_refused(&format!("{half}{body}\n"), &[(code, message)]);
    }
}

#[test]
fn errors_name_the_method_that_the_receiver_reached() {
    assert_refused(
        "method f(float x) => x\nmethod f(float x, int y) => y\nn = 5\nplot(f(n, 1, 2))\n",
        &[(
            "E0224",
            "no overload of `float.f` takes these 2 argument(s)",
        )],
    );
    assert_refused(
        "method f(float x) =>\n    n = 3\n    f(n)\nplot(f(1))\n",
        &[("E0224", "function `float.f` is recursive")],
    );
    // When neither method can take the call, the `int` one is named.
    assert_refused(
        "method f(int x, string s) => 1.0\nmethod f(float x, float y) => x / y\nn = 5\nplot(f(n, true))\n",
        &[("E0205", "`int.f` argument `s` must be string, found bool")],
    );
}
