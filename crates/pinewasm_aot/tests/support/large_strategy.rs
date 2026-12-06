//! Deterministic large `strategy()` source for the cold-route benchmark
//! (`examples/large_strategy_bench.rs`) and its agreement tests
//! (`tests/large_strategy_routes.rs`).
//!
//! Not declared in `support/mod.rs`: each user includes this file with
//! `#[path = "support/large_strategy.rs"]`, so the other suites never compile
//! it.
//!
//! The source is a pure function of its [`LargeStrategy`] size: no clock and
//! no randomness. It spreads its declarations over helper functions, so no
//! scope comes near the 1,000-variables-per-scope limit, and it always emits
//! exactly [`PLOTS`] top-level plots, well under the 64-plot limit, whatever
//! the size. Only the number of helpers and the statements in each one grow.
//!
//! The features are ones the standalone strategy build accepts with the
//! signal slice on (the build the JavaScript binding makes): `ta.sma`,
//! `ta.ema`, `ta.crossover`, `ta.crossunder`, arithmetic, history references,
//! bounded `for` loops, `array.new_float` with push, shift, avg and stdev,
//! `strategy.entry`, `strategy.close` and `plot`. One display call,
//! `str.tostring(close)` in an order's `alert_message`, needs the slice.

/// Top-level `plot()` calls in every generated source.
pub const PLOTS: usize = 8;

/// The order pattern. Only one exists: entries and exits on fast/slow
/// moving-average crosses, so the strategy places few orders and the
/// per-order memory reservation stays small on long feeds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Sparse,
}

/// One generated size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LargeStrategy {
    pub name: &'static str,
    pub helpers: usize,
    pub statements_per_helper: usize,
    pub shape: Shape,
}

pub const SMALL: LargeStrategy = LargeStrategy {
    name: "small",
    helpers: 8,
    statements_per_helper: 12,
    shape: Shape::Sparse,
};

pub const MEDIUM: LargeStrategy = LargeStrategy {
    name: "medium",
    helpers: 40,
    statements_per_helper: 25,
    shape: Shape::Sparse,
};

pub const LARGE: LargeStrategy = LargeStrategy {
    name: "large",
    helpers: 160,
    statements_per_helper: 30,
    shape: Shape::Sparse,
};

pub const SIZES: [LargeStrategy; 3] = [SMALL, MEDIUM, LARGE];

/// The size with this name, if any.
pub fn size_named(name: &str) -> Option<LargeStrategy> {
    SIZES.into_iter().find(|size| size.name == name)
}

/// The helper outputs plotted directly; the other plots are the two moving
/// averages, the helper total and `strategy.equity`.
const PLOTTED_HELPERS: usize = PLOTS - 4;

impl LargeStrategy {
    /// The Pine v6 source for this size.
    pub fn source(&self) -> String {
        assert!(
            self.helpers >= PLOTTED_HELPERS,
            "{} helpers cannot fill {PLOTS} plots",
            self.helpers
        );
        assert!(self.statements_per_helper >= 1);
        let Shape::Sparse = self.shape;
        let mut out = String::new();
        out.push_str("//@version=6\n");
        out.push_str(&format!(
            "strategy(\"Generated {} strategy\", initial_capital = 10000)\n\n",
            self.name
        ));
        for h in 0..self.helpers {
            self.push_helper(&mut out, h);
        }
        // Each helper is called once, on a source that varies with its index,
        // so every call site keeps its own TA and `var` state.
        const SOURCES: [&str; 4] = ["close", "open", "hl2", "(high + low + close) / 3"];
        for h in 0..self.helpers {
            out.push_str(&format!("x{h} = h{h}({})\n", SOURCES[h % SOURCES.len()]));
        }
        out.push_str("float total = 0.0\n");
        for h in 0..self.helpers {
            out.push_str(&format!("total += nz(x{h})\n"));
        }
        out.push_str("fast = ta.sma(close, 5)\n");
        out.push_str("slow = ta.sma(close, 20)\n");
        out.push_str("if ta.crossover(fast, slow)\n");
        out.push_str(
            "    strategy.entry(\"L\", strategy.long, alert_message = str.tostring(close))\n",
        );
        out.push_str("if ta.crossunder(fast, slow)\n");
        out.push_str("    strategy.close(\"L\")\n");
        out.push_str("plot(fast)\nplot(slow)\nplot(total)\nplot(strategy.equity)\n");
        for h in 0..PLOTTED_HELPERS {
            out.push_str(&format!("plot(x{h})\n"));
        }
        out
    }

    /// One helper: a chain of statements, each reading the previous value,
    /// cycling through five statement kinds.
    fn push_helper(&self, out: &mut String, h: usize) {
        out.push_str(&format!("h{h}(float src) =>\n"));
        out.push_str("    float v0 = src\n");
        for s in 1..=self.statements_per_helper {
            let prev = s - 1;
            // Lengths vary with the helper and statement index but stay small,
            // so history depth and TA windows stay bounded.
            let len = 3 + (h * 7 + s * 3) % 18;
            match (h + s) % 5 {
                0 => out.push_str(&format!("    v{s} = ta.sma(v{prev}, {len})\n")),
                1 => out.push_str(&format!("    v{s} = ta.ema(v{prev}, {len})\n")),
                2 => out.push_str(&format!(
                    "    v{s} = (v{prev} + nz(v{prev}[{}], v{prev})) * 0.5 + (src - src[1]) * 0.25\n",
                    1 + s % 4
                )),
                3 => {
                    out.push_str(&format!("    float s{s} = 0.0\n"));
                    out.push_str(&format!("    for i = 0 to {}\n", 2 + s % 4));
                    out.push_str(&format!("        s{s} += nz(src[i])\n"));
                    out.push_str(&format!(
                        "    v{s} = v{prev} * 0.75 + s{s} / {}.0 * 0.25\n",
                        3 + s % 4
                    ));
                }
                _ => {
                    out.push_str(&format!("    var a{s} = array.new_float(0)\n"));
                    out.push_str(&format!("    array.push(a{s}, nz(v{prev}, src))\n"));
                    out.push_str(&format!("    if array.size(a{s}) > {len}\n"));
                    out.push_str(&format!("        array.shift(a{s})\n"));
                    out.push_str(&format!(
                        "    v{s} = array.avg(a{s}) + nz(array.stdev(a{s})) * 0.1\n"
                    ));
                }
            }
        }
        out.push_str(&format!("    v{}\n\n", self.statements_per_helper));
    }
}
