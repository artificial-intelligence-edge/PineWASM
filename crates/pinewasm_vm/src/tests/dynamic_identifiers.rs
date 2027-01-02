//! Scalar `request.*` calls whose identifiers are read each time the call runs.
use super::{compile, data_from_close, floats, run, security_error_codes, tick};
use crate::{
    IncrementalSession, MarketData, RealtimeSim, RunOptions, RunOutcome, RuntimeErrorKind,
};
use pinewasm_csil::{
    validate, CsilInstr, CsilProgram, DYNAMIC_REQUEST_ABI_VERSION, DYNAMIC_SECURITY_ABI_VERSION,
    TA_RUNTIME_LENGTH_ABI_VERSION, TA_RUNTIME_PARAMETER_ABI_VERSION,
};

const HEAD: &str = "//@version=6\nindicator('Identifiers')\n";
const BARS: usize = 6;
/// `A` on even bars and `B` on odd ones.
const TURNS: &str = "x = bar_index % 2 == 0 ? 'A' : 'B'\n";

fn script(body: &str) -> CsilProgram {
    compile(&format!("{HEAD}{body}\n"))
}

/// Six bars, and a series for each name: `base * 10 + bar`.
fn market(series: &[(&str, f64)]) -> MarketData {
    let mut data = data_from_close(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
    for (name, base) in series {
        let values = (0..BARS).map(|bar| base * 10.0 + bar as f64).collect();
        data.request_data.insert((*name).into(), values);
    }
    data
}

fn executed(body: &str, data: &MarketData) -> RunOutcome {
    let outcome = run(&script(body), data, &RunOptions::default());
    assert!(outcome.errors.is_empty(), "{body}: {:?}", outcome.errors);
    outcome
}

fn plotted(body: &str, data: &MarketData) -> Vec<Option<f64>> {
    floats(&executed(body, data).plots[0].values)
}

fn names(outcome: &RunOutcome) -> Vec<(&str, bool)> {
    let data = outcome.requested_data.iter();
    data.map(|data| (data.name.as_str(), data.supplied))
        .collect()
}

fn is_dynamic(program: &CsilProgram) -> bool {
    let mut code = program.functions.iter().flat_map(|f| &f.code);
    code.any(|instr| matches!(instr, CsilInstr::ReadDynamicRequest { .. }))
}

#[test]
fn each_function_looks_up_the_name_that_its_constants_give() {
    for (call, name) in [
        (
            "request.financial(ID, 'TOTAL_REVENUE', 'FQ')",
            "financial/ID/TOTAL_REVENUE/FQ",
        ),
        (
            "request.financial('ACME', ID, 'FQ')",
            "financial/ACME/ID/FQ",
        ),
        (
            "request.financial('ACME', 'TOTAL_REVENUE', ID)",
            "financial/ACME/TOTAL_REVENUE/ID",
        ),
        (
            "request.financial(period = ID, financial_id = 'F', symbol = 'S')",
            "financial/S/F/ID",
        ),
        ("request.dividends(ID)", "dividends/ID/dividends.gross"),
        (
            "request.dividends(ID, dividends.net)",
            "dividends/ID/dividends.net",
        ),
        ("request.dividends('ACME', field = ID)", "dividends/ACME/ID"),
        ("request.earnings(ID)", "earnings/ID/earnings.actual"),
        (
            "request.earnings(ID, earnings.estimate)",
            "earnings/ID/earnings.estimate",
        ),
        (
            "request.splits(ID, splits.numerator)",
            "splits/ID/splits.numerator",
        ),
        ("request.economic(ID, 'GDP')", "economic/ID/GDP"),
        ("request.economic('US', ID)", "economic/US/ID"),
        ("request.currency_rate(ID, 'USD')", "currency_rate/ID/USD"),
        ("request.currency_rate('USD', ID)", "currency_rate/USD/ID"),
        ("request.seed(ID, 'S', close)", "seed/ID/S"),
        ("request.seed('src', ID, close)", "seed/src/ID"),
    ] {
        let (a, b) = (name.replace("ID", "A"), name.replace("ID", "B"));
        let data = market(&[(&a, 1.0), (&b, 2.0)]);
        let constant = |id: &str| {
            let body = format!("plot({})", call.replace("ID", &format!("'{id}'")));
            assert!(!is_dynamic(&script(&body)), "{body}");
            plotted(&body, &data)
        };
        let (first, second) = (constant("A"), constant("B"));
        assert_eq!(first[2], Some(12.0), "{call}");
        let changing = executed(&format!("{TURNS}plot({})", call.replace("ID", "x")), &data);
        let expected: Vec<_> = (0..BARS)
            .map(|bar| {
                if bar % 2 == 0 {
                    first[bar]
                } else {
                    second[bar]
                }
            })
            .collect();
        assert_eq!(floats(&changing.plots[0].values), expected, "{call}");
        assert_eq!(names(&changing), [(&*a, true), (&*b, true)], "{call}");
    }
}

#[test]
fn a_missing_series_is_listed_once_and_can_then_be_supplied() {
    let body = format!(
        "{TURNS}plot(request.financial(x, 'F', 'FQ'))\nplot(request.financial(x, 'F', 'FQ'))"
    );
    let mut data = market(&[("financial/A/F/FQ", 1.0)]);
    let outcome = executed(&body, &data);
    assert_eq!(
        floats(&outcome.plots[0].values)[..3],
        [Some(10.0), None, Some(12.0)]
    );
    assert_eq!(
        serde_json::to_value(&outcome.requested_data).unwrap(),
        serde_json::json!([
            {"name": "financial/A/F/FQ", "supplied": true},
            {"name": "financial/B/F/FQ", "supplied": false}
        ])
    );
    assert!(outcome.requested_feeds.is_empty());
    data.request_data
        .insert("financial/B/F/FQ".into(), vec![7.0, f64::NAN]);
    let outcome = executed(&body, &data);
    // A sample that is not a number and a bar past the end of the series are `na`.
    assert_eq!(
        floats(&outcome.plots[0].values)[..4],
        [Some(10.0), None, Some(12.0), None]
    );
    assert!(outcome.requested_data.iter().all(|data| data.supplied));
}

#[test]
fn constant_calls_keep_their_program_and_list_nothing() {
    for body in [
        "plot(request.financial('A', 'F', 'FQ'))",
        "plot(request.financial(syminfo.tickerid, 'F', 'FQ'))",
        "s = syminfo.ticker\nplot(request.dividends(s))",
    ] {
        let program = script(body);
        assert_eq!(program.header.runtime_abi_version, 0, "{body}");
        let outcome = run(&program, &market(&[]), &RunOptions::default());
        assert!(outcome.requested_data.is_empty(), "{body}");
        let json = serde_json::to_value(&outcome).unwrap();
        assert!(json.get("requestedData").is_none(), "{body}");
    }
    // The name of a constant gives the same program as its text.
    for body in [
        "s = 'A'\nplot(request.financial(s, 'F', 'FQ'))",
        "f(s) => request.financial(s, 'F', 'FQ')\nplot(f('A'))",
        "s = 'A'\nv = 0.0\nfor i = 0 to 1\n    v := request.financial(s, 'F', 'FQ')\nplot(v)",
    ] {
        let program = script(body);
        assert!(!is_dynamic(&program), "{body}");
        let data = market(&[("financial/A/F/FQ", 1.0)]);
        assert_eq!(plotted(body, &data)[1], Some(11.0), "{body}");
    }
}

#[test]
fn an_input_or_a_property_of_the_chart_can_be_an_identifier() {
    let mut data = market(&[("financial/A/F/FQ", 1.0), ("financial/B/F/FQ", 2.0)]);
    let body = "s = input.symbol('A')\nplot(request.financial(s, 'F', 'FQ'))";
    assert_eq!(plotted(body, &data)[0], Some(10.0));
    let mut options = RunOptions::default();
    options
        .inputs
        .insert(0, pinewasm_hir::InputValue::String("B".into()));
    let outcome = run(&script(body), &data, &options);
    assert_eq!(floats(&outcome.plots[0].values)[0], Some(20.0));
    assert_eq!(names(&outcome), [("financial/B/F/FQ", true)]);

    // The chart's symbol has the name that `syminfo.tickerid` alone gives.
    data.syminfo.tickerid = "X:CHART".into();
    data.syminfo.ticker = "CHART".into();
    data.request_data
        .insert("financial/X:CHART/F/FQ".into(), vec![5.0; BARS]);
    let body = format!(
        "{TURNS}plot(request.financial(syminfo.tickerid, 'F', x == 'A' ? 'FQ' : 'FY'))\n\
         plot(request.financial(syminfo.tickerid, 'F', 'FQ'))"
    );
    let outcome = executed(&body, &data);
    assert_eq!(floats(&outcome.plots[0].values)[..2], [Some(5.0), None]);
    assert_eq!(floats(&outcome.plots[1].values)[0], Some(5.0));
    assert_eq!(
        names(&outcome),
        [
            ("financial/X:CHART/F/FQ", true),
            ("financial/X:CHART/F/FY", false)
        ]
    );
}

#[test]
fn loops_functions_and_branches_read_the_identifiers_of_each_call() {
    let data = market(&[
        ("financial/A/F/FQ", 1.0),
        ("financial/B/F/FQ", 2.0),
        ("financial/C/F/FQ", 3.0),
    ]);
    let sum = "for id in array.from('A', 'B', 'A', 'C')\n    total := total * 100 + request.financial(id, 'F', 'FQ')\n";
    assert_eq!(
        plotted(&format!("total = 0.0\n{sum}plot(total)"), &data)[1],
        Some(11_211_131.0)
    );
    // A variable that the loop changes after the call.
    let body = "s = 'A'\ntotal = 0.0\nfor i = 0 to 1\n    total := total * 100 + request.financial(s, 'F', 'FQ')\n    s := 'B'\nplot(total)";
    assert_eq!(plotted(body, &data)[0], Some(1020.0));
    // So has the end of a `for`, and an alias of the chart's symbol.
    let body = "s = 'C'\nn = 0\nfor i = 0 to int(request.financial(s, 'F', 'FQ') / 10)\n    s := 'A'\n    n += 1\nplot(n)";
    assert_eq!(plotted(body, &data)[0], Some(2.0));
    let body = "s = syminfo.tickerid\ntotal = 0.0\nfor i = 0 to 1\n    total := total * 100 + nz(request.financial(s, 'F', 'FQ'), 7)\n    s := 'B'\nplot(total)";
    assert_eq!(plotted(body, &data)[0], Some(720.0));
    let body = "i = 0\ntotal = 0.0\nwhile i < 2\n    total := total * 100 + request.financial(i == 0 ? 'C' : 'A', 'F', 'FQ')\n    i += 1\nplot(total)";
    assert_eq!(plotted(body, &data)[0], Some(3010.0));
    let body = format!(
        "{TURNS}f(string id) =>\n    [request.financial(id, 'F', 'FQ'), id]\n[v, n] = f(x)\nplot(v)"
    );
    assert_eq!(plotted(&body, &data)[..2], [Some(10.0), Some(21.0)]);

    // A call that does not run asks for nothing.
    let body = format!(
        "{TURNS}float v = na\nif bar_index == 3\n    v := request.financial(x, 'F', 'FQ')\nplot(v)\nplot(bar_index > 9 ? request.financial(x + 'C', 'F', 'FQ') : 0)"
    );
    let outcome = executed(&body, &data);
    assert_eq!(
        floats(&outcome.plots[0].values),
        [None, None, None, Some(23.0), None, None]
    );
    assert_eq!(names(&outcome), [("financial/B/F/FQ", true)]);
}

#[test]
fn a_persistent_identifier_has_the_value_of_the_bar() {
    let data = market(&[("financial/A/F/FQ", 1.0), ("financial/B/F/FQ", 2.0)]);
    let body =
        "var s = 'A'\nplot(request.financial(s, 'F', 'FQ'))\nif bar_index == 2\n    s := 'B'";
    assert_eq!(
        plotted(body, &data),
        [10.0, 11.0, 12.0, 23.0, 24.0, 25.0].map(Some)
    );
    let body = "var s = syminfo.tickerid\nplot(nz(request.financial(s, 'F', 'FQ')))\nif bar_index == 2\n    s := 'B'";
    assert_eq!(
        plotted(body, &data),
        [0.0, 0.0, 0.0, 23.0, 24.0, 25.0].map(Some)
    );
}

#[test]
fn the_history_of_a_result_is_the_one_of_earlier_calls() {
    let data = market(&[("financial/A/F/FQ", 1.0), ("financial/B/F/FQ", 2.0)]);
    for read in [
        "plot(request.financial(x, 'F', 'FQ')[1])",
        "v = request.financial(x, 'F', 'FQ')\nplot(v[1])",
    ] {
        assert_eq!(
            plotted(&format!("{TURNS}{read}"), &data)[..4],
            [None, Some(10.0), Some(21.0), Some(12.0)],
            "{read}"
        );
    }
}

#[test]
fn arguments_run_once_and_in_the_order_of_the_parameters() {
    let data = market(&[("financial/A/B/C", 1.0), ("financial/A/B/D", 2.0)]);
    let list = "a = array.from('A', 'B', 'C', 'D')\ntake() =>\n    v = array.shift(a)\n    v\n";
    for call in [
        "request.financial(array.shift(a), array.shift(a), array.shift(a))",
        "request.financial(take(), take(), take())",
        "request.financial(array.shift(a), take(), array.shift(a))",
        "request.financial(take(), array.shift(a), take())",
        "request.financial(period = array.shift(a), symbol = array.shift(a), financial_id = take())",
    ] {
        // Named arguments run in the order of the parameters too.
        let outcome = executed(&format!("{list}plot({call})\nplot(array.size(a))"), &data);
        assert_eq!(floats(&outcome.plots[0].values)[0], Some(10.0), "{call}");
        assert_eq!(floats(&outcome.plots[1].values)[0], Some(1.0), "{call}");
        assert_eq!(names(&outcome), [("financial/A/B/C", true)], "{call}");
    }
}

#[test]
fn an_empty_identifier_is_a_name_like_any_other() {
    let data = market(&[("financial//F/FQ", 1.0)]);
    assert_eq!(
        plotted("plot(request.financial('', 'F', 'FQ'))", &data)[1],
        Some(11.0)
    );
    let body = "plot(request.financial(bar_index < 9 ? '' : 'A', 'F', 'FQ'))";
    let outcome = executed(body, &data);
    assert_eq!(floats(&outcome.plots[0].values)[1], Some(11.0));
    assert_eq!(names(&outcome), [("financial//F/FQ", true)]);
}

#[test]
fn a_missing_identifier_stops_the_run_unless_invalid_requests_are_ignored() {
    let data = market(&[("financial/A/F/FQ", 1.0)]);
    let id = "x = bar_index == 2 ? na : 'A'\n";
    for flag in [", ignore_invalid_symbol = false", ""] {
        let body = format!("{id}plot(request.financial(x, 'F', 'FQ'{flag}))");
        let outcome = run(&script(&body), &data, &RunOptions::default());
        assert_eq!(outcome.errors[0].kind, RuntimeErrorKind::Unsupported);
        assert_eq!(outcome.errors[0].bar_index, Some(2));
        assert!(outcome.errors[0].message.contains("`symbol` is na"));
    }
    for (call, arg) in [
        ("financial(x, 'F', 'FQ'", "ignore_invalid_symbol"),
        ("economic('US', x", "ignore_invalid_symbol"),
        ("dividends(x", "ignore_invalid_symbol"),
        ("splits(x, splits.numerator", "ignore_invalid_symbol"),
        ("earnings(x", "ignore_invalid_symbol"),
        ("seed('s', x, close", "ignore_invalid_symbol"),
        ("currency_rate(x, 'USD'", "ignore_invalid_currency"),
    ] {
        // `ignore_invalid_symbol` is an input bool or weaker.
        let other = if arg == "ignore_invalid_currency" {
            "bar_index == 2"
        } else {
            "input.bool(true)"
        };
        for flag in ["true", other] {
            let body = format!("{id}plot(request.{call}, {arg} = {flag}))");
            let outcome = executed(&body, &data);
            assert_eq!(floats(&outcome.plots[0].values)[2], None, "{body}");
            assert_eq!(outcome.requested_data.len(), 1, "{body}");
        }
    }
    let codes = security_error_codes(&format!("{HEAD}plot(request.financial(na, 'F', 'FQ'))\n"));
    assert_eq!(codes, ["E0242"]);
}

#[test]
fn equal_currencies_need_no_data() {
    let data = market(&[("currency_rate/EUR/USD", 1.0)]);
    let body = "x = bar_index % 2 == 0 ? 'EUR' : 'USD'\nplot(request.currency_rate(x, 'USD'))";
    let outcome = executed(body, &data);
    assert_eq!(
        floats(&outcome.plots[0].values)[..2],
        [Some(10.0), Some(1.0)]
    );
    assert_eq!(names(&outcome), [("currency_rate/EUR/USD", true)]);
}

#[test]
fn a_live_bar_reads_only_what_history_asked_for() {
    let data = market(&[("financial/A/F/FQ", 1.0), ("financial/B/F/FQ", 2.0)]);
    let ticks = vec![tick(5, 9.0, false), tick(5, 9.5, true)];
    let options = RunOptions {
        realtime: Some(RealtimeSim {
            ticks: ticks.clone(),
        }),
        ..RunOptions::default()
    };
    for (id, expected) in [
        ("barstate.isrealtime ? 'A' : x", Some(15.0)),
        ("barstate.isrealtime ? 'B' : 'A'", None),
    ] {
        let program = script(&format!("{TURNS}plot(request.financial({id}, 'F', 'FQ'))"));
        let once = run(&program, &data, &options);
        let mut session = IncrementalSession::new(&program, &data, &options).unwrap();
        let live = session.advance(&ticks);
        assert_eq!(once.errors, live.errors);
        assert_eq!(once.requested_data, live.requested_data);
        if expected.is_some() {
            assert!(once.errors.is_empty(), "{:?}", once.errors);
            assert_eq!(floats(&once.plots[0].values)[5], expected);
            assert_eq!(floats(&live.plots[0].values)[5], expected);
        } else {
            assert_eq!(once.errors[0].kind, RuntimeErrorKind::Unsupported);
            assert!(once.errors[0].message.contains("realtime"));
            assert!(once.errors[0].message.contains("`financial/B/F/FQ`"));
            assert_eq!(names(&once), [("financial/A/F/FQ", true)]);
        }
    }
    // Another call can have asked for the same series.
    let body = format!(
        "{TURNS}plot(request.financial(x, 'F', 'FQ'))\nplot(request.financial(barstate.isrealtime ? 'B' : 'A', 'F', 'FQ'))"
    );
    let outcome = run(&script(&body), &data, &options);
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(floats(&outcome.plots[1].values)[5], Some(25.0));
}

#[test]
fn a_live_bar_reads_what_a_fixed_call_read_in_history() {
    let mut data = market(&[("financial/A/F/FQ", 1.0), ("financial/C/F/FQ", 3.0)]);
    data.syminfo.tickerid = "X:CHART".into();
    data.request_data
        .insert("financial/X:CHART/F/FQ".into(), vec![5.0; BARS]);
    let ticks = vec![tick(5, 9.0, false), tick(5, 9.5, true)];
    let options = RunOptions {
        realtime: Some(RealtimeSim {
            ticks: ticks.clone(),
        }),
        ..RunOptions::default()
    };
    let read = |fixed: &str, id: &str| {
        let program = script(&format!(
            "{fixed}\nplot(request.financial(barstate.isrealtime ? {id} : 'A', 'F', 'FQ'))"
        ));
        let once = run(&program, &data, &options);
        let mut session = IncrementalSession::new(&program, &data, &options).unwrap();
        let live = session.advance(&ticks);
        assert_eq!(once.errors, live.errors);
        assert_eq!(once.requested_data, live.requested_data);
        // A fixed call adds nothing to the list.
        assert_eq!(names(&once), [("financial/A/F/FQ", true)]);
        once
    };
    for (id, expected) in [("'C'", 35.0), ("syminfo.tickerid", 5.0)] {
        let outcome = read(&format!("plot(request.financial({id}, 'F', 'FQ'))"), id);
        assert!(outcome.errors.is_empty(), "{id}: {:?}", outcome.errors);
        assert_eq!(floats(&outcome.plots[1].values)[5], Some(expected), "{id}");
    }
    // A call in a branch that ran in history counts, and one that did not does not.
    for (condition, allowed) in [
        ("bar_index == 2", true),
        ("bar_index > 9", false),
        ("barstate.isrealtime", false),
    ] {
        let fixed =
            format!("v = 0.0\nif {condition}\n    v := request.financial('C', 'F', 'FQ')\nplot(v)");
        let outcome = read(&fixed, "'C'");
        assert_eq!(outcome.errors.is_empty(), allowed, "{condition}");
        if !allowed {
            assert!(outcome.errors[0].message.contains("`financial/C/F/FQ`"));
        }
    }
    // A long name is shortened in the message, by characters.
    let long = "é".repeat(300);
    let outcome = read("plot(close)", &format!("'{long}'"));
    let shown = format!("`financial/{}...`", "é".repeat(110));
    assert!(
        outcome.errors[0].message.contains(&shown),
        "{:?}",
        outcome.errors
    );
}

#[test]
fn a_program_with_fixed_calls_alone_lists_nothing_on_live_bars() {
    let data = market(&[("financial/C/F/FQ", 3.0)]);
    let options = RunOptions {
        realtime: Some(RealtimeSim {
            ticks: vec![tick(5, 9.0, true)],
        }),
        ..RunOptions::default()
    };
    let program = script("plot(barstate.isrealtime ? request.financial('C', 'F', 'FQ') : 0)");
    assert_eq!(program.header.runtime_abi_version, 0);
    let outcome = run(&program, &data, &options);
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(floats(&outcome.plots[0].values)[5], Some(35.0));
    assert!(outcome.requested_data.is_empty());
}

#[test]
fn the_number_and_the_length_of_names_are_limited() {
    let data = market(&[]);
    let body = "for i = 0 to 4095\n    request.economic(str.tostring(i), 'GDP')\nplot(LAST)";
    let at = |last: &str| {
        run(
            &script(&body.replace("LAST", last)),
            &data,
            &RunOptions::default(),
        )
    };
    let outcome = at("request.economic(str.tostring(bar_index), 'GDP')");
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(outcome.requested_data.len(), 4096);
    let outcome = at("request.economic('x' + str.tostring(bar_index), 'GDP')");
    assert!(outcome.errors[0].message.contains("4096 distinct"));

    // A string has at most 40,960 characters, so most of these take two bytes each.
    let long = |bytes: usize| {
        let body = format!(
            "s = str.repeat('é', 32000) + str.repeat('x', bar_index + {})\nplot(request.economic(s, 'GDP'))",
            bytes - 64_000
        );
        let options = RunOptions::default();
        run(&script(&body), &market(&[]), &options)
    };
    let room = pinewasm_hir::MAX_REQUEST_KEY_BYTES - "economic//GDP".len();
    let outcome = long(room);
    assert_eq!(outcome.errors[0].bar_index, Some(1), "{:?}", outcome.errors);
    assert!(outcome.errors[0].message.contains("65536 bytes"));

    // Each new name is charged to the memory of the run.
    let program = script("plot(request.economic(str.tostring(bar_index), 'GDP'))");
    let with = |max_vm_bytes_per_run| {
        let options = RunOptions {
            max_vm_bytes_per_run,
            ..RunOptions::default()
        };
        run(&program, &data, &options).errors
    };
    let (mut short, mut enough) = (0, 1 << 28);
    while enough - short > 1 {
        let middle = usize::midpoint(short, enough);
        if with(middle).is_empty() {
            enough = middle;
        } else {
            short = middle;
        }
    }
    let error = with(short).remove(0);
    assert_eq!(error.kind, RuntimeErrorKind::VmMemoryLimitExceeded);
    assert_eq!(error.bar_index, Some(BARS as u32 - 1));
}

/// The operand of an `and`, an `or`, a ternary or a `switch` that hoists statements stays
/// in a slot of its own. That slot has a new value on each pass too.
#[test]
fn a_loop_changes_an_identifier_behind_a_stored_operand() {
    let data = market(&[("financial/AAA/R/FQ", 0.1), ("financial/BBB/R/FQ", 1.0)]);
    let f = "f(b) =>\n    label.new(bar_index, 0)\n    b\n";
    for id in [
        "c or f(false) ? 'AAA' : 'BBB'",
        "not c and f(true) ? 'BBB' : 'AAA'",
        "c ? (f(true) ? 'AAA' : 'AAA') : 'BBB'",
        "switch c\n        true => 'AAA'\n        => f(true) ? 'BBB' : 'BBB'",
    ] {
        let body = format!(
            "{f}c = false\nfloat t = 0\nfor i = 0 to 1\n    s = {id}\n    t += request.financial(s, 'R', 'FQ')\n    c := true\nplot(t)"
        );
        assert_eq!(plotted(&body, &data)[0], Some(11.0), "{id}");
    }
    // Written in the call itself.
    let body = format!(
        "{f}c = false\nfloat t = 0\nfor i = 0 to 1\n    t += request.financial(c or f(false) ? 'AAA' : 'BBB', 'R', 'FQ')\n    c := true\nplot(t)"
    );
    assert_eq!(plotted(&body, &data)[0], Some(11.0));
}

#[test]
fn without_dynamic_requests_an_identifier_cannot_change() {
    let head = "//@version=6\nindicator('S', dynamic_requests = false)\n";
    for body in [
        format!("{TURNS}plot(request.financial(x, 'F', 'FQ'))"),
        format!("{TURNS}plot(request.economic('US', x))"),
        "f(s) => request.seed('s', s, close)\nplot(f(close > 1 ? 'A' : 'B'))".into(),
    ] {
        let codes = security_error_codes(&format!("{head}{body}\n"));
        assert_eq!(codes, ["E0242"], "{body}");
    }
    let body = "s = input.symbol('A')\nplot(request.financial(s, 'F', 'FQ'))";
    let program = compile(&format!("{head}{body}\n"));
    let data = market(&[("financial/A/F/FQ", 1.0)]);
    let outcome = run(&program, &data, &RunOptions::default());
    assert_eq!(floats(&outcome.plots[0].values)[1], Some(11.0));
}

#[test]
fn an_identifier_must_be_a_string() {
    for id in ["bar_index", "close", "close > 1", "1", "color.red"] {
        for call in ["financial('A', ID, 'FQ')", "seed('s', ID, close)"] {
            let source = format!("{HEAD}plot(request.{})\n", call.replace("ID", id));
            assert_eq!(security_error_codes(&source), ["E0205"], "{source}");
        }
    }
}

#[test]
fn the_instruction_requires_its_runtime_version() {
    let body = format!("{TURNS}plot(request.financial(x, 'F', 'FQ'))");
    let mut program = script(&body);
    assert_eq!(
        program.header.runtime_abi_version,
        DYNAMIC_REQUEST_ABI_VERSION
    );
    validate(&program).unwrap();
    program.header.runtime_abi_version = DYNAMIC_SECURITY_ABI_VERSION;
    assert!(validate(&program).is_err());

    // The highest version covers a price that is selected per execution as well.
    let mut both = script(&format!("{body}\nplot(request.security(x, '1D', close))"));
    assert_eq!(both.header.runtime_abi_version, DYNAMIC_REQUEST_ABI_VERSION);
    validate(&both).unwrap();
    both.header.runtime_abi_version = DYNAMIC_SECURITY_ABI_VERSION;
    assert!(validate(&both).is_err());

    // It covers what the two versions below it allow.
    for (call, lower) in [
        (
            "plot(ta.alma(close, 3, float(timeframe.multiplier) / 30.0, 6))",
            TA_RUNTIME_PARAMETER_ABI_VERSION,
        ),
        (
            "plot(ta.rsi(close, timeframe.multiplier + 1))",
            TA_RUNTIME_LENGTH_ABI_VERSION,
        ),
    ] {
        let alone = script(call);
        assert_eq!(alone.header.runtime_abi_version, lower, "{call}");
        let mut both = script(&format!("{body}\n{call}"));
        assert_eq!(both.header.runtime_abi_version, DYNAMIC_REQUEST_ABI_VERSION);
        validate(&both).unwrap();
        both.header.runtime_abi_version = lower;
        assert!(validate(&both).is_err(), "{call}");
    }

    let mut fixed = script("plot(close)");
    fixed.header.runtime_abi_version = DYNAMIC_REQUEST_ABI_VERSION;
    assert!(validate(&fixed).is_err());

    // Only a function with identifiers can be in it.
    let mut program = script("plot(request.financial(input.string('A'), 'F', 'FQ'))");
    for instr in &mut program.functions[0].code {
        if let CsilInstr::ReadDynamicRequest { func, .. } = instr {
            *func = pinewasm_hir::RequestFunc::Quandl;
        }
    }
    assert!(validate(&program).is_err());
}

/// Later features raise the version of the program, and the request still works there.
#[test]
fn changing_identifiers_work_beside_later_features() {
    let data = market(&[("dividends/A/F", 1.0), ("dividends/B/F", 2.0)]);
    let body = format!("{TURNS}plot(request.dividends(x, 'F'))");
    let values = plotted(&body, &data);
    let fields = "type Count\n    varip int n = 0\nvar c = Count.new()\nc.n += 1\nplot(c.n)";
    // The window starts on bar 2, so the names take the same turns.
    for (declared, more, start, version) in [
        ("", fields, 0, pinewasm_csil::VARIP_FIELDS_ABI_VERSION),
        (
            ", calc_bars_count = 4",
            "",
            2,
            pinewasm_csil::CALCULATED_BARS_ABI_VERSION,
        ),
        (
            ", calc_bars_count = 4",
            fields,
            2,
            pinewasm_csil::VARIP_FIELDS_ABI_VERSION,
        ),
    ] {
        let program = compile(&format!(
            "//@version=6\nindicator('Identifiers'{declared})\n{body}\n{more}\n"
        ));
        assert!(is_dynamic(&program));
        assert_eq!(program.header.runtime_abi_version, version);
        let outcome = run(&program, &data, &RunOptions::default());
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        let own = floats(&outcome.plots[0].values);
        assert_eq!(own[start..], values[start..]);
        assert_eq!(own[..start], vec![None; start]);
        assert_eq!(
            names(&outcome),
            [("dividends/A/F", true), ("dividends/B/F", true)]
        );
    }
    // Rows of the chart's bars have no meaning on other bars.
    let program = compile(&format!(
        "//@version=6\nindicator('Identifiers', timeframe = '1W')\n{body}\n"
    ));
    assert_eq!(
        program.header.runtime_abi_version,
        pinewasm_csil::INDICATOR_TIMEFRAME_ABI_VERSION
    );
    let mut data = data;
    data.timeframe = "1D".into();
    let outcome = run(&program, &data, &RunOptions::default());
    assert_eq!(outcome.errors[0].kind, RuntimeErrorKind::Unsupported);
    assert!(outcome.errors[0].message.contains("host-backed requests"));
}
