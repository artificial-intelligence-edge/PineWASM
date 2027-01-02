//! Runtime request counting shares one limit across price and table reads.
use pinewasm_compiler::{
    compile, run_program, CompileOptions, InputValue, MarketData, PreparedProgram, Program,
    RunOptions, RuntimeErrorKind,
};

fn program(body: &str) -> Program {
    let script = format!("//@version=6\nindicator('Quota')\n{body}\n");
    let out = compile(&script, CompileOptions::default());
    assert!(out.success, "{:?}", out.diagnostics);
    Program::from_json(&out.program.unwrap().to_json()).unwrap()
}

fn data(n: usize) -> MarketData {
    let prices = vec![1.; n];
    MarketData {
        open: prices.clone(),
        high: prices.clone(),
        low: prices.clone(),
        close: prices.clone(),
        volume: prices,
        time: (0..n)
            .map(|i| i64::try_from(i).unwrap() * 86_400_000)
            .collect(),
        timeframe: "1D".into(),
        ..Default::default()
    }
}

fn check(out: &pinewasm_compiler::RunResult, expected: Option<u32>) {
    if let Some(bar) = expected {
        assert_eq!(out.runtime_errors.len(), 1, "{:?}", out.runtime_errors);
        let error = &out.runtime_errors[0];
        assert_eq!(error.kind, RuntimeErrorKind::Unsupported);
        assert!(error.message.contains("64 unique"), "{error:?}");
        assert_eq!(error.bar_index, Some(bar));
        assert!(error.span.is_some());
    } else {
        assert!(out.runtime_errors.is_empty(), "{:?}", out.runtime_errors);
    }
}

#[test]
fn a_series_selector_stops_on_the_first_over_limit_bar() {
    let p = program("plot(request.security('X:T'+str.tostring(bar_index),'D',close))");
    for bars in [40, 41, 64, 65, 66] {
        let out = run_program(&p, &data(bars), &RunOptions::default());
        check(&out, (bars > 64).then_some(64));
        assert_eq!(out.requested_feeds.len(), bars.min(64));
    }
}

#[test]
fn distinct_prices_and_repeats_across_sites_in_one_loop() {
    for (last, source, denied) in [
        (63, "close", false),
        (64, "close", true),
        (31, "open", false),
        (32, "open", true),
    ] {
        let p = program(&format!(
            "float total=0.
for i=0 to {last}
    s='X:T'+str.tostring(i)
    total+=nz(request.security(s,'1D',close))
    total+=nz(request.security(s,'D',{source}))
plot(total)"
        ));
        check(
            &run_program(&p, &data(2), &RunOptions::default()),
            denied.then_some(0),
        );
    }
}

fn fixed(n: usize) -> String {
    (0..n)
        .map(|i| format!("request.security('X:T{i}','1D',close)"))
        .collect::<Vec<_>>()
        .join("+")
}

#[test]
fn fixed_and_dynamic_prices_share_identities_but_keep_exact_wire_keys() {
    for (symbol, field, denied) in [
        ("X:T0", "close", false),
        (" x:t0 ", "close", false),
        ("T0", "close", false),
        ("X:T64", "close", true),
        ("Y:T0", "close", true),
        ("X:T0", "open", true),
    ] {
        let p = program(&format!(
            "sym=bar_index==0?'X:T0':'{symbol}'
float v=na
if input.bool(true)
    v:=request.security(sym,'D',{field})
plot({}+v)",
            fixed(64)
        ));
        let out = run_program(&p, &data(2), &RunOptions::default());
        check(&out, denied.then_some(u32::from(field == "close")));
        if !denied {
            assert_eq!(out.requested_feeds.last().unwrap().symbol, symbol);
        }
    }
}

#[test]
fn an_unconditional_different_field_is_already_rejected_at_compile_time() {
    let src = format!(
        "//@version=6\nindicator('Quota')\ns=bar_index==0?'X:T0':'X:T1'\nplot({}+request.security(s,'D',open))",
        fixed(64)
    );
    let out = compile(&src, CompileOptions::default());
    assert!(!out.success);
    assert!(
        out.diagnostics.iter().any(|error| {
            error.code.as_deref() == Some("E0242") && error.message.contains("64 unique")
        }),
        "{:?}",
        out.diagnostics
    );
}

#[test]
fn tuple_elements_and_unexecuted_calls_are_not_extra_requests() {
    let p = program(&format!(
        "[a,b]=request.security('X:pair','1D',[open,close])
s=bar_index==0?'X:T0':'X:other'
float v=0.
if bar_index>1
    v:=request.security(s,'1D',close)
plot({}+a+b+v)",
        fixed(63)
    ));
    check(&run_program(&p, &data(2), &RunOptions::default()), None);
    check(&run_program(&p, &data(3), &RunOptions::default()), Some(2));
}

#[test]
fn quota_aliasing_does_not_grant_access_to_a_fresh_live_pair() {
    use pinewasm_compiler::{RealtimeSim, Tick};
    let p = program("plot(request.security(barstate.isrealtime?'x:a':'X:A','1D',close))");
    let mut market = data(2);
    market
        .request_data
        .insert("security/x:a/1D/close".into(), vec![5.; 2]);
    let opts = RunOptions {
        realtime: Some(RealtimeSim {
            ticks: vec![Tick {
                standard_ohlc: None,
                bar_index: 1,
                open: 2.,
                high: 2.,
                low: 2.,
                close: 2.,
                volume: 1.,
                time: 86_400_000,
                trading_day: None,
                time_now: None,
                is_bar_close: true,
            }],
        }),
        ..RunOptions::default()
    };
    let out = run_program(&p, &market, &opts);
    assert_eq!(out.runtime_errors.len(), 1, "{:?}", out.runtime_errors);
    assert!(out.runtime_errors[0].message.contains("on a realtime bar"));
    assert_eq!(out.requested_feeds.len(), 1);
}

#[test]
fn an_unsupplied_series_still_counts_but_case_and_period_aliases_do_not() {
    for (symbol, tf, denied) in [
        ("x:t0", "D", false),
        ("X:T0", "1440", false),
        ("X:T0", "2D", true),
        ("X:T0", "1M", true),
    ] {
        let script = format!(
            "float total=0.
for i=0 to 64
    s=i==64?'{symbol}':'X:T'+str.tostring(i)
    tf=i==64?'{tf}':'1D'
    total+=nz(request.security(s,tf,close))
plot(total)"
        );
        let p = program(&script);
        let out = run_program(&p, &data(1), &RunOptions::default());
        check(&out, denied.then_some(0));
        assert!(out.requested_feeds.iter().all(|feed| !feed.supplied));
    }
}

fn dividends(n: usize) -> String {
    (0..n)
        .map(|i| format!("request.dividends('X:T{i}')"))
        .collect::<Vec<_>>()
        .join("+")
}

#[test]
fn fixed_prices_and_table_reads_share_one_limit_on_the_first_executed_bar() {
    for first in [fixed(64), dividends(64)] {
        for extra in [
            "request.dividends('X:T64')",
            "request.earnings('X:T64')",
            "request.splits('X:T64',splits.numerator)",
            "request.financial('X:T64','EPS','FQ')",
            "request.economic('US','GDP')",
            "request.currency_rate('USD','EUR')",
            "request.seed('project','X:T64',close)",
        ] {
            let p = program(&format!(
                "float v=na\nif bar_index==1\n    v:={extra}\nplot({first}+v)"
            ));
            check(&run_program(&p, &data(1), &RunOptions::default()), None);
            check(&run_program(&p, &data(2), &RunOptions::default()), Some(1));
        }
        for expr in [
            "request.dividends('X:T64')",
            "request.security('X:T64','1D',close)",
        ] {
            for body in [
                format!("plot({first}+(bar_index>0?{expr}:0.))"),
                format!("plot({first})\nplot(bar_index>0?{expr}:0.)"),
                format!("plot({first}+(bar_index==0?0.:{expr}))"),
            ] {
                let p = program(&body);
                check(&run_program(&p, &data(2), &RunOptions::default()), Some(1));
            }
        }
    }
}

#[test]
fn a_discarded_or_overwritten_fixed_result_does_not_prove_overflow() {
    for first in [fixed(64), dividends(64)] {
        let last = "request.dividends('X:T64')";
        for body in [
            format!("unused={last}\nplot({first})"),
            format!("unused=request.security('X:T64','D',close)\nplot({first})"),
            format!("v=request.security('X:T64','D',close)\nv:=0.\nplot({first}+v)"),
            format!("unused=nz({last})+1\nplot({first})"),
            format!("v={last}\nv:=0.\nplot({first}+v)"),
            format!("v={last}\nif close>0\n    v:=0.\nplot({first}+v)"),
            format!("v={last}\nplot(bar_index>9?v:0.)\nplot({first})"),
            format!("unused={last}\nplot({first}+(bar_index>9?{last}:0.))"),
            format!("plot({first})\nplot(bar_index>0?request.dividends('X:T/64'):0.)"),
        ] {
            let p = program(&body);
            check(&run_program(&p, &data(2), &RunOptions::default()), None);
        }
    }
}

#[test]
fn ticker_aliases_share_the_quota_without_sharing_host_values() {
    let first = dividends(64);
    for (name, over) in [
        ("X:T0", false),
        (" x:t0 ", false),
        ("T0", false),
        ("Y:T0", true),
        ("T64", true),
    ] {
        let p = program(&format!(
            "plot({first})\nplot(bar_index>0?request.dividends('{name}'):0.)"
        ));
        let mut market = data(2);
        market
            .request_data
            .insert(format!("dividends/{name}/dividends.gross"), vec![3., 4.]);
        let out = run_program(&p, &market, &RunOptions::default());
        check(&out, over.then_some(1));
        if !over {
            assert_eq!(out.plots[1].values[1], pinewasm_compiler::Value::Float(4.));
        }
    }
    for (extra, over) in [
        ("request.dividends(syminfo.tickerid)", false),
        ("request.dividends('X:T0', dividends.net)", true),
    ] {
        let p = program(&format!("plot({first})\nplot(bar_index>0?{extra}:0.)"));
        check(
            &run_program(&p, &data(2), &RunOptions::default()),
            over.then_some(1),
        );
    }
}

#[test]
fn cached_symbol_requests_follow_the_resolved_input_on_each_run() {
    let fixed = fixed(64);
    let body = format!("s=input.symbol('X:T0')\nplot({fixed}+request.security(s,'D',close))");
    let cached = PreparedProgram::new(program(&body)).unwrap();
    let mut opts = RunOptions::default();
    for (symbol, over) in [("X:T0", false), ("X:T64", true), ("X:T0", false)] {
        opts.inputs.insert(0, InputValue::String(symbol.into()));
        check(
            &cached.run_profiled(&data(2), &opts, None),
            over.then_some(0),
        );
    }
}

#[test]
fn discarded_dynamic_results_do_not_consume_calls_or_hide_host_discovery() {
    for body in ["u = q", "u = nz(q) + 1", "u = q\nu := 0."] {
        let request = "request.security('X:T'+str.tostring(bar_index),'D',close)";
        let p = program(&format!("{}\nplot(close)", body.replace('q', request)));
        let out = run_program(&p, &data(80), &RunOptions::default());
        check(&out, None);
        assert_eq!(out.requested_feeds.len(), 80);
        assert_eq!(out.requested_feeds[79].symbol, "X:T79");
    }
}

#[test]
fn the_fixed_site_check_charges_work_and_memory_once_at_the_first_read() {
    for n in [63, 64] {
        let p = program(&format!(
            "plot({})\nplot(request.dividends('X:T0'))",
            dividends(n)
        ));
        let len = p.main().code.len();
        let options = RunOptions {
            profile: true,
            ..RunOptions::default()
        };
        let output = run_program(&p, &data(3), &options);
        check(&output, None);
        let profile = output.profile.unwrap();
        let expected = if n == 64 {
            u32::try_from(len).unwrap()
        } else {
            0
        };
        assert_eq!(profile.units[0], profile.count[0] + f64::from(expected));
        if n == 64 {
            let run = |limit| {
                let options = RunOptions {
                    max_vm_bytes_per_run: limit,
                    ..RunOptions::default()
                };
                run_program(&p, &data(1), &options)
            };
            // Find the platform-specific cost of reaching the first
            // instruction. Reserve one byte less than the per-site flags alone.
            let (mut low, mut high) = (0, RunOptions::default().max_vm_bytes_per_run);
            while high - low > 1 {
                let mid = low + (high - low) / 2;
                if run(mid)
                    .runtime_errors
                    .first()
                    .is_some_and(|e| e.instruction_offset.is_none())
                {
                    low = mid;
                } else {
                    high = mid;
                }
            }
            let out = run(high + len - 1);
            let error = &out.runtime_errors[0];
            assert_eq!(error.kind, RuntimeErrorKind::VmMemoryLimitExceeded);
            assert_eq!(error.instruction_offset, Some(0), "{error:?}");
        }
    }
}

#[test]
fn discarded_request_analysis_charges_once_when_the_first_lazy_read_executes() {
    use pinewasm_csil::CsilInstr;
    let request = "request.security(bar_index>1?'X:T1':'X:T2','D',close)";
    {
        let p = program(&format!("unused=bar_index>0?{request}:0.\nplot(close)"));
        let code = &p.main().code;
        let first = code
            .iter()
            .position(|i| matches!(i, CsilInstr::ReadDynamicSecurity { .. }))
            .unwrap();
        let options = RunOptions {
            profile: true,
            ..RunOptions::default()
        };
        let out = run_program(&p, &data(3), &options);
        check(&out, None);
        let profile = out.profile.unwrap();
        assert_eq!(profile.count[first], 2.);
        // Each read dispatches once and consumes five selector bytes.
        // The first read pays for two passes and two branch snapshots.
        assert_eq!(
            profile.units[first],
            12. + 2. + 2. * f64::from(u32::try_from(code.len()).unwrap())
        );
        let options = RunOptions {
            max_instructions_per_bar: u64::try_from(code.len()).unwrap(),
            ..RunOptions::default()
        };
        let out = run_program(&p, &data(3), &options);
        let error = &out.runtime_errors[0];
        assert_eq!(error.kind, RuntimeErrorKind::InstructionLimitExceeded);
        assert_eq!(error.bar_index, Some(1));
        assert_eq!(
            error.instruction_offset,
            Some(u32::try_from(first).unwrap())
        );
    }
}

#[test]
fn unused_dynamic_result_after_many_other_variables_is_still_discarded() {
    let prelude = (0..140)
        .map(|i| format!("var float a{i} = close\n"))
        .collect::<String>();
    let p = program(&format!(
        "{prelude}unused = request.security('X:T'+str.tostring(bar_index),'D',close)\nplot(a139)"
    ));
    check(&run_program(&p, &data(66), &RunOptions::default()), None);
}

#[test]
fn a_request_reached_from_a_late_chart_slot_still_counts() {
    let prelude = (0..140)
        .map(|i| format!("var float a{i} = close\n"))
        .collect::<String>();
    let p = program(&format!("{prelude}float v=na\nif bar_index>0\n    v:=request.security('X:T64','1D',close)\nplot({}+v)", fixed(64)));
    check(&run_program(&p, &data(2), &RunOptions::default()), Some(1));
}

#[test]
fn conditional_intrabar_and_compound_calls_share_the_limit() {
    for extra in [
        "array.sum(request.security_lower_tf('','5',close))",
        "array.sum(request.security_lower_tf('','5',close-open))",
        "array.sum(request.security_lower_tf('','5',bar_index+1))",
        "array.sum(request.security_lower_tf('','5',close,calc_bars_count=1))",
        "request.security(syminfo.tickerid,'D',close,calc_bars_count=1)",
        "request.dividends('X:T0',currency=currency.EUR)",
        "request.security('X:T','D',high-low)",
        "request.security(syminfo.tickerid,'D',ta.ema(close,2))",
    ] {
        for n in [63, 64] {
            let p = program(&format!(
                "plot({}+(bar_index>0?{extra}+{extra}:0.))",
                dividends(n)
            ));
            check(&run_program(&p, &data(1), &RunOptions::default()), None);
            check(
                &run_program(&p, &data(3), &RunOptions::default()),
                (n == 64).then_some(1),
            );
        }
    }
}

#[test]
fn dead_copies_do_not_make_a_changing_price_live() {
    for suffix in ["y=x", "y=x+1.0", "y=math.abs(x)", "y=x\nz=y"] {
        let p = program(&format!(
            "x=request.security('X:T'+str.tostring(bar_index),'D',close)\n{suffix}\nplot(close)"
        ));
        let out = run_program(&p, &data(80), &RunOptions::default());
        check(&out, None);
        assert_eq!(out.requested_feeds.len(), 80);
    }
}

#[test]
fn discarding_a_merged_value_drops_both_selector_arms() {
    let call = "request.security('X:T'+str.tostring(bar_index),'D',close)";
    for expression in [
        format!("bar_index>0?{call}:0."),
        format!("bar_index<0?0.:{call}"),
        format!("bar_index%2==0?{call}:{call}"),
        format!("math.abs(bar_index%2==0?{call}:nz({call}))"),
    ] {
        let p = program(&format!("unused={expression}\nplot(close)"));
        let out = run_program(&p, &data(80), &RunOptions::default());
        check(&out, None);
        assert!(out.requested_feeds.len() >= 79);
    }
}

#[test]
fn one_live_use_of_a_merged_price_keeps_the_request() {
    let call = "request.security('X:T'+str.tostring(bar_index),'D',close)";
    for arms in [format!("{call}:nz({call})"), format!("nz({call}):{call}")] {
        let p = program(&format!(
            "x=math.abs(bar_index%2==0?{arms})\ndiscard=x+1.\nplot(x)"
        ));
        let out = run_program(&p, &data(80), &RunOptions::default());
        check(&out, Some(64));
        assert_eq!(out.requested_feeds.len(), 64);
    }
}

#[test]
fn a_plot_can_use_a_conditional_request_through_a_moving_average() {
    for expression in [
        "ta.sma(value,2)",
        "ta.ema(value,2)",
        "math.max(value,close)",
    ] {
        let p = program(&format!(
            "value=bar_index>0?request.dividends('X:EXTRA'):0.\nplot({}+{expression})",
            dividends(64)
        ));
        check(&run_program(&p, &data(3), &RunOptions::default()), Some(1));
    }
}

#[test]
fn data_named_in_the_run_counts_each_series_once() {
    for (bars, name) in [
        (64, "'X:T'+str.tostring(bar_index)"),
        (65, "'X:T'+str.tostring(bar_index)"),
        // Names of one symbol.
        (90, "'X:T'+str.tostring(bar_index%64)"),
        (
            90,
            "(bar_index%2==0?'X:T':'x:t')+str.tostring(bar_index%64)",
        ),
        (90, "(bar_index%2==0?'X:T':'T')+str.tostring(bar_index%64)"),
    ] {
        let p = program(&format!("plot(request.dividends({name}))"));
        let out = run_program(&p, &data(bars), &RunOptions::default());
        check(&out, (bars == 65).then_some(64));
    }
    // A fixed read of the same series adds nothing.
    for (name, over) in [("X:T0", false), ("X:T64", true)] {
        let p = program(&format!(
            "s=bar_index==0?'X:T1':'{name}'\nplot({}+request.dividends(s))",
            dividends(64)
        ));
        let out = run_program(&p, &data(2), &RunOptions::default());
        check(&out, over.then_some(1));
    }
    for body in ["u=q", "u=nz(q)+1", "u=q\nu:=0."] {
        let request = "request.dividends('X:T'+str.tostring(bar_index))";
        let p = program(&format!("{}\nplot(close)", body.replace('q', request)));
        check(&run_program(&p, &data(80), &RunOptions::default()), None);
    }
}

#[test]
fn a_currency_is_a_part_of_the_call() {
    let eur = "currency=currency.EUR";
    for (symbols, second, over) in [
        (32, "currency=currency.GBP", false),
        (33, "currency=currency.GBP", true),
        (33, eur, false),
        (32, "currency=currency.NONE", false),
        (33, "currency=currency.NONE", true),
    ] {
        let p = program(&format!(
            "float total=0.
for i=1 to {symbols}
    s='X:T'+str.tostring(i)
    total+=nz(request.dividends(s,{eur}))
    total+=nz(request.dividends(s,{second}))
plot(total)"
        ));
        let out = run_program(&p, &data(2), &RunOptions::default());
        check(&out, over.then_some(0));
    }
    // A currency that the run reads.
    for (code, over) in [("EUR", false), ("GBP", true)] {
        let p = program(&format!(
            "c=bar_index==0?'EUR':'{code}'
plot({}+request.dividends('X:T0',{eur}))
plot(request.dividends('X:T0',currency=c))",
            dividends(63)
        ));
        let out = run_program(&p, &data(2), &RunOptions::default());
        check(&out, over.then_some(1));
    }
}

#[test]
fn a_lower_timeframe_program_is_one_call_for_all_its_values() {
    let tuple = "[a,b]=request.security_lower_tf('','5',[close-open,high-low])";
    for (symbols, over) in [(63, false), (64, true)] {
        let p = program(&format!(
            "float total=0.
for i=1 to {symbols}
    total+=nz(request.security('X:T'+str.tostring(i),'D',close))
{tuple}
plot(total+array.size(a)+array.size(b))"
        ));
        let out = run_program(&p, &data(2), &RunOptions::default());
        check(&out, over.then_some(0));
    }
}

/// An arm that can stop the run lies behind the end of the script.
#[test]
fn an_arm_that_can_stop_the_run_is_no_loop() {
    let call = "request.security('X:T'+str.tostring(bar_index),'D',close)";
    let arm = "if bar_index<0\n        runtime.error('no')\n    ";
    for (body, expected) in [
        (format!("f()=>\n    {arm}{call}\nx=f()\nplot(x)"), Some(64)),
        (
            format!("f()=>\n    {arm}{call}\nx=f()\ny=x+1.\nplot(close)"),
            None,
        ),
        (
            format!("x={call}\nif bar_index<0\n    runtime.error('no')\nplot(x)"),
            Some(64),
        ),
        (
            format!("x={call}\ny=x+1.\nif bar_index<0\n    runtime.error('no')\nplot(close)"),
            None,
        ),
    ] {
        let p = program(&body);
        check(
            &run_program(&p, &data(70), &RunOptions::default()),
            expected,
        );
    }
    // The values before the check are used after it.
    let p = program(&format!(
        "x={}\nif bar_index<0\n    runtime.error('no')\nplot(x+(bar_index>0?request.dividends('X:T64'):0.))",
        dividends(64)
    ));
    check(&run_program(&p, &data(2), &RunOptions::default()), Some(1));
}

/// A run that starts again for more history asks for the same data again.
#[test]
fn a_run_that_starts_again_counts_its_requests_once() {
    for (symbols, over) in [(64, false), (65, true)] {
        let p = program(&format!(
            "float total=0.
for i=1 to {symbols}
    total+=nz(request.security('X:T'+str.tostring(i),'D',close))
x=close*2
plot(total+nz(x[bar_index]))"
        ));
        let out = run_program(&p, &data(1_200), &RunOptions::default());
        check(&out, over.then_some(0));
    }
}
