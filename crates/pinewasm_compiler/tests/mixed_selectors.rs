//! Per-execution requests read both selectors on each loop iteration.
use pinewasm_compiler::{compile, run_program, CompileOptions, MarketData, RunOptions, Value};

#[test]
fn changing_a_symbol_and_period_together_reads_both_current_operands() {
    let mut feed = MarketData {
        open: vec![2.; 4],
        close: vec![2.; 4],
        high: vec![2.; 4],
        low: vec![2.; 4],
        time: vec![0, 300000, 600000, 900000],
        volume: vec![1.; 4],
        timeframe: "5".into(),
        ..Default::default()
    };
    feed.syminfo.tickerid = "X:CHART".into();
    for (symbol, five, ten) in [("X:A", 10., 11.), ("X:B", 20., 21.)] {
        for (period, value) in [("5", five), ("10", ten)] {
            feed.request_data
                .insert(format!("security/{symbol}/{period}/close"), vec![value; 4]);
        }
    }
    let mut failures = Vec::new();
    for (init, symbol, period, change, want) in [
        (
            "syminfo.tickerid",
            "s",
            "bar_index % 2 == 0 ? \"5\" : \"10\"",
            "\"X:A\"",
            [10., 11., 10., 11.],
        ),
        (
            "\"\"",
            "s",
            "bar_index % 2 == 0 ? \"5\" : \"10\"",
            "\"X:A\"",
            [10., 11., 10., 11.],
        ),
        (
            "timeframe.period",
            "bar_index % 2 == 0 ? \"X:A\" : \"X:B\"",
            "s",
            "\"10\"",
            [11., 21., 11., 21.],
        ),
        (
            "\"\"",
            "bar_index % 2 == 0 ? \"X:A\" : \"X:B\"",
            "s",
            "\"10\"",
            [11., 21., 11., 21.],
        ),
        (
            "\"X:A\"",
            "s",
            "bar_index % 2 == 0 ? \"5\" : \"10\"",
            "syminfo.tickerid",
            [2., 2., 2., 2.],
        ),
    ] {
        for (start, step) in [
            ("for i = 0 to 1", ""),
            ("int i = 0\nwhile i < 2", "    i += 1\n"),
        ] {
            let source = format!("//@version=6\nindicator(\"Both\")\nstring s = {init}\nfloat x = na\n{start}\n    x := request.security({symbol}, {period}, close)\n    s := {change}\n{step}plot(x)\n");
            let result = compile(&source, CompileOptions::default());
            if let Some(program) = result.program {
                let out = run_program(&program, &feed, &RunOptions::default());
                if !out.runtime_errors.is_empty() || out.plots[0].values != want.map(Value::Float) {
                    failures.push(format!(
                        "{source}{:?} {:?} {:?}",
                        out.runtime_errors, out.plots[0].values, out.requested_feeds
                    ));
                }
            } else {
                failures.push(format!("{source}{:?}", result.diagnostics));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} failed\n{}",
        failures.len(),
        failures.join("\n")
    );
}
