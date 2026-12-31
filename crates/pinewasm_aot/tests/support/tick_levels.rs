//! Exits whose level is a distance in ticks and that the market touches exactly
//! on bar 2. Shared by the suites that run them in the interpreter, as Compiled
//! WebAssembly, as Standalone WebAssembly and as a linked chart module.

use pinewasm_vm::{MarketData, RunOutcome};

pub struct Case {
    pub mintick: f64,
    side: &'static str,
    options: &'static str,
    exit: &'static str,
    /// Open, high, low, close.
    pub bars: [[f64; 4]; 4],
    /// Entry and exit price in ticks.
    ticks: [i32; 2],
}

const ABOVE: [[f64; 4]; 4] = [
    [10.2, 10.2, 10.2, 10.2],
    [10.2, 10.3, 10.1, 10.2],
    [10.2, 10.5, 10.1, 10.3],
    [10.3, 10.3, 10.3, 10.3],
];
const BELOW: [[f64; 4]; 4] = [
    [10.5, 10.5, 10.5, 10.5],
    [10.5, 10.6, 10.4, 10.5],
    [10.5, 10.6, 10.2, 10.4],
    [10.4, 10.4, 10.4, 10.4],
];

const fn case(
    side: &'static str,
    exit: &'static str,
    bars: [[f64; 4]; 4],
    ticks: [i32; 2],
) -> Case {
    Case {
        mintick: 0.1,
        side,
        options: "",
        exit,
        bars,
        ticks,
    }
}

pub const CASES: [Case; 10] = [
    case("long", "profit=3", ABOVE, [102, 105]),
    case("short", "loss=3", ABOVE, [102, 105]),
    case("long", "loss=3", BELOW, [105, 102]),
    case("short", "profit=3", BELOW, [105, 102]),
    case("long", "trail_points=3, trail_offset=1", ABOVE, [102, 104]),
    case("short", "trail_points=3, trail_offset=1", BELOW, [105, 103]),
    // A trail price that is never reached and whose tick count overflows.
    case(
        "long",
        "trail_price=1e308, trail_offset=1, stop=10.2",
        BELOW,
        [105, 102],
    ),
    // Best 10.5 on bar 1, three ticks above the low of bar 2.
    case(
        "long",
        "trail_price=10.4, trail_offset=3",
        [
            [10.3, 10.3, 10.3, 10.3],
            [10.3, 10.5, 10.3, 10.5],
            [10.5, 10.5, 10.2, 10.4],
            [10.4, 10.4, 10.4, 10.4],
        ],
        [103, 102],
    ),
    Case {
        options: ", backtest_fill_limits_assumption=3",
        ..case(
            "long",
            "limit=10.2",
            [
                [10.1, 10.1, 10.1, 10.1],
                [10.1, 10.1, 10.0, 10.1],
                [10.1, 10.5, 10.1, 10.2],
                [10.1, 10.1, 10.1, 10.1],
            ],
            [101, 102],
        )
    },
    // Between the second and the third tick: the level is the third.
    Case {
        mintick: 0.25,
        ..case(
            "long",
            "profit=2.3",
            [
                [100.0, 100.0, 100.0, 100.0],
                [100.0, 100.25, 99.75, 100.0],
                [100.0, 100.75, 99.75, 100.25],
                [100.25, 100.25, 100.25, 100.25],
            ],
            [400, 403],
        )
    },
];

impl Case {
    pub fn source(&self) -> String {
        format!(
            "//@version=6\nstrategy(\"Tick levels\", initial_capital=10000{})\nif bar_index == 0\n    strategy.entry(\"E\", strategy.{})\n    strategy.exit(\"X\", \"E\", {})\nplot(strategy.position_size)\n",
            self.options, self.side, self.exit
        )
    }

    /// The case's bars at the times of `template`.
    pub fn data(&self, template: &MarketData) -> MarketData {
        let column = |field: usize| self.bars.iter().map(|bar| bar[field]).collect();
        MarketData {
            open: column(0),
            high: column(1),
            low: column(2),
            close: column(3),
            volume: template.volume[..self.bars.len()].to_vec(),
            time: template.time[..self.bars.len()].to_vec(),
            mintick: self.mintick,
            ..template.clone()
        }
    }

    pub fn assert_filled(&self, outcome: &RunOutcome) {
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        let trades: Vec<_> = outcome
            .strategy
            .as_ref()
            .expect("strategy outcome")
            .trades
            .iter()
            .map(|trade| {
                (
                    trade.entry_bar,
                    trade.entry_price,
                    trade.exit_bar,
                    trade.exit_price,
                )
            })
            .collect();
        let [entry, exit] = self.ticks.map(|ticks| f64::from(ticks) * self.mintick);
        assert_eq!(trades, [(1, entry, 2, exit)], "{} {}", self.side, self.exit);
    }
}
