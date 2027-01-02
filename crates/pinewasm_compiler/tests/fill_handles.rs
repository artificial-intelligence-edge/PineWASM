//! End-to-end tests for how `fill(...)` resolves its plot-id endpoints.
//!
//! A plot id is a compile-time handle: `fill` needs the two plot slots it
//! spans before the first bar runs. These tests cover endpoints that reach
//! `fill` through another variable, and the endpoints the compiler cannot
//! resolve, which must be reported instead of dropping the band.
//!
//! PineWASM accepts `plot()` and `hline()` IDs that are assigned to a variable
//! and passed to `fill()`. The alias and rejection cases below follow from that
//! rule and from PineWASM's diagnostics.

use pinewasm_compiler::{compile, compile_and_run, CompileOptions, MarketData, RunOptions, Value};

fn data() -> MarketData {
    MarketData {
        open: vec![9.0, 11.0, 12.0, 10.5],
        high: vec![10.5, 12.5, 12.0, 11.0],
        low: vec![8.5, 10.5, 10.0, 9.5],
        close: vec![10.0, 12.0, 11.0, 10.75],
        volume: vec![1000.0, 1500.0, 800.0, 1200.0],
        ..MarketData::default()
    }
}

fn run_ok(source: &str) -> pinewasm_compiler::RunResult {
    let run = compile_and_run(
        source,
        &data(),
        CompileOptions::default(),
        &RunOptions::default(),
    );
    assert!(
        run.diagnostics.iter().all(|d| !d.is_error()),
        "unexpected compile errors: {:?}",
        run.diagnostics
    );
    assert!(
        run.runtime_errors.is_empty(),
        "unexpected runtime errors: {:?}",
        run.runtime_errors
    );
    run
}

/// The `(plot1, plot2)` slots of every band, in declaration order.
fn endpoints(run: &pinewasm_compiler::RunResult) -> Vec<(u32, u32)> {
    run.fills
        .iter()
        .map(|band| (band.plot1, band.plot2))
        .collect()
}

/// Compile a script that must fail, returning `(code, message)` per error.
fn error_messages(source: &str) -> Vec<(String, String)> {
    let result = compile(source, CompileOptions::default());
    assert!(!result.success, "the script must not compile");
    result
        .diagnostics
        .iter()
        .filter(|d| d.is_error())
        .map(|d| (d.code.clone().unwrap_or_default(), d.message.clone()))
        .collect()
}

// ---------------------------------------------------------------------------
// Aliased endpoints
// ---------------------------------------------------------------------------

#[test]
fn fill_resolves_an_aliased_plot_endpoint() {
    let run = run_ok(
        r"//@version=6
indicator('alias')
p1 = plot(close, 'Close')
p2 = plot(open, 'Open')
q = p1
fill(q, p2, color.red, 'Band')
",
    );
    // The alias adds no plot of its own.
    assert_eq!(run.plots.len(), 2);
    assert_eq!(endpoints(&run), vec![(0, 1)]);
    let band = &run.fills[0];
    assert_eq!(band.title.as_deref(), Some("Band"));
    assert_eq!(
        run.plots[band.plot1 as usize].title.as_deref(),
        Some("Close")
    );
    assert_eq!(band.colors[0].values.len(), 4, "one color per bar");
}

#[test]
fn fill_resolves_an_aliased_hline_endpoint() {
    let run = run_ok(
        r"//@version=6
indicator('alias')
h1 = hline(1.0, 'Upper')
h2 = hline(-1.0, 'Lower')
g = h1
fill(h2, g, color.blue)
",
    );
    assert_eq!(run.plots.len(), 2);
    assert_eq!(endpoints(&run), vec![(1, 0)]);
    let band = &run.fills[0];
    assert_eq!(run.plots[band.plot1 as usize].values[0], Value::Float(-1.0));
    assert_eq!(run.plots[band.plot2 as usize].values[0], Value::Float(1.0));
}

#[test]
fn fill_resolves_two_aliased_endpoints_next_to_a_direct_fill() {
    let run = run_ok(
        r"//@version=6
indicator('alias')
p1 = plot(close)
p2 = plot(open)
p3 = plot(low)
a = p1
b = p3
fill(a, b, color.red)
fill(p1, p2, color.blue)
",
    );
    assert_eq!(run.plots.len(), 3);
    assert_eq!(endpoints(&run), vec![(0, 2), (0, 1)]);
    assert_eq!((run.fills[0].slot, run.fills[1].slot), (0, 1));
}

#[test]
fn fill_resolves_alias_chains_and_declaration_forms() {
    // An alias of an alias, a parenthesised initializer and a `var`
    // declaration all name the same plot.
    let run = run_ok(
        r"//@version=6
indicator('alias')
p1 = plot(close)
p2 = plot(open)
a = p1
b = (a)
c = p2
var d = c
fill((b), d, color.red)
",
    );
    assert_eq!(run.plots.len(), 2);
    assert_eq!(endpoints(&run), vec![(0, 1)]);
}

#[test]
fn fill_through_aliases_matches_the_direct_form() {
    let direct = run_ok(
        r"//@version=6
indicator('same')
p1 = plot(high)
p2 = plot(low)
fill(p1, p2, close > open ? color.green : color.red)
",
    );
    let aliased = run_ok(
        r"//@version=6
indicator('same')
p1 = plot(high)
p2 = plot(low)
a = p1
b = p2
fill(a, b, close > open ? color.green : color.red)
",
    );
    assert_eq!(endpoints(&aliased), endpoints(&direct));
    assert_eq!(
        aliased.fills[0].colors[0].values,
        direct.fills[0].colors[0].values
    );
    assert_eq!(aliased.plots.len(), direct.plots.len());
}

// ---------------------------------------------------------------------------
// Endpoints that cannot be resolved
// ---------------------------------------------------------------------------

#[test]
fn fill_reports_a_conditional_plot_endpoint() {
    let errors = error_messages(
        r"//@version=6
indicator('ternary')
p1 = close > open ? plot(close) : plot(open)
p2 = plot(low)
fill(p1, p2, color.red)
",
    );
    assert_eq!(
        errors,
        vec![(
            "E0220".to_string(),
            "a conditional expression cannot return a `plot` ID".to_string()
        )]
    );
}

#[test]
fn fill_reports_a_reassigned_plot_endpoint() {
    let errors = error_messages(
        r"//@version=6
indicator('reassigned')
var p1 = plot(close)
p2 = plot(open)
p1 := p2
fill(p2, p1, color.red)
",
    );
    assert_eq!(
        errors,
        vec![(
            "E0205".to_string(),
            "`fill` argument `plot2` does not name one `plot` call".to_string()
        )]
    );
}

#[test]
fn fill_reports_an_alias_of_an_unresolved_hline() {
    // The alias inherits nothing from a reassigned source, and each
    // unresolved endpoint is reported on its own.
    let errors = error_messages(
        r"//@version=6
indicator('reassigned')
var h1 = hline(1.0)
h2 = hline(2.0)
h1 := h2
g = h1
fill(g, h1, color.red)
",
    );
    assert_eq!(
        errors,
        vec![
            (
                "E0205".to_string(),
                "`fill` argument `hline1` does not name one `hline` call".to_string()
            ),
            (
                "E0205".to_string(),
                "`fill` argument `hline2` does not name one `hline` call".to_string()
            ),
        ]
    );
}

#[test]
fn fill_reports_an_alias_of_a_persistent_handle() {
    // `p := other` runs after `q = p` on bar 0, but `var` carries it into the
    // next bar, so `q` names `other` from bar 1 on.
    let errors = error_messages(
        r"//@version=6
indicator('persistent')
var p = plot(close)
other = plot(open)
q = p
p := other
fill(q, other, color.red)
",
    );
    assert_eq!(
        errors,
        vec![(
            "E0205".to_string(),
            "`fill` argument `plot1` does not name one `plot` call".to_string()
        )]
    );
}

// ---------------------------------------------------------------------------
// Aliases of `var`/`varip` handles
//
// `var` and `varip` initialize once, on the first bar, and keep their value
// until a `:=` changes it. A per-bar alias `q = p` reads whatever `p` holds on the current bar, so it
// names one plot exactly when `p` is never reassigned. A `:=` anywhere in the
// script, even below the `fill`, reaches the alias from the next bar on.
// ---------------------------------------------------------------------------

#[test]
fn fill_resolves_an_alias_of_a_var_handle_that_is_never_reassigned() {
    let run = run_ok(
        r"//@version=6
indicator('stable var')
var p = plot(close, 'Close')
other = plot(open, 'Open')
q = p
fill(q, other, color.red)
",
    );
    assert_eq!(run.plots.len(), 2);
    assert_eq!(endpoints(&run), vec![(0, 1)]);
}

#[test]
fn fill_resolves_an_alias_of_a_varip_handle_that_is_never_reassigned() {
    let run = run_ok(
        r"//@version=6
indicator('stable varip')
other = plot(open)
varip p = plot(close)
a = p
q = (a)
fill(other, q, color.red)
",
    );
    assert_eq!(run.plots.len(), 2);
    assert_eq!(endpoints(&run), vec![(0, 1)]);
}

#[test]
fn fill_reports_an_alias_whose_var_source_is_reassigned_below_the_fill() {
    // On bar 0 `q` names the first plot; `p := other` then carries into bar 1,
    // where `q = p` names `other`.
    let errors = error_messages(
        r"//@version=6
indicator('reassigned later')
var p = plot(close)
other = plot(open)
q = p
fill(q, other, color.red)
p := other
",
    );
    assert_eq!(
        errors,
        vec![(
            "E0205".to_string(),
            "`fill` argument `plot1` does not name one `plot` call".to_string()
        )]
    );
}

#[test]
fn fill_reports_a_var_handle_reassigned_below_the_fill() {
    let errors = error_messages(
        r"//@version=6
indicator('reassigned later')
var p = plot(close)
other = plot(open)
fill(other, p, color.red)
p := other
",
    );
    assert_eq!(
        errors,
        vec![(
            "E0205".to_string(),
            "`fill` argument `plot2` does not name one `plot` call".to_string()
        )]
    );
}

#[test]
fn fill_reports_an_alias_chain_whose_varip_root_is_reassigned() {
    let errors = error_messages(
        r"//@version=6
indicator('chain')
varip h = hline(1.0)
other = hline(2.0)
a = h
b = a
h := other
fill(b, other, color.red)
",
    );
    assert_eq!(
        errors,
        vec![(
            "E0205".to_string(),
            "`fill` argument `hline1` does not name one `hline` call".to_string()
        )]
    );
}

#[test]
fn a_var_copy_keeps_the_first_bar_handle_of_a_reassigned_source() {
    // `var d = p` runs once, on bar 0, before `p := other`, so `d` names the
    // first plot on every bar even though its source changes.
    let run = run_ok(
        r"//@version=6
indicator('var copy')
var p = plot(close)
other = plot(open)
var d = p
p := other
fill(d, other, color.red)
",
    );
    assert_eq!(endpoints(&run), vec![(0, 1)]);
}

#[test]
fn reassigning_an_alias_leaves_its_source_usable() {
    let run = run_ok(
        r"//@version=6
indicator('alias')
p1 = plot(close)
p2 = plot(open)
var q = p1
q := p2
fill(p1, p2, color.red)
",
    );
    assert_eq!(endpoints(&run), vec![(0, 1)]);
}

// ---------------------------------------------------------------------------
// Neighbouring rejections are unchanged
// ---------------------------------------------------------------------------

#[test]
fn aliases_do_not_relax_the_endpoint_kind_check() {
    // A plot alias paired with an hline is still a mixed-overload error, and
    // it is reported once: by the kind check, not as an unresolved endpoint.
    let errors = error_messages(
        r"//@version=6
indicator('mixed')
p1 = plot(close)
h1 = hline(1.0)
q = p1
fill(q, h1, color.red)
",
    );
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].0, "E0205");
    assert!(
        !errors[0].1.contains("does not name"),
        "the kind mismatch is the reported error: {errors:?}"
    );
}

#[test]
fn aliases_do_not_allow_fill_in_local_scope() {
    let errors = error_messages(
        r"//@version=6
indicator('local')
p1 = plot(close)
p2 = plot(open)
q = p1
if close > open
    fill(q, p2, color.red)
",
    );
    assert_eq!(
        errors,
        vec![(
            "E0254".to_string(),
            "Cannot use \"fill\" in local scope".to_string()
        )]
    );
}

#[test]
fn a_non_plot_endpoint_is_reported_once() {
    let errors = error_messages(
        r"//@version=6
indicator('bad')
top = plot(high)
fill(top, close, color = color.red)
",
    );
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        !errors[0].1.contains("does not name"),
        "a series endpoint is a type error: {errors:?}"
    );
}

/// The value of the first color lane of each band, on each bar: whether it has a color.
fn drawn(run: &pinewasm_compiler::RunResult) -> Vec<Vec<bool>> {
    let lane = |band: &pinewasm_compiler::FillSeries| {
        let values = band.colors[0].values.iter();
        values.map(|value| !matches!(value, Value::Na)).collect()
    };
    run.fills.iter().map(lane).collect()
}

#[test]
fn a_plot_or_hline_variable_can_be_set_to_na() {
    for call in ["plot(close)", "hline(1)"] {
        for change in [
            "p := na",
            "p := ((na))",
            "if close > open\n    p := na",
            "id = p\nid := na",
            "var id = p\nid := na",
            "varip id = p\nid := na",
        ] {
            let run = run_ok(&format!("indicator('missing')\np = {call}\n{change}\n"));
            assert_eq!(run.plots.len(), 1, "{change}");
        }
    }
}

#[test]
fn a_fill_draws_nothing_while_one_of_its_ids_is_na() {
    for (first, second) in [("plot(close)", "plot(open)"), ("hline(1)", "hline(2)")] {
        let bands = |body: &str| {
            let source = format!("indicator('fill')\np = {first}\nq = {second}\n{body}\n");
            let run = run_ok(&source);
            assert_eq!(endpoints(&run), vec![(0, 1); run.fills.len()], "{source}");
            drawn(&run)
        };
        let none = [vec![false; 4]];
        for body in [
            "p := na\nfill(p, q, color.red)",
            "q := na\nfill(p, q, color.red)",
            "p := na\nfill(p, q)",
            "p := na\nr = p\nfill(r, q, color = bar_index > 1 ? color.red : color.blue)",
        ] {
            assert_eq!(bands(body), none, "{body}");
        }
        // Another name for the ID keeps it, and so does a `fill` above the `:=`.
        for body in [
            "r = p\np := na\nfill(r, q, color.red)",
            "var r = p\np := na\nfill(r, q, color.red)",
        ] {
            assert_eq!(bands(body), [[true; 4]], "{body}");
        }
        assert_eq!(
            bands("fill(p, q, color.red)\np := na\nfill(p, q, color.red)"),
            [vec![true; 4], vec![false; 4]]
        );
        // On some bars only. A `var` keeps the `na`, also for the `fill` above.
        assert_eq!(
            bands("if bar_index == 2\n    p := na\nfill(p, q, color.red)"),
            [[true, true, false, true]]
        );
        assert_eq!(
            bands("var r = p\nfill(r, q, color.red)\nif bar_index == 1\n    r := na"),
            [[true, true, false, false]]
        );
        assert_eq!(
            bands("var r = p\ns = r\nfill(s, q, color.red)\nr := na"),
            [[true, false, false, false]]
        );
        // A color that changes state runs on every bar.
        assert_eq!(
            bands("var a = array.from(0, 1, 2, 3)\nif bar_index < 2\n    p := na\nfill(p, q, color = a.shift() == bar_index ? color.red : na)"),
            [[false, false, true, true]]
        );
    }
    let gradient = run_ok("indicator('fill')\np = plot(close)\nq = plot(open)\nif bar_index == 2\n    p := na\nfill(p, q, 12, 9, color.red, color.blue)\n");
    for lane in &gradient.fills[0].colors {
        let missing: Vec<_> = lane.values.iter().map(|v| matches!(v, Value::Na)).collect();
        assert_eq!(missing, [false, false, true, false]);
    }
}

#[test]
fn a_missing_id_is_refused_in_other_places() {
    for (kind, call) in [("plot", "plot(close)"), ("hline", "hline(1)")] {
        let source =
            format!("indicator('missing')\np = {call}\nids = array.from(p)\nids.push(na)\n");
        let result = compile(&source, CompileOptions::default());
        let errors: Vec<_> = result.diagnostics.iter().filter(|d| d.is_error()).collect();
        assert_eq!(errors.len(), 1, "{source}: {errors:?}");
        assert_eq!(errors[0].code.as_deref(), Some("E0220"), "{errors:?}");
        assert!(errors[0].message.contains(kind), "{errors:?}");
        let span = errors[0].labels[0].span;
        assert_eq!(&source[span.start as usize..span.end as usize], "na");
    }
}

#[test]
fn a_conditional_value_cannot_be_an_id() {
    for call in ["plot(close)", "hline(1)"] {
        for body in [
            "id = close > open ? p : na",
            "id = close > open ? na : p",
            "id = close > open ? p : p",
            "p := close > open ? p : na",
            "p := close > open ? p : p",
            "p := if close > open\n    p\nelse\n    na",
            "id = if close > open\n    p",
            "id = if close > open\n    p\nelse\n    p",
            "id = switch\n    close > open => p\n    => na",
            "id = switch\n    close > open => p",
            "id = switch\n    close > open => p\n    => p",
            "[id, n] = if close > open\n    [p,1]\nelse\n    [na,2]",
            "[id, n] = if close > open\n    [p,1]\nelse\n    [p,2]",
            "[id, n] = if close > open\n    [p,1]",
            "[id, n] = switch\n    close > open => [na,1]\n    => [p,2]",
            "[id, n] = switch\n    close > open => [p,1]",
            "id = close > open ? CALL : na",
            "id = close > open ? na : CALL",
            "id = close > open ? CALL : CALL",
            "id = close > open ? p : CALL",
            "id = close > open ? close > high ? CALL : CALL : CALL",
            "id = close > open and close > high ? (CALL) : na",
            "var id = close > open ? CALL : na",
            "id = true ? CALL : na",
            "id = 1 == 1 ? CALL : ta.valuewhen(close > open, close, -1)",
            "p := close > open ? CALL : p",
            "close > open ? CALL : na",
            // The function returns the ID that it gets.
            "id = close > open ? same(CALL) : na",
            "n = number(close > open ? CALL : na)",
            "n = close > open ? number(close > high ? CALL : na) : 0",
            "n = close > open and number(close > high ? CALL : na) > 0",
            "ids = array.from(close > open ? CALL : p)",
        ] {
            let body = body.replace("CALL", call);
            let source = format!(
                "indicator('branches')\nsame(x) => x\nnumber(x) => 1\np = {call}\n{body}\n"
            );
            let errors = error_messages(&source);
            assert_eq!(errors.len(), 1, "{source}: {errors:?}");
            assert_eq!(errors[0].0, "E0220", "{source}: {errors:?}");
        }
    }
}

#[test]
fn handle_types_stay_distinct_and_have_no_annotation_keywords() {
    for (kind, call, other) in [
        ("plot", "plot(close)", "hline(1)"),
        ("hline", "hline(1)", "plot(close)"),
    ] {
        for initializer in ["na", call] {
            let errors = error_messages(&format!("indicator('type')\n{kind} id = {initializer}\n"));
            assert_eq!(errors[0].0, "E0236", "{errors:?}");
        }
        for (change, code) in [
            ("p := q", "E0218"),
            ("a = p\nfill(a, q, color.red)", "E0205"),
        ] {
            let errors = error_messages(&format!(
                "indicator('mixed')\np = {call}\nq = {other}\n{change}\n"
            ));
            assert_eq!(errors.len(), 1);
            assert_eq!(errors[0].0, code, "{errors:?}");
        }
    }
}

#[test]
fn a_missing_series_sample_or_fill_color_keeps_the_id() {
    let result = run_ok("indicator('missing')\np = plot(na)\nq = plot(low)\nid = p\nfill(id, q, color = na)\nh = hline(1)\nh2 = hline(2)\nlevel = h\nfill(level, h2, color = na)\n");
    assert_eq!(endpoints(&result), vec![(0, 1), (2, 3)]);
    assert!(result.plots[0]
        .values
        .iter()
        .all(|v| matches!(v, Value::Na)));
}
