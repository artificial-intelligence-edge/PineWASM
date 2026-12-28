//! A strategy whose every eight-bar cycle opens two lots and closes all of
//! them, each cycle by another command. Shared by the suites that run it in
//! the interpreter, as Compiled WebAssembly, as Standalone WebAssembly and as
//! a linked chart module, so all of them must close to exactly flat.

use pinewasm_mir::Value;
use pinewasm_vm::RunOutcome;

/// `qty * 100 / 100` is one representable value below the first quantity, and
/// `lot - part` is rarely the nearest binary value to a step count. Exits of 70
/// and 30 percent of 3.014191 are whole steps that a product falls short of.
pub const SOURCE: &str = "//@version=6
strategy(\"Whole lots\", pyramiding=2, close_entries_rule=\"ANY\", margin_long=0, margin_short=0)
cycle = int(bar_index / 8)
phase = bar_index % 8
long = cycle % 2 == 0
kind = int(cycle / 2) % 5
side = long ? strategy.long : strategy.short
if phase == 0
    strategy.entry(\"A\", side, qty=kind == 4 ? 3.014191 : 82.13812111 + 1.60531783 * cycle)
if phase == 1
    strategy.entry(\"B\", side, qty=5.35350711)
if phase == 2 and kind == 1
    strategy.exit(\"P\", \"A\", qty_percent=30, profit=1, loss=1)
if phase == 2 and (kind == 2 or kind == 3)
    strategy.close(\"A\", qty_percent=37)
if phase == 3
    if kind == 0
        strategy.exit(\"X\", profit=1, loss=1)
    if kind == 1
        strategy.exit(\"R\", \"A\", profit=1, loss=1)
        strategy.close(\"B\", qty_percent=100)
    if kind == 2
        strategy.exit(\"T\", qty_percent=100, trail_points=1, trail_offset=1, loss=1)
    if kind == 3
        strategy.order(\"O\", long ? strategy.short : strategy.long, qty=math.abs(strategy.position_size))
    if kind == 4
        strategy.exit(\"S\", \"A\", qty_percent=70, profit=1, loss=1)
        strategy.exit(\"U\", \"A\", qty_percent=30, profit=1, loss=1)
        strategy.close(\"B\")
plot(strategy.position_size)
";

pub const MINCONTRACT: f64 = 0.00000001;

/// Bars for the ten kinds of cycle, twice.
pub const BARS: usize = 160;

/// The interpreter ends every cycle at exactly zero, and closes no remainder
/// as a trade of its own.
pub fn assert_closed(outcome: &RunOutcome) {
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    for cycle in 0..BARS / 8 {
        let bar = cycle * 8 + 7;
        assert_eq!(
            outcome.plots[0].values[bar],
            Value::Float(0.0),
            "position after cycle {cycle}"
        );
    }
    let trades = &outcome.strategy.as_ref().expect("strategy outcome").trades;
    // Kind 0 closes two trades a cycle, the others three.
    assert_eq!(trades.len(), BARS / 8 / 5 * 14);
    for trade in trades {
        assert!(trade.qty > 0.9, "{} closed {}", trade.entry_id, trade.qty);
    }
}
