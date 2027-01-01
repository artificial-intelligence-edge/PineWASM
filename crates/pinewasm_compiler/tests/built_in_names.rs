//! Names that a script may use although a built-in has them:
//!
//! - a user function may have the name of a built-in variable that is not also
//!   a built-in function. `high()` calls it, `high` stays the built-in;
//! - a variable that holds a built-in object may have the name of a namespace,
//!   and the constants, variables and drawing lists of the namespace stay
//!   readable;
//! - a variable may have the name of its own user-defined type, and keeps its
//!   methods.

use pinewasm_compiler::{
    compile, compile_and_run_with_libraries, compile_with_libraries, CompileOptions, CompileResult,
    MarketData, RunOptions,
};
use serde_json::{json, Value};

fn market() -> MarketData {
    let closes = [101.0, 99.0, 102.5];
    MarketData {
        open: vec![100.0; closes.len()],
        high: closes.iter().map(|c| c + 1.0).collect(),
        low: closes.iter().map(|c| c - 2.0).collect(),
        close: closes.to_vec(),
        volume: vec![1000.0; closes.len()],
        time: (0..closes.len() as i64)
            .map(|bar| 1_700_000_000_000 + bar * 86_400_000)
            .collect(),
        ..MarketData::default()
    }
}

fn source(body: &str) -> String {
    format!("//@version=6\nindicator(\"Names\", overlay = true)\n{body}\n")
}

/// The values of every plot, and the whole result as JSON.
fn run_source(source: &str, libraries: &[(&str, &str)]) -> (Vec<Value>, Value) {
    let libraries: Vec<_> = libraries
        .iter()
        .map(|(path, text)| ((*path).to_string(), (*text).to_string()))
        .collect();
    let result = compile_and_run_with_libraries(
        source,
        &libraries,
        &market(),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    let compiled = result.compile.as_ref().expect("compile result");
    assert!(compiled.success, "{source}\n{:?}", result.diagnostics);
    assert!(
        result.runtime_errors.is_empty(),
        "{source}\n{:?}",
        result.runtime_errors
    );
    let plots = result
        .plots
        .iter()
        .map(|plot| serde_json::to_value(&plot.values).unwrap())
        .collect();
    (plots, serde_json::to_value(&result).unwrap())
}

fn plots(body: &str) -> Vec<Value> {
    run_source(&source(body), &[]).0
}

fn compiled(body: &str) -> CompileResult {
    compile(&source(body), CompileOptions::default())
}

fn codes(result: &CompileResult) -> Vec<&str> {
    result
        .diagnostics
        .iter()
        .filter_map(|d| d.code.as_deref())
        .collect()
}

// -- functions ---------------------------------------------------------------

#[test]
fn a_function_may_have_the_name_of_a_built_in_variable() {
    let body = "high() =>\n    var float r = na\n    r := math.max(nz(r), high)\n    r\n\
                plot(high())\nplot(high)\nplot(high[1])";
    assert_eq!(
        plots(body),
        [
            json!([102.0, 102.0, 103.5]),
            json!([102.0, 100.0, 103.5]),
            json!([null, 102.0, 100.0]),
        ]
    );
    // The function shadows nothing.
    assert_eq!(codes(&compiled(body)), Vec::<&str>::new());
}

#[test]
fn such_a_function_works_in_every_form_of_call() {
    for (body, expected) in [
        // Called above its definition.
        (
            "plot(low())\nlow() => low - 1",
            vec![json!([98.0, 96.0, 99.5])],
        ),
        // History of the built-in in the body, and of the call.
        (
            "close() => close[1]\nplot(close())\nplot(close()[1])",
            vec![json!([null, 101.0, 99.0]), json!([null, null, 101.0])],
        ),
        // Overloads and named arguments.
        (
            "volume() => volume\nvolume(float k) => volume * k\n\
             plot(volume() + volume(2))\nplot(volume(k = 3))",
            vec![
                json!([3000.0, 3000.0, 3000.0]),
                json!([3000.0, 3000.0, 3000.0]),
            ],
        ),
        // A tuple, and a call as a statement.
        (
            "hl2() => [high, low]\nbar_index() =>\n    log.info(\"bar\")\n\
             [a, b] = hl2()\nbar_index()\nplot(a - b)\nplot(hl2)\nplot(bar_index)",
            vec![
                json!([3.0, 3.0, 3.0]),
                json!([100.5, 98.5, 102.0]),
                json!([0.0, 1.0, 2.0]),
            ],
        ),
        // A parameter of the same name, of this function and of another one.
        (
            "high() => 1\nf(high) => high() + high\nopen(float open) => open * 2\n\
             plot(f(5))\nplot(open(4))",
            vec![json!([6.0, 6.0, 6.0]), json!([8.0, 8.0, 8.0])],
        ),
        // A plain function and a method of one name.
        (
            "high() => 1\nmethod high(float x) => x + 1\nplot(close.high())\nplot(high())",
            vec![json!([102.0, 100.0, 103.5]), json!([1.0, 1.0, 1.0])],
        ),
        // The function takes the built-in's place in no argument.
        (
            "high() => 10\nplot(ta.highest(2))\nplot(ta.sma(high(), 1))\n\
             plot(request.security(syminfo.tickerid, timeframe.period, high()))",
            vec![
                json!([null, 102.0, 103.5]),
                json!([10.0, 10.0, 10.0]),
                json!([10.0, 10.0, 10.0]),
            ],
        ),
    ] {
        assert_eq!(plots(body), expected, "{body}");
    }
}

#[test]
fn the_name_of_the_function_changes_no_result() {
    for template in [
        "NAME(x) =>\n    var int n = 0\n    n += 1\n    x + n\n\
         float r = 0\nif close > open\n    r := NAME(1)\nelse\n    r := NAME(2)\n\
         s = switch\n    close > open => NAME(10)\n    => NAME(20)\n\
         for i = 1 to 3\n    r += NAME(i)\nplot(r)\nplot(s)\nplot(ta.sma(NAME(close), 2))",
        "NAME() => false\nvar float v = 0\nif NAME()\n    v := close\nplot(v)",
        "NAME() => open > 1\nvar int v = 3\nif NAME()\n    v := 4\nplot(ta.sma(close, v))",
    ] {
        for name in ["high", "volume", "timenow"] {
            let named = source(&template.replace("NAME", name));
            let plain = source(&template.replace("NAME", "fn"));
            assert_eq!(run_source(&named, &[]).0, run_source(&plain, &[]).0);
            let strategy = |text: &str| {
                text.replace("indicator(", "strategy(")
                    + "if close > open\n    strategy.entry(\"L\", strategy.long)\nplot(strategy.position_size)\n"
            };
            assert_eq!(
                run_source(&strategy(&named), &[]).0,
                run_source(&strategy(&plain), &[]).0
            );
        }
    }
}

#[test]
fn a_variable_and_a_function_may_share_such_a_name() {
    let body = "float high = 1\nhigh() => 2\nplot(high + high())";
    assert_eq!(plots(body), [json!([3.0, 3.0, 3.0])]);
    assert_eq!(codes(&compiled(body)), ["W0006"]);
    // The body reads the variable that is declared above it.
    let body = "float high = 1\nhigh() => high\nplot(high + high())";
    assert_eq!(plots(body), [json!([2.0, 2.0, 2.0])]);
    // Declared below, the variable does not reach the body, so the script uses
    // both it and the built-in.
    let body = "high() => high\nfloat high = 1\nplot(high + high())";
    assert!(codes(&compiled(body)).contains(&"E0211"));
}

#[test]
fn calls_that_do_not_fit_are_still_errors() {
    for (body, code) in [
        ("high() => 1\nplot(high(2))", "E0224"),
        ("high() => 1\nhigh() => 2\nplot(high())", "E0224"),
        ("plot(close())", "E0203"),
        ("time() => 1\nplot(time())", "E0211"),
        ("year() => 1\nplot(year())", "E0211"),
        ("label() => 1\nplot(label())", "E0211"),
        ("int() => 1\nplot(int())", "E0211"),
    ] {
        let result = compiled(body);
        assert!(codes(&result).contains(&code), "{body}: {result:?}");
    }
    // Only a method has the name.
    assert_eq!(
        plots("method high(float x) => x + 1\nplot(high(close))"),
        [json!([102.0, 100.0, 103.5])]
    );
}

#[test]
fn a_library_may_export_such_functions() {
    let library = "//@version=6\nlibrary(\"V\")\n\
        export high() => ta.highest(high, 2)\nexport close() => close[1]\n\
        export method low(float x) => x + low\n";
    // The source of the library itself, and its use.
    let own = compile(library, CompileOptions::default());
    assert!(own.success, "{:?}", own.diagnostics);
    let main = source(
        "import me/V/1 as v\nhigh() => 7\nplot(v.high())\nplot(v.close())\n\
         plot(close.low())\nplot(v.low(close))\nplot(high())\nplot(high)",
    );
    let (values, _) = run_source(&main, &[("me/V/1", library)]);
    assert_eq!(
        values,
        [
            json!([null, 102.0, 103.5]),
            json!([null, 101.0, 99.0]),
            json!([200.0, 196.0, 203.0]),
            json!([200.0, 196.0, 203.0]),
            json!([7.0, 7.0, 7.0]),
            json!([102.0, 100.0, 103.5]),
        ]
    );
}

// -- values of a namespace behind a variable ---------------------------------

#[test]
fn a_drawing_variable_does_not_hide_the_constants_of_its_namespace() {
    let (_, result) = run_source(
        &source(
            "var label = label.new(bar_index, close)\n\
             label.set_style(label, label.style_label_left)\n\
             line line = line.new(0, 1, 1, 2)\n\
             if barstate.islast\n    line.set_style(line, line.style_dashed)",
        ),
        &[],
    );
    assert_eq!(
        result["drawings"]["labels"][0]["fields"]["style"],
        "label.style_label_left"
    );
    assert_eq!(
        result["drawings"]["lines"][2]["fields"]["style"],
        "line.style_dashed"
    );
}

#[test]
fn a_drawing_parameter_does_not_hide_them_either() {
    let script = |a: &str, b: &str| {
        source(&format!(
            "f(label {a}, line {b}) =>\n    label.set_style({a}, label.style_label_left)\n    \
             line.set_style({b}, line.style_dashed)\n    array.size(label.all) * 10 + line.get_x2({b})\n\
             var x = label.new(bar_index, close)\nvar y = line.new(0, 1, 4, 2)\nplot(f(x, y))"
        ))
    };
    let (values, named) = run_source(&script("label", "line"), &[]);
    assert_eq!(values, [json!([14.0, 14.0, 14.0])]);
    let (_, plain) = run_source(&script("a", "b"), &[]);
    assert_eq!(named["drawings"], plain["drawings"]);
}

#[test]
fn a_drawing_variable_does_not_hide_the_list_of_its_namespace() {
    for (kind, new) in [
        ("line", "line.new(0, 1, 1, 2)"),
        ("label", "label.new(0, 1)"),
        ("box", "box.new(0, 2, 1, 1)"),
        ("table", "table.new(position.top_right, 1, 1)"),
        (
            "polyline",
            "polyline.new(array.from(chart.point.from_index(0, 1), chart.point.from_index(1, 2)))",
        ),
        (
            "linefill",
            "linefill.new(line.new(0, 1, 1, 2), line.new(0, 2, 1, 3), color.red)",
        ),
    ] {
        let body = format!(
            "var {kind} = {new}\nint n = 0\nfor item in {kind}.all\n    n += 1\n\
             plot(array.size({kind}.all))\nplot({kind}.all.size())\nplot(n)\n\
             old = {kind}.all[1]\nplot(na(old) ? 0 : array.size(old))"
        );
        let one = json!([1.0, 1.0, 1.0]);
        assert_eq!(
            plots(&body),
            [one.clone(), one.clone(), one, json!([0.0, 1.0, 1.0])],
            "{body}"
        );
    }
}

#[test]
fn the_kind_of_the_object_does_not_matter() {
    let (values, result) = run_source(
        &source(
            "chart = chart.point.now(1)\nline = label.new(bar_index, close)\n\
             label.set_text(line, line.style_dashed)\n\
             plot(chart.price)\nplot(chart.is_standard ? 1 : 0)",
        ),
        &[],
    );
    assert_eq!(values, [json!([1.0, 1.0, 1.0]), json!([1.0, 1.0, 1.0])]);
    let (_, plain) = run_source(
        &source("x = label.new(bar_index, close)\nlabel.set_text(x, line.style_dashed)"),
        &[],
    );
    assert_eq!(result["drawings"], plain["drawings"]);
}

#[test]
fn the_constants_stay_compile_time_constants() {
    let script = |name: &str| {
        source(&format!(
            "var {name} = label.new(bar_index, close)\n\
             s = input.string(label.style_label_left, \"Style\", \
             options = [label.style_label_left, label.style_label_right])\n\
             label.set_style({name}, s)"
        ))
    };
    let (_, named) = run_source(&script("label"), &[]);
    let (_, plain) = run_source(&script("x"), &[]);
    assert_eq!(named["inputs"], plain["inputs"]);
    assert_eq!(
        named["drawings"]["labels"][0]["fields"]["style"],
        "label.style_label_left"
    );
    assert_eq!(named["drawings"], plain["drawings"]);
}

#[test]
fn other_members_of_the_variable_are_still_errors() {
    for (body, code) in [
        ("var label = label.new(0, 1)\nplot(label.zz)", "E0237"),
        (
            "var label = label.new(0, 1)\nlabel.style_label_left := \"x\"",
            "E0237",
        ),
        (
            "var label = label.new(0, 1)\ns = label.style_label_left[1]",
            "E0209",
        ),
        // A variable of a user-defined type hides the namespace.
        (
            "type P\n    float a = 1\nsyminfo = P.new()\nplot(syminfo.mintick)",
            "E0237",
        ),
    ] {
        let result = compiled(body);
        assert!(codes(&result).contains(&code), "{body}: {result:?}");
    }
}

// -- methods of a variable named like its type -------------------------------

#[test]
fn a_variable_with_the_name_of_its_type_has_its_methods() {
    for (body, expected) in [
        (
            "type foo\n    float a = 1\nmethod run(foo self) => self.a\n\
             var foo = foo.new()\nplot(foo.run())",
            json!([1.0, 1.0, 1.0]),
        ),
        (
            "type foo\n    float a = 1\nmethod run(foo self) => self.a\n\
             f(foo foo) => foo.run()\nplot(f(foo.new(3)))",
            json!([3.0, 3.0, 3.0]),
        ),
        // The variable holds a list of the type.
        (
            "type foo\n    float a = 1\nvar foo = array.new<foo>()\n\
             foo.push(foo.new(2))\nplot(foo.size())",
            json!([1.0, 2.0, 3.0]),
        ),
        // A method with a tuple.
        (
            "type foo\n    float a = 1\nmethod m(foo self) => [self.a, 2]\n\
             foo = foo.new()\n[p, q] = foo.m()\nplot(p + q)",
            json!([3.0, 3.0, 3.0]),
        ),
        // `new` and `copy` stay the functions of the type.
        (
            "type foo\n    float a = 1\nmethod new(foo self) => 9\n\
             var foo = foo.new()\nother = foo.copy(foo)\nother.a := 5\nmore = foo.new(7)\n\
             plot(foo.a * 100 + other.a * 10 + more.a)",
            json!([157.0, 157.0, 157.0]),
        ),
        // Without an argument, `copy` is the method of the variable.
        (
            "type foo\n    float a = 1\nfoo = foo.new()\nother = foo.copy()\nother.a := 5\n\
             plot(foo.a * 10 + other.a)",
            json!([15.0, 15.0, 15.0]),
        ),
        (
            "type foo\n    float a = 1\nfoo = array.new<foo>(2, foo.new(1))\n\
             other = foo.copy()\nother.push(foo.new(3))\nplot(foo.size() * 10 + other.size())",
            json!([23.0, 23.0, 23.0]),
        ),
        (
            "type foo\n    float a = 1\nfoo = map.new<string, foo>()\nfoo.put(\"k\", foo.new(4))\n\
             other = foo.copy()\nfoo.clear()\nplot(foo.size() * 10 + other.size())",
            json!([1.0, 1.0, 1.0]),
        ),
        (
            "type foo\n    float a = 1\nmethod copy(foo self) => self.a + 6\n\
             foo = foo.new()\nplot(foo.copy())",
            json!([7.0, 7.0, 7.0]),
        ),
        // A method that changes the object.
        (
            "type foo\n    float a = 0\nmethod add(foo self, float x = 1) =>\n    \
             self.a := self.a + x\n    self\n\
             var foo = foo.new()\nfoo.add()\nplot(foo.add(x = 2).a)",
            json!([3.0, 6.0, 9.0]),
        ),
    ] {
        assert_eq!(plots(body), [expected], "{body}");
    }
}

#[test]
fn a_library_may_name_a_parameter_like_its_type() {
    let library = "//@version=6\nlibrary(\"T\")\nexport type foo\n    float a = 1\n\
        export method run(foo self) => self.a * 2\n\
        export twice(foo foo) => foo.run() + foo.run()\n";
    let main = source("import me/T/1 as t\nplot(t.twice(t.foo.new(3)))");
    let (values, _) = run_source(&main, &[("me/T/1", library)]);
    assert_eq!(values, [json!([12.0, 12.0, 12.0])]);
}

/// The name of the variable must not change when an operand is evaluated.
#[test]
fn such_a_call_evaluates_its_operands_from_left_to_right() {
    for name in ["foo", "x"] {
        // The size is read before the method pushes: 0 * 10 + 1.
        let body = format!(
            "type foo\n    float a = 1\nmethod m(foo self, array<int> log) =>\n    \
             log.push(1)\n    log.size()\n\
             {name} = foo.new()\nlog = array.new<int>()\nplot(log.size() * 10 + {name}.m(log))"
        );
        assert_eq!(plots(&body), [json!([1.0, 1.0, 1.0])], "{body}");
        // The same for a user method named `copy`.
        let body = format!(
            "type foo\n    array<int> log\nmethod copy(foo self) =>\n    self.log.push(1)\n    \
             self.log.size()\nlog = array.new<int>()\n{name} = foo.new(log)\n\
             plot(log.size() * 10 + {name}.copy())"
        );
        assert_eq!(plots(&body), [json!([1.0, 1.0, 1.0])], "{body}");
        // The index is read before `g` pushes: element 0 is replaced.
        let body = format!(
            "type foo\n    float a = 1\nlog = array.new<int>()\n{name} = array.new<foo>()\n\
             {name}.push(foo.new(1))\n{name}.push(foo.new(2))\n\
             g() =>\n    log.push(1)\n    foo.new(9)\n\
             {name}.set(log.size(), g())\n\
             first = {name}.get(0)\nsecond = {name}.get(1)\nplot(first.a * 10 + second.a)"
        );
        assert_eq!(plots(&body), [json!([92.0, 92.0, 92.0])], "{body}");
    }
}

#[test]
fn methods_that_the_variable_does_not_have_are_errors() {
    let library = |text: &str| compile_with_libraries(text, &[], CompileOptions::default());
    let result = library(&source(
        "type foo\n    float a = 1\nmethod run(foo self) => self.a\nplot(foo.run())",
    ));
    assert_eq!(codes(&result), ["E0237"], "{result:?}");
    let result = library(&source(
        "type foo\n    float a = 1\nmethod run(foo self) => self.a\nvar foo = foo.new()\nplot(foo.runn())",
    ));
    assert_eq!(codes(&result), ["E0237"], "{result:?}");
    assert_eq!(result.diagnostics[0].notes, ["did you mean `run`?"]);
    // Without such an object, `copy` is the function of the type, which takes one.
    for variable in ["", "foo = 1\n"] {
        let result = library(&source(&format!(
            "type foo\n    float a = 1\n{variable}bar = foo.copy()"
        )));
        assert_eq!(
            result.diagnostics[0].message, "`foo.copy` is missing required argument `id`",
            "{result:?}"
        );
    }
    // A type and a variable with the name of a namespace, which has such a function.
    let result = library(&source(
        "type math\n    float a = 1\nmethod max(math self, array<int> log) =>\n    log.push(1)\n    \
         log.size()\nmath = math.new()\nlog = array.new<int>()\nplot(log.size() * 10 + math.max(log))",
    ));
    assert_eq!(codes(&result), ["E0237"], "{result:?}");
    assert_eq!(
        result.diagnostics[0].notes,
        ["`math` is also the name of a built-in namespace; rename the variable to call its methods"]
    );
    // The variable is no value with methods.
    let result = library(&source(
        "type foo\n    float a = 1\nfoo = 1\nplot(foo.run())",
    ));
    assert_eq!(codes(&result), ["E0237"], "{result:?}");
}

/// Types of the language keep their rule: the name means the namespace.
#[test]
fn a_variable_named_like_a_built_in_type_calls_the_namespace() {
    for body in [
        "method m(footprint self) => 1\nf(footprint footprint) => footprint.m()\n\
         plot(f(request.footprint(10)))",
        "method m(label self) => 1\nlabel = label.new(0, 1)\nplot(label.m())",
    ] {
        assert!(!compiled(body).success, "{body}");
    }
}
