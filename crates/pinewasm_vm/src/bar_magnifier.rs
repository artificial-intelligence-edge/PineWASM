//! The bar magnifier (`strategy(use_bar_magnifier = true)`): the prices that
//! the broker emulator walks inside a historical chart bar, read from
//! lower-timeframe bars that the host supplies in
//! [`MarketData::request_bars`]. See "Bar magnifier" in docs/runtime.md.

use std::ops::Range;
use std::sync::Arc;

use crate::{
    broker::high_comes_first, resample, timeframe_in_seconds, BarMagnifierReport, MarketData,
    RequestTimeframeBars, StandardPrices,
};

/// Instructions charged for each lower bar, one for each of its prices.
const UNITS_PER_LOWER_BAR: u64 = 4;

impl BarMagnifierReport {
    /// The report of a run over `bars` bars of a `chart` timeframe that got no
    /// lower bars.
    pub(crate) fn without_data(chart: &str, bars: usize) -> Self {
        let timeframe = magnifier_timeframe(chart);
        BarMagnifierReport {
            bars_without_data: timeframe.map_or(0, |_| bars as u32),
            timeframe: timeframe.map(str::to_string),
            ..Self::default()
        }
    }
}

/// The timeframe that the magnifier reads on a chart of `chart` bars, or
/// `None` for one-second charts and for text that is not a timeframe.
pub(crate) fn magnifier_timeframe(chart: &str) -> Option<&'static str> {
    // Each row starts at a chart timeframe, in seconds, and ends at the row
    // before it.
    const ROWS: [(i64, &str); 12] = [
        (604_800, "1D"),
        (259_200, "240"),
        (86_400, "60"),
        (14_400, "30"),
        (3_600, "10"),
        (1_800, "5"),
        (900, "2"),
        (600, "1"),
        (300, "30S"),
        (60, "10S"),
        (30, "5S"),
        (2, "1S"),
    ];
    // A blank chart timeframe is a day, as everywhere in the VM.
    if !chart.trim().is_empty() {
        resample::host_timeframe_key(chart)?;
    }
    let seconds = timeframe_in_seconds(chart);
    let row = ROWS.iter().find(|(from, _)| seconds >= *from)?;
    Some(row.1)
}

impl MarketData {
    /// The key of [`MarketData::request_bars`] that holds the bars of the
    /// magnifier timeframe, however the host spells it (`"1D"` or `"D"`).
    fn magnifier_key(&self) -> Option<&String> {
        let wanted = resample::host_timeframe_key(magnifier_timeframe(&self.timeframe)?);
        self.request_bars
            .keys()
            .find(|key| resample::host_timeframe_key(key) == wanted)
    }

    /// Whether the host supplies bars of the magnifier timeframe.
    pub(crate) fn has_magnifier_bars(&self) -> bool {
        self.magnifier_key().is_some()
    }

    /// Take the bars of the magnifier timeframe out of the request table. No
    /// request can read them, because they are below the chart timeframe, and
    /// what is left of the table is what requests and live ticks go by.
    pub(crate) fn take_magnifier_bars(&mut self) -> Option<RequestTimeframeBars> {
        let key = self.magnifier_key()?.clone();
        self.request_bars.remove(&key)
    }

    /// Where the lower bars of chart bar `bar` end: at its close, or at the
    /// next open when that comes first.
    fn magnified_end(&self, bar: usize) -> i64 {
        let (open, mut close) = (self.time_at(bar), self.time_close_at(bar));
        let day = 86_400_000;
        let width = close.saturating_sub(open);
        if self.time_close.is_empty() && width >= day && width % day == 0 {
            // Whole days are counted on the exchange's clock, so the day on
            // which that clock goes back is longer.
            let change = self.exchange_offset_at(open) - self.exchange_offset_at(close);
            close = close.saturating_add(change.max(0) * 1000);
        }
        if bar + 1 < self.bars() {
            close = close.min(self.time_at(bar + 1));
        }
        close
    }
}

/// The magnifier of one run: the supplied lower bars and what became of them.
pub(crate) struct BarMagnifier {
    feed: Option<Arc<RequestTimeframeBars>>,
    pub(crate) report: BarMagnifierReport,
}

impl BarMagnifier {
    pub(crate) fn new(chart: &str, feed: Option<RequestTimeframeBars>) -> Self {
        BarMagnifier {
            feed: feed.map(Arc::new),
            report: BarMagnifierReport::without_data(chart, 0),
        }
    }

    /// The path of chart bar `bar`, and its count in the report. The work is
    /// taken from `instructions` before a lower bar is read. `Err` when they do
    /// not cover it.
    pub(crate) fn path(
        &mut self,
        data: &MarketData,
        bar: usize,
        instructions: &mut u64,
    ) -> Result<Path, ()> {
        let default = Path::of_chart_bar(data, bar);
        if self.report.timeframe.is_none() {
            return Ok(default);
        }
        let lower = self.feed.as_ref().map(|feed| {
            // A lower bar belongs to the chart bar in which it opens.
            let from = data.time_at(bar);
            let end = data.magnified_end(bar);
            let first = feed.time.partition_point(|&open| open < from);
            (feed, first..feed.time.partition_point(|&open| open < end))
        });
        let Some((feed, bars)) = lower.filter(|(_, bars)| !bars.is_empty()) else {
            self.report.bars_without_data += 1;
            return Ok(default);
        };
        *instructions = (bars.len() as u64)
            .checked_mul(UNITS_PER_LOWER_BAR)
            .and_then(|work| instructions.checked_sub(work))
            .ok_or(())?;
        // The broker fills along the lower bars, so they have to agree with the
        // prices it uses, also when the chart shows others.
        let StandardPrices {
            open,
            high,
            low,
            close,
        } = data.broker_bar(bar);
        let path = LowerPath {
            feed: Arc::clone(feed),
            count: bars.len(),
            next: 0,
            reached: None,
            finished_volume: 0.0,
            open,
            high,
            low,
            close,
            volume: data.volume[bar],
            same: data.mintick / 2.0,
            bars,
        };
        if !path.matches() {
            self.report.bars_not_matching += 1;
            return Ok(default);
        }
        self.report.bars_magnified += 1;
        Ok(Path::Lower(path))
    }
}

/// The path of a bar from its open to its close. It visits the extreme nearer
/// the open first, and the low when both are equally near. Without an open,
/// the low comes first too.
pub(crate) fn ohlc_path(open: f64, high: f64, low: f64, close: f64) -> [f64; 4] {
    if high_comes_first(open, high, low) {
        [open, high, low, close]
    } else {
        [open, low, high, close]
    }
}

/// One price that the broker visits in a historical bar.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PathPoint {
    /// Where the price came from: the last known price of the path. Equal to
    /// `price` at an open: nothing traded between the price before it and this
    /// one.
    pub(crate) previous: f64,
    pub(crate) price: f64,
    /// The bar's volume up to this price.
    pub(crate) volume: f64,
    /// Which of the chart bar's own four steps this is, 0 to 3, for a script
    /// that sees other prices than the broker. Lower prices are spread evenly
    /// over the four steps.
    pub(crate) step: usize,
    pub(crate) first: bool,
    pub(crate) last: bool,
}

/// The prices that the broker visits in one historical bar, in order.
pub(crate) enum Path {
    /// The bar's own four prices. One that is not finite is missing.
    Chart {
        prices: [f64; 4],
        volume: f64,
        next: usize,
    },
    /// Four prices for each lower bar.
    Lower(LowerPath),
}

impl Path {
    pub(crate) fn of_chart_bar(data: &MarketData, bar: usize) -> Path {
        let prices = data.broker_bar(bar);
        Path::Chart {
            prices: ohlc_path(prices.open, prices.high, prices.low, prices.close),
            volume: data.volume[bar],
            next: 0,
        }
    }
}

impl Iterator for Path {
    type Item = PathPoint;

    fn next(&mut self) -> Option<PathPoint> {
        match self {
            Path::Chart {
                prices,
                volume,
                next,
            } => {
                let index = *next;
                let price = *prices.get(index)?;
                *next += 1;
                // Nothing trades at a missing price, so the move to this one
                // starts from the known price before it.
                let known = prices[..index].iter().rev().find(|price| price.is_finite());
                Some(PathPoint {
                    previous: known.copied().unwrap_or(price),
                    price,
                    volume: *volume * (index as f64 + 1.0) / 4.0,
                    step: index,
                    first: index == 0,
                    last: index == 3,
                })
            }
            Path::Lower(path) => path.next(),
        }
    }
}

/// The lower bars of one chart bar, read by index, with the chart bar's own
/// prices: the actual ones when the broker uses those.
pub(crate) struct LowerPath {
    feed: Arc<RequestTimeframeBars>,
    /// How many lower bars there are.
    count: usize,
    bars: Range<usize>,
    /// The next price, 0 to 3, of the first bar in `bars`.
    next: usize,
    /// The price before the next one.
    reached: Option<f64>,
    /// The volume of the lower bars before `bars`.
    finished_volume: f64,
    open: f64,
    high: f64,
    low: f64,
    close: f64,
    volume: f64,
    /// Two prices less than this apart are the same price.
    same: f64,
}

impl LowerPath {
    fn prices(&self, bar: usize) -> [f64; 4] {
        let feed = &self.feed;
        [
            feed.open[bar],
            feed.high[bar],
            feed.low[bar],
            feed.close[bar],
        ]
    }

    /// Whether the lower bars have the open, high, low and close of the chart
    /// bar, as the broker sees it. Bars that miss a part of it, are adjusted in another way or cover
    /// other trading hours would give fills at prices the chart does not show.
    fn matches(&self) -> bool {
        let same = |a: f64, b: f64| (a - b).abs() < self.same;
        let (mut high, mut low) = (f64::NEG_INFINITY, f64::INFINITY);
        for bar in self.bars.clone() {
            for price in self.prices(bar) {
                high = high.max(price);
                low = low.min(price);
            }
        }
        same(self.feed.open[self.bars.start], self.open)
            && same(high, self.high)
            && same(low, self.low)
            && same(self.feed.close[self.bars.end - 1], self.close)
    }

    /// `price`, or the chart bar's extreme when both are the same price, so
    /// that an order at the chart's high or low fills there.
    fn shown(&self, price: f64) -> f64 {
        [self.high, self.low]
            .into_iter()
            .find(|extreme| (price - extreme).abs() < self.same)
            .unwrap_or(price)
    }

    /// [`ohlc_path`] of a lower bar. As with prices, two distances from the open that
    /// differ by less than half a tick are the same, and then the low comes first. The
    /// difference is float noise.
    fn path_of(&self, open: f64, high: f64, low: f64, close: f64) -> [f64; 4] {
        if (open - low) - (high - open) >= self.same {
            [open, high, low, close]
        } else {
            [open, low, high, close]
        }
    }

    fn next(&mut self) -> Option<PathPoint> {
        let (bar, index) = (self.bars.start, self.next);
        if self.bars.is_empty() {
            return None;
        }
        let [open, high, low, close] = self.prices(bar);
        let first = index == 0 && self.reached.is_none();
        let last = index == 3 && self.bars.len() == 1;
        // The path starts and ends at the chart's own prices, so a market
        // order fills at the bar's open and the bar is marked at its close.
        let price = if first {
            self.open
        } else if last {
            self.close
        } else {
            self.shown(self.path_of(open, high, low, close)[index])
        };
        let lower_volume = self.feed.volume[bar];
        let traded = self.finished_volume + lower_volume * (index as f64 + 1.0) / 4.0;
        let volume = if last || !self.volume.is_finite() {
            self.volume
        } else {
            self.volume.min(traded)
        };
        // Nothing trades between two lower bars.
        let previous = self.reached.filter(|_| index > 0).unwrap_or(price);
        let visited = (self.count - self.bars.len()) * 4 + index;
        self.reached = Some(price);
        self.next = (index + 1) % 4;
        if self.next == 0 {
            self.finished_volume += lower_volume;
            self.bars.start += 1;
        }
        Some(PathPoint {
            previous,
            price,
            volume,
            step: visited / self.count,
            first,
            last,
        })
    }
}
