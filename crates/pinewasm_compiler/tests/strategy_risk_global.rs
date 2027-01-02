//! End-to-end coverage for globally applied `strategy.risk.*` rules.

use pinewasm_compiler::{
    compile, compile_and_run, CompileOptions, InputValue, MarketData, RunOptions, RuntimeErrorKind,
    StrategyOutcome,
};
use std::collections::HashMap;

fn data(bars: &[(f64, f64, f64, f64)]) -> MarketData {
    MarketData {
        open: bars.iter().map(|bar| bar.0).collect(),
        high: bars.iter().map(|bar| bar.1).collect(),
        low: bars.iter().map(|bar| bar.2).collect(),
        close: bars.iter().map(|bar| bar.3).collect(),
        volume: vec![1.0; bars.len()],
        ..MarketData::default()
    }
}

fn run_strategy(source: &str, bars: &[(f64, f64, f64, f64)]) -> StrategyOutcome {
    run_strategy_with_options(source, bars, &RunOptions::default())
}

fn run_strategy_with_options(
    source: &str,
    bars: &[(f64, f64, f64, f64)],
    options: &RunOptions,
) -> StrategyOutcome {
    let result = compile_and_run(source, &data(bars), CompileOptions::default(), options);
    assert!(
        result.diagnostics.is_empty(),
        "diagnostics for {source:?}: {:?}",
        result.diagnostics
    );
    assert!(
        result.runtime_errors.is_empty(),
        "runtime errors for {source:?}: {:?}",
        result.runtime_errors
    );
    result.strategy.expect("strategy outcome")
}

fn source(rule: &str, body: &str) -> String {
    format!(
        "//@version=6\n\
         strategy(\"Global risk\", initial_capital=10000, default_qty_value=1)\n\
         {rule}\n\
         {body}\n\
         plot(strategy.position_size)\n"
    )
}

fn assert_expected_effect(name: &str, outcome: &StrategyOutcome) {
    match name {
        "max_position_size" => assert_eq!(outcome.position.size, 3.0),
        "allow_entry_in" => {
            assert_eq!(outcome.position.size, 0.0);
            assert!(outcome.trades.is_empty());
        }
        "max_drawdown" => assert_eq!(
            outcome
                .trades
                .first()
                .and_then(|trade| trade.exit_id.as_deref()),
            Some("risk.max_drawdown")
        ),
        "max_intraday_loss" => assert_eq!(
            outcome
                .trades
                .first()
                .and_then(|trade| trade.exit_id.as_deref()),
            Some("risk.max_intraday_loss")
        ),
        "max_intraday_filled_orders" => assert_eq!(
            outcome
                .trades
                .first()
                .and_then(|trade| trade.exit_id.as_deref()),
            Some("risk.max_intraday_filled_orders")
        ),
        "max_cons_loss_days" => assert_eq!(
            outcome
                .trades
                .first()
                .and_then(|trade| trade.exit_id.as_deref()),
            Some("risk.max_cons_loss_days")
        ),
        other => panic!("unknown risk fixture {other}"),
    }
}

#[test]
fn all_risk_commands_apply_from_false_local_scopes() {
    struct Case {
        name: &'static str,
        top_level_rule: &'static str,
        hidden_rule: &'static str,
        body: &'static str,
        bars: &'static [(f64, f64, f64, f64)],
    }

    const FLAT: &[(f64, f64, f64, f64)] = &[
        (10.0, 10.0, 10.0, 10.0),
        (10.0, 10.0, 10.0, 10.0),
        (10.0, 10.0, 10.0, 10.0),
        (10.0, 10.0, 10.0, 10.0),
        (10.0, 10.0, 10.0, 10.0),
    ];
    const DRAWDOWN: &[(f64, f64, f64, f64)] = &[
        (10.0, 10.0, 10.0, 10.0),
        (10.0, 10.0, 10.0, 10.0),
        (8.0, 8.0, 8.0, 8.0),
        (20.0, 20.0, 20.0, 20.0),
        (20.0, 20.0, 20.0, 20.0),
    ];
    const INTRADAY_LOSS: &[(f64, f64, f64, f64)] = &[
        (10.0, 10.0, 10.0, 10.0),
        (10.0, 10.0, 8.0, 8.0),
        (20.0, 20.0, 20.0, 20.0),
        (20.0, 20.0, 20.0, 20.0),
    ];
    const LOSS_DAYS: &[(f64, f64, f64, f64)] = &[
        (10.0, 10.0, 10.0, 10.0),
        (10.0, 10.0, 9.0, 9.0),
        (9.0, 9.0, 8.0, 8.0),
        (8.0, 8.0, 8.0, 8.0),
        (20.0, 20.0, 20.0, 20.0),
    ];

    let cases = [
        Case {
            name: "max_position_size",
            top_level_rule: "cap = 3.0\nstrategy.risk.max_position_size(cap)",
            hidden_rule: "if false\n    cap = 3.0\n    strategy.risk.max_position_size(cap)",
            body: "if bar_index == 0\n    strategy.entry(\"L\", strategy.long, qty=10)",
            bars: FLAT,
        },
        Case {
            name: "allow_entry_in",
            top_level_rule: "strategy.risk.allow_entry_in(strategy.direction.long)",
            hidden_rule: "if false\n    strategy.risk.allow_entry_in(strategy.direction.long)",
            body: "if bar_index == 0\n    strategy.entry(\"S\", strategy.short)",
            bars: FLAT,
        },
        Case {
            name: "max_drawdown",
            top_level_rule: "loss = 1.0\nstrategy.risk.max_drawdown(loss, strategy.cash)",
            hidden_rule: "if false\n    loss = 1.0\n    strategy.risk.max_drawdown(loss, strategy.cash)",
            body: "if bar_index == 0\n    strategy.entry(\"L\", strategy.long)\nif bar_index >= 2\n    strategy.entry(\"Again\", strategy.long)",
            bars: DRAWDOWN,
        },
        Case {
            name: "max_intraday_loss",
            top_level_rule: "loss = 1.0\nstrategy.risk.max_intraday_loss(loss, strategy.cash)",
            hidden_rule: "if false\n    loss = 1.0\n    strategy.risk.max_intraday_loss(loss, strategy.cash)",
            body: "strategy.entry(\"L\", strategy.long)",
            bars: INTRADAY_LOSS,
        },
        Case {
            name: "max_intraday_filled_orders",
            top_level_rule: "count = 1\nstrategy.risk.max_intraday_filled_orders(count)",
            hidden_rule: "if false\n    count = 1\n    strategy.risk.max_intraday_filled_orders(count)",
            body: "strategy.entry(\"L\", strategy.long)",
            bars: FLAT,
        },
        Case {
            name: "max_cons_loss_days",
            top_level_rule: "days = 2\nstrategy.risk.max_cons_loss_days(days)",
            hidden_rule: "if false\n    days = 2\n    strategy.risk.max_cons_loss_days(days)",
            body: "if bar_index == 0 or bar_index >= 3\n    strategy.entry(\"L\", strategy.long)",
            bars: LOSS_DAYS,
        },
    ];

    for case in cases {
        let top_level = run_strategy(&source(case.top_level_rule, case.body), case.bars);
        let hidden = run_strategy(&source(case.hidden_rule, case.body), case.bars);
        assert_eq!(
            hidden, top_level,
            "{} must have identical broker behavior from a false local scope",
            case.name
        );
        assert_expected_effect(case.name, &hidden);
    }
}

#[test]
fn risk_rule_reached_through_a_function_call_is_global_too() {
    let source = r#"//@version=6
strategy("Function risk", initial_capital=10000)
register_cap(cap) =>
    strategy.risk.max_position_size(cap)
    cap
if false
    ignored = register_cap(3.0)
if bar_index == 0
    strategy.entry("L", strategy.long, qty=10)
plot(strategy.position_size)
"#;
    let outcome = run_strategy(source, &[(10.0, 10.0, 10.0, 10.0); 3]);
    assert_eq!(
        outcome.position.size, 3.0,
        "an inlined function-local rule must apply even when its call is branch-hidden"
    );
}

#[test]
fn hoisted_risk_arguments_still_read_runtime_input_overrides() {
    let source = r#"//@version=6
strategy("Input risk", initial_capital=10000)
use_small = input.bool(false)
cap = if use_small
    3.0
else
    4.0
if false
    strategy.risk.max_position_size(cap)
if bar_index == 0
    strategy.entry("L", strategy.long, qty=10)
plot(strategy.position_size)
"#;
    let bars = [(10.0, 10.0, 10.0, 10.0); 3];
    assert_eq!(run_strategy(source, &bars).position.size, 4.0);

    let options = RunOptions {
        inputs: HashMap::from([(0, InputValue::Bool(true))]),
        ..RunOptions::default()
    };
    assert_eq!(
        run_strategy_with_options(source, &bars, &options)
            .position
            .size,
        3.0,
        "the global prelude must evaluate simple input-dependent arguments at run time"
    );
}

/// Risk limits are read before the script's first bar, from the definitions of
/// the values they use. Here the limit depends on an input through a function
/// on the right side of `and`, whose statements those definitions must include.
#[test]
fn a_risk_limit_chosen_through_a_function_follows_the_input() {
    let source = r#"//@version=6
strategy("Function risk", initial_capital=10000)
f(x) =>
    y = x * 2
    y
use_small = input.bool(true)
small = use_small and f(3) > 0
strategy.risk.max_position_size(small ? 3.0 : 4.0)
if bar_index == 0
    strategy.entry("L", strategy.long, qty=10)
plot(strategy.position_size)
"#;
    let bars = [(10.0, 10.0, 10.0, 10.0); 3];
    for (use_small, size) in [(true, 3.0), (false, 4.0)] {
        let options = RunOptions {
            inputs: HashMap::from([(0, InputValue::Bool(use_small))]),
            ..RunOptions::default()
        };
        let outcome = run_strategy_with_options(source, &bars, &options);
        assert_eq!(outcome.position.size, size, "use_small = {use_small}");
    }
}

#[test]
fn risk_simple_string_inputs_are_resolved_after_overrides() {
    let direction_source = r#"//@version=6
strategy("Input direction", initial_capital=10000)
allowed = input.string("strategy.direction.long")
if false
    strategy.risk.allow_entry_in(allowed)
if bar_index == 0
    strategy.entry("S", strategy.short)
plot(strategy.position_size)
"#;
    let flat = [(10.0, 10.0, 10.0, 10.0); 3];
    assert_eq!(
        run_strategy(direction_source, &flat).position.size,
        0.0,
        "the default long-only input must block a short entry"
    );
    let allow_all = RunOptions {
        inputs: HashMap::from([(0, InputValue::String("strategy.direction.all".to_string()))]),
        ..RunOptions::default()
    };
    assert_eq!(
        run_strategy_with_options(direction_source, &flat, &allow_all)
            .position
            .size,
        -1.0,
        "the global directive must use the host's simple-string override"
    );

    let unit_source = r#"//@version=6
strategy("Input unit", initial_capital=10000, default_qty_value=1)
unit = input.string("strategy.cash")
if false
    strategy.risk.max_drawdown(1, unit)
if bar_index == 0
    strategy.entry("L", strategy.long)
if bar_index >= 2
    strategy.entry("Again", strategy.long)
plot(strategy.position_size)
"#;
    let drawdown = [
        (10.0, 10.0, 10.0, 10.0),
        (10.0, 10.0, 10.0, 10.0),
        (8.0, 8.0, 8.0, 8.0),
        (20.0, 20.0, 20.0, 20.0),
    ];
    assert_eq!(
        run_strategy(unit_source, &drawdown)
            .trades
            .first()
            .and_then(|trade| trade.exit_id.as_deref()),
        Some("risk.max_drawdown"),
        "a one-currency-unit drawdown must halt this fixture"
    );
    let percent = RunOptions {
        inputs: HashMap::from([(
            0,
            InputValue::String("strategy.percent_of_equity".to_string()),
        )]),
        ..RunOptions::default()
    };
    assert!(
        run_strategy_with_options(unit_source, &drawdown, &percent)
            .trades
            .iter()
            .all(|trade| trade.exit_id.as_deref() != Some("risk.max_drawdown")),
        "one percent of equity must not halt on the fixture's two-unit drawdown"
    );
}

#[test]
fn invalid_dynamic_risk_tokens_are_runtime_errors() {
    let cases = [
        (
            "allowed = input.string(\"strategy.direction.long\")\nif false\n    strategy.risk.allow_entry_in(allowed)",
            "not-a-direction",
            "strategy.risk.allow_entry_in value",
        ),
        (
            "unit = input.string(\"strategy.cash\")\nif false\n    strategy.risk.max_drawdown(1, unit)",
            "strategy.shares",
            "strategy.risk.max_drawdown type",
        ),
        (
            "unit = input.string(\"strategy.cash\")\nif false\n    strategy.risk.max_intraday_loss(1, unit)",
            "strategy.shares",
            "strategy.risk.max_intraday_loss type",
        ),
    ];
    let bars = [(10.0, 10.0, 10.0, 10.0); 2];

    for (rule, override_value, expected_message) in cases {
        let source =
            format!("//@version=6\nstrategy(\"Invalid dynamic token\")\n{rule}\nplot(close)\n");
        let options = RunOptions {
            inputs: HashMap::from([(0, InputValue::String(override_value.to_string()))]),
            ..RunOptions::default()
        };
        let result = compile_and_run(&source, &data(&bars), CompileOptions::default(), &options);
        assert!(
            result.diagnostics.is_empty(),
            "the simple-string expression is statically valid: {:?}",
            result.diagnostics
        );
        assert_eq!(result.runtime_errors.len(), 1, "{rule}");
        assert_eq!(
            result.runtime_errors[0].kind,
            RuntimeErrorKind::TypeMismatch
        );
        assert!(
            result.runtime_errors[0].message.contains(expected_message),
            "unexpected runtime error: {:?}",
            result.runtime_errors[0]
        );
        assert!(
            result.runtime_errors[0].span.is_some(),
            "the hoisted directive must retain its source map"
        );
    }
}

#[test]
fn invalid_dynamic_risk_thresholds_are_source_mapped_runtime_errors() {
    let cases = [
        (
            "max_drawdown",
            "strategy.percent_of_equity",
            50.0,
            101.0,
            "between 0 and 100 inclusive",
        ),
        (
            "max_intraday_loss",
            "strategy.percent_of_equity",
            50.0,
            101.0,
            "between 0 and 100 inclusive",
        ),
        (
            "max_drawdown",
            "strategy.cash",
            1.0,
            -1.0,
            "finite non-negative number",
        ),
        (
            "max_intraday_loss",
            "strategy.cash",
            1.0,
            -1.0,
            "finite non-negative number",
        ),
    ];
    let bars = [(10.0, 10.0, 10.0, 10.0); 2];

    for (member, unit, default, override_value, expected_message) in cases {
        let source = format!(
            "//@version=6\nstrategy(\"Invalid dynamic threshold\")\nthreshold = input.float({default})\nif false\n    strategy.risk.{member}(threshold, {unit})\nplot(close)\n"
        );
        let options = RunOptions {
            inputs: HashMap::from([(0, InputValue::Float(override_value))]),
            ..RunOptions::default()
        };
        let result = compile_and_run(&source, &data(&bars), CompileOptions::default(), &options);
        assert!(
            result.diagnostics.is_empty(),
            "the input-derived threshold is statically valid: {:?}",
            result.diagnostics
        );
        assert_eq!(result.runtime_errors.len(), 1, "{member}({override_value})");
        let error = &result.runtime_errors[0];
        assert_eq!(error.kind, RuntimeErrorKind::TypeMismatch);
        assert!(
            error.message.contains(expected_message),
            "unexpected runtime error: {error:?}"
        );
        assert!(
            error.span.is_some(),
            "the hoisted risk call must retain its source map: {error:?}"
        );
    }
}

#[test]
fn later_same_type_risk_calls_cannot_weaken_earlier_rules() {
    struct Case {
        name: &'static str,
        rules: &'static str,
        body: &'static str,
        bars: &'static [(f64, f64, f64, f64)],
    }

    const FLAT: &[(f64, f64, f64, f64)] = &[
        (10.0, 10.0, 10.0, 10.0),
        (10.0, 10.0, 10.0, 10.0),
        (10.0, 10.0, 10.0, 10.0),
        (10.0, 10.0, 10.0, 10.0),
    ];
    const LOSS: &[(f64, f64, f64, f64)] = &[
        (10.0, 10.0, 10.0, 10.0),
        (10.0, 10.0, 10.0, 10.0),
        (8.0, 8.0, 8.0, 8.0),
        (20.0, 20.0, 20.0, 20.0),
    ];
    const INTRADAY_LOSS: &[(f64, f64, f64, f64)] = &[
        (10.0, 10.0, 10.0, 10.0),
        (10.0, 10.0, 8.0, 8.0),
        (20.0, 20.0, 20.0, 20.0),
        (20.0, 20.0, 20.0, 20.0),
    ];
    const LOSS_DAYS: &[(f64, f64, f64, f64)] = &[
        (10.0, 10.0, 10.0, 10.0),
        (10.0, 10.0, 9.0, 9.0),
        (9.0, 9.0, 8.0, 8.0),
        (8.0, 8.0, 8.0, 8.0),
        (20.0, 20.0, 20.0, 20.0),
    ];

    let cases = [
        Case {
            name: "max_position_size",
            rules: "strategy.risk.max_position_size(3)\nif false\n    strategy.risk.max_position_size(8)",
            body: "if bar_index == 0\n    strategy.entry(\"L\", strategy.long, qty=10)",
            bars: FLAT,
        },
        Case {
            name: "allow_entry_in",
            rules: "strategy.risk.allow_entry_in(strategy.direction.long)\nif false\n    strategy.risk.allow_entry_in(strategy.direction.all)",
            body: "if bar_index == 0\n    strategy.entry(\"S\", strategy.short)",
            bars: FLAT,
        },
        Case {
            name: "max_drawdown",
            rules: "strategy.risk.max_drawdown(1, strategy.cash, \"strict\")\nif false\n    strategy.risk.max_drawdown(50, strategy.percent_of_equity, \"weak\")",
            body: "if bar_index == 0\n    strategy.entry(\"L\", strategy.long)\nif bar_index >= 2\n    strategy.entry(\"Again\", strategy.long)",
            bars: LOSS,
        },
        Case {
            name: "max_intraday_loss",
            rules: "strategy.risk.max_intraday_loss(1, strategy.cash, \"strict\")\nif false\n    strategy.risk.max_intraday_loss(50, strategy.percent_of_equity, \"weak\")",
            body: "strategy.entry(\"L\", strategy.long)",
            bars: INTRADAY_LOSS,
        },
        Case {
            name: "max_intraday_filled_orders",
            rules: "strategy.risk.max_intraday_filled_orders(1, \"strict\")\nif false\n    strategy.risk.max_intraday_filled_orders(5, \"weak\")",
            body: "strategy.entry(\"L\", strategy.long)",
            bars: FLAT,
        },
        Case {
            name: "max_cons_loss_days",
            rules: "strategy.risk.max_cons_loss_days(1, \"strict\")\nif false\n    strategy.risk.max_cons_loss_days(5, \"weak\")",
            body: "if bar_index == 0 or bar_index >= 3\n    strategy.entry(\"L\", strategy.long)",
            bars: LOSS_DAYS,
        },
    ];

    for case in cases {
        let outcome = run_strategy(&source(case.rules, case.body), case.bars);
        assert_expected_effect(case.name, &outcome);
    }

    let alert_source = source(
        "strategy.risk.max_drawdown(1, strategy.cash, \"strict\")\n\
         strategy.risk.max_drawdown(50, strategy.percent_of_equity, \"weak\")",
        "if bar_index == 0\n    strategy.entry(\"L\", strategy.long)",
    );
    let result = compile_and_run(
        &alert_source,
        &data(LOSS),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
    assert!(
        result.runtime_errors.is_empty(),
        "{:?}",
        result.runtime_errors
    );
    assert_eq!(
        result
            .alerts
            .iter()
            .map(|event| event.message.as_str())
            .collect::<Vec<_>>(),
        vec!["strict"],
        "the normalized strictest mixed-unit rule supplies the halt alert"
    );
}

fn capped_position(definitions: &str, bars: &[(f64, f64, f64, f64)]) -> f64 {
    let source = format!(
        "//@version=6\n\
         strategy(\"Hoisted cap\", initial_capital=100000)\n\
         seed = input.float(1.0)\n\
         flag = input.bool(true)\n\
         {definitions}\n\
         strategy.risk.max_position_size(cap)\n\
         if bar_index == 0\n    strategy.entry(\"L\", strategy.long, qty=1000)\n\
         plot(strategy.position_size)\n"
    );
    run_strategy(&source, bars).position.size
}

#[test]
fn a_hoisted_risk_argument_has_the_value_its_variable_was_assigned() {
    let bars = [(10.0, 10.0, 10.0, 10.0); 3];
    // `cap` was assigned while `base` was 3: reassigning `base` afterwards
    // does not change it.
    assert_eq!(
        capped_position("base = seed * 3.0\ncap = base\nbase := 5.0", &bars),
        3.0
    );
    // Each reassignment reads the value before it.
    assert_eq!(
        capped_position(
            "cap = seed\nif flag\n    cap := cap + seed\nif flag\n    cap := cap + cap",
            &bars
        ),
        4.0
    );
    // Reassignments that read each other: a = 2, b = 3, a = 5.
    assert_eq!(
        capped_position(
            "a = seed\nb = seed\na := a + b\nb := a + b\na := a + b\ncap = a",
            &bars
        ),
        5.0
    );
}

#[test]
fn a_risk_argument_too_large_to_hoist_is_a_compile_error() {
    let mut source = String::from(
        "//@version=6\nstrategy(\"Large cap\")\nseed = input.float(1.0)\ncap = seed\n",
    );
    source.push_str(&"cap := cap + cap\n".repeat(64));
    source.push_str("strategy.risk.max_position_size(cap)\n");
    let result = compile_and_run(
        &source,
        &data(&[(10.0, 10.0, 10.0, 10.0); 3]),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(result.strategy.is_none());
    let codes = result
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.code.as_deref())
        .collect::<Vec<_>>();
    assert_eq!(codes, [Some("E0251")]);
}

/// The limit is what the script's own variable holds where the directive
/// stands. A later line that changes a value the limit was worked out from
/// does not change the limit, wherever that line is.
#[test]
fn a_risk_limit_ignores_what_a_later_line_changes() {
    let bars = [
        (10.0, 11.0, 9.0, 10.0),
        (10.0, 12.0, 9.0, 11.0),
        (11.0, 12.0, 8.0, 9.0),
        (9.0, 12.0, 8.0, 10.0),
    ];
    let helpers = "f(x) =>\n    y = x * 2\n    y\n\
        keeps(simple bool z) =>\n    t = z\n    t\n\
        changes(x) =>\n    float y = x * 2\n    r = y > 1\n    y := close\n    r\n\
        loops(x) =>\n    int y = x\n    r = y > 2\n    for i = 0 to 2\n        y := bar_index\n    r\n";
    for small in [
        "k > 2",
        "on",
        "k > 2 and f(3) > 0",
        "on and f(3) > 0",
        "on and keeps(on)",
        "k > 9 or f(k) > 5",
        "true and f(k) > 5",
        "on and changes(3)",
        "on and loops(k)",
        "changes(k)",
        "(on and f(k) > 0) and (k > 2 or f(1) > 9)",
        "w == 3 and f(w) > 5",
    ] {
        for later in [
            "k := bar_index\non := close > open",
            "k := 0\non := false",
            "if close > open\n    k := 0\n    on := false",
            "if false\n    k := bar_index\n    on := close > open",
            "for i = 0 to 1\n    k := bar_index\n    on := not on",
            "while k > 0\n    k -= 1\n    on := false",
            "switch\n    close > open => k := 0\n    => on := false",
            "once\n    k := 0\n    on := false",
        ] {
            for directive in [
                "small = LIMIT\nstrategy.risk.max_position_size(small ? 3.0 : 4.0)\n",
                "strategy.risk.max_position_size(LIMIT ? 3.0 : 4.0)\n",
                "if close < 0\n    small = LIMIT\n    strategy.risk.max_position_size(small ? 3.0 : 4.0)\n",
                "for i = 0 to 1\n    small = LIMIT\n    strategy.risk.max_position_size(small ? 3.0 : 4.0)\n",
            ] {
                let directive = directive.replace("LIMIT", small);
                let source = format!(
                    "//@version=6\nstrategy(\"Later\", initial_capital=100000)\n{helpers}\
                     bool on = input.bool(true)\nint k = 3\nvarip int w = k\n{directive}\
                     if bar_index == 0\n    strategy.entry(\"L\", strategy.long, qty=10)\n{later}\n"
                );
                let size = run_strategy(&source, &bars).position.size;
                assert_eq!(size, 3.0, "{source}");
            }
        }
    }
}

/// The same for the other choice of the input, and for a rule that counts.
#[test]
fn a_risk_limit_read_before_a_later_change_follows_the_input() {
    let source = r#"//@version=6
strategy("Input flag", initial_capital=100000)
allow(simple bool z) =>
    t = z
    t
bool strict = input.bool(true)
small = strict and allow(true)
strategy.risk.max_position_size(small ? 3.0 : 4.0)
strategy.risk.max_intraday_filled_orders(small ? 1 : 100)
if bar_index == 0
    strategy.entry("L", strategy.long, qty=10)
strict := close > open
"#;
    let bars = [(10.0, 10.0, 10.0, 10.0); 3];
    // One filled order is the limit, and it closes the position.
    let limited = run_strategy(source, &bars);
    assert_eq!(limited.trades.len(), 1);
    assert_eq!(limited.trades[0].qty, 3.0);
    let options = RunOptions {
        inputs: HashMap::from([(0, InputValue::Bool(false))]),
        ..RunOptions::default()
    };
    let free = run_strategy_with_options(source, &bars, &options);
    assert!(free.trades.is_empty());
    assert_eq!(free.position.size, 4.0);
}

fn error_codes(source: &str) -> Vec<String> {
    compile(source, CompileOptions::default())
        .diagnostics
        .into_iter()
        .filter(pinewasm_compiler::Diagnostic::is_error)
        .filter_map(|diagnostic| diagnostic.code)
        .collect()
}

/// A loop that changes what the limit was worked out from leaves no single
/// value to take, so the script is refused.
#[test]
fn a_risk_limit_that_differs_between_passes_of_a_loop_is_refused() {
    let script = |body: &str| {
        format!("//@version=6\nstrategy(\"Passes\")\nint k = 3\nfor i = 0 to 1\n{body}")
    };
    for changing in [
        "    strategy.risk.max_position_size(k)\n    k := 5\n",
        "    b = k > 4\n    strategy.risk.max_position_size(b ? 3.0 : 4.0)\n    if i == 0\n        k := 5\n",
    ] {
        assert_eq!(error_codes(&script(changing)), ["E0251"], "{changing}");
    }
    let settled = "    b = k > 4\n    strategy.risk.max_position_size(b ? 3.0 : 4.0)\nplot(k)\n";
    assert_eq!(error_codes(&script(settled)), Vec::<String>::new());
}

/// A `var` whose initializer needs statements of its own holds the one value
/// they leave, so it is as good a limit as the same variable without `var`.
#[test]
fn a_risk_limit_may_read_a_persistent_variable_set_through_a_function() {
    let bars = [(10.0, 10.0, 10.0, 10.0); 4];
    for definition in [
        "var int k = lim(n)",
        "varip int k = lim(n)",
        "var int k = if n > 5\n    5\nelse\n    n",
        "var int k = switch\n    n > 5 => 5\n    => n",
        "int k = keeps(n)",
        "int k = n > 5 ? 5 : keeps(n)",
        "var bool big = n > 5 and lim(n) > 0\nint k = big ? 5 : n",
        "var int j = lim(n)\nvar int k = lim(j)",
        "int k = 0\nfor i = 0 to 1\n    var int j = lim(n)\n    strategy.risk.max_position_size(j)\nk := 9",
    ] {
        let limit = if definition.contains("max_position_size") {
            ""
        } else {
            "strategy.risk.max_position_size(k)\n"
        };
        let source = format!(
            "//@version=6\nstrategy(\"Persistent\", initial_capital=100000)\nn = input.int(3)\n\
             lim(x) => x > 5 ? 5 : x\n\
             keeps(x) =>\n    var int a = lim(x)\n    a\n\
             {definition}\n{limit}\
             if bar_index == 0\n    strategy.entry(\"L\", strategy.long, qty=10)\n"
        );
        assert_eq!(run_strategy(&source, &bars).position.size, 3.0, "{source}");
        let options = RunOptions {
            inputs: HashMap::from([(0, InputValue::Int(8))]),
            ..RunOptions::default()
        };
        let other = run_strategy_with_options(&source, &bars, &options);
        assert_eq!(other.position.size, 5.0, "{source}");
    }
}

/// A long chain of function terms is as good a limit as the same chain with
/// each term in a variable.
#[test]
fn a_risk_limit_may_depend_on_a_long_chain_of_function_terms() {
    let bars = [(10.0, 10.0, 10.0, 10.0); 3];
    for (op, last, size) in [
        ("and", "f(40) > 0", 3.0),
        ("and", "f(40) > 99", 4.0),
        ("or", "f(40) > 79", 3.0),
        ("or", "f(40) > 99", 4.0),
    ] {
        let term = |i: usize| {
            if i == 40 {
                last.to_string()
            } else if op == "and" {
                format!("f({i}) > 0")
            } else {
                format!("f({i}) > 99")
            }
        };
        let first = if op == "and" { "on" } else { "not on" };
        let mut direct = format!("b = {first}");
        let mut stored = String::new();
        let mut names = format!("b = {first}");
        for i in 1..=40 {
            direct.push_str(&format!(" {op} {}", term(i)));
            stored.push_str(&format!("g{i} = {}\n", term(i)));
            names.push_str(&format!(" {op} g{i}"));
        }
        for chain in [direct, format!("{stored}{names}")] {
            let source = format!(
                "//@version=6\nstrategy(\"Chain\", initial_capital=100000)\nf(x) =>\n    y = x * 2\n    y\n\
                 on = input.bool(true)\n{chain}\nstrategy.risk.max_position_size(b ? 3.0 : 4.0)\n\
                 if bar_index == 0\n    strategy.entry(\"L\", strategy.long, qty=10)\n"
            );
            assert_eq!(run_strategy(&source, &bars).position.size, size, "{source}");
        }
    }
}

/// The limit does not evaluate a right side that the script skips. Here it
/// would stop the run.
#[test]
fn a_risk_limit_does_not_evaluate_a_side_that_the_script_skips() {
    for term in ["free or faults(1)", "not free and faults(1)"] {
        let source = format!(
            "//@version=6\nstrategy(\"Guard\", initial_capital=100000)\nname = input.string(\"abc\")\n\
             faults(x) =>\n    y = str.substring(name, 5, 6) == \"x\"\n    y\n\
             free = input.bool(true)\nb = {term}\nstrategy.risk.max_position_size(b ? 3.0 : 4.0)\n\
             if bar_index == 0\n    strategy.entry(\"L\", strategy.long, qty=10)\n"
        );
        let errors = |free: bool| {
            let options = RunOptions {
                inputs: HashMap::from([(1, InputValue::Bool(free))]),
                ..RunOptions::default()
            };
            let bars = data(&[(10.0, 10.0, 10.0, 10.0); 3]);
            let run = compile_and_run(&source, &bars, CompileOptions::default(), &options);
            assert!(run.diagnostics.is_empty(), "{:?}", run.diagnostics);
            run.runtime_errors
        };
        assert!(errors(true).is_empty(), "{term}");
        let stopped = errors(false);
        assert_eq!(stopped.len(), 1, "{term}");
        assert_eq!(stopped[0].kind, RuntimeErrorKind::StringIndexOutOfBounds);
    }
}

/// The title of an enum input, read through a variable.
#[test]
fn a_risk_argument_may_read_the_title_of_an_enum_variable() {
    for argument in ["str.tostring(side)", "title"] {
        let source = format!(
            "//@version=6\nenum Side\n    long = \"strategy.direction.long\"\n    short = \"strategy.direction.short\"\n\
             strategy(\"Title\", initial_capital=100000)\nside = input.enum(Side.long)\n\
             title = str.tostring(side)\nstrategy.risk.allow_entry_in({argument})\n\
             if bar_index == 0\n    strategy.entry(\"S\", strategy.short)\n"
        );
        let bars = [(10.0, 10.0, 10.0, 10.0); 3];
        assert_eq!(run_strategy(&source, &bars).position.size, 0.0);
        let short = RunOptions {
            inputs: HashMap::from([(
                0,
                InputValue::Enum {
                    name: "Side".to_string(),
                    index: 1,
                    member: "short".to_string(),
                    title: None,
                },
            )]),
            ..RunOptions::default()
        };
        let outcome = run_strategy_with_options(&source, &bars, &short);
        assert_eq!(outcome.position.size, -1.0, "{argument}");
    }
}
