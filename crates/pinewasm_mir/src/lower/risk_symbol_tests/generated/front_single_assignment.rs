//! Generated strategies that assign every value once: a distribution the
//! reassigning sweep does not cover. Every directive is the unnarrowed one
//! and evaluates to what a run of the program gives (both checked inside
//! [`sweep`]), and with no reassignment no `if` merge grows a definition,
//! so no operand goes over a limit.

use super::sweep;

#[test]
fn generated_single_assignment_strategies_collect_identically() {
    let swept = sweep(0..600, false);
    assert!(swept.compiled >= 200, "{} compiled", swept.compiled);
    assert!(
        swept.with_directives >= 150,
        "{} generated strategies had a directive",
        swept.with_directives
    );
    assert_eq!(swept.reassigning, 0);
    assert_eq!(swept.oversized, 0);
    assert!(swept.values > 0, "no operand value was compared with a run");
}
