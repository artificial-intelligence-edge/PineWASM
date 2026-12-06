//! An order on every bar is bounded by the cumulative per-order memory
//! reservation of `max_vm_bytes_per_run`.
//!
//! Each order instruction reserves a fixed number of bytes before its
//! effects, and reservations are never returned (docs/runtime.md, the
//! `max_vm_bytes_per_run` row: "reserve conservative cumulative bytes before
//! effects"; the amount is `STRATEGY_ORDER_RESERVATION_BYTES` in
//! `crates/pinewasm_vm/src/lib.rs`). This test uses the public API only: it
//! finds the preallocation and the per-order amount by search instead of
//! reading private constants, then checks exact bar counts.

#[allow(dead_code)]
mod support;

use pinewasm_compiler::{compile, CompileOptions};
use pinewasm_vm::{run, MarketData, RunOptions, RunOutcome, RuntimeErrorKind};

const BARS: usize = 2000;
const EVERY_BAR: &str =
    "//@version=6\nstrategy(\"Every bar\")\nstrategy.entry(\"L\", strategy.long)\nplot(close)\n";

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
fn a_per_order_reservation_bounds_every_bar_orders() {
    let compiled = compile(EVERY_BAR, CompileOptions::all());
    assert!(
        !compiled
            .diagnostics
            .iter()
            .any(pinewasm_span::Diagnostic::is_error),
        "{:?}",
        compiled.diagnostics
    );
    let program = compiled.program.expect("program");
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
}
