//! A run lists the feeds that it asks for, and the next run reads those that the
//! host adds.
use pinewasm_compiler::{compile_and_run, run_program, CompileOptions, MarketData, RunOptions};
#[test]
fn rerunning_the_cached_program_discovers_the_next_data_dependent_context() {
    let script = "//@version=6\nindicator('Discover')\na = request.security(bar_index == 0 ? 'X:A' : 'X:B', '1D', close)\nb = request.security(na(a) ? 'X:FALLBACK' : 'X:FOUND', '1D', close)\nplot(a)\nplot(b)\n";
    let mut wire = serde_json::json!({"open":[1,2],"high":[1,2],"low":[1,2],"close":[1,2],"volume":[1,1],"time":[0,86400000],"timeframe":"1D"});
    let decode =
        |wire: &serde_json::Value| serde_json::from_value::<MarketData>(wire.clone()).unwrap();
    let opts = RunOptions::default();
    let first = compile_and_run(script, &decode(&wire), CompileOptions::all(), &opts);
    assert!(
        first.diagnostics.iter().all(|x| !x.is_error()),
        "{:?}",
        first.diagnostics
    );
    assert!(
        first.runtime_errors.is_empty(),
        "{:?}",
        first.runtime_errors
    );
    let program = first.compile.as_ref().unwrap().program.as_ref().unwrap();
    let names = |feeds: &[pinewasm_compiler::RequestedFeed]| {
        feeds
            .iter()
            .map(|f| (f.symbol.clone(), f.supplied))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names(&first.requested_feeds),
        vec![
            ("X:A".into(), false),
            ("X:FALLBACK".into(), false),
            ("X:B".into(), false)
        ]
    );
    let bars = |n| serde_json::json!({"time":[0,86400000],"timeClose":[86400000,172800000],"open":[n,n],"high":[n,n],"low":[n,n],"close":[n,n],"volume":[1,1]});
    wire["requestFeeds"] = serde_json::json!({"X:A":{"1D":bars(31)},"X:B":{"1D":bars(47)},"X:FALLBACK":{"1D":bars(1)}});
    let second = run_program(program, &decode(&wire), &opts);
    assert!(
        second.runtime_errors.is_empty(),
        "{:?}",
        second.runtime_errors
    );
    assert_eq!(
        names(&second.requested_feeds),
        vec![
            ("X:A".into(), true),
            ("X:FOUND".into(), false),
            ("X:B".into(), true)
        ]
    );
    wire["requestFeeds"]["X:FOUND"] = serde_json::json!({"1D":bars(99)});
    let last = run_program(program, &decode(&wire), &opts);
    let rendered = serde_json::to_value(&last).unwrap();
    assert!(last.runtime_errors.is_empty());
    assert_eq!(
        rendered["requestedFeeds"][1],
        serde_json::json!({"symbol":"X:FOUND","timeframe":"1D","supplied":true})
    );
    assert_eq!(
        rendered["plots"][0]["values"],
        serde_json::json!([31.0, 47.0])
    );
    assert_eq!(
        rendered["plots"][1]["values"],
        serde_json::json!([99.0, 99.0])
    );
    let fixed = compile_and_run(
        "//@version=6\nindicator('Static')\nplot(close)\n",
        &decode(&wire),
        CompileOptions::default(),
        &opts,
    );
    assert!(serde_json::to_value(fixed)
        .unwrap()
        .get("requestedFeeds")
        .is_none());
}
