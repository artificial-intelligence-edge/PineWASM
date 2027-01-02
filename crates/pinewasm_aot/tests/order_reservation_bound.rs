//! Orders that add up are bounded by `max_vm_bytes_per_run`, and orders that
//! replace each other are not charged again.
//!
//! An order call reserves the growth of the order state beyond the largest
//! one so far, before its effects (docs/runtime.md, the `max_vm_bytes_per_run`
//! row and "Sizing a run for a long chart"). This test uses the public API
//! only: it finds the preallocation and the size of an order by search instead
//! of reading private constants, then checks exact bar counts.

#[allow(dead_code)]
mod support;

use pinewasm_compiler::{compile, CompileOptions};
use pinewasm_vm::{run, MarketData, RunOptions, RunOutcome, RuntimeErrorKind};

const BARS: usize = 2000;
/// A new order on every bar. Its id always has five characters and its limit
/// is never reached, so each bar adds one waiting order of the same size.
const NEW_ORDERS: &str = "//@version=6\nstrategy(\"New orders\")\nstrategy.order(\"L\" + str.tostring(bar_index + 1000), strategy.long, limit = 0.001)\nplot(close)\n";
/// The same order again on every bar.
const ONE_ORDER: &str = "//@version=6\nstrategy(\"One order\")\nstrategy.order(\"L1000\", strategy.long, limit = 0.001)\nplot(close)\n";

fn compiled(source: &str) -> pinewasm_csil::CsilProgram {
    let output = compile(source, CompileOptions::all());
    assert!(
        !output
            .diagnostics
            .iter()
            .any(pinewasm_span::Diagnostic::is_error),
        "{:?}",
        output.diagnostics
    );
    output.program.expect("program")
}

fn run_with_limit(
    program: &pinewasm_csil::CsilProgram,
    data: &MarketData,
    limit: usize,
) -> RunOutcome {
    run(
        program,
        data,
        &RunOptions {
            max_vm_bytes_per_run: limit,
            ..RunOptions::default()
        },
    )
}

/// The run got past the preallocation check: it executed a bar, or it
/// failed on a known bar.
fn past_preflight(outcome: &RunOutcome) -> bool {
    outcome.bars_executed > 0
        || outcome
            .errors
            .first()
            .is_some_and(|error| error.bar_index.is_some())
}

/// The smallest value in `low..=high` for which `pred` holds; `pred` must be
/// monotone and hold at `high`.
fn smallest(mut low: usize, mut high: usize, pred: impl Fn(usize) -> bool) -> usize {
    assert!(pred(high), "the search range must contain a passing value");
    while low < high {
        let mid = low + (high - low) / 2;
        if pred(mid) {
            high = mid;
        } else {
            low = mid + 1;
        }
    }
    low
}

#[test]
fn waiting_orders_are_bounded_and_replaced_orders_are_not() {
    let program = compiled(NEW_ORDERS);
    let data = support::synthetic_data(BARS);
    let ceiling = pinewasm_vm::DEFAULT_MAX_VM_BYTES_PER_RUN;

    // With the default limit the script runs to the end.
    let full = run_with_limit(&program, &data, ceiling);
    assert!(full.errors.is_empty(), "{:?}", full.errors);
    assert_eq!(full.bars_executed as usize, BARS);

    // `base`: the smallest limit past the preallocation check.
    let base = smallest(0, ceiling, |limit| {
        past_preflight(&run_with_limit(&program, &data, limit))
    });
    // One byte less fails in the preallocation, with no bar.
    let below = run_with_limit(&program, &data, base - 1);
    assert_eq!(below.bars_executed, 0);
    let error = below.errors.first().expect("preallocation failure");
    assert_eq!(error.kind, RuntimeErrorKind::VmMemoryLimitExceeded);
    assert_eq!(error.bar_index, None);

    // `per_order`: the smallest extra allowance that runs one bar.
    let per_order = smallest(0, ceiling - base, |extra| {
        run_with_limit(&program, &data, base + extra).bars_executed >= 1
    });
    assert!(per_order > 0, "each order must reserve memory");

    for k in [1usize, 10, 100] {
        let limit = base + k * per_order;
        assert!(
            limit < ceiling,
            "the default limit must leave room for {k} orders"
        );
        let outcome = run_with_limit(&program, &data, limit);
        assert_eq!(outcome.bars_executed as usize, k, "bars at {k} orders");
        assert!((outcome.bars_executed as usize) < BARS);
        let error = outcome.errors.first().expect("the limit must stop the run");
        assert_eq!(error.kind, RuntimeErrorKind::VmMemoryLimitExceeded);
        // The failure is the order instruction on bar k, not the
        // preallocation check.
        assert_eq!(error.bar_index, Some(k as u32));
        assert!(error.instruction_offset.is_some());

        // The bound is exact: one byte less runs one bar fewer.
        let short = run_with_limit(&program, &data, limit - 1);
        assert_eq!(
            short.bars_executed as usize,
            k - 1,
            "bars one byte under {k} orders"
        );
    }

    // The first call reserves one order and the second one room for another.
    // The run then finishes in that room.
    let program = compiled(ONE_ORDER);
    let base = smallest(0, ceiling, |limit| {
        past_preflight(&run_with_limit(&program, &data, limit))
    });
    let bars = |limit| run_with_limit(&program, &data, limit).bars_executed as usize;
    assert_eq!(bars(base + 2 * per_order), BARS);
    assert_eq!(bars(base + 2 * per_order - 1), 1);
    assert_eq!(bars(base + per_order - 1), 0);
}
