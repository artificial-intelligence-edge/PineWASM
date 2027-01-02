//! A `var`/`varip` declaration runs its whole initializer, including the
//! statements a helper call or an `if`/`switch`/loop expression contributes,
//! only when the variable is first initialized.

use pinewasm_compiler::{
    compile_and_run, CompileOptions, Diagnostic, MarketData, RealtimeSim, RunOptions, RunResult,
    Tick, Value,
};

const CLOSES: [f64; 5] = [10.0, 12.0, 11.0, 13.0, 9.0];

fn data(close: &[f64]) -> MarketData {
    MarketData {
        open: close.to_vec(),
        high: close.to_vec(),
        low: close.to_vec(),
        close: close.to_vec(),
        volume: vec![1.0; close.len()],
        ..MarketData::default()
    }
}

fn run_with(body: &str, close: &[f64], options: &RunOptions) -> RunResult {
    let source = format!("//@version=6\nindicator(\"I\")\n{body}\n");
    let run = compile_and_run(&source, &data(close), CompileOptions::default(), options);
    assert!(
        !run.diagnostics.iter().any(Diagnostic::is_error),
        "diagnostics: {:?}",
        run.diagnostics
    );
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    run
}

fn run(body: &str) -> RunResult {
    run_with(body, &CLOSES, &RunOptions::default())
}

fn plot(run: &RunResult, index: usize) -> Vec<Option<f64>> {
    run.plots[index]
        .values
        .iter()
        .map(|value| match value {
            Value::Float(v) => Some(*v),
            _ => None,
        })
        .collect()
}

fn all(value: f64) -> Vec<Option<f64>> {
    vec![Some(value); CLOSES.len()]
}

const PUSHING_HELPER: &str =
    "var a = array.new_int(0)\nf() =>\n    array.push(a, 1)\n    array.size(a)\n";

#[test]
fn var_initializer_helper_body_runs_once() {
    let run = run(&format!(
        "{PUSHING_HELPER}var int x = f()\nplot(array.size(a))\nplot(x)"
    ));
    assert_eq!(plot(&run, 0), all(1.0));
    assert_eq!(plot(&run, 1), all(1.0));
}

#[test]
fn varip_initializer_helper_body_runs_once() {
    let run = run(&format!(
        "{PUSHING_HELPER}varip int x = f()\nplot(array.size(a))\nplot(x)"
    ));
    assert_eq!(plot(&run, 0), all(1.0));
    assert_eq!(plot(&run, 1), all(1.0));
}

#[test]
fn var_initializer_helper_logs_once() {
    let run = run("f() =>\n    log.info(\"init\")\n    1\nvar int x = f()\nplot(x)");
    assert_eq!(run.logs.len(), 1, "{:?}", run.logs);
    assert_eq!(run.logs[0].bar, 0);
}

#[test]
fn var_initializer_helper_cannot_fail_after_initialization() {
    // The helper indexes a one-element array by `bar_index`: running it
    // again on bar 1 would be an out-of-bounds runtime error.
    let run = run(
        "var a = array.from(7)\nf() =>\n    v = array.get(a, bar_index)\n    v\nvar int x = f()\nplot(x)",
    );
    assert_eq!(plot(&run, 0), all(7.0));
}

#[test]
fn var_initializer_if_expression_branch_runs_once() {
    let run = run(
        "var a = array.new_int(0)\nvar float x = if close > 0\n    array.push(a, 1)\n    1.0\nelse\n    2.0\nplot(array.size(a))\nplot(x)",
    );
    assert_eq!(plot(&run, 0), all(1.0));
    assert_eq!(plot(&run, 1), all(1.0));
}

#[test]
fn var_initializer_switch_expression_arm_runs_once() {
    let run = run(
        "var a = array.new_int(0)\nvar float x = switch\n    close > 0 =>\n        array.push(a, 1)\n        1.0\n    =>\n        2.0\nplot(array.size(a))",
    );
    assert_eq!(plot(&run, 0), all(1.0));
}

#[test]
fn var_initializer_helper_loop_runs_once() {
    let run = run(
        "var a = array.new_int(0)\nf() =>\n    for i = 0 to 1\n        array.push(a, i)\n    array.size(a)\nvar int x = f()\nplot(array.size(a))",
    );
    assert_eq!(plot(&run, 0), all(2.0));
}

/// `x`'s first pushed value, or -1 while nothing has been pushed.
const FIRST_PUSHED: &str = "plot(array.size(a) > 0 ? array.get(a, 0) : -1)";

#[test]
fn var_initializer_that_continues_runs_again_until_it_completes() {
    let run = run(&format!(
        "var a = array.new_int(0)\nfor i = 0 to 1\n    var int x = if true\n        if i == 0\n            continue\n        9\n    array.push(a, x)\n{FIRST_PUSHED}"
    ));
    assert_eq!(plot(&run, 0), all(9.0));
}

#[test]
fn var_switch_initializer_that_continues_runs_again_until_it_completes() {
    let run = run(&format!(
        "var a = array.new_int(0)\nfor i = 0 to 1\n    var int x = switch\n        i == 0 =>\n            continue\n            0\n        => 7\n    array.push(a, x)\n{FIRST_PUSHED}"
    ));
    assert_eq!(plot(&run, 0), all(7.0));
}

#[test]
fn varip_initializer_that_breaks_runs_again_on_a_later_bar() {
    // Bar 0 leaves the loop before `x` is written, so bar 1 initializes it;
    // after that the initializer does not run again.
    let run = run(&format!(
        "var a = array.new_int(0)\nvar b = array.new_int(0)\nfor i = 0 to 0\n    varip int x = if true\n        array.push(b, 1)\n        if bar_index == 0\n            break\n        9\n    array.push(a, x)\n{FIRST_PUSHED}\nplot(array.size(b))"
    ));
    assert_eq!(
        plot(&run, 0),
        vec![Some(-1.0), Some(9.0), Some(9.0), Some(9.0), Some(9.0)]
    );
    assert_eq!(
        plot(&run, 1),
        vec![Some(1.0), Some(2.0), Some(2.0), Some(2.0), Some(2.0)]
    );
}

#[test]
fn var_initializer_that_breaks_runs_again_on_a_later_bar() {
    let run = run(&format!(
        "var a = array.new_int(0)\nvar b = array.new_int(0)\nfor i = 0 to 0\n    var int x = if true\n        array.push(b, 1)\n        if bar_index == 0\n            break\n        9\n    array.push(a, x)\n{FIRST_PUSHED}\nplot(array.size(b))"
    ));
    assert_eq!(
        plot(&run, 0),
        vec![Some(-1.0), Some(9.0), Some(9.0), Some(9.0), Some(9.0)]
    );
    assert_eq!(
        plot(&run, 1),
        vec![Some(1.0), Some(2.0), Some(2.0), Some(2.0), Some(2.0)]
    );
}

#[test]
fn var_initializer_nested_helper_calls_run_once() {
    let run = run(
        "var a = array.new_int(0)\nf() => array.push(a, 1)\ng() =>\n    f()\n    array.size(a)\nvar int x = g()\nplot(array.size(a))",
    );
    assert_eq!(plot(&run, 0), all(1.0));
}

#[test]
fn conditional_var_initializer_helper_runs_on_first_execution_only() {
    let run = run(&format!(
        "{PUSHING_HELPER}if bar_index > 1\n    var int x = f()\nplot(array.size(a))"
    ));
    assert_eq!(
        plot(&run, 0),
        vec![Some(0.0), Some(0.0), Some(1.0), Some(1.0), Some(1.0)]
    );
}

#[test]
fn var_declared_inside_a_var_initializer_helper_runs_once() {
    // The inner declaration's guard sits inside the outer one.
    let run = run(
        "var a = array.new_int(0)\ng() =>\n    array.push(a, 1)\n    array.size(a)\nf() =>\n    var int inner = g()\n    array.push(a, 2)\n    inner\nvar int x = f()\nplot(array.size(a))\nplot(x)",
    );
    assert_eq!(plot(&run, 0), all(2.0));
    assert_eq!(plot(&run, 1), all(1.0));
}

#[test]
fn stateful_helper_keeps_separate_state_per_call_site() {
    // The initializer's call site advances once; the per-bar call site is
    // unaffected by it and advances on every bar.
    let run = run(
        "f() =>\n    var int n = 0\n    n += 1\n    n\nvar int x = f()\ny = f()\nplot(x)\nplot(y)",
    );
    assert_eq!(plot(&run, 0), all(1.0));
    assert_eq!(
        plot(&run, 1),
        vec![Some(1.0), Some(2.0), Some(3.0), Some(4.0), Some(5.0)]
    );
}

#[test]
fn helper_local_history_in_var_initializer_records_one_bar() {
    // `c[1]` reads the helper-local series one bar back. The initializer's
    // call site records only the initializing bar, so it reads `na`; the
    // per-bar call site of the same helper has full history.
    let run =
        run("f() =>\n    c = close * 2\n    c[1]\nvar float x = f()\ny = f()\nplot(x)\nplot(y)");
    assert_eq!(plot(&run, 0), vec![None; 5]);
    assert_eq!(
        plot(&run, 1),
        vec![None, Some(20.0), Some(24.0), Some(22.0), Some(26.0)]
    );
}

#[test]
fn helper_ta_call_in_var_initializer_records_one_bar_and_warns() {
    let run = run(
        "f() =>\n    e = ta.ema(close, 3)\n    e\nvar float x = f()\nplot(x)\nplot(ta.ema(close, 3))",
    );
    assert_eq!(plot(&run, 0), vec![None; 5]);
    assert_eq!(
        plot(&run, 1),
        vec![None, None, Some(11.0), Some(12.0), Some(10.5)]
    );
    let w0004: Vec<_> = run
        .diagnostics
        .iter()
        .filter(|d| d.code.as_deref() == Some("W0004"))
        .collect();
    assert_eq!(w0004.len(), 1, "{:?}", run.diagnostics);
    assert!(w0004[0].message.contains("executes only once"));
}

fn tick(bar_index: usize, price: f64, is_bar_close: bool) -> Tick {
    Tick {
        bar_index,
        open: price,
        high: price,
        low: price,
        close: price,
        volume: 1.0,
        time: 1_700_000_000_000 + bar_index as i64 * 86_400_000,
        trading_day: None,
        time_now: None,
        is_bar_close,
        standard_ohlc: None,
    }
}

fn realtime() -> RunOptions {
    // Two historical bars, a three-tick realtime bar, then a one-tick bar.
    RunOptions {
        realtime: Some(RealtimeSim {
            ticks: vec![
                tick(2, 12.0, false),
                tick(2, 13.0, false),
                tick(2, 14.0, true),
                tick(3, 15.0, true),
            ],
        }),
        ..RunOptions::default()
    }
}

const LOGGING_HELPER: &str = "f() =>\n    log.info(\"init\")\n    1\n";

#[test]
fn var_initialized_on_a_historical_bar_is_not_rerun_by_realtime_ticks() {
    let run = run_with(
        &format!("{LOGGING_HELPER}var int x = f()\nplot(x)"),
        &[10.0, 11.0],
        &realtime(),
    );
    assert_eq!(run.logs.len(), 1, "{:?}", run.logs);
    assert_eq!(plot(&run, 0), vec![Some(1.0); 4]);
}

#[test]
fn var_first_initialized_on_a_realtime_bar_follows_tick_rollback() {
    // Every tick of an open bar starts from the bar-start state, in which
    // the variable is not initialized yet, so each of the three ticks
    // initializes it. The committed bar holds one initialization and the
    // next bar does not run the initializer again.
    let run = run_with(
        &format!("{LOGGING_HELPER}if bar_index >= 2\n    var int x = f()\nplot(close)"),
        &[10.0, 11.0],
        &realtime(),
    );
    let bars: Vec<u32> = run.logs.iter().map(|entry| entry.bar).collect();
    assert_eq!(bars, vec![2, 2, 2]);
}

#[test]
fn varip_first_initialized_on_a_realtime_bar_runs_on_one_tick() {
    let run = run_with(
        &format!("{LOGGING_HELPER}if bar_index >= 2\n    varip int x = f()\nplot(close)"),
        &[10.0, 11.0],
        &realtime(),
    );
    let bars: Vec<u32> = run.logs.iter().map(|entry| entry.bar).collect();
    assert_eq!(bars, vec![2]);
}

#[test]
fn var_first_initialized_on_a_realtime_bar_commits_one_initialization() {
    // The array is ordinary `var` state, so each tick's push is rolled back
    // with the variable: the committed bar and the bar after it hold the
    // effect of exactly one initialization.
    let run = run_with(
        &format!("{PUSHING_HELPER}if bar_index >= 2\n    var int x = f()\nplot(array.size(a))"),
        &[10.0, 11.0],
        &realtime(),
    );
    assert_eq!(
        plot(&run, 0),
        vec![Some(0.0), Some(0.0), Some(1.0), Some(1.0)]
    );
}

#[test]
fn varip_initializer_helper_var_state_is_rolled_back_by_later_ticks() {
    let run = run_with(
        &format!("{PUSHING_HELPER}var int seen = -1\nif bar_index >= 2\n    varip int x = f()\n    seen := x\nplot(array.size(a))\nplot(seen)"),
        &[10.0, 11.0],
        &realtime(),
    );
    // Tick 1 runs the guarded push and sets the `varip` flag. Later ticks
    // roll `a` back to its bar-start state and the closed guard does not
    // push again, so no push is committed; `x` keeps its tick-1 value.
    assert_eq!(
        plot(&run, 0),
        vec![Some(0.0), Some(0.0), Some(0.0), Some(0.0)]
    );
    assert_eq!(
        plot(&run, 1),
        vec![Some(-1.0), Some(-1.0), Some(1.0), Some(1.0)]
    );
}

#[test]
fn var_plot_handle_plots_every_bar() {
    let run = run("var p = plot(close)");
    assert_eq!(
        plot(&run, 0),
        vec![Some(10.0), Some(12.0), Some(11.0), Some(13.0), Some(9.0)]
    );
}
#[test]
fn varip_plot_handle_plots_every_bar() {
    let run = run("varip p = plot(close)");
    assert_eq!(
        plot(&run, 0),
        vec![Some(10.0), Some(12.0), Some(11.0), Some(13.0), Some(9.0)]
    );
}
#[test]
fn var_hline_handle_draws_every_bar() {
    let run = run("var h = hline(1.0)\nplot(close)");
    assert_eq!(plot(&run, 0), all(1.0));
}
#[test]
fn var_plot_handle_with_hoisting_helper_keeps_per_bar_arguments() {
    let run = run(&format!(
        "{PUSHING_HELPER}var p = plot(f())\nplot(array.size(a))"
    ));
    let grow = vec![Some(1.0), Some(2.0), Some(3.0), Some(4.0), Some(5.0)];
    assert_eq!(plot(&run, 0), grow);
    assert_eq!(plot(&run, 1), grow);
}
#[test]
fn var_initializer_containing_a_plot_handle_stays_unguarded() {
    // The handle is a helper argument, not the whole initializer; the whole
    // initializer, including the helper's push, still runs on every bar.
    let run = run(
        "var a = array.new_int(0)\nf(p) =>\n    array.push(a, 1)\n    array.size(a)\nvar int x = f(plot(close))\nplot(array.size(a))",
    );
    assert_eq!(
        plot(&run, 0),
        vec![Some(10.0), Some(12.0), Some(11.0), Some(13.0), Some(9.0)]
    );
    assert_eq!(
        plot(&run, 1),
        vec![Some(1.0), Some(2.0), Some(3.0), Some(4.0), Some(5.0)]
    );
}
#[test]
fn var_plot_handle_with_runtime_color() {
    let run = run("var p = plot(close, color = close > 11 ? color.red : color.blue)");
    let colors = &run.plots[0].colors;
    assert!(!colors.is_empty());
    let v = &colors[0].values;
    assert_ne!(v[0], v[1]);
    assert_eq!(v[0], v[2]);
    assert_eq!(v[1], v[3]);
}
#[test]
fn var_plot_handle_fill_endpoints() {
    let run = run("var p = plot(close)\nq = plot(open)\nfill(p, q, color.red)");
    assert_eq!(run.fills.len(), 1);
    assert_eq!((run.fills[0].plot1, run.fills[0].plot2), (0, 1));
    assert_eq!(
        plot(&run, 0),
        vec![Some(10.0), Some(12.0), Some(11.0), Some(13.0), Some(9.0)]
    );
}

fn w0004(run: &RunResult) -> usize {
    run.diagnostics
        .iter()
        .filter(|d| d.code.as_deref() == Some("W0004"))
        .count()
}
#[test]
fn var_initializer_helper_calculated_ema_length_compiles() {
    let run = run("f() =>\n    n = 0 + 1\n    ta.ema(close, n)\nvar float x = f()\nplot(x)");
    assert_eq!(plot(&run, 0), all(10.0));
    assert_eq!(w0004(&run), 1);
}
#[test]
fn var_initializer_helper_input_ema_length_compiles() {
    let run = run("len = input.int(1)\nf() => ta.ema(close, len)\nvar float x = f()\nplot(x)");
    assert_eq!(plot(&run, 0), all(10.0));
    assert_eq!(w0004(&run), 1);
}
#[test]
fn var_initializer_helper_local_input_ema_length_compiles() {
    let run =
        run("f() =>\n    len = input.int(1)\n    ta.ema(close, len)\nvar float x = f()\nplot(x)");
    assert_eq!(plot(&run, 0), all(10.0));
    assert_eq!(w0004(&run), 1);
}

fn tdata() -> MarketData {
    let mut d = data(&CLOSES);
    d.time = (0..5)
        .map(|i| 1_704_067_200_000 + i as i64 * 86_400_000)
        .collect();
    d.timeframe = "D".into();
    d
}
fn run_t(body: &str) -> RunResult {
    let source = format!("//@version=6\nindicator(\"I\")\n{body}\n");
    let run = compile_and_run(
        &source,
        &tdata(),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        !run.diagnostics.iter().any(Diagnostic::is_error),
        "diagnostics: {:?}",
        run.diagnostics
    );
    assert!(run.runtime_errors.is_empty(), "{:?}", run.runtime_errors);
    run
}
#[test]
fn var_initializer_request_security_pure_helper() {
    let run = run_t("f() => close + 0\nvar float x = request.security(syminfo.tickerid, timeframe.period, f())\nplot(x)");
    assert_eq!(plot(&run, 0), all(10.0));
}
#[test]
fn var_initializer_request_security_with_effectful_sibling() {
    let run = run_t("var a = array.new_int(0)\ng() =>\n    array.push(a, 1)\n    0.0\nvar float x = g() + request.security(syminfo.tickerid, timeframe.period, close)\nplot(array.size(a))\nplot(x)");
    assert_eq!(plot(&run, 0), all(1.0));
    assert_eq!(plot(&run, 1), all(10.0));
}
