//! Cross-rule contracts: options, untouched text, temporary hygiene and
//! multi-feature scripts. These sources are hand-written for PineWASM.
use pinewasm_migrate::{migrate, MigrationOptions, Profile, Status};

fn checked(source: &str, options: &MigrationOptions) -> String {
    let r = migrate(source, options);
    assert_eq!(r.status, Status::Migrated, "{:?}", r.parse_errors);
    assert!(
        !r.findings.iter().any(|f| f.rule == "internal"),
        "{:?}",
        r.findings
    );
    assert!(
        !pinewasm_parse::parse(&r.output)
            .diagnostics
            .iter()
            .any(|d| d.severity == pinewasm_span::Severity::Error),
        "{}",
        r.output
    );
    let mut replay = source.to_owned();
    for e in r.edits.iter().rev() {
        replay.replace_range(e.start as usize..e.end as usize, &e.new_text);
    }
    assert_eq!(replay, r.output);
    let again = migrate(&r.output, options);
    assert_eq!(again.status, Status::AlreadyV6);
    assert_eq!(again.output, r.output);
    assert!(again.edits.is_empty());
    assert_eq!(
        serde_json::to_value(&r).unwrap(),
        serde_json::to_value(migrate(source, options)).unwrap()
    );
    r.output
}

#[test]
fn option_matrix_composes_without_changing_division_policy() {
    let source = "//@version=5\nindicator(\"options\")\nfloat[] xs = array.new_float(2, close)\ni = array.indexof(xs, open)\nx = array.get(xs, i)\nplot(x + 7 / 3, color = color.red)\n";
    for profile in [Profile::Exact, Profile::Idiomatic] {
        for modernize in [false, true] {
            for strict_indices in [false, true] {
                let output = checked(
                    source,
                    &MigrationOptions {
                        profile,
                        modernize,
                        strict_indices,
                    },
                );
                assert!(output.contains("int(7 / 3)"), "{output}");
                assert_eq!(output.contains("#FF5252"), profile == Profile::Exact);
                assert_eq!(output.contains("array<float>"), modernize);
                assert_eq!(output.contains("runtime.error"), strict_indices);
            }
        }
    }
}

#[test]
fn comments_strings_unicode_and_crlf_are_not_rewritten() {
    let source = "//@version=5\r\nindicator(\"é ∑ color.red 5 / 2\")\r\n// untouched: color.red, transp=50, when=true, 5 / 2 — 雪\r\nx = 5 / 2\r\nplot(x)\r\n";
    let expected = source
        .replacen("version=5", "version=6", 1)
        .replace("x = 5 / 2", "x = int(5 / 2)");
    assert_eq!(checked(source, &MigrationOptions::default()), expected);
}

#[test]
fn hoisted_temporaries_do_not_capture_user_names() {
    let source = "//@version=5\nindicator(\"names\")\n__v6_1 = 100\n__v6_2 = 200\nb = close > 0 and ta.sma(close, 3) > 0\nplot(__v6_1 + __v6_2 + (b ? 1 : 0))\n";
    let output = checked(source, &MigrationOptions::default());
    assert!(output.contains("__v6_1 = 100\n__v6_2 = 200\n"));
    assert!(output.contains("__v6_3 = ta.sma(close, 3) > 0"), "{output}");
    assert!(output.contains("b = close > 0 and __v6_3"));
}

#[test]
fn complete_strategy_keeps_explicit_settings_and_order_argument_evaluation() {
    let source = "//@version=5\nstrategy(\"Crossover risk\", overlay = true, margin_long = 25)\nfastLength = input.int(3)\nslowLength = input.int(8)\nfast = ta.sma(close, fastLength)\nslow = ta.sma(close, slowLength)\nenter = ta.crossover(fast, slow)\nleave = ta.crossunder(fast, slow)\nstrategy.entry(\"L\", strategy.long, qty = ta.sma(volume, 3), when = enter)\nstrategy.close(\"L\", when = leave)\nstrategy.exit(\"risk\", \"L\", profit = 12, limit = high)\nplot(fast, color = color.red, transp = 20)\nplot(slow, color = color.teal)\n";
    let expected = "//@version=6\nstrategy(\"Crossover risk\", overlay = true, margin_long = 25, margin_short = 0)\nfastLength = input.int(3)\nslowLength = input.int(8)\nfast = ta.sma(close, fastLength)\nslow = ta.sma(close, slowLength)\nenter = ta.crossover(fast, slow)\nleave = ta.crossunder(fast, slow)\n__v6_1 = ta.sma(volume, 3)\nif enter\n    strategy.entry(\"L\", strategy.long, qty = __v6_1)\nif leave\n    strategy.close(\"L\")\nstrategy.exit(\"risk\", \"L\", profit = na(high) ? 12 : na, limit = high)\nplot(fast, color = color.new(#FF5252, 20))\nplot(slow, color = #00897B)\n";
    assert_eq!(checked(source, &MigrationOptions::default()), expected);
    let result = pinewasm_compiler::compile(expected, pinewasm_compiler::CompileOptions::default());
    assert!(
        !result
            .diagnostics
            .iter()
            .any(|d| d.severity == pinewasm_span::Severity::Error),
        "{:?}",
        result.diagnostics
    );
}

#[test]
fn search_aliases_are_reported_and_guarded_without_following_shadowed_names() {
    let source = "//@version=5\nindicator(\"aliases\")\na = array.from(1.0, 2.0)\ni = array.indexof(a, 8.0)\nj = (i)\nf() =>\n    i = 0\n    array.get(a, i)\nplot(array.get(a, j) + f())\n";
    let report = migrate(source, &MigrationOptions::default());
    assert_eq!(
        report.findings.iter().filter(|f| f.rule == "D-11").count(),
        1
    );
    let output = checked(
        source,
        &MigrationOptions {
            strict_indices: true,
            ..Default::default()
        },
    );
    assert!(
        output.contains("array.get(a, __v6_checkedIndex(j))"),
        "{output}"
    );
    assert!(output.contains("    array.get(a, i)\n"), "{output}");
}

/// Puts a line break and the line's indentation in place of each `separator`.
fn on_separate_lines(source: &str, separator: &str) -> String {
    let mut out = String::new();
    for line in source.split_inclusive('\n') {
        let indent = &line[..line.len() - line.trim_start().len()];
        out.push_str(&line.replace(separator, &format!("\n{indent}")));
    }
    out
}

fn assert_compiles(source: &str) {
    let compiled = pinewasm_compiler::compile(source, pinewasm_compiler::CompileOptions::default());
    assert!(
        !compiled
            .diagnostics
            .iter()
            .any(|d| d.severity == pinewasm_span::Severity::Error),
        "{:?}\n{source}",
        compiled.diagnostics
    );
}

#[test]
fn rewrites_that_need_a_line_split_a_shared_line() {
    let order = "strategy.entry(\"L\", strategy.long, when = close > open)";
    let label = "label.new(bar_index, high, timeframe.period)";
    let lazy = "x > 1 and ta.rising(close, 2)";
    for body in [
        // C1: only the order goes under the `if`.
        format!("D|{order}\nplot(close)\n"),
        format!("D|{order}|plot(close)\n"),
        "D|strategy.exit(\"X\", \"L\", stop = low)|strategy.close(\"L\", when = close < open)\n"
            .to_string(),
        format!("D\nstrategy.entry(\"A\", strategy.short)|{order}|{order}|x = 1\nplot(x)\n"),
        format!("D\nif high > low\n    x = 1|{order}|x := 2\n    x += 1\nplot(close)\n"),
        format!("D\nif high > low\n\tx = 1|{order}|x := 2\nplot(close)\n"),
        // Values that must be evaluated first go below what they read.
        format!("D|x = close|y = {lazy}\nplot(y ? 1 : 0)\n"),
        format!("D|x = close|y = x > 2 ? ({lazy} ? 1 : 0) : 2\nplot(y)\n"),
        format!(
            "D|x = close|y = request.security(syminfo.tickerid, \"W\", {lazy})\nplot(y ? 1 : 0)\n"
        ),
        // Helper functions follow the declaration.
        format!("D|x = 1\n{label}\nplot(x)\n"),
        format!("D|{label}\nplot(close)\n"),
        format!("a = 1|D|{label}|plot(a)\n"),
        format!("D|if close > 0\n    x = 1\n    {label}\n\nplot(close)\n"),
        format!("D|f(x) =>\n    {label}\n    x + 1\nplot(f(1))\n"),
        format!("D|x = 1|if close > 0\n    {label}"),
        format!("D|x = math.max(1,\n2)|{label}\nplot(x)\n"),
        format!("D|var x = 0|type T\n    int a\n{label}\nplot(x)\n"),
    ] {
        // The spaces tell these commas from the ones between arguments.
        let options = MigrationOptions::default();
        let source = format!("//@version=5\n{}", body.replace('D', "strategy(\"t\")"));
        let shared = checked(&source.replace('|', ",   "), &options);
        let separate = checked(&on_separate_lines(&source, "|"), &options);
        assert_eq!(on_separate_lines(&shared, ",   "), separate);
        assert_compiles(&shared);
    }
}

#[test]
fn an_order_on_the_declaration_line_moves_alone_into_its_if() {
    // The declaration's own indentation is not the indentation of a block.
    let output = checked(
        "//@version=5\n  strategy(\"t\"), strategy.close(\"L\", when = close < open)\nplot(close)\n",
        &MigrationOptions::default(),
    );
    assert_eq!(
        output,
        "//@version=6\n  strategy(\"t\", margin_long = 0, margin_short = 0)\nif close < open\n    strategy.close(\"L\")\nplot(close)\n"
    );
    assert_compiles(&output);

    let output = checked(
        "//@version=5\nstrategy(\"t\"), // entries\n  strategy.entry(\"L\", strategy.long, when = close > open), plot(close)\n",
        &MigrationOptions::default(),
    );
    assert_eq!(
        output,
        "//@version=6\nstrategy(\"t\", margin_long = 0, margin_short = 0) // entries\nif close > open\n    strategy.entry(\"L\", strategy.long)\nplot(close)\n"
    );
    assert_compiles(&output);
}

#[test]
fn temporaries_stay_out_of_a_wrapped_statement_before_them() {
    let output = checked(
        "//@version=5\nindicator(\"t\"), x = math.max(1,\n  2), y = x > 1 and ta.rising(close, 2)\nplot(y ? 1 : 0)\n",
        &MigrationOptions::default(),
    );
    assert_eq!(
        output,
        "//@version=6\nindicator(\"t\"), x = math.max(1,\n  2)\n__v6_1 = ta.rising(close, 2)\ny = x > 1 and __v6_1\nplot(y ? 1 : 0)\n"
    );
    assert_compiles(&output);
}

#[test]
fn single_line_bodies_with_several_statements_open_into_a_block() {
    let output = checked(
        "//@version=5\nstrategy(\"t\")\nf(bool c) => x = 1, strategy.entry(\"L\", strategy.long, when = c), x + 1\ng(float a) => b = a + 1, c = b > 2 and ta.rising(a, 2), c ? b : 0\nplot(f(close > open) + g(close))\n",
        &MigrationOptions::default(),
    );
    assert_eq!(
        output,
        "//@version=6\nstrategy(\"t\", margin_long = 0, margin_short = 0)\nf(bool c) =>\n    x = 1\n    if c\n        strategy.entry(\"L\", strategy.long)\n    x + 1\ng(float a) =>\n    b = a + 1\n    __v6_1 = ta.rising(a, 2)\n    c = b > 2 and __v6_1, c ? b : 0\nplot(f(close > open) + g(close))\n"
    );
    assert_compiles(&output);
}
