//! A pivot width that a `:=` changes is read on every execution, wherever the
//! `:=`, its guard and the call stand.
//!
//! Every script runs twice more: once with `+ 0 * bar_index` on the width,
//! which nothing can fold, and once with the value that the variable starts
//! with. The pivots have to be those of the first. Where they differ from the
//! second, the width changes.

use pinewasm_compiler::{
    compile_and_run_with_libraries, compile_with_libraries, CompileOptions, MarketData, RunOptions,
    Value,
};

fn market() -> MarketData {
    let close: Vec<f64> = (0..60).map(|i| f64::from(i * 7 % 11 + i * i % 5)).collect();
    MarketData {
        open: close.iter().map(|x| x - 0.5).collect(),
        high: close.iter().map(|x| x + 1.0).collect(),
        low: close.iter().map(|x| x - 1.0).collect(),
        volume: vec![1.0; close.len()],
        time: (0..close.len())
            .map(|i| 1_704_067_200_000 + i as i64 * 300_000)
            .collect(),
        timeframe: "5".into(),
        close,
        ..MarketData::default()
    }
}

/// Statements that set a guard, and the condition on it under which the width
/// changes. Read once from top to bottom, each one seems to be settled.
const GUARDS: &[(&str, &str)] = &[
    // `once` runs its block on one bar.
    ("first = false\nonce\n    first := true", "not first"),
    ("count = 0\nonce true\n    count := 4", "count < 4"),
    ("float size = 0\nonce\n    size := 4.5", "size < 4"),
    ("string s = \"a\"\nonce\n    s := \"b\"", "s == \"a\""),
    ("series bool first = false\nonce\n    first := true", "not first"),
    ("first = false\nonce bar_index > 3\n    first := true", "not first"),
    ("later = true\nif true\n    once\n        later := false", "later"),
    ("first = false\nfor i = 0 to 0\n    once\n        first := true", "not first"),
    // So does a `var` that is initialized by a block.
    (
        "first = false\nvar float base = if true\n    first := true\n    close\nelse\n    open",
        "not first",
    ),
    (
        "first = false\nvar float base = if bar_index >= 0\n    first := true\n    close\nelse\n    first := true\n    open",
        "not first",
    ),
    (
        "first = false\nvarip int base = if true\n    first := true\n    bar_index\nelse\n    3",
        "not first",
    ),
    (
        "count = 0\nvar int base = switch\n    true =>\n        count := 1\n        5\n    => 3",
        "count == 0",
    ),
    (
        "first = false\nvar int base = if true\n    for i = 0 to 1\n        first := true\n        5\nelse\n    3",
        "not first",
    ),
    (
        "first = false\nvar int base = if true\n    while not first\n        first := true\n    5\nelse\n    3",
        "not first",
    ),
    // A loop can be left before the last line of its body.
    (
        "hit = false\nfor i = 0 to 2\n    hit := close[i] > 9\n    if hit\n        break\n    hit := false",
        "hit",
    ),
    (
        "hit = false\nfor i = 0 to 2\n    hit := true\n    if bar_index % 7 == 6\n        continue\n    hit := false",
        "hit",
    ),
    (
        "count = 0\ni = 0\nwhile i < 3\n    i += 1\n    count := 1\n    if bar_index % 7 == 6\n        break\n    count := 0",
        "count == 1",
    ),
    (
        "hit = false\ni = 0\nwhile i < 3\n    i += 1\n    hit := true\n    if bar_index % 7 == 6\n        continue\n    hit := false",
        "hit",
    ),
    (
        "hit = false\nfor price in array.from(close, open)\n    hit := true\n    if bar_index % 7 == 6\n        break\n    hit := false",
        "hit",
    ),
    (
        "hit = false\nfor [i, price] in array.from(close, open)\n    hit := true\n    if bar_index % 7 == 6\n        continue\n    hit := false",
        "hit",
    ),
    (
        "missed = true\nfor i = 0 to 3\n    if bar_index % 7 == 6\n        break\n    missed := false",
        "missed",
    ),
    (
        "hit = false\nfor i = 0 to 1\n    for j = 0 to 1\n        hit := true\n        if bar_index % 7 == 6\n            break\n        hit := false",
        "hit",
    ),
    // The first bar has no bar before it.
    ("on = true", "not on[1]"),
    ("age = 1", "not (age[1] == 1)"),
    // The guard changes on the bar before.
    ("var on = false\non := bar_index % 7 == 5", "on"),
    ("var int age = 0\nage := age + 1", "age % 7 == 6"),
    ("varip on = true\nif bar_index > 9\n    on := false", "on"),
];

/// Libraries, each with its name and text, and a script.
type Place = (&'static [(&'static str, &'static str)], &'static str);

/// Where the variable, the call and the guard stand. `WIDTH` is the width in
/// the call, `GUARD` and `ON` are the two parts of a guard.
const PLACES: &[Place] = &[
    (
        &[],
        "var int v = 1\nx = ta.pivothigh(close, WIDTH(v), 1)\nGUARD\nif ON\n    v := v % 3 + 1\nplot(x)",
    ),
    (
        &[],
        "f() =>\n    var int v = 1\n    x = ta.pivotlow(close, 1, WIDTH(v))\n    GUARD\n    if ON\n        v := v % 3 + 1\n    x\nplot(f())",
    ),
    // The change comes a bar later, through a guard of its own.
    (
        &[],
        "f() =>\n    var int v = 1\n    var bool grown = false\n    x = ta.pivothigh(close, WIDTH(v), 1)\n    if grown\n        v := v % 3 + 1\n    GUARD\n    grown := ON\n    x\nplot(f())",
    ),
    (
        &[],
        "var bool grown = false\nf() =>\n    varip v = 1\n    x = ta.pivothigh(close, WIDTH(v), 1)\n    if grown\n        v := v % 3 + 1\n    x\nplot(f())\nGUARD\nif ON\n    grown := true\nelse\n    grown := false",
    ),
    // A parameter hides the variable, the guard or both.
    (
        &[],
        "piv(series int q) => ta.pivothigh(close, WIDTH(q), 1)\nvar int v = 1\nx = piv(v)\nGUARD\nif ON\n    v := v % 3 + 1\nplot(x)",
    ),
    (
        &[],
        "piv(series int q) => ta.pivothigh(close, WIDTH(q), 1)\nf() =>\n    var int v = 1\n    x = piv(v)\n    GUARD\n    if ON\n        v := v % 3 + 1\n    x\nplot(f())",
    ),
    (
        &[],
        "f(bool on) =>\n    var int v = 1\n    x = ta.pivothigh(close, WIDTH(v), 1)\n    if on\n        v := v % 3 + 1\n    x\nGUARD\nplot(f(ON))",
    ),
    (
        &[],
        "method piv(int q) => ta.pivothigh(close, WIDTH(q), 1)\nmethod step(int q, bool on) => on ? q % 3 + 1 : q\nf() =>\n    var v = 1\n    x = v.piv()\n    GUARD\n    v := v.step(ON)\n    x\nplot(f())",
    ),
    // A name that changes chooses the width.
    (
        &[],
        "n = input.int(1)\nvar mode = \"a\"\nw = switch mode\n    \"a\" => n\n    => 3\nx = ta.pivothigh(close, WIDTH(w), 1)\nGUARD\nif ON\n    mode := \"b\"\nplot(x)",
    ),
    (
        &[],
        "n = input.int(1)\nf() =>\n    var wide = false\n    w = wide ? 3 : n\n    x = ta.pivothigh(close, WIDTH(w), 1)\n    GUARD\n    if ON\n        wide := true\n    x\nplot(f())",
    ),
    // A library holds the function, its own variable, a guard, or only the
    // call.
    (
        &[(
            "L",
            "export f() =>\n    var int v = 1\n    x = ta.pivothigh(close, WIDTH(v), 1)\n    GUARD\n    if ON\n        v := v % 3 + 1\n    x",
        )],
        "import me/L/1 as L\nplot(L.f())",
    ),
    (
        &[(
            "L",
            "var int v = 1\nx = ta.pivothigh(close, WIDTH(v), 1)\nGUARD\nif ON\n    v := v % 3 + 1\nexport f() => x",
        )],
        "import me/L/1 as L\nplot(L.f())",
    ),
    (
        &[(
            "L",
            "var bool grown = false\ngrows = grown\nGUARD\ngrown := ON\nexport f() =>\n    var int v = 1\n    x = ta.pivothigh(close, WIDTH(v), 1)\n    if grows\n        v := v % 3 + 1\n    x",
        )],
        "import me/L/1 as L\nplot(L.f())",
    ),
    (
        &[(
            "L",
            "export method piv(int q) => ta.pivothigh(close, WIDTH(q), 1)",
        )],
        "import me/L/1 as L\nf() =>\n    var int v = 1\n    x = v.piv()\n    GUARD\n    if ON\n        v := v % 3 + 1\n    x\nplot(f())",
    ),
    // The signatures of a library name its own types.
    (
        &[(
            "L",
            "export type Level\n    float base = 0\nexport enum Side\n    up\n    down\nexport method piv(Level this, series int q, Side side = Side.up) =>\n    x = this.base + ta.pivothigh(close, WIDTH(q), 1)\n    side == Side.up ? x : -x",
        )],
        "import me/L/1 as L\nlevel = L.Level.new()\nf() =>\n    var int v = 1\n    x = level.piv(v) - 2 * nz(level.piv(v, L.Side.down))\n    GUARD\n    if ON\n        v := v % 3 + 1\n    x\nplot(f())",
    ),
    (
        &[
            (
                "Inner",
                "export piv(series int q) => ta.pivothigh(close, WIDTH(q), 1)",
            ),
            (
                "L",
                "import me/Inner/1 as Inner\nexport f() =>\n    var int v = 1\n    x = Inner.piv(v)\n    GUARD\n    if ON\n        v := v % 3 + 1\n    x",
            ),
        ],
        "import me/L/1 as L\nplot(L.f())",
    ),
];

/// `text` with the guard in the place of `GUARD` and `ON`.
fn guarded(text: &str, (guard, on): (&str, &str)) -> String {
    let mut lines = String::new();
    for line in text.lines() {
        let indent = &line[..line.len() - line.trim_start().len()];
        let inserted = if line.trim_start() == "GUARD" {
            guard
        } else {
            line.trim_start()
        };
        for line in inserted.lines() {
            lines.push_str(&format!("{indent}{line}\n"));
        }
    }
    lines.replace("ON", on)
}

/// `text` with `width` around the name in each `WIDTH(name)`.
fn with_width(text: &str, width: fn(&str) -> String) -> String {
    let Some((before, rest)) = text.split_once("WIDTH(") else {
        return text.to_string();
    };
    let (name, after) = rest.split_once(')').expect("a closed marker");
    format!("{before}{}{}", width(name), with_width(after, width))
}

/// The text of a script, and those of its libraries by their import paths.
fn sources(libraries: &[(&str, String)], script: &str) -> (String, Vec<(String, String)>) {
    let libraries = libraries.iter().map(|(name, text)| {
        let text = format!("//@version=6\nlibrary(\"{name}\")\n{text}");
        (format!("me/{name}/1"), text)
    });
    let source = format!("//@version=6\nindicator(\"P\")\n{script}\n");
    (source, libraries.collect())
}

/// The plot of a script that reports nothing but a call that a bar may skip
/// (`W0008`), and whether its pivot reads the widths at run time.
fn pivots(libraries: &[(&str, String)], script: &str) -> (Vec<Value>, bool) {
    let (source, libraries) = sources(libraries, script);
    let options = CompileOptions::default();
    let compiled = compile_with_libraries(&source, &libraries, options);
    let reports = compiled.diagnostics.iter();
    let other: Vec<_> = reports
        .filter(|report| report.code.as_deref() != Some("W0008"))
        .collect();
    assert!(other.is_empty(), "{source}\n{libraries:?}\n{other:?}");
    let program = compiled.program.expect("program");
    let result = compile_and_run_with_libraries(
        &source,
        &libraries,
        &market(),
        options,
        &RunOptions::default(),
    );
    assert_eq!(result.runtime_errors, [], "{source}\n{libraries:?}");
    let at_run_time = format!("{:?}", program.main().code).contains("WindowPivotDynamic");
    (result.plots[0].values.clone(), at_run_time)
}

/// Run a script with the width as it is written, with the width that nothing
/// can fold, and with the width 1 that the variable starts with. The first two
/// have to give the same pivots. Returns whether the third gives others, and
/// whether the width as written is read at run time.
fn changes_and_is_read(libraries: &[(&str, String)], script: &str) -> (bool, bool) {
    let run = |width: fn(&str) -> String| {
        let libraries: Vec<(&str, String)> = libraries
            .iter()
            .map(|(name, text)| (*name, with_width(text, width)))
            .collect();
        pivots(&libraries, &with_width(script, width))
    };
    let (written, at_run_time) = run(str::to_string);
    let (right, _) = run(|name| format!("{name} + 0 * bar_index"));
    let (frozen, _) = run(|_| "1 + 0 * bar_index".to_string());
    assert_eq!(written, right, "{script}\n{libraries:?}");
    (right != frozen, at_run_time)
}

#[test]
fn a_pivot_width_follows_a_change_behind_every_guard() {
    for &(libraries, script) in PLACES {
        for &guard in GUARDS {
            let libraries: Vec<(&str, String)> = libraries
                .iter()
                .map(|(name, text)| (*name, guarded(text, guard)))
                .collect();
            let script = guarded(script, guard);
            assert_eq!(
                changes_and_is_read(&libraries, &script),
                (true, true),
                "{script}\n{libraries:?}"
            );
        }
    }
}

/// Where the guard compares constants, the compiler knows as well as the run
/// whether the `:=` runs. Only a width that never changes keeps the fixed form.
#[test]
fn a_guard_of_constants_decides_as_the_run_does() {
    const ORDERED: &[&str] = &["==", "!=", "<", "<=", ">", ">="];
    const LOGIC: &[&str] = &["and", "or", "==", "!=", "and not", "? on :"];
    let mut settled = 0;
    let mut changing = 0;
    for (ty, values, operators) in [
        // The largest two are the same float.
        (
            "int",
            &["0", "1", "-3", "9007199254740992", "9007199254740993"][..],
            ORDERED,
        ),
        // A float comparison has a tolerance.
        ("float", &["0", "1e-11", "1e-9", "-2.5", "1e300"], ORDERED),
        ("string", &["\"a\"", "\"b\"", "\"\""], &["==", "!="]),
        ("bool", &["true", "false"], LOGIC),
    ] {
        for (left, right) in values
            .iter()
            .flat_map(|left| values.iter().map(move |right| (left, right)))
        {
            for operator in operators {
                let script = format!(
                    "on = false\nf({ty} left, {ty} right) =>\n    var int v = 1\n    x = ta.pivothigh(close, WIDTH(v), 1)\n    if left {operator} right\n        v := 3\n    x\nplot(f({left}, {right}))"
                );
                let (changes, at_run_time) = changes_and_is_read(&[], &script);
                assert_eq!(changes, at_run_time, "{script}");
                settled += usize::from(!changes);
                changing += usize::from(changes);
            }
        }
    }
    assert!(settled > 100 && changing > 100, "{settled}, {changing}");
}

/// A width that the caller may leave out is `na` then, and a condition takes
/// fixed widths instead. The call that would read the `na` does not run.
#[test]
fn a_width_that_the_caller_leaves_out_is_not_read() {
    let fixed = |width: i32| {
        let script = format!("plot(ta.pivothigh(close, {width}, {width}))");
        pivots(&[], &script).0
    };
    assert_ne!(fixed(5), fixed(2));
    assert_ne!(fixed(5), fixed(3));
    for helper in [
        "f(simple int len = na) => na(len) ? ta.pivothigh(close, 5, 5) : ta.pivothigh(close, len, len)",
        "f(simple int len = na) =>\n    if na(len)\n        ta.pivothigh(close, 5, 5)\n    else\n        ta.pivothigh(close, len, len)",
        "f(simple int len = na) =>\n    w = na(len) ? 5 : len\n    ta.pivothigh(close, w, w)",
        "piv(series int q) => ta.pivothigh(close, q, q)\nf(simple int len = na) =>\n    var int w = len\n    na(w) ? piv(5) : piv(w)",
    ] {
        for (call, width) in [("f()", 5), ("f(na)", 5), ("f(2)", 2), ("f(3)", 3)] {
            let (found, _) = pivots(&[], &format!("{helper}\nplot({call})"));
            assert_eq!(found, fixed(width), "{helper}\n{call}");
        }
    }
}

/// Each check of a `while` works its condition out again, so a `:=` in the loop changes
/// the width of a pivot that is written there, also without `var`.
#[test]
fn a_loop_brings_a_later_write_back_to_the_width() {
    for (declaration, write) in [
        ("w = 1", "w := 3"),
        ("w = 1", "if i > 0\n        w := 3"),
        ("var w = 1", "w := 3"),
    ] {
        let script = format!(
            "{declaration}\nx = 0\ni = -1\nwhile i < (na(ta.pivothigh(close, WIDTH(w), 1)) ? 1 : 3)\n    i += 1\n    {write}\n    x += 1\nplot(x)"
        );
        assert_eq!(changes_and_is_read(&[], &script), (true, true), "{script}");
    }
}

/// An error: its message, and the code and the text of each of its labels.
type Report = (String, Vec<(String, String)>);

/// The errors of a script, each an `E0222`.
fn reports(libraries: &[(&str, String)], script: &str) -> Vec<Report> {
    let (source, libraries) = sources(libraries, script);
    let compiled = compile_with_libraries(&source, &libraries, CompileOptions::default());
    let errors = (compiled.diagnostics.iter()).filter(|report| report.is_error());
    let reports = errors.map(|error| {
        assert_eq!(error.code.as_deref(), Some("E0222"), "{source}\n{error:?}");
        let labels = error.labels.iter().map(|label| {
            let text = match label.span.source.0 {
                0 => &source,
                library => &libraries[library as usize - 1].1,
            };
            let marked = &text[label.span.start as usize..label.span.end as usize];
            (marked.to_owned(), label.message.clone())
        });
        (error.message.clone(), labels.collect())
    });
    reports.collect()
}

/// The one error of a script, an `E0222`.
fn refusal(libraries: &[(&str, String)], script: &str) -> Report {
    let mut reports = reports(libraries, script);
    let report = reports.pop().filter(|_| reports.is_empty());
    report.unwrap_or_else(|| panic!("no single error: {reports:?}\n{script}"))
}

/// The labels of an error about `call` in `end`, the end of a `for`.
fn in_the_end(call: &str, why: &str, end: &str) -> Vec<(String, String)> {
    let ahead = "store the value in a variable ahead of this loop, and use the variable here";
    [(call, why), (end, ahead)]
        .map(|(marked, text)| (marked.to_owned(), text.to_owned()))
        .to_vec()
}

/// The refusal of `call` in the end of a `for`, for a call that runs once per bar.
fn once_per_bar(call: &str, why: &str, end: &str) -> Report {
    let name = call.split('(').next().expect("a call");
    (
        format!("stateful `{name}` cannot run again before every pass of a `for`"),
        in_the_end(call, why, end),
    )
}

/// The refusal of the pivot `call` in the end of a `for`, for its widths.
fn for_its_widths(call: &str, why: &str, end: &str) -> Report {
    let name = call.split('(').next().expect("a call");
    (
        format!("`{name}` cannot read its widths in the end of a `for`"),
        in_the_end(call, &format!("a width of it {why}"), end),
    )
}

/// The end of a `for` is worked out again before every pass. A pivot whose widths
/// are not fixed is refused in it, however the end reaches it.
#[test]
fn a_pivot_that_reads_its_widths_is_refused_in_the_end_of_a_for() {
    const LIBRARY: &str = "export top(int left) => ta.pivothigh(close, left, 1)";
    const READ: &str = "is read each time that it runs";
    for (call, function, end) in [
        ("ta.pivothigh(close, bar_index % 3, 1)", "", "nz(CALL)"),
        ("ta.pivotlow(1, w)", "", "nz(CALL)"),
        ("ta.pivothigh(close, 1, w)", "", "(on ? int(nz(CALL)) : 5)"),
        // In a function, in its last line and above it, in a method, an argument, a
        // default value and a condition, and in a loop of the function.
        (
            "ta.pivothigh(close, left, 1)",
            "top(int left) => CALL",
            "nz(top(w))",
        ),
        (
            "ta.pivothigh(close, left, 1)",
            "top(int left) =>\n    x = CALL\n    nz(x)",
            "(on ? top(w) : 5)",
        ),
        (
            "ta.pivothigh(close, left, 1)",
            "method top(int left) => nz(CALL)",
            "w.top()",
        ),
        (
            "ta.pivothigh(close, w, 1)",
            "kept(float x) =>\n    y = nz(x)\n    y",
            "kept(CALL)",
        ),
        (
            "ta.pivothigh(close, bar_index % 3, 1)",
            "kept(float x = CALL) => nz(x)",
            "kept()",
        ),
        (
            "ta.pivothigh(close, w, 1)",
            "kept(float x) => nz(x)",
            "(na(CALL) ? kept(1) : kept(3))",
        ),
    ] {
        let (function, end) = (function.replace("CALL", call), end.replace("CALL", call));
        let end = format!("int({end}) % 4");
        // `w` changes below the loop, so it is not fixed, though the loop leaves it alone.
        let looped = |before: &str, end: &str| {
            format!("on = true\nvar w = 1\nx = 0\n{before}for i = 0 to {end}\n    x := x * 3 + i + 1\nif bar_index % 7 == 6\n    w := w % 3 + 1\n")
        };
        // The code of a requested expression runs as it does on a chart, its loops too.
        let requested = |lines: String| {
            let lines = lines.trim_end().replace('\n', "\n    ");
            format!("{function}\nwhole() =>\n    {lines}\n    x\nplot(request.security(syminfo.tickerid, \"5\", whole()))")
        };
        let on_the_chart = |lines: String| format!("{function}\n{lines}plot(x)");
        for script in [on_the_chart(looped("", &end)), requested(looped("", &end))] {
            let expected = for_its_widths(call, READ, &end);
            assert_eq!(refusal(&[], &script), expected, "{script}");
        }
        // What the error says to do works, also in a function.
        let stored = || looped(&format!("stored = {end}\n"), "stored");
        let (found, at_run_time) = pivots(&[], &on_the_chart(stored()));
        assert!(at_run_time, "{end}");
        assert_eq!(pivots(&[], &requested(stored())).0, found, "{end}");
    }
    let library = [("L", LIBRARY.to_string())];
    let call = "ta.pivothigh(close, left, 1)";
    for (script, end) in [
        (
            "import me/L/1 as L\nx = 0\nfor i = 0 to nz(L.top(bar_index % 3))\n    x += 1\nplot(x)",
            "nz(L.top(bar_index % 3))",
        ),
        // The end of a loop in a function that the end of another one calls: one error.
        (
            "import me/L/1 as L\nx = 0\nf(int left) => nz(L.top(left))\ng(int left) =>\n    n = 0\n    for i = 0 to f(left)\n        n += 1\n    n\nfor i = 0 to g(bar_index % 3)\n    x += 1\nplot(x)",
            "f(left)",
        ),
    ] {
        let expected = for_its_widths(call, READ, end);
        assert_eq!(refusal(&library, script), expected, "{script}");
    }
    // A requested expression runs on the requested bars, and the error is about the
    // request.
    let request = "for i = 0 to int(nz(request.security(syminfo.tickerid, \"60\", ta.pivothigh(close, bar_index % 3, 1)))) % 4\n    x += 1";
    let (source, _) = sources(&[], &format!("x = 0\n{request}\nplot(x)"));
    let compiled = compile_with_libraries(&source, &[], CompileOptions::default());
    let errors = compiled.diagnostics.iter().map(|report| &report.message);
    assert_eq!(
        errors.collect::<Vec<_>>(),
        ["`request.security` cannot evaluate this expression in the end of a `for`"]
    );
    // The start and the step are worked out once, and so is what stands ahead of the loop.
    for header in [
        "for i = int(nz(CALL)) % 4 to 5",
        "for i = 0 to 5 by int(nz(CALL)) % 4 + 1",
    ] {
        let run = |before: &str, call: &str| {
            let header = header.replace("CALL", call);
            pivots(
                &[],
                &format!("x = 0\n{before}{header}\n    x := x * 3 + i + 1\nplot(x)"),
            )
        };
        let call = "ta.pivothigh(close, bar_index % 3, 1)";
        let (found, at_run_time) = run("", call);
        assert!(at_run_time, "{header}");
        assert_eq!(found, run(&format!("stored = {call}\n"), "stored").0);
        assert!(found.iter().any(|passes| *passes != found[0]), "{header}");
    }
}

/// Published versions take a float as a width only where it is known to hold an int, such as
/// `n` or `n + 1` after `float n = 2`. Check this separately from a width that
/// the loop body can change.
#[test]
fn a_float_width_in_the_end_of_a_for_is_one_that_holds_an_int() {
    let script = |parameter: &str, width: &str, declaration: &str, before: &str, end: &str| {
        format!("top({parameter} left) =>\n    x = ta.pivothigh(close, {width}, 1)\n    int(nz(x)) % 4\n{declaration}\nx = 0\n{before}for i = 0 to {end}\n    x := x * 3 + i + 1\nn := 5\nplot(x)")
    };
    for (parameter, width, declaration) in [
        ("float", "left", "float n = 1.5"),
        ("float", "left", "float n = 2.0"),
        ("float", "math.max(left, 1)", "float n = 1.5"),
        ("float", "-left", "float n = -1.5"),
        ("int", "left * 1.5", "int n = 2"),
        ("int", "2.7", "int n = 2"),
    ] {
        let call = format!("ta.pivothigh(close, {width}, 1)");
        let refused = script(parameter, width, declaration, "", "top(n)");
        let expected = for_its_widths(&call, "is a float", "top(n)");
        assert_eq!(refusal(&[], &refused), expected, "{refused}");
        let stored = script(parameter, width, declaration, "stored = top(n)\n", "stored");
        assert!(!pivots(&[], &stored).1, "{stored}");
    }
    for (parameter, width, declaration) in [
        ("float", "left", "float n = 2"),
        ("float", "left", "int n = 2"),
        ("float", "left + 1", "int n = 1"),
        ("float", "-left", "float n = -2"),
        ("int", "int(left * 1.5)", "int n = 2"),
    ] {
        let run = |before: &str, end: &str| {
            pivots(&[], &script(parameter, width, declaration, before, end))
        };
        let (found, at_run_time) = run("", "top(n)");
        assert!(!at_run_time, "{parameter} {width} {declaration}");
        let (stored, _) = run("stored = top(n)\n", "stored");
        assert_eq!(found, stored, "{parameter} {width} {declaration}");
        assert!(found.iter().any(|passes| *passes != found[0]), "{width}");
    }
    // Written in the end itself, it is one error too.
    let call = "ta.pivothigh(close, 2.7, 1)";
    let end = format!("int(nz({call})) % 4");
    let script = format!("x = 0\nfor i = 0 to {end}\n    x += 1\nplot(x)");
    let expected = for_its_widths(call, "is a float", &end);
    assert_eq!(refusal(&[], &script), expected);
    let input = "top(float left) =>\n    x = ta.pivothigh(close, left, 1)\n    int(nz(x)) % 4\nn = input.int(2)\nx = 0\nfor i = 0 to top(n)\n    x += 1\nplot(x)";
    assert!(!pivots(&[], input).1);
}

/// A width that no pivot can have is one error in the end of a `for` as well.
#[test]
fn a_width_out_of_range_is_one_error_in_the_end_of_a_for() {
    for (function, end) in [
        ("", "int(nz(ta.pivothigh(close, -1, 1))) % 3"),
        (
            "top(int left) =>\n    x = ta.pivothigh(close, left, 1)\n    int(nz(x)) % 3",
            "top(200000)",
        ),
    ] {
        let script = format!("{function}\nx = 0\nfor i = 0 to {end}\n    x += 1\nplot(x)");
        let (source, _) = sources(&[], &script);
        let compiled = compile_with_libraries(&source, &[], CompileOptions::default());
        let errors = compiled.diagnostics.iter().filter(|it| it.is_error());
        let codes: Vec<_> = errors.map(|error| error.code.as_deref()).collect();
        assert_eq!(codes, [Some("E0219")], "{script}");
    }
}

/// A counted loop uses the result of one call for both the direction and the
/// comparisons, including where the length follows an input. A changing source
/// would make that call run again.
#[test]
fn an_invariant_call_runs_once_per_bar_in_the_end_of_a_for() {
    for call in [
        "ta.pivothigh(close, 2, 1)",
        "ta.pivotlow(low, width, 1)",
        "ta.ema(close, 3)",
        "ta.obv",
        "ta.sma(close, width)",
        "ta.change(close, width + 1)",
    ] {
        for (function, end) in [
            (String::new(), format!("nz({call}) % 4")),
            (format!("now() => nz({call})"), "now() % 4".to_string()),
        ] {
            let run = |before: &str, end: &str| {
                let script = format!(
                    "width = input.int(2)\n{function}\nx = 0\n{before}for i = 0 to {end}\n    x += 1\nplot(x)"
                );
                pivots(&[], &script).0
            };
            assert_eq!(
                run("", &end),
                run(&format!("stored = {end}\n"), "stored"),
                "{call}"
            );
        }
    }
    // The error says which loop it is about, also for a call in a library.
    const STATE: &str = "per-call-site state assumes once-per-bar execution";
    let library = [(
        "L",
        "export now(float source) => ta.rsi(source, 14)".to_string(),
    )];
    let ends = ["(L.now(s) > 50 ? 3 : 1)", "(L.now(s) > 50 ? 2 : 1)"];
    let looped = |end: &str| format!("for i = 0 to {end}\n    s := open\n    x += 1\n");
    let expected = |end: &str| once_per_bar("ta.rsi(source, 14)", STATE, end);
    let import = "import me/L/1 as L\nx = 0\ns = close\n";
    for end in ends {
        let script = format!("{import}{}plot(x)", looped(end));
        assert_eq!(refusal(&library, &script), expected(end), "{script}");
    }
    let both = format!("{import}{}plot(x)", ends.map(looped).concat());
    assert_eq!(reports(&library, &both), ends.map(expected));
    // Check constant and run-time lengths alongside a separate input binding.
    for call in [
        "ta.sma(close, 3)",
        "ta.change(close)",
        "ta.sma(close, bar_index % 3 + 1)",
        "ta.wma(close, bar_index % 3 + 1)",
    ] {
        let run = |before: &str, end: &str| {
            let script = format!(
                "other = ta.sma(open, input.int(2))\nx = 0\n{before}for i = 0 to {end}\n    x += 1\nplot(x)"
            );
            pivots(&[], &script).0
        };
        let end = format!("int(nz({call})) % 4");
        assert_eq!(
            run("", &end),
            run(&format!("stored = {end}\n"), "stored"),
            "{call}"
        );
    }
}

/// The error about such a call says to store its value before the loop, and what that
/// value does not do.
#[test]
fn the_error_says_that_a_stored_value_does_not_follow_the_loop() {
    for (function, end) in [
        ("", "nz(ta.pivothigh(s, 2, 1))"),
        ("", "nz(ta.pivothigh(s, bar_index % 3, 1))"),
        ("", "nz(ta.sma(s, width))"),
        // The calls stand at one place, which is reported once.
        (
            "now(float source) => nz(ta.rsi(source, 14))",
            "now(close) + now(s)",
        ),
    ] {
        let script = format!(
            "width = input.int(2)\ns = close\n{function}\nx = 0\nfor i = 0 to {end}\n    s := open\n    x += 1\nplot(x)"
        );
        let (source, _) = sources(&[], &script);
        let compiled = compile_with_libraries(&source, &[], CompileOptions::default());
        let errors: Vec<_> = (compiled.diagnostics.iter())
            .filter(|report| report.is_error())
            .collect();
        assert_eq!(errors.len(), 1, "{script}");
        let last = errors[0].notes.last().map(String::as_str);
        let follows = "the stored value does not follow what the loop changes";
        assert_eq!(last, Some(follows), "{script}");
    }
}

/// A function in the end of a `for` may hold a pivot whose width stays fixed, on every
/// engine, also where it keeps something for the next bar: where the `:=` stands below
/// the loop, or changes another variable.
#[test]
fn a_width_that_stays_fixed_works_in_a_function_of_the_end() {
    const SWINGS: &str = "swings(int left) =>
    var found = array.new_float()
    x = ta.pivothigh(close, left, 1)
    if not na(x)
        found.push(x)
    found.size() % 4";
    const COUNT: &str = "count(int next) =>
    var total = 0
    left = 1
    x = ta.pivothigh(close, left, 1)
    left := next
    if not na(x)
        total += left
    total % 4";
    for (function, end, body, after, width) in [
        // The `:=` stands below the loop, or in the function below the call.
        (SWINGS, "swings(w)", "s := open", "w := w * 2", 1),
        (
            SWINGS,
            "swings(w + 1) + 1",
            "s := open",
            "w := bar_index",
            2,
        ),
        (COUNT, "count(w)", "s := open", "w := w * 2", 1),
        // The width keeps the value that another variable had before the loop.
        (SWINGS, "swings(v)", "w := w % 3 + 1", "w := 0", 2),
        (SWINGS, "swings(v % 2 + 1)", "w := w % 3 + 1", "v := 0", 1),
        // The `:=` in the loop never runs.
        (SWINGS, "swings(w)", "if off\n        w := 3", "w := 0", 1),
    ] {
        // The loop stands in the script, or in a function that another loop calls.
        for frame in [
            "w = 1\nv = w + 1\ns = close\nx = 0\nLOOP\nplot(x)\nAFTER",
            "passes(simple int first) =>\n    w = first\n    v = w + 1\n    s = close\n    x = 0\n    LOOP\n    AFTER\n    x\ny = 0\nfor k = 0 to passes(1) % 5\n    y := y * 3 + k + 1\nplot(y)",
        ] {
            let run = |function: &str| {
                let text = format!(
                    "for i = 0 to {end}\n    {body}\n    x := x * 3 + i + 1"
                );
                let indent = if frame.contains("    LOOP") { "\n    " } else { "\n" };
                let script = frame
                    .replace("LOOP", &text.replace('\n', indent))
                    .replace("AFTER", after);
                pivots(&[], &format!("off = false\n{function}\n{script}"))
            };
            let (found, at_run_time) = run(function);
            assert!(!at_run_time, "{function}\n{end}\n{body}\n{after}\n{frame}");
            // Store the pivot only. The helper's counter or array advances on
            // every check, including the final check that exits the loop.
            let held = format!("held = ta.pivothigh(close, {width}, 1)\n{}", function.replace("ta.pivothigh(close, left, 1)", "held"));
            let (reference, _) = run(&held);
            assert_eq!(found, reference, "{function}\n{end}\n{body}\n{after}\n{frame}");
            assert!(found.iter().any(|passes| *passes != found[0]), "{end}");
        }
    }
}

/// A function in the end can read a changing variable beside a fixed pivot.
/// Only the pivot needs to run once.
#[test]
fn a_pivot_with_fixed_widths_runs_once_in_a_function_of_the_end() {
    for (function, end) in [
        (
            "level(int left) =>\n    x = ta.pivothigh(close, left, 1)\n    nz(x)",
            "int(level(width)) % 4",
        ),
        (
            "level(float source, int left, int beside) =>\n    x = ta.pivotlow(source, left, 1)\n    y = beside * 0\n    nz(x) + y",
            "int(level(close, 1, w)) % 4",
        ),
        (
            "type Settings\n    float source\nsettings = Settings.new(close)\nlevel(int left) =>\n    x = ta.pivothigh(settings.source, left, 1)\n    nz(x)",
            "int(level(2)) % 4",
        ),
    ] {
        let run = |before: &str, end: &str| {
            let script = format!(
                "width = input.int(2)\nw = 1\ns = close\n{function}\nx = 0\n{before}for i = 0 to {end}\n    w := w % 3 + 1\n    s := open\n    x := x * 3 + i + 1\nplot(x)"
            );
            pivots(&[], &script)
        };
        let (found, at_run_time) = run("", end);
        assert!(!at_run_time, "{function}");
        let (stored, _) = run(&format!("stored = {end}\n"), "stored");
        assert_eq!(found, stored, "{function}");
        assert!(found.iter().any(|passes| *passes != found[0]), "{function}");
    }
}

#[test]
fn a_pivot_width_or_source_changed_by_the_loop_is_refused() {
    for (parameter, declaration) in [
        ("float", "float w = 1.5"),
        ("float", "float w = 2"),
        ("int", "int w = 2"),
    ] {
        let call = "ta.pivothigh(close, left, 1)";
        let end = "int(level(w)) % 4";
        let script = format!("{declaration}\nlevel({parameter} left) =>\n    x = {call}\n    nz(x)\nx = 0\nfor i = 0 to {end}\n    w := w % 3 + 1\n    x += 1\nplot(x)");
        let expected = for_its_widths(call, "is read each time that it runs", end);
        assert_eq!(refusal(&[], &script), expected, "{script}");
    }
    let call = "ta.pivothigh(settings.source, left, 1)";
    let end = "int(level(2)) % 4";
    let script = format!("type Settings\n    float source\nsettings = Settings.new(close)\nother = settings\nlevel(int left) =>\n    x = {call}\n    nz(x)\nx = 0\nfor i = 0 to {end}\n    other.source := open\n    x += 1\nplot(x)");
    let expected = once_per_bar(
        call,
        "per-call-site state assumes once-per-bar execution",
        end,
    );
    assert_eq!(refusal(&[], &script), expected, "{script}");
}

/// A library is analyzed where it is first used, but its own code runs ahead of the
/// script. A pivot there is none of the end that uses the library first.
#[test]
fn a_library_that_the_end_of_a_for_uses_first_is_no_part_of_it() {
    let library = "var int v = 1
x = ta.pivothigh(close, v, 1)
if bar_index % 5 == 4
    v := v % 3 + 1
export level() => nz(x)";
    let run = |before: &str| {
        let libraries = [("L", library.to_string())];
        // The body assigns exactly the same length to `n` on every pass.
        let script = format!(
            "import me/L/1 as L\n{before}n = 3\nk = 0\nfor i = 0 to L.level() % 7 + (nz(ta.change(close, n)) > 0 ? input.int(1, \"bound\") : 0)\n    n := 3\n    k += input.int(2, \"body\")\nplot(k)"
        );
        let (source, sources) = sources(&libraries, &script);
        let compiled = compile_with_libraries(&source, &sources, CompileOptions::default());
        let program = compiled
            .program
            .unwrap_or_else(|| panic!("{:?}", compiled.diagnostics));
        let titles = program.inputs.iter().map(|input| input.title.clone());
        (pivots(&libraries, &script).0, titles.collect::<Vec<_>>())
    };
    let first = run("");
    assert_eq!(first, run("used = L.level()\n"));
    assert_eq!(first.1, ["bound", "body"].map(|title| Some(title.into())));
}

/// A variable without `var` is declared again before the call runs again, so a
/// later `:=` does not reach the width: not from a loop below the call, and not
/// from one check of a `while` condition to the next.
#[test]
fn a_later_write_of_a_variable_without_var_does_not_reach_the_width() {
    for script in [
        "w = 1\nx = ta.pivothigh(close, WIDTH(w), 1)\nfor i = 0 to 2\n    w := w + 1\nplot(nz(x) + w)",
        "w = 1\nx = 0\nwhile x < 2 and bar_index > 5\n    x += 1\npivot = ta.pivothigh(close, WIDTH(w), 1)\nwhile w < 3\n    w += 1\nplot(nz(pivot) + w + x)",
    ] {
        assert_eq!(
            changes_and_is_read(&[], script),
            (false, false),
            "{script}"
        );
    }
    // A function that a `while` condition calls keeps the fixed form as well.
    for write in ["w := n + 2", "for k = 0 to n\n        w := w % 3 + 1"] {
        let run = |width: &str| {
            let script = format!("f(int n) =>\n    w = 1\n    x = ta.pivothigh(close, {width}, 1)\n    {write}\n    nz(x) + w\ni = 0\nwhile f(i) > 9 and i < 3\n    i += 1\nplot(i)");
            pivots(&[], &script)
        };
        let (found, at_run_time) = run("w");
        assert!(!at_run_time, "{write}");
        assert_eq!(found, run("1").0, "{write}");
    }
    // A library is analyzed where it is first called, here in the bound of a
    // loop, but what it declares runs once a bar.
    let library = "w = 1\nx = ta.pivothigh(close, WIDTH(w), 1)\nw := 3\nexport f() => nz(x) + w";
    let script = "import me/L/1 as L\nn = 0\nfor i = 0 to L.f()\n    n += 1\nplot(n)";
    assert_eq!(
        changes_and_is_read(&[("L", library.to_string())], script),
        (false, false)
    );
}

/// A pivot that nothing in the loop can change runs once, ahead of the loop, as
/// one with fixed widths does. So does another stateful call that takes it,
/// which no check may run again.
#[test]
fn a_pivot_that_the_loop_cannot_change_runs_ahead_of_it() {
    for (helper, call) in [
        (
            "f(int w) =>\n    x = ta.pivothigh(close, w, 1)\n    nz(ta.valuewhen(not na(x), x, 0))",
            "f(bar_index % 3 + 1)",
        ),
        (
            "f() =>\n    x = ta.pivothigh(close, timeframe.isintraday ? 2 : 3, 1)\n    ta.ema(nz(x), 3)",
            "f()",
        ),
    ] {
        let run = |before: &str, value: &str| {
            let script = format!(
                "{helper}\n{before}i = 0\nwhile {value} > i * 4 and i < 3\n    i += 1\nplot(i)"
            );
            pivots(&[], &script)
        };
        let (called, at_run_time) = run("", call);
        assert!(at_run_time, "{helper}");
        let (stored, _) = run(&format!("stored = {call}\n"), "stored");
        assert_eq!(called, stored, "{helper}");
        // Some bars pass no check and some more than one.
        let passes = |count: f64| called.contains(&Value::Float(count));
        assert!(passes(0.0) && passes(2.0), "{helper}: {called:?}");
    }
}

/// A function that a `while` condition calls runs again for every check. Where a check
/// could change the source or a width, a pivot in it is refused as every other `ta.*` call
/// is. Written in the condition itself, it runs for every check.
#[test]
fn a_pivot_that_a_check_changes_is_refused_in_a_function_of_the_condition() {
    let refused = |call: &str| -> Report {
        (
            "stateful `ta.pivothigh` cannot run again for every check of a `while` condition"
                .to_string(),
            vec![(
                call.to_string(),
                "per-call-site state assumes once-per-bar execution".to_string(),
            )],
        )
    };
    for (helper, call, condition) in [
        // Each check changes the width for the next one.
        (
            "f() =>\n    var int w = 1\n    x = PIVOT\n    w := w % 3 + 1\n    nz(x)",
            "ta.pivothigh(close, w, 1)",
            "f() > i * 3 and i < 5",
        ),
        (
            "f(int w) =>\n    x = PIVOT\n    nz(x)",
            "ta.pivothigh(close, w, 1)",
            "f(i % 3 + 1) > i * 3 and i < 5",
        ),
        // Or the source.
        (
            "f(int k) =>\n    x = PIVOT\n    nz(x)",
            "ta.pivothigh(close + k, bar_index % 3, 1)",
            "f(i) > i * 3 and i < 5",
        ),
    ] {
        let script = |condition: &str| {
            let helper = helper.replace("PIVOT", call);
            format!("{helper}\ni = 0\nwhile {condition}\n    i += 1\nplot(i)")
        };
        let found = script(condition);
        assert_eq!(refusal(&[], &found), refused(call), "{found}");
    }
    // Each check gets the pivot of the chart for its own widths, which is the one that a
    // call with literal widths finds once per bar.
    let chart = "p1 = ta.pivothigh(close, 1, 1)\np2 = ta.pivothigh(close, 2, 1)\np3 = ta.pivothigh(close, 3, 1)\nchart(int w) => w == 1 ? p1 : w == 2 ? p2 : p3\n";
    let run = |pivot: &str| {
        let script =
            format!("{chart}i = 0\nwhile nz({pivot}) > i * 3 and i < 5\n    i += 1\nplot(i)");
        pivots(&[], &script)
    };
    let (found, at_run_time) = run("ta.pivothigh(close, i % 3 + 1, 1)");
    assert!(at_run_time);
    assert_eq!(found, run("chart(i % 3 + 1)").0);
    // Some bars pass no check and some more than one.
    let passes = |count: f64| found.contains(&Value::Float(count));
    assert!(passes(0.0) && (passes(2.0) || passes(3.0)), "{found:?}");
}
