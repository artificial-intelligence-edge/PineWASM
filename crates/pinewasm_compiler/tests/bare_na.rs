//! A bare `na` in a place that nothing reads, or in a built-in parameter that
//! gives it a type.

use pinewasm_compiler::{
    compile, compile_and_run, CompileOptions, MarketData, RunOptions, RunResult,
};

fn script(body: &str) -> String {
    format!("//@version=6\nindicator(\"Bare na\")\nvar seen = array.new<float>()\n{body}\n")
}

/// The codes of all diagnostics, warnings included.
fn codes(body: &str) -> Vec<String> {
    compile(&script(body), CompileOptions::default())
        .diagnostics
        .into_iter()
        .filter_map(|diagnostic| diagnostic.code)
        .collect()
}

/// Runs `body` on closes of 1, 2, 3 and 4.
fn run(body: &str) -> RunResult {
    let close = vec![1.0, 2.0, 3.0, 4.0];
    let market = MarketData {
        open: close.clone(),
        high: close.clone(),
        low: close.clone(),
        volume: vec![1.0; 4],
        close,
        ..MarketData::default()
    };
    let result = compile_and_run(
        &script(body),
        &market,
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        result.compile.as_ref().is_some_and(|c| c.success),
        "{body}: {:?}",
        result.diagnostics
    );
    result
}

/// The values of the last plot.
fn plotted(body: &str) -> String {
    let result = run(body);
    assert!(
        result.runtime_errors.is_empty(),
        "{body}: {:?}",
        result.runtime_errors
    );
    serde_json::to_string(&result.plots.last().unwrap().values).unwrap()
}

#[test]
fn an_na_that_nothing_reads_does_nothing() {
    // Each body adds one element on the bars with a close above 2.
    for body in [
        "if close > 2\n    seen.push(1)\nelse\n    na",
        "if close <= 2\n    na\nelse\n    seen.push(1)",
        "if close > 2\n    seen.push(1)\nelse if close > 1\n    na",
        "if close > 2\n    seen.push(1)\nelse\n    (na)",
        "switch\n    close > 2 => seen.push(1)\n    => na",
        "switch close\n    1 => na\n    2 => na\n    => seen.push(1)",
        "for i = 0 to 2\n    if close > 2 and i == 1\n        seen.push(1)\n    else\n        na",
        "for v in array.from(1, 2)\n    if close > 2 and v == 1\n        seen.push(1)\n    na",
        "i = 0\nwhile i < 2\n    i += 1\n    if close > 2 and i == 1\n        seen.push(1)\n    na",
        "once\n    na\nif close > 2\n    seen.push(1)",
        // The end of a function that is called as a statement.
        "f() =>\n    if close > 2\n        seen.push(1)\n    na\nf()",
        "f() =>\n    if close > 2\n        seen.push(1)\n    else\n        na\nf()",
        "f() =>\n    if close > 2\n        array.push(seen, 1)\n    else\n        na\nf()",
        "f() =>\n    if close > 2\n        seen.push(1)\n        na\nf()",
        "f() =>\n    switch\n        close > 2 =>\n            seen.push(1)\n            na\n        => na\nf()",
        "f() =>\n    for i = 0 to 1\n        if close > 2 and i == 0\n            seen.push(1)\n        na\nf()",
        "g() =>\n    if close > 2\n        seen.push(1)\n    na\nf() =>\n    g()\nf()",
        "method add(array<float> a) =>\n    if close > 2\n        a.push(1)\n    na\nseen.add()",
    ] {
        assert_eq!(
            plotted(&format!("{body}\nplot(seen.size())")),
            "[0.0,0.0,1.0,2.0]",
            "{body}"
        );
    }
}

#[test]
fn a_nested_na_that_nothing_reads_does_nothing() {
    // `f()` adds one element on the bars with a close above 2.
    for body in [
        "if close > 2\n        seen.push(1)\n        na\n    else if close > 1\n        na",
        "if close > 2\n        seen.push(1)\n        na\n    else if close > 1\n        na\n    else\n        na",
        "if close > 2\n        seen.push(1)\n        na\n    else\n        if close > 1\n            na",
        "if close > 1\n        if close > 2\n            seen.push(1)\n            na\n    else\n        na",
        "if close < 2\n        na\n    else\n        if close > 2\n            if close > 1\n                seen.push(1)\n                na\n        else\n            1.5",
        "if close > 2\n        seen.push(1)\n        close > 3 ? na : na\n    else if close > 1\n        na",
        "if close > 2\n        seen.push(1)\n        na\n    else\n        switch\n            close > 1 => na\n            => na",
        "switch\n        close > 1 =>\n            if close > 2\n                seen.push(1)\n                na\n        => na",
        "switch\n        close > 1 =>\n            if close > 2\n                seen.push(1)\n                na",
    ] {
        for program in [
            format!("f() =>\n    {body}\nf()"),
            format!("g() =>\n    {body}\nf() =>\n    g()\nf()"),
            format!("method f(int n) =>\n    {body}\n1.f()"),
        ] {
            assert_eq!(
                plotted(&format!("{program}\nplot(seen.size())")),
                "[0.0,0.0,1.0,2.0]",
                "{program}"
            );
        }
    }
    // The other branch may have a value of any type that can be missing.
    for value in [
        "1",
        "1.5",
        "'s'",
        "color.red",
        "array.new<int>()",
        "label(na)",
        "close",
    ] {
        for body in [
            format!("if close > 1\n        if close > 2\n            seen.push(1)\n            na\n    else\n        {value}"),
            format!("if close <= 1\n        {value}\n    else\n        if close > 2\n            seen.push(1)\n            na"),
            format!("switch\n        close > 1 =>\n            if close > 2\n                seen.push(1)\n                na\n        => {value}"),
        ] {
            assert_eq!(
                plotted(&format!("f() =>\n    {body}\nf()\nplot(seen.size())")),
                "[0.0,0.0,1.0,2.0]",
                "{body}"
            );
        }
    }
    assert_eq!(
        codes("close > 2 ? na : close > 1 ? na : na\nplot(close)"),
        ["W0002"]
    );
}

#[test]
fn a_nested_na_takes_the_type_around_it() {
    for (body, expected) in [
        (
            "float x = if close > 3\n    na\nelse if close > 2\n    na\nelse\n    na\nplot(na(x) ? 7 : 8)",
            "[7.0,7.0,7.0,7.0]",
        ),
        (
            "x = close > 3 ? 5 : close > 2 ? na : na\nplot(x)",
            "[null,null,null,5.0]",
        ),
        (
            "x = close > 2 ? (close > 3 ? na : na) : 5\nplot(x)",
            "[5.0,5.0,null,null]",
        ),
        // An omitted `else` gives empty text, and the explicit `na` no text.
        (
            "string x = switch\n    close > 2 =>\n        if close > 3\n            na\n    => \"s\"\nplot(x == \"s\" ? 1 : x == \"\" ? 2 : 3)",
            "[1.0,1.0,2.0,3.0]",
        ),
    ] {
        assert_eq!(plotted(body), expected, "{body}");
    }
}

#[test]
fn a_discarded_na_warns_where_another_value_warns() {
    for place in [
        "@",
        "(@)",
        "x = 1, @",
        "if close > 2\n    seen.push(1)\nelse\n    @",
        "if close > 2\n    @\n    seen.push(1)",
        "switch\n    close > 2 => seen.push(1)\n    => @",
        "for i = 0 to 2\n    @",
        "for i = 0 to 2\n    @\n    seen.push(1)",
        "while seen.size() < 2\n    seen.push(1)\n    @",
        "f() =>\n    @\nf()",
        "f() =>\n    if close > 2\n        @\nf()",
        "f() =>\n    switch\n        close > 2 => @\n        => @\nf()",
        "f() =>\n    for i = 0 to 2\n        @\nf()",
        "x = if close > 2\n    @\n    1.0\nelse\n    2.0",
    ] {
        let body = format!("{place}\nplot(close)");
        let value = codes(&body.replace('@', "1.5"));
        assert!(
            value.iter().all(|code| code == "W0002"),
            "{body}: {value:?}"
        );
        assert_eq!(codes(&body.replace('@', "na")), value, "{body}");
    }
    assert_eq!(codes("na\nplot(close)"), ["W0002"]);
    assert_eq!(codes("close > 2 ? na : na\nplot(close)"), ["W0002"]);
}

#[test]
fn an_na_whose_value_is_used_still_needs_a_type() {
    for body in [
        "x = na",
        "var x = na",
        "x = if close > 2\n    na\nelse\n    na",
        "x = if close > 2\n    na",
        "x = if close > 2\n    na\nelse if close > 1\n    na\nelse\n    na",
        "x = close > 2 ? na : close > 1 ? na : na",
        "x = for i = 0 to 2\n    na",
        "f() =>\n    na\nx = f()",
        "f() =>\n    na\nplot(f())",
        "-na",
        "na[1]",
        // The elements of a tuple keep their rule.
        "f() =>\n    [na, 1]\nf()",
        // A sort order has no missing value, and the elements need a type.
        "seen.sort(na)",
        "x = seen.sort_indices(na)",
        "x = array.from(na, na)",
    ] {
        let codes = codes(&format!("{body}\nplot(close)"));
        assert!(codes.contains(&"E0220".to_string()), "{body}: {codes:?}");
    }
    let switch = codes("x = switch\n    close > 2 => na\n    => na\nplot(close)");
    assert_eq!(switch, ["E0220"]);
    // A branch with a boolean gives the `na` beside it that type.
    let boolean =
        codes("f() =>\n    if close > 2\n        true\n    else\n        na\nf()\nplot(close)");
    assert_eq!(boolean, ["E0220"]);
    let nested = codes(
        "f() =>\n    if close > 2\n        if close > 3\n            na\n    else\n        true\nf()\nplot(close)",
    );
    assert_eq!(nested, ["E0220"]);
    let used = codes("bool x = switch\n    close > 2 =>\n        if close > 3\n            na\n    => true\nplot(close)");
    assert_eq!(used, ["E0220"]);
    // A tuple needs a tuple beside it.
    let tuple =
        codes("f() =>\n    if close > 2\n        [1, 2]\n    else\n        na\nf()\nplot(close)");
    assert_eq!(tuple, ["E0225"]);
}

#[test]
fn an_array_of_na_size_starts_empty() {
    for constructor in [
        "array.new<float>(@)",
        "array.new<float>(@, 5)",
        "array.new<float>(size = @)",
        "array.new<float>(initial_value = 5, size = @)",
        "array.new<float>((@))",
        "array.new_float(@)",
        "array.new_int(@, 5)",
        "array.new_bool(@, true)",
        "array.new_string(@)",
        "array.new_color(size = @)",
        "array.new_line(@)",
        "array.new_label(@)",
        "array.new_box(@)",
        "array.new_table(@)",
        "array.new_linefill(@)",
        "array.new<label>(@)",
        "array.new<chart.point>(@)",
        "array.new<P>(@)",
        "array.new<P>(@, P.new(1))",
        "array.new<E>(@)",
    ] {
        for size in [
            "na",
            "close > 2 ? na : na",
            "close > 3 ? na : close > 2 ? na : na",
            "int(na)",
        ] {
            let body = format!(
                "type P\n    float v\nenum E\n    a\n    b\nx = {}\nplot(x.size())",
                constructor.replace('@', size)
            );
            assert_eq!(plotted(&body), "[0.0,0.0,0.0,0.0]", "{body}");
        }
    }
    // The array grows like any other.
    assert_eq!(
        plotted("var a = array.new<float>(na)\na.push(close)\nplot(a.sum())"),
        "[1.0,3.0,6.0,10.0]"
    );
}

#[test]
fn a_bare_na_index_is_an_int() {
    let array = "a = array.from(1.0, 2.0)\n";
    for (body, expected) in [
        ("plot(na(a.get(na)) ? 7 : 8)", "[7.0,7.0,7.0,7.0]"),
        (
            "plot(na(array.get(index = na, id = a)) ? 7 : 8)",
            "[7.0,7.0,7.0,7.0]",
        ),
        ("a.set(na, 9)\nplot(a.sum())", "[3.0,3.0,3.0,3.0]"),
        // The end of `fill` is optional, and `na` is its default.
        ("a.fill(9, 1, na)\nplot(a.sum())", "[10.0,10.0,10.0,10.0]"),
    ] {
        assert_eq!(plotted(&format!("{array}{body}")), expected, "{body}");
    }
    for call in [
        "a.insert(na, 9)",
        "a.remove(na)",
        "x = a.slice(na, 1)",
        "x = a.slice(0, na)",
        "a.fill(9, na)",
        "x = a.percentrank(na)",
    ] {
        let result = run(&format!("{array}{call}\nplot(close)"));
        assert_eq!(result.runtime_errors.len(), 1, "{call}");
        assert!(
            result.runtime_errors[0].message.ends_with("index is na"),
            "{call}: {:?}",
            result.runtime_errors
        );
    }
}

#[test]
fn a_marker_without_a_value_is_not_drawn() {
    for call in [
        "plotchar(na, \"x\", \"\", location.top)",
        "plotshape(na)",
        "plotshape(series = na, title = \"x\")",
        "plotchar(close > 2 ? na : na)",
    ] {
        assert_eq!(codes(call), Vec::<String>::new(), "{call}");
        assert_eq!(plotted(call), "[null,null,null,null]", "{call}");
    }
}

#[test]
fn a_bare_na_in_a_log_message_shows_like_any_missing_number() {
    let result = run("log.info(\"{0} {1}\", na, close)\nplot(close)");
    assert!(result.runtime_errors.is_empty());
    assert_eq!(result.logs[0].message, "NaN 1");
}
