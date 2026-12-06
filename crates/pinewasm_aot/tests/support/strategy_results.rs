//! Compare a standalone WebAssembly strategy's `include_results` output with
//! the interpreter's [`RunOutcome`].
//!
//! Not declared in `support/mod.rs`: each user includes this file with
//! `#[path = "support/strategy_results.rs"]`.
//!
//! Rules:
//!
//! * Plot lanes read from the module's linear memory are compared bit for
//!   bit. Two NaN values are equal; `-0.0` and `+0.0` differ.
//! * Strategy numbers come from the JSON document. The module writes every
//!   non-finite number as `null`, so a JSON `null` must pair with a
//!   non-finite interpreter value, and strategy values agree only up to the
//!   non-finite class (NaN and the infinities all read as `null`). A finite
//!   interpreter value must parse back to the same bits, so the sign of zero
//!   is compared too.
//! * The keys compared are listed in [`COMPARED`]. A listed key missing on
//!   either side fails. [`ONE_SIDED`] lists what exists on only one side, and
//!   why.
//!
//! Bit-exact comparison of JSON numbers depends on the `float_roundtrip`
//! feature of this crate's `serde_json` dev-dependency. Without it,
//! `serde_json` can lose the last ulp while parsing, and these checks would
//! report false failures.

use pinewasm_mir::Value;
use pinewasm_vm::{RunOutcome, StrategyOutcome};

/// The strategy keys compared, as JSON paths below `strategy`. `trades[]`
/// rows are compared on every listed `trades[].` field.
pub const COMPARED: &[&str] = &[
    "trades[].entryId",
    "trades[].exitId",
    "trades[].sign",
    "trades[].qty",
    "trades[].entryBar",
    "trades[].exitBar",
    "trades[].entryPrice",
    "trades[].exitPrice",
    "trades[].pnl",
    "trades[].commission",
    "equity[]",
    "position.size",
    "position.avgPrice",
    "netProfit",
    "grossProfit",
    "grossLoss",
    "closedTrades",
    "maxDrawdown",
    "maxDrawdownPercent",
    "openEntryCommission",
    "openProfit",
    "firstRetainedTradeIndex",
];

/// Interpreter fields the module does not write (JSON names, as
/// `StrategyOutcome` serializes them), and optional trade keys the module
/// writes only sometimes. Every key the interpreter's outcome serializes must
/// be compared or listed here, so a field added later cannot be skipped
/// silently.
pub const ONE_SIDED: &[(&str, &str)] = &[
    (
        "trades[].comment",
        "optional on both sides: present only when the closing order has a comment",
    ),
    (
        "trades[].exitOrderName",
        "optional on both sides: present only for strategy.close and strategy.close_all exits",
    ),
    ("trades[].index", "not written by the module"),
    ("trades[].cumulativePnl", "not written by the module"),
    ("trades[].entryNotional", "not written by the module"),
    ("trades[].maxRunup", "not written by the module"),
    ("trades[].maxDrawdown", "not written by the module"),
    ("initialCapital", "not written by the module"),
    ("retainedTradePnlBaseline", "not written by the module"),
    ("firstEntryBar", "not written by the module"),
    ("firstEntryPrice", "not written by the module"),
    (
        "firstEntryAccountNotionalPerUnit",
        "not written by the module",
    ),
    ("accountCurrency", "not written by the module"),
    ("symbolCurrency", "not written by the module"),
    ("currencyRates", "not written by the module"),
    ("currencyConversionComplete", "not written by the module"),
    ("maxContractsHeld", "not written by the module"),
    ("maxContractsHeldLong", "not written by the module"),
    ("maxContractsHeldShort", "not written by the module"),
    ("marginUsed", "not written by the module"),
    ("maximumMarginUsed", "not written by the module"),
    ("requiredAccountSize", "not written by the module"),
    ("reportAggregates", "not written by the module"),
    ("marginCalls", "not written by the module"),
    ("totalLiquidated", "not written by the module"),
    ("largestLiquidation", "not written by the module"),
    ("winTrades", "not written by the module"),
    ("lossTrades", "not written by the module"),
    ("evenTrades", "not written by the module"),
    ("avgTrade", "not written by the module"),
    ("maxRunup", "not written by the module"),
];

/// Fail if the interpreter's outcome serializes a key that is neither in
/// [`COMPARED`] nor in [`ONE_SIDED`].
fn assert_every_field_is_classified(expected: &StrategyOutcome) {
    let listed = |key: &str| {
        COMPARED
            .iter()
            .copied()
            .chain(ONE_SIDED.iter().map(|(key, _)| *key))
            .any(|path| {
                path == key
                    || path.starts_with(&format!("{key}."))
                    || path.starts_with(&format!("{key}[]"))
            })
    };
    let outcome = serde_json::to_value(expected).expect("StrategyOutcome serializes");
    for key in outcome.as_object().expect("an object").keys() {
        assert!(
            listed(key),
            "StrategyOutcome.{key} is neither compared nor listed in ONE_SIDED"
        );
    }
    for trade in &expected.trades {
        let trade = serde_json::to_value(trade).expect("StrategyTrade serializes");
        for key in trade.as_object().expect("an object").keys() {
            assert!(
                listed(&format!("trades[].{key}")),
                "StrategyTrade.{key} is neither compared nor listed in ONE_SIDED"
            );
        }
    }
}

/// Fields that accept either sign of zero when both sides are zero. Empty:
/// every compared field keeps the sign of zero. Add a field only for a
/// recorded route difference, with a comment citing it.
pub const SIGN_AGNOSTIC_ZERO: &[&str] = &[];

/// The interpreter's plot values as `f64`, `na` as NaN.
fn vm_plot_lanes(expected: &RunOutcome) -> Vec<Vec<f64>> {
    expected
        .plots
        .iter()
        .map(|plot| {
            plot.values
                .iter()
                .map(|value| match value {
                    Value::Float(value) => *value,
                    Value::Int(value) => *value as f64,
                    Value::Na => f64::NAN,
                    value => panic!("unexpected numeric plot value: {value:?}"),
                })
                .collect()
        })
        .collect()
}

/// Compare plot lanes read from linear memory with the interpreter's plots.
/// `json_plots` is the document's `plots` array; only its lane count is
/// checked, because the lanes themselves are compared from memory.
pub fn assert_plot_lanes_match(
    lanes: &[Vec<f64>],
    json_plots: &serde_json::Value,
    expected: &RunOutcome,
) {
    let want = vm_plot_lanes(expected);
    assert_eq!(lanes.len(), want.len(), "plot lane count (memory)");
    assert_eq!(
        json_plots.as_array().map(Vec::len),
        Some(want.len()),
        "plot lane count (JSON)"
    );
    for (plot, (got, want)) in lanes.iter().zip(&want).enumerate() {
        assert_eq!(got.len(), want.len(), "plot {plot} length");
        for (bar, (got, want)) in got.iter().zip(want).enumerate() {
            assert!(
                (got.is_nan() && want.is_nan()) || got.to_bits() == want.to_bits(),
                "plot {plot} bar {bar}: module {got:?}, interpreter {want:?}"
            );
        }
    }
}

/// Compare one JSON number with one interpreter value under the number rule.
fn assert_number(actual: &serde_json::Value, want: f64, path: &str) {
    if !want.is_finite() {
        assert!(
            actual.is_null(),
            "{path}: interpreter {want:?} must be JSON null, module wrote {actual}"
        );
        return;
    }
    let got = actual
        .as_f64()
        .unwrap_or_else(|| panic!("{path}: expected a number, module wrote {actual}"));
    if got == 0.0 && want == 0.0 && SIGN_AGNOSTIC_ZERO.contains(&path) {
        return;
    }
    assert_eq!(
        got.to_bits(),
        want.to_bits(),
        "{path}: module {got:?}, interpreter {want:?}"
    );
}

/// The value at a listed key; a missing key fails.
fn field<'a>(object: &'a serde_json::Value, key: &str, path: &str) -> &'a serde_json::Value {
    object
        .get(key)
        .unwrap_or_else(|| panic!("{path}: key {key:?} missing from the module output"))
}

/// Compare the document's `strategy` object with the interpreter's outcome
/// over [`COMPARED`].
pub fn assert_strategy_results_match(actual: &serde_json::Value, expected: &StrategyOutcome) {
    assert_every_field_is_classified(expected);
    let trades = field(actual, "trades", "trades")
        .as_array()
        .expect("trades is an array");
    assert_eq!(trades.len(), expected.trades.len(), "trade count");
    for (index, (got, want)) in trades.iter().zip(&expected.trades).enumerate() {
        let path = format!("trades[{index}]");
        assert_eq!(
            field(got, "entryId", &path),
            want.entry_id.as_str(),
            "{path}.entryId"
        );
        assert_eq!(
            field(got, "exitId", &path),
            want.exit_id.as_deref().unwrap_or(""),
            "{path}.exitId"
        );
        for (key, value) in [
            ("sign", want.sign),
            ("qty", want.qty),
            ("entryBar", f64::from(want.entry_bar)),
            ("exitBar", f64::from(want.exit_bar)),
            ("entryPrice", want.entry_price),
            ("exitPrice", want.exit_price),
            ("pnl", want.pnl),
            ("commission", want.commission),
        ] {
            assert_number(
                field(got, key, &path),
                value,
                &format!("trades[{index}].{key}"),
            );
        }
    }

    let equity = field(actual, "equity", "equity")
        .as_array()
        .expect("equity is an array");
    assert_eq!(equity.len(), expected.equity.len(), "equity length");
    for (bar, (got, want)) in equity.iter().zip(&expected.equity).enumerate() {
        assert_number(got, *want, &format!("equity[{bar}]"));
    }

    let position = field(actual, "position", "position");
    assert_number(
        field(position, "size", "position"),
        expected.position.size,
        "position.size",
    );
    assert_number(
        field(position, "avgPrice", "position"),
        expected.position.avg_price,
        "position.avgPrice",
    );

    for (key, value) in [
        ("netProfit", expected.net_profit),
        ("grossProfit", expected.gross_profit),
        ("grossLoss", expected.gross_loss),
        // Written as a float token (`3.0`), so compared as a number.
        ("closedTrades", f64::from(expected.closed_trades)),
        ("maxDrawdown", expected.max_drawdown),
        (
            "maxDrawdownPercent",
            expected
                .max_drawdown_percent
                .expect("the interpreter fills maxDrawdownPercent after a strategy run"),
        ),
        (
            "openEntryCommission",
            expected
                .open_entry_commission
                .expect("the interpreter fills openEntryCommission after a strategy run"),
        ),
        ("openProfit", expected.open_profit),
    ] {
        assert_number(field(actual, key, key), value, key);
    }

    // Written through the float printer (`0.0`), not as an integer token, so
    // `as_u64` would reject a correct value.
    let first = expected
        .first_retained_trade_index
        .expect("the interpreter fills firstRetainedTradeIndex after a strategy run");
    assert_eq!(
        field(actual, "firstRetainedTradeIndex", "firstRetainedTradeIndex").as_f64(),
        Some(f64::from(first)),
        "firstRetainedTradeIndex"
    );
}
