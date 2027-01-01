//! `line.get_price` needs a line whose x-coordinates are bar indices.
//!
//! The reference says that the function can only be called for a line created
//! with `xloc.bar_index`, and that a call for a line created with
//! `xloc.bar_time` is an error. The error stops the run on the bar of the
//! call. An `na` or deleted line still gives `na`, whatever its anchor was.
//!
//! Every line here with bar indices runs from (0, 1) to (10, 11), so its price
//! at bar `x` is `x + 1`.
use super::{compile, data_from_close, floats, tick};
use crate::{run, IncrementalSession, RunOptions, RunOutcome, RuntimeErrorKind};
use pinewasm_hir::LINE_PRICE_ANCHOR_ERROR;

const CLOSE: [f64; 5] = [1.0, 2.0, 3.0, 4.0, 5.0];

fn outcome(body: &str) -> RunOutcome {
    run(
        &compile(&format!("//@version=6\nindicator(\"T\")\n{body}")),
        &data_from_close(&CLOSE),
        &RunOptions::default(),
    )
}

/// The run stops on `bar`, and the plots of the bars before it are `before`.
fn assert_stops(body: &str, bar: usize, before: &[Option<f64>]) {
    let outcome = outcome(body);
    assert_eq!(outcome.errors.len(), 1, "{body}");
    let error = &outcome.errors[0];
    assert_eq!(error.kind, RuntimeErrorKind::UserError, "{body}");
    assert_eq!(error.message, LINE_PRICE_ANCHOR_ERROR, "{body}");
    assert_eq!(error.bar_index.map(|bar| bar as usize), Some(bar), "{body}");
    assert_eq!(outcome.bars_executed as usize, bar, "{body}");
    assert_eq!(
        &floats(&outcome.plots[0].values)[..bar],
        before,
        "{body}: the bars before the error"
    );
}

fn assert_plots(body: &str, expected: &[Option<f64>]) {
    let outcome = outcome(body);
    assert!(outcome.errors.is_empty(), "{body}: {:?}", outcome.errors);
    assert_eq!(floats(&outcome.plots[0].values), expected, "{body}");
}

#[test]
fn a_line_with_bar_times_stops_the_run_in_every_call_form() {
    const LINE: &str = "l = line.new(time, 1.0, time + 1000, 11.0, xloc = xloc.bar_time)\n";
    for call in [
        "plot(line.get_price(l, bar_index))",
        "plot(line.get_price(l, time))",
        "plot(line.get_price(x = bar_index, id = l))",
        "plot(l.get_price(bar_index))",
        "plot(l.get_price(na))",
        "c = line.copy(l)\nplot(c.get_price(bar_index))",
        "plot(l.copy().get_price(bar_index))",
        "f(line id) => id.get_price(bar_index)\nplot(f(l))",
        "a = array.from(l)\nplot(a.get(0).get_price(bar_index))",
        "type T\n    line id\nt = T.new(l)\nplot(t.id.get_price(bar_index))",
        "plot(linefill.new(l, l, color.red).get_line1().get_price(bar_index))",
        "plot(close + 2 * l.get_price(bar_index))",
        "plot(close > 0 and l.get_price(bar_index) > 0 ? 1 : 0)",
        "float p = na\nfor i = 0 to 2\n    p := l.get_price(i)\nplot(p)",
        "l.get_price(bar_index)\nplot(close)",
        "unused = l.get_price(bar_index)\nplot(close)",
    ] {
        assert_stops(&format!("{LINE}{call}\n"), 0, &[]);
    }
    assert_stops(
        "l = line.new(chart.point.from_time(time, 1.0), chart.point.from_time(time + 1000, 11.0), xloc = xloc.bar_time)\nplot(l.get_price(bar_index))\n",
        0,
        &[],
    );
    // A drawing takes this short text for `xloc.bar_time` as well.
    assert_stops(
        "l = line.new(time, 1.0, time + 1000, 11.0, xloc = \"bt\")\nplot(l.get_price(bar_index))\n",
        0,
        &[],
    );
}

#[test]
fn the_anchor_at_the_call_decides() {
    // Moved to bar times on bar 3.
    let moved = "var l = line.new(0, 1.0, 10, 11.0)\nif bar_index == 3\n    l.set_xloc(time, time + 1000, xloc.bar_time)\nplot(l.get_price(bar_index))\n";
    assert_stops(moved, 3, &[Some(1.0), Some(2.0), Some(3.0)]);
    // The copy of bar 2 keeps its bar indices when the line moves.
    let copied = "var l = line.new(0, 1.0, 10, 11.0)\nvar line c = na\nif bar_index == 2\n    c := l.copy()\nif bar_index == 3\n    l.set_xloc(time, time + 1000, xloc.bar_time)\nplot(c.get_price(bar_index))\n";
    assert_plots(copied, &[None, None, Some(3.0), Some(4.0), Some(5.0)]);
    // Moved back to bar indices before the call.
    let back = "l = line.new(time, 1.0, time + 1000, 11.0, xloc = xloc.bar_time)\nl.set_xloc(0, 10, xloc.bar_index)\nplot(l.get_price(bar_index))\n";
    assert_plots(back, &[1.0, 2.0, 3.0, 4.0, 5.0].map(Some));
    // An anchor that is chosen on each bar.
    let chosen = "l = line.new(0, 1.0, 10, 11.0, xloc = bar_index < 2 ? xloc.bar_index : xloc.bar_time)\nplot(l.get_price(bar_index))\n";
    assert_stops(chosen, 2, &[Some(1.0), Some(2.0)]);
    // The line of the bar before: it has bar times first on bar 3.
    let earlier = "l = line.new(0, 1.0, 10, 11.0, xloc = bar_index < 2 ? xloc.bar_index : xloc.bar_time)\np = l[1]\nplot(p.get_price(bar_index))\n";
    assert_stops(earlier, 3, &[None, Some(2.0), Some(3.0)]);
}

#[test]
fn missing_and_deleted_lines_and_skipped_calls_do_not_stop_the_run() {
    for body in [
        "var line l = na\nplot(l.get_price(bar_index))\n",
        "plot(line.get_price(na, bar_index))\n",
        "l = line.new(time, 1.0, time + 1000, 11.0, xloc = xloc.bar_time)\nl.delete()\nplot(l.get_price(bar_index))\n",
        "l = line.new(time, 1.0, time + 1000, 11.0, xloc = xloc.bar_time)\nplot(bar_index > 100 ? l.get_price(bar_index) : na)\n",
    ] {
        assert_plots(body, &[None; 5]);
    }
    // Reading the coordinates themselves stays possible.
    assert_plots(
        "l = line.new(time, 1.0, time + 1000, 11.0, xloc = xloc.bar_time)\nplot(l.get_x2() - l.get_x1() + l.get_y2())\n",
        &[Some(1011.0); 5],
    );
}

#[test]
fn x_is_evaluated_before_the_error() {
    let outcome = outcome(
        "f() =>\n    log.info(\"x\")\n    bar_index\nl = line.new(time, 1.0, time + 1000, 11.0, xloc = xloc.bar_time)\nplot(l.get_price(f()))\n",
    );
    assert_eq!(outcome.errors.len(), 1);
    assert_eq!(outcome.logs.len(), 1);
}

/// A tick that moves the line stops the session. A tick that does not gives
/// the price.
#[test]
fn a_live_tick_reports_the_error() {
    let program = compile(
        "//@version=6\nindicator(\"T\")\nl = line.new(0, 1.0, 10, 11.0)\nif close > 100\n    l.set_xloc(time, time + 1000, xloc.bar_time)\nplot(l.get_price(bar_index))\n",
    );
    let mut session = IncrementalSession::new(
        &program,
        &data_from_close(&CLOSE[..2]),
        &RunOptions::default(),
    )
    .expect("session");
    let outcome = session.advance(&[tick(2, 5.0, false)]);
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(
        floats(&session.result().plots[0].values),
        [1.0, 2.0, 3.0].map(Some)
    );
    let outcome = session.advance(&[tick(2, 101.0, false)]);
    assert_eq!(outcome.errors.len(), 1);
    assert_eq!(outcome.errors[0].message, LINE_PRICE_ANCHOR_ERROR);
}
