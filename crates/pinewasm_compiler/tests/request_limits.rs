//! A provable lower bound on distinct requests, independent of account tier.
use pinewasm_compiler::{compile, CompileOptions};
use std::fmt::Write;

const START: &str = "//@version=6\nindicator(\"Requests\")\n";

fn terms(count: usize, call: impl Fn(usize) -> String) -> (String, String) {
    let mut declarations = START.to_owned();
    let mut names = Vec::new();
    for i in 0..count {
        writeln!(declarations, "r{i} = {}", call(i)).unwrap();
        names.push(format!("r{i}"));
    }
    (declarations, names.join(" + "))
}

fn price(i: usize) -> String {
    format!(r#"request.security("X:T{i}", "60", close)"#)
}

fn check(source: &str, over: bool) {
    let result = compile(source, CompileOptions::default());
    assert_eq!(result.success, !over, "{:?}", result.diagnostics);
    if over {
        assert!(result.program.is_none());
        assert!(
            result
                .diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some("E0242") && d.message.contains("64 unique")),
            "{:?}",
            result.diagnostics
        );
    }
}

#[test]
fn distinct_plotted_security_requests_respect_the_highest_tier() {
    for n in [40, 41, 64, 65] {
        let (decls, sum) = terms(n, price);
        check(&format!("{decls}plot({sum})\n"), n > 64);
    }
    let inline = (0..65).map(price).collect::<Vec<_>>().join(" + ");
    check(&format!("{START}plot({inline})\n"), true);
    check(&format!("{START}plot(math.abs(nz({inline})))\n"), true);
}

#[test]
fn equivalent_security_calls_do_not_consume_extra_requests() {
    let (decls, sum) = terms(65, |_| price(0));
    check(&format!("{decls}plot({sum})\n"), false);
    let (decls, sum) = terms(64, price);
    for duplicate in [
        r#"request.security("X:T0", "60", close)"#,
        r#"request.security(symbol="x:t0", expression=close, timeframe="60", gaps=barmerge.gaps_off)"#,
    ] {
        check(&format!("{decls}plot({sum} + {duplicate})\n"), false);
    }
    let (decls, sum) = terms(64, |i| format!(r#"request.security("X:T{i}", "D", close)"#));
    check(
        &format!("{decls}plot({sum} + request.security(\"X:T0\", \"1D\", close))\n"),
        false,
    );
}

#[test]
fn distinct_security_timeframes_and_expressions_count() {
    for symbol in [r#""X:T""#, "syminfo.tickerid"] {
        let (decls, sum) = terms(64, |i| {
            format!(r#"request.security({symbol}, "{}", close)"#, i + 1)
        });
        for (tf, src) in [("65", "close"), ("1", "open")] {
            check(
                &format!("{decls}plot({sum} + request.security({symbol}, \"{tf}\", {src}))\n"),
                true,
            );
        }
    }
}

#[test]
fn changing_symbols_preserve_the_lower_bound_from_known_timeframes() {
    for n in [64, 65] {
        let (decls, sum) = terms(n, |i| {
            format!(r#"request.security(sym, "{}", close)"#, i + 1)
        });
        let body = decls.strip_prefix(START).unwrap();
        check(
            &format!("{START}sym = bar_index == 0 ? 'X:A' : 'X:B'\n{body}plot({sum})\n"),
            n > 64,
        );
    }
}

#[test]
fn an_unused_or_uncertain_request_does_not_prove_overflow() {
    let (decls, sum) = terms(64, price);
    let last = price(64);
    for body in [
        format!("unused = {last}\nplot({sum})"),
        format!("runtime.error(\"stop\")\nplot({sum} + {last})"),
        format!("plot({sum} + request.security(syminfo.tickerid, \"60\", close))"),
        format!("plot({sum} + request.security(\"T0\", \"60\", close))"),
        format!("x = {last}\nx := r0\nplot({sum} + x)"),
        format!("x = {last}\nif close > open\n    x := r0\nplot({sum} + x)"),
        format!("plot({sum} + (close > open ? {last} : r0))"),
        format!(
            "sym = input.symbol(\"X:T64\")\nplot({sum} + request.security(sym, \"60\", close))"
        ),
        format!(
            "tf = input.timeframe(\"90\")\nplot({sum} + request.security(\"X:T0\", tf, close))"
        ),
    ] {
        check(&format!("{decls}{body}\n"), false);
    }
    let (decls, _) = terms(65, price);
    check(&format!("{decls}plot(close)\n"), false);
}

#[test]
fn tuple_outputs_are_not_separate_security_calls() {
    let (decls, sum) = terms(63, price);
    check(&format!("{decls}[a,b] = request.security(\"X:TT\", \"60\", [open, close])\nplot({sum} + a + b)\n"), false);
}

#[test]
fn an_imported_request_counts_even_when_main_already_uses_it() {
    let library = format!("//@version=6\nlibrary(\"L\")\nexport f() => {}\n", price(0));
    for (n, used) in [(63, true), (64, true), (64, false)] {
        let sum = (0..n).map(price).collect::<Vec<_>>().join(" + ");
        let extra = if used { "lib.f() + lib.f()" } else { "0" };
        let src = format!("{START}import me/L/1 as lib\nunused = lib.f()\nplot({sum} + {extra})\n");
        let out = pinewasm_compiler::compile_with_libraries(
            &src,
            &[("me/L/1".into(), library.clone())],
            CompileOptions::default(),
        );
        assert_eq!(out.success, n == 63 || !used, "{:?}", out.diagnostics);
        if n == 64 && used {
            assert!(out
                .diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some("E0242")));
        }
    }
}

#[test]
fn fixed_external_families_contribute_to_one_limit() {
    for extra in [
        r#"request.dividends("X:T0")"#,
        r#"request.earnings("X:T0")"#,
        r#"request.splits("X:T0",splits.numerator)"#,
        r#"request.financial("X:T0","EPS","FQ")"#,
        r#"request.economic("US","GDP")"#,
        r#"request.currency_rate("USD","EUR")"#,
        r#"request.seed("seed_data","X:T0",close)"#,
        r#"array.sum(request.security_lower_tf("","1",close))"#,
    ] {
        for n in [63, 64] {
            let (decls, sum) = terms(n, price);
            check(
                &format!("{decls}plot({sum} + {extra} + {extra})\n"),
                n == 64,
            );
        }
    }
}

#[test]
fn unused_expansions_cannot_overwrite_a_live_helpers_identity() {
    let (decls, sum) = terms(64, price);
    for body in ["v=f('60')\nunused=f('90')", "unused=f('90')\nv=f('60')"] {
        check(&format!("{decls}f(string tf) => request.security('X:T0',tf,close)\n{body}\nplot({sum} + v)\n"),false);
    }
}

#[test]
fn plotted_price_tuples_add_one_request_even_at_a_scalar_context() {
    for n in [63, 64] {
        let (decls, sum) = terms(n, price);
        let pair = "[a,b] = request.security('X:T0', '60', [open,close])";
        check(&format!("{decls}{pair}\nplot({sum} + a + b)\n"), n == 64);
    }
}

#[test]
fn chart_price_tuples_and_table_feeds_share_the_request_limit() {
    let (decls, sum) = terms(63, price);
    let triple = "[a,b,c] = request.security(syminfo.tickerid, '60', [open,low,high])";
    check(
        &format!("{decls}{triple}\nplot({sum} + a + b + c)\n"),
        false,
    );
    check(
        &format!("{decls}{triple}\nplot({sum} + a + b + c + request.dividends('X:T0'))\n"),
        true,
    );
}

#[test]
fn price_tuples_reuse_equal_calls_and_distinguish_contexts_and_fields() {
    let (decls, sum) = terms(63, price);
    let pair = "[a,b] = request.security('X:PAIR', 'D', [open,close])";
    for (args, over) in [
        ("'X:PAIR', 'D', [open,close]", false),
        (
            "'x:pair', '1D', [open,close], gaps=barmerge.gaps_off",
            false,
        ),
        ("'PAIR', 'D', [open,close]", false),
        ("'X:OTHER', 'D', [open,close]", true),
        ("'X:PAIR', 'W', [open,close]", true),
        ("'X:PAIR', 'D', [high,close]", true),
    ] {
        check(
            &format!(
                "{decls}{pair}\n[c,d] = request.security({args})\nplot({sum} + a + b + c + d)\n"
            ),
            over,
        );
    }
}

#[test]
fn unobserved_price_tuple_fields_do_not_establish_distinctness() {
    let (decls, sum) = terms(64, price);
    let pair = "[a,b] = request.security('X:T0', '60', [open,close])";
    for use_site in [
        "plot(0)",
        "plot(b + b)",
        "a := r0\nplot(a + b)",
        "plot(b + (close > open ? a : r0))",
    ] {
        check(&format!("{decls}{pair}\nplot({sum})\n{use_site}\n"), false);
    }
}

#[test]
fn merge_modes_distinguish_chart_requests_but_do_not_override_a_selector_error() {
    let (decls, sum) = terms(63, price);
    let body = format!(
        "{decls}[a,b]=request.security(syminfo.tickerid,'D',[open,close])\n[c,d]=request.security(syminfo.tickerid,'D',[open,close],gaps=barmerge.gaps_on)\nplot({sum}+a+b+c+d)\n"
    );
    check(&body, true);
    let out = compile(
        &body.replace("syminfo.tickerid", "'X:PAIR'"),
        CompileOptions::default(),
    );
    assert!(!out.success);
    assert!(out
        .diagnostics
        .iter()
        .any(|d| d.message.contains("external host-backed symbol")));
    assert!(out
        .diagnostics
        .iter()
        .all(|d| !d.message.contains("64 unique")));
}

#[test]
fn a_computation_uses_one_call_and_lower_timeframe_fields_are_distinct() {
    for n in [63, 64] {
        let (decls, sum) = terms(n, price);
        for last in [
            "request.security('X:T0','60',high-low)",
            "request.security(syminfo.tickerid,'D',ta.ema(close,2))",
        ] {
            check(&format!("{decls}plot({sum}+{last}+{last})\n"), n == 64);
        }
    }
    let (decls, sum) = terms(63, price);
    for (source, over) in [("open", true), ("close", false)] {
        check(&format!("{decls}plot({sum}+array.sum(request.security_lower_tf('','1',close))+array.sum(request.security_lower_tf(syminfo.tickerid,'1',{source})))\n"),over);
    }
}

#[test]
fn distinct_compound_contexts_also_count() {
    for n in [64, 65] {
        let (decls, sum) = terms(n, |i| format!("request.security('X:T{i}','60',high-low)"));
        check(&format!("{decls}plot({sum})\n"), n > 64);
    }
}

#[test]
fn plotted_averages_and_extrema_keep_their_requested_sources() {
    for n in [64, 65] {
        let (decls, sum) = terms(n, price);
        for expression in [
            format!("ta.sma({sum},2)"),
            format!("ta.ema({sum},2)"),
            format!("math.max(close,{sum})"),
        ] {
            check(&format!("{decls}plot({expression})\n"), n > 64);
        }
    }
}

#[test]
fn a_currency_makes_another_call() {
    let (decls, sum) = terms(63, price);
    let eur = "request.dividends('X:T0',currency=currency.EUR)";
    for (other, over) in [
        (eur, false),
        ("request.dividends('X:T0',currency=currency.GBP)", true),
        ("request.dividends('X:T0')", true),
        ("request.dividends('X:T1',currency=currency.EUR)", true),
        // The chart's currency can be the other one.
        ("request.dividends('X:T0',currency=syminfo.currency)", false),
    ] {
        check(&format!("{decls}plot({sum}+{eur}+{other})\n"), over);
    }
}

#[test]
fn programs_count_one_call() {
    for n in [63, 64] {
        let (decls, sum) = terms(n, price);
        for last in [
            "array.sum(request.security_lower_tf('','1',close-open))",
            "array.sum(request.security_lower_tf('','1',bar_index+1))",
            "array.sum(request.security_lower_tf('','1',close,calc_bars_count=5))",
            "request.security(syminfo.tickerid,'D',close,calc_bars_count=5)",
        ] {
            check(&format!("{decls}plot({sum}+{last}+{last})\n"), n == 64);
        }
        for values in ["[close,open]", "[close-open,high-low]"] {
            check(
                &format!("{decls}[a,b]=request.security_lower_tf('','1',{values})\nplot({sum}+array.sum(a)+array.sum(b))\n"),
                n == 64,
            );
        }
    }
    // Two programs with the same expression are not shown to be different calls.
    let (decls, sum) = terms(63, price);
    check(
        &format!("{decls}f()=>array.sum(request.security_lower_tf('','1',close-open))\nplot({sum}+f()+f()+array.sum(request.security_lower_tf('','1',close-open)))\n"),
        false,
    );
}

#[test]
fn a_lower_timeframe_tuple_is_one_executed_call() {
    use pinewasm_compiler::{compile_and_run, MarketData, RunOptions};
    let data = MarketData {
        open: vec![1.0; 2],
        high: vec![1.0; 2],
        low: vec![1.0; 2],
        close: vec![1.0; 2],
        volume: vec![1.0; 2],
        ..MarketData::default()
    };
    // The changing symbols leave room for exactly one more call at 63.
    for (symbols, over) in [(61, false), (63, false), (64, true)] {
        let source = format!(
            "{START}float t = 0.\nfor i = 0 to {}\n    t += nz(request.security('X:T' + str.tostring(i), 'D', close))\n[o, h, l, c] = request.security_lower_tf(syminfo.tickerid, '5', [open, high, low, close])\nplot(t + array.size(o) + array.size(h) + array.size(l) + array.size(c))\n",
            symbols - 1
        );
        let result = compile_and_run(
            &source,
            &data,
            CompileOptions::default(),
            &RunOptions::default(),
        );
        assert!(
            result.diagnostics.iter().all(|d| !d.is_error()),
            "{:?}",
            result.diagnostics
        );
        assert_eq!(
            !result.runtime_errors.is_empty(),
            over,
            "{symbols}: {:?}",
            result.runtime_errors
        );
    }
    // Thirteen fixed calls with five fields each are 13 calls, not 65.
    let mut source = START.to_owned();
    let mut sum = String::from("0");
    for i in 1..=13 {
        writeln!(source, "[a{i}, b{i}, c{i}, d{i}, e{i}] = request.security_lower_tf(syminfo.tickerid, '{i}', [open, high, low, close, volume])").unwrap();
        write!(sum, " + array.size(a{i}) + array.size(b{i}) + array.size(c{i}) + array.size(d{i}) + array.size(e{i})").unwrap();
    }
    writeln!(
        source,
        "x = request.security('X:' + str.tostring(bar_index), 'D', close)\nplot({sum} + nz(x))"
    )
    .unwrap();
    let result = compile_and_run(
        &source,
        &data,
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        result.runtime_errors.is_empty(),
        "{:?}",
        result.runtime_errors
    );
}
