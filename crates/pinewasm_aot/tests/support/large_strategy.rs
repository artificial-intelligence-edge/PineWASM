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
//! scope comes near the 1,200-variables-per-scope limit, and it always emits
//! exactly [`PLOTS`] top-level plots, well under the 64-plot limit, whatever
//! the size. The default sizes vary the helpers and statements per helper.
//!
//! The default sizes use features the standalone strategy build accepts with the
//! signal slice on (the build the JavaScript binding makes): `ta.sma`,
//! `ta.ema`, `ta.crossover`, `ta.crossunder`, arithmetic, history references,
//! bounded `for` loops, `array.new_float` with push, shift, avg and stdev,
//! `strategy.entry`, `strategy.close` and `plot`. One display call,
//! `str.tostring(close)` in an order's `alert_message`, needs the slice.

/// Top-level `plot()` calls in every generated source.
pub const PLOTS: usize = 8;

/// The default sizes trade on moving-average crosses. The order workload
/// cycles through distinct entry, bracket and close sites.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Sparse,
    Orders,
    Weekly,
    FixedColor,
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

/// Opt in to the same many-site workload with or without a stateful
/// higher-timeframe request. Keep the original three-cell sweep unchanged.
pub const ORDERS: LargeStrategy = LargeStrategy {
    name: "orders",
    helpers: 128,
    statements_per_helper: 24,
    shape: Shape::Orders,
};

pub const WEEKLY: LargeStrategy = LargeStrategy {
    name: "weekly",
    shape: Shape::Weekly,
    ..ORDERS
};

/// Same script with the default color written literally for the strict
/// native route, which cannot carry a color input's identity.
pub const FIXED_COLOR: LargeStrategy = LargeStrategy {
    name: "fixed",
    shape: Shape::FixedColor,
    ..ORDERS
};

/// The size with this name, if any.
pub fn size_named(name: &str) -> Option<LargeStrategy> {
    SIZES
        .into_iter()
        .chain([ORDERS, WEEKLY, FIXED_COLOR])
        .find(|size| size.name == name)
}

/// The number of helper outputs plotted directly.
const PLOTTED_HELPERS: usize = PLOTS - 4;

impl LargeStrategy {
    /// Four groups let short agreement runs reach every order branch.
    #[cfg(test)]
    #[allow(dead_code)]
    pub fn sample(self) -> Self {
        Self {
            helpers: 4,
            statements_per_helper: 3,
            ..self
        }
    }

    /// The Pine v6 source for this size.
    pub fn source(&self) -> String {
        assert!(
            self.helpers >= PLOTTED_HELPERS,
            "{} helpers cannot fill {PLOTS} plots",
            self.helpers
        );
        assert!(self.statements_per_helper >= 1);
        if self.shape != Shape::Sparse {
            return self.order_source();
        }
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

impl LargeStrategy {
    /// Most slots read only their current value. A few have a deeper fixed
    /// read, and one has a dynamic lookback. Keep all the chains observable
    /// through a plot. Only one order group builds its messages per bar.
    fn order_source(self) -> String {
        use std::fmt::Write;

        let mut out = String::from(
            "//@version=6\nstrategy(\"Generated order sites\", initial_capital=10000)\n\
             rank = ta.percentile_nearest_rank(close, 2000, 75)\n",
        );
        out.push_str(if self.shape == Shape::FixedColor {
            "tint = color.blue\n"
        } else {
            "tint = input.color(color.blue, \"Line color\")\n"
        });
        if self.shape == Shape::Weekly {
            out.push_str(
                "countUp() =>\n    var int n = 0\n    if close > open\n        n += 1\n    n\n",
            );
            out.push_str("context = request.security(syminfo.tickerid, \"W\", countUp())\n");
        } else {
            out.push_str("context = bar_index\n");
        }
        writeln!(out, "phase = bar_index % {}", 24 * self.helpers).unwrap();
        for h in 0..self.helpers {
            writeln!(out, "chain{h}(float v0) =>").unwrap();
            for s in 1..=self.statements_per_helper {
                let prev = s - 1;
                let depth = match (h, s) {
                    (0, 1) => "bar_index % 17".to_owned(),
                    (1, 1) => "2000".to_owned(),
                    (_, 1) => (1 + h % 32).to_string(),
                    _ => "1".to_owned(),
                };
                writeln!(out, "    v{s} = (v{prev} + nz(v0[{depth}], v0)) * 0.5").unwrap();
            }
            writeln!(out, "    v{}", self.statements_per_helper).unwrap();
        }
        out.push_str("float total = 0.0\n");
        for h in 0..self.helpers {
            writeln!(
                out,
                "prefix{h} = input.string(\"Group {h}\", \"Label {h}\")"
            )
            .unwrap();
            writeln!(out, "value{h} = chain{h}(close)").unwrap();
            writeln!(out, "total += value{h}").unwrap();
            let start = h * 24;
            writeln!(out, "if phase >= {start} and phase < {}", start + 24).unwrap();
            writeln!(out, "    msg = prefix{h} + \" close \" + str.tostring(close) + \" value \" + str.tostring(value{h}) + \" rank \" + str.tostring(rank) + \" context \" + str.tostring(context)").unwrap();
            writeln!(out, "    if phase == {start}").unwrap();
            writeln!(
                out,
                "        strategy.entry(\"L{h}\", strategy.long, alert_message=\"Open \" + msg)"
            )
            .unwrap();
            writeln!(out, "        strategy.exit(\"X{h}\", \"L{h}\", profit=100, loss=250, alert_message=\"Exit \" + msg)").unwrap();
            writeln!(out, "    if phase == {}", start + 12).unwrap();
            writeln!(
                out,
                "        strategy.close(\"L{h}\", alert_message=\"Close \" + msg)"
            )
            .unwrap();
        }
        out.push_str("plot(total, color=tint)\nplot(rank)\nplot(context)\nplot(strategy.equity)\n");
        for h in 0..PLOTTED_HELPERS {
            writeln!(out, "plot(value{h})").unwrap();
        }
        out
    }
}

/// A feed for the pinned summary built from integer steps and exactly
/// rounded float arithmetic only. `support::synthetic_data` uses the host's
/// `sin` and `cos`, whose last bits differ between platform math libraries,
/// so a bit-exact pin over it holds on one platform only.
pub fn portable_data(n: usize) -> pinewasm_vm::MarketData {
    // A triangle wave in [-1, 1] with the given half period.
    fn triangle(i: usize, half: usize) -> f64 {
        let phase = i % (2 * half);
        let rise = if phase < half {
            phase
        } else {
            2 * half - phase
        };
        rise as f64 / half as f64 * 2.0 - 1.0
    }
    let mut data = pinewasm_vm::MarketData::default();
    for i in 0..n {
        let base = 100.0 + (i as f64) * 0.05 + triangle(i, 9) * 2.0 + triangle(i, 31) * 3.0;
        data.open.push(base);
        data.high.push(base + 1.0);
        data.low.push(base - 1.0);
        data.close.push(base + triangle(i, 5) * 0.5);
        data.volume.push(1000.0 + (i % 97) as f64 * 10.0);
        data.time
            .push(1_000_000_000_000 + i64::try_from(i).unwrap() * 86_400_000);
    }
    data
}
