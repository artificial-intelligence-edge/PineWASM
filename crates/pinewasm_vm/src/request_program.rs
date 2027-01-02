//! Requested expressions that run as programs of their own.
//!
//! `request.security(symbol, timeframe, expression)` evaluates `expression` on
//! the bars of `timeframe`. An expression that the compiler turned into a
//! program ([`pinewasm_csil::CsilProgram::request_programs`]) runs here like a
//! script on a chart of that timeframe: the same engine, with its own variables,
//! history and indicator state. Each of its plots is one requested value, mapped
//! back onto the chart's bars like every other requested series.
//!
//! While live ticks can follow, the engine is kept between them, with the state
//! that the last requested bar started from. A tick then runs that bar again,
//! and each requested bar that has opened since, as it would on a chart of the
//! requested timeframe. The kept engines share the memory and the collection
//! elements of the script ([`KeptRuns`]).
//!
//! The programs of `request.security_lower_tf` run on lower-timeframe bars that the host
//! supplies instead ([`intrabars`]).

use std::{collections::HashMap, sync::Arc};

use pinewasm_csil::{CsilInstr, CsilProgram, InputValue, Lane};
use pinewasm_hir::BuiltinSeries;
use pinewasm_mir::{heap::Heap, Value};
use pinewasm_tz::{DaySession, SessionShape};

use crate::{
    missing_value,
    resample::{self, CalendarAlignment, FeedScan, Gaps, HtfBar, Lookahead, Resampled},
    session::{timeframe_from_seconds, timeframe_in_seconds},
    value_as_f64, GcThresholds, MarketData, RunOptions, RuntimeError, RuntimeErrorKind,
    SecurityTimeframe, StateSnapshot, Vm, RESAMPLE_CACHE_ENTRY_RESERVATION_BYTES,
    RESAMPLE_CACHE_RESERVATION_BYTES_PER_BAR,
};

mod intrabars;

pub(crate) use intrabars::IntrabarMemo;

const DAY_SECONDS: i64 = 86_400;

/// From here on a float does not hold every int, and an int result travels as one.
const INEXACT_INTS: f64 = (1_u64 << 53) as f64;

/// `elements` less one, rounded down to five binary digits. A tick can give a kept run a
/// slightly different number of elements, and the run goes on only where it would have
/// collected its garbage on the same bars with that one
/// ([`RequestProgramRun::set_elements`]). Rounded, the number is the same for most ticks.
fn rounded(elements: usize) -> usize {
    let below = elements.saturating_sub(1);
    let digits = below.checked_ilog2().unwrap_or(0);
    let dropped = digits.saturating_sub(4);
    below >> dropped << dropped
}

/// Whether the rounded number decides after a collection that leaves `live` elements of a
/// program that may hold `elements`: it leaves the program at least half of the room that
/// `elements` does. Below that the program would be collected far too often, and on every
/// bar once it keeps more than the rounded number.
fn rounded_decides(elements: usize, live: usize) -> bool {
    live.saturating_add(elements) <= rounded(elements).saturating_mul(2)
}

/// The element budget that decides when a program that may hold `elements` collection
/// elements collects its garbage next, after a collection that leaves `live`.
pub(crate) fn collector_budget(elements: usize, live: usize) -> usize {
    if rounded_decides(elements, live) {
        rounded(elements)
    } else {
        elements
    }
}

/// When the garbage of a new run that may hold `elements` collection elements is due.
fn first_due(elements: usize) -> GcThresholds {
    GcThresholds::fresh(&Heap::with_limit(rounded(elements)))
}

/// A request program, shared by its runs.
pub(crate) struct SharedProgram {
    /// Its input declarations have the numbers of the script's inputs, which is what
    /// an error names.
    program: Arc<CsilProgram>,
    reads_timenow: bool,
    reads_close: bool,
    /// The prices that it reads, if it runs on lower-timeframe bars.
    prices: intrabars::PriceSet,
}

fn reads_series(program: &CsilProgram, series: BuiltinSeries) -> bool {
    let mut code = program.functions.iter().flat_map(|function| &function.code);
    code.any(|instruction| {
        matches!(
            instruction,
            CsilInstr::ReadBuiltin { source, .. } | CsilInstr::ReadBuiltinDynamic { source }
                if *source == series
        )
    })
}

/// One way a request program is read: everything that decides its values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct RequestProgramRead {
    pub(crate) program: u32,
    pub(crate) timeframe: SecurityTimeframe,
    pub(crate) gaps_on: bool,
    pub(crate) lookahead_on: bool,
    /// How many of the last bars of the history it sees. Zero is all of them.
    pub(crate) limit: u32,
}

/// The values of one [`RequestProgramRead`], by output, on the chart bars from
/// `first` on. On a live tick that is the tick's bar alone.
pub(crate) struct RequestProgramSeries {
    first: usize,
    outputs: Vec<Vec<Option<f64>>>,
}

/// Which chart bars have run on live ticks.
#[derive(Clone, Debug)]
pub(crate) struct LiveBars {
    /// The first one: the bar after the history, or the last bar of the history
    /// when a tick ran that one again.
    first: usize,
    /// The bars that ran as history.
    history: usize,
    /// For each live bar, whether its last tick was also its first.
    ran_once: Vec<bool>,
    /// For each live bar, the clock that its last tick supplied or took over from
    /// an earlier tick. `None` for a bar that was over before any tick supplied
    /// one. Empty until then.
    clocks: Vec<Option<i64>>,
}

impl LiveBars {
    pub(crate) fn new(first: usize, history: usize) -> Self {
        LiveBars {
            first,
            history,
            ran_once: Vec::new(),
            clocks: Vec::new(),
        }
    }

    /// Note a tick on chart bar `bar`.
    pub(crate) fn tick(&mut self, bar: usize, is_new: bool) {
        let at = bar - self.first;
        self.ran_once.resize(at + 1, true);
        self.ran_once[at] = is_new;
    }

    /// How many cells [`Self::set_clock`] adds for a tick on chart bar `bar`.
    pub(crate) fn new_clock_cells(&self, bar: usize, supplied: bool) -> usize {
        if !supplied && !self.has_clock() {
            return 0;
        }
        (bar - self.first + 1).saturating_sub(self.clocks.len())
    }

    /// Note the clock of a tick on chart bar `bar`. A tick that supplies none keeps
    /// the last one.
    pub(crate) fn set_clock(&mut self, bar: usize, supplied: Option<i64>) {
        let clock = supplied.or(self.clocks.last().copied().flatten());
        if clock.is_some() {
            let at = bar - self.first;
            self.clocks.resize(at + 1, None);
            self.clocks[at] = clock;
        }
    }

    /// Whether a tick has supplied a clock.
    pub(crate) fn has_clock(&self) -> bool {
        !self.clocks.is_empty()
    }

    /// The clock that the last tick of chart bar `bar` supplied or took over.
    fn clock(&self, bar: usize) -> Option<i64> {
        let at = bar.checked_sub(self.first)?;
        self.clocks.get(at).copied().flatten()
    }

    /// `timenow` when chart bar `bar` ran for the last time. `close` gives the close
    /// of a chart bar, and `run_clock` is the run's own clock.
    pub(crate) fn timenow(
        &self,
        close: impl Fn(usize) -> i64,
        run_clock: Option<i64>,
        bar: usize,
    ) -> i64 {
        let ended = if bar < self.first {
            self.history.saturating_sub(1)
        } else {
            bar
        };
        self.clock(bar)
            .or(run_clock)
            .unwrap_or_else(|| close(ended))
    }
}

/// The engines of request programs that are kept between live ticks.
#[derive(Default)]
pub(crate) struct KeptRuns {
    runs: HashMap<RequestProgramRead, KeptRun>,
    #[cfg(test)]
    collection_visits: usize,
    newest: Option<RequestProgramRead>,
    /// Totals for runs in the map only. An engine leaves before it runs again.
    bytes: usize,
    elements: usize,
    /// The chart bar on which each request was first read, and the collection
    /// elements that the script left there ([`Vm::request_elements`]).
    first_reads: HashMap<RequestProgramRead, (usize, usize)>,
}

/// Read order lets us evict the last read in constant time even when a tick
/// skips requests or reads them in a different order.
struct KeptRun {
    run: Box<RequestProgramRun>,
    older: Option<RequestProgramRead>,
    newer: Option<RequestProgramRead>,
    /// All older entries were visited too. Re-insertion starts a new visit.
    checked: bool,
}

#[cfg(test)]
impl KeptRuns {
    /// How many engines are kept, after checking the incremental totals and
    /// both directions of the chain against them.
    pub(crate) fn checked_len(&self) -> usize {
        let mut newer = None;
        let mut next = self.newest;
        let mut checked = false;
        let (mut bytes, mut elements, mut count) = (0, 0, 0);
        while let Some(read) = next {
            let entry = &self.runs[&read];
            let () = assert_eq!(entry.newer, newer);
            let () = assert!(
                !checked || entry.checked,
                "unchecked run after checked suffix"
            );
            checked = entry.checked;
            bytes += entry.run.vm.bytes_reserved;
            elements += entry.run.vm.heap.stored_elements();
            count += 1;
            let () = assert!(count <= self.runs.len());
            next = entry.older;
            newer = Some(read);
        }
        let () = assert_eq!(
            (bytes, elements, count),
            (self.bytes, self.elements, self.runs.len())
        );
        count
    }
}

impl KeptRuns {
    fn keep(&mut self, read: RequestProgramRead, run: Box<RequestProgramRun>) {
        // The engine ran within the remaining reservation. The element
        // total can temporarily exceed the script's limit until we trim it.
        self.bytes += run.vm.bytes_reserved;
        self.elements += run.vm.heap.stored_elements();
        let older = self.newest.replace(read);
        if let Some(previous) = older {
            self.runs.get_mut(&previous).expect("last kept run").newer = Some(read);
        }
        let replaced = self.runs.insert(
            read,
            KeptRun {
                run,
                older,
                newer: None,
                checked: false,
            },
        );
        let () = debug_assert!(replaced.is_none());
    }

    fn take(&mut self, read: RequestProgramRead) -> Option<Box<RequestProgramRun>> {
        let KeptRun {
            run, older, newer, ..
        } = self.runs.remove(&read)?;
        if let Some(key) = older {
            self.runs.get_mut(&key).expect("older kept run").newer = newer;
        }
        if let Some(key) = newer {
            self.runs.get_mut(&key).expect("newer kept run").older = older;
        } else {
            self.newest = older;
        }
        self.bytes -= run.vm.bytes_reserved;
        self.elements -= run.vm.heap.stored_elements();
        Some(run)
    }

    /// A script usually reads its requests in the same order on every tick,
    /// so the last one read is usually needed again last.
    fn give_up(&mut self, count: usize) -> bool {
        let any = self.newest.is_some();
        for _ in 0..count {
            let Some(read) = self.newest else { break };
            self.take(read);
        }
        any
    }

    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }

    pub(crate) fn elements(&self) -> usize {
        self.elements
    }

    #[cfg(test)]
    pub(crate) fn garbage_due(&self) -> Vec<[usize; 3]> {
        let runs = self.runs.values().map(|entry| {
            let run = &entry.run;
            let heap = &run.vm.heap;
            let due = run.vm.gc_due.elements;
            [heap.live_elements(), heap.max_elements(), due]
        });
        runs.collect()
    }

    #[cfg(test)]
    pub(crate) fn count_collection_visits(&mut self) -> usize {
        let before = self.collection_visits;
        self.free_garbage();
        self.collection_visits - before
    }

    /// Free the garbage of those that have run a bar since this was done last. They still
    /// collect, and reach a limit, on the bars on which they would have without this
    /// ([`Heap::free_ahead`]).
    fn free_garbage(&mut self) {
        // New entries are always at the front. Under sustained pressure we
        // visit each insertion once, even if every read needs a collection.
        let mut next = self.newest;
        while let Some(key) = next {
            let entry = self.runs.get_mut(&key).expect("kept run");
            #[cfg(test)]
            {
                self.collection_visits += 1;
            }
            if entry.checked {
                break;
            }
            entry.checked = true;
            next = entry.older;
            let run = &mut entry.run;
            if run.tidy {
                continue;
            }
            // Between two bars nothing but the roots refers to an object, and what
            // the next tick on the last bar goes back to.
            let mut roots = run.vm.gc_roots();
            if let Some(start) = run.last.as_ref().and_then(|last| last.start.as_ref()) {
                run.vm.push_rollback_roots(start, &mut roots);
            }
            let before = run.vm.heap.stored_elements();
            run.vm.heap.free_ahead(&roots);
            self.elements -= before - run.vm.heap.stored_elements();
            run.tidy = true;
        }
    }

    /// A tick runs chart bar `bar`, perhaps again. A first read there is undone, unless its
    /// program is `kept`.
    pub(crate) fn forget_first_reads(
        &mut self,
        bar: usize,
        kept: impl Fn(&RequestProgramRead) -> bool,
    ) {
        let first_reads = &mut self.first_reads;
        first_reads.retain(|read, (first, _)| *first != bar || kept(read));
    }
}

/// Builds the engine of a request program that may hold so many collection elements. What
/// that takes is charged to the budget.
type MakeRun<'a> =
    &'a dyn Fn(&mut Vm, &mut u64, usize) -> Result<Box<RequestProgramRun>, RuntimeError>;

/// What a request program's run takes from the chart that requests it.
pub(crate) struct RequestingChart {
    /// `timeframe.main_period`.
    pub(crate) main_period: String,
    /// `timenow` on the requested bar that runs.
    pub(crate) timenow: i64,
    /// `timenow` of each requested bar, while one runs whose clock a tick has
    /// supplied. On every other bar `timenow[n]` is the bar's own `timenow`.
    pub(crate) recorded: Option<Arc<Vec<i64>>>,
    /// When the first requested bar opens whose trading day is not known
    /// ([`trading_days`]).
    pub(crate) undated: Option<i64>,
    /// The script's own `max_collection_elements`.
    pub(crate) max_elements: usize,
    /// On lower-timeframe bars: `hl2`, `hlc3`, `ohlc4` and `hlcc4` as the host supplies
    /// them. One that the program does not read has none.
    pub(crate) averages: Option<Box<[Option<Vec<f64>>; 4]>>,
}

/// A request program's engine between two reads.
pub(crate) struct RequestProgramRun {
    vm: Vm,
    /// Whether its garbage has been freed since it last ran a bar
    /// ([`KeptRuns::free_garbage`]).
    tidy: bool,
    /// The requested bar that ran last.
    last: Option<LastBar>,
    /// Which lower-timeframe bars ran, for a program that runs on those.
    rows: Option<intrabars::RanRows>,
}

/// The requested bar that ran last: what it ran on, and what it started from.
struct LastBar {
    bar: usize,
    ran: BarRun,
    /// `None` when no live tick can follow.
    start: Option<StateSnapshot>,
}

/// One requested bar, as one run of it sees it.
#[derive(Clone, Debug)]
struct BarRun {
    prices: HtfBar,
    /// `timenow`, for a program that reads it.
    timenow: Option<i64>,
    /// Whether a tick supplied that clock. Then `timenow[n]` counts requested bars.
    clocked: bool,
    is_live: bool,
    is_new: bool,
}

impl BarRun {
    /// Whether two runs of a bar are the same, bit for bit.
    fn same(&self, other: &BarRun) -> bool {
        let state = |run: &BarRun| {
            let clock = (run.timenow, run.clocked);
            (run.prices.time, clock, run.is_live, run.is_new)
        };
        price_bits(&self.prices) == price_bits(&other.prices) && state(self) == state(other)
    }
}

fn price_bits(bar: &HtfBar) -> [u64; 5] {
    [bar.open, bar.high, bar.low, bar.close, bar.volume].map(f64::to_bits)
}

/// The requested bars of one read, and how each of them runs. Bar 0 is the first bar of
/// the read's window, and everything but `buckets` counts from there.
struct Requested {
    /// All requested bars, which place the values on the chart's bars.
    buckets: Resampled,
    /// How many of them come before the window.
    start: usize,
    /// Each bar's closing time, if its clock is known.
    closes: Vec<i64>,
    /// The trading day of each bar, if the host supplies them for the chart's bars
    /// and they tell every requested bar's ([`trading_days`]).
    trading_day: Vec<i64>,
    /// When the first bar opens whose trading day they do not tell.
    undated: Option<i64>,
    /// `timenow` when each bar ran for the last time, for a program that reads it.
    /// On a live bar it is the clock of its last chart bar ([`LiveBars::timenow`]). On
    /// a bar that ran as history it is the run's clock, or the close of the history's
    /// last bar. It follows from the bars and the supplied clocks alone, so a program
    /// that has to run them again finds the same.
    timenow: Option<Arc<Vec<i64>>>,
    /// How many of the bars the chart's history has.
    known: usize,
    /// The first bar that holds a live chart bar.
    live_from: Option<usize>,
    /// Whether the last bar runs for the first time, as every bar of a history.
    last_is_new: bool,
}

/// Without an authoritative feed, only derive a requested clock on a
/// continuous UTC grid. An overnight trading day, a shortened bar or a
/// multi-day chart can cross a boundary that the open alone cannot identify.
/// Never use prices or the absence of a later trade to infer an early close.
pub(super) fn continuous_closes(
    feed: &MarketData,
    seconds: i64,
    calendar: CalendarAlignment,
    buckets: &Resampled,
) -> Option<Vec<i64>> {
    use pinewasm_tz::TimeZone;
    const DAY: i64 = DAY_SECONDS * 1000;
    let utc = match feed.exchange_zone() {
        TimeZone::Fixed(offset) => offset == 0,
        TimeZone::Rules(zone) => zone.constant_offset() == Some(0),
    };
    let chart_width = timeframe_in_seconds(&feed.timeframe).checked_mul(1000)?;
    let width = seconds.checked_mul(1000)?;
    if !utc
        || feed.session_shape() != SessionShape::Continuous(None)
        || chart_width <= 0
        || chart_width > DAY
        || DAY % chart_width != 0
        || width < chart_width
        || (calendar == CalendarAlignment::Fixed && (width > DAY || width % chart_width != 0))
    {
        return None;
    }
    for i in 0..feed.bars() {
        let open = feed.time_at(i);
        if open.rem_euclid(chart_width) != 0
            || feed.time_close_at(i) != open.checked_add(chart_width)?
            || feed
                .trading_day
                .get(i)
                .is_some_and(|day| day.div_euclid(DAY) != open.div_euclid(DAY))
        {
            return None;
        }
    }
    buckets
        .bars
        .iter()
        .map(|bar| {
            let end = match calendar {
                CalendarAlignment::Fixed => {
                    pinewasm_tz::midnight_grid_end(&TimeZone::Fixed(0), bar.time, width)
                }
                CalendarAlignment::Weeks(_) | CalendarAlignment::Months(_) => {
                    resample::calendar_bucket_dates(feed, seconds, calendar, bar.last_chart_bar)?
                        .1
                        .checked_mul(DAY)?
                }
            };
            (end >= feed.time_close_at(bar.last_chart_bar)).then_some(end)
        })
        .collect()
}

impl Requested {
    /// Group the bars of `feed` for `timeframe`. `chart` is the chart that
    /// reads them now. The window has the last `limit` bars of the history, or all bars
    /// if that is zero. `history` is how many the history has, where `feed` ends before it.
    #[allow(clippy::too_many_arguments)] // What the read, the program and the chart say.
    fn new(
        feed: &MarketData,
        timeframe: SecurityTimeframe,
        chart: &ChartState<'_>,
        reads_timenow: bool,
        reads_close: bool,
        limit: u32,
        history: Option<usize>,
    ) -> Self {
        let (seconds, calendar, chart_relative) = timeframe;
        let mut buckets = Vm::security_buckets(feed, seconds, calendar, chart_relative);
        // A host's requested bar that opens after the last chart bar is not
        // here yet.
        let bars = buckets.bucket_of.last().map_or(0, |last| last + 1);
        buckets.bars.truncate(bars);
        let mut closes = if chart_relative {
            feed.time_close.clone()
        } else {
            resample::supplied_closes(feed, seconds, calendar, &buckets)
        };
        // The chart's own bars have no lane without the host's: a lane counts as
        // supplied, and the requested feed works out the same closes itself.
        if reads_close && !chart_relative && closes.is_empty() {
            // Only the timestamps: when a value appears is the same
            // whether or not the expression reads its bar's close.
            closes = continuous_closes(feed, seconds, calendar, &buckets).unwrap_or_default();
        }
        let of = &buckets.bucket_of;
        let live = chart.live;
        let live_from = live.map(|live| of[live.first]);
        let chart_history = live.map_or(feed.bars(), |live| live.history);
        let history_end = chart_history.saturating_sub(1);
        let known = if chart_history == 0 {
            0
        } else {
            of[history_end] + 1
        };
        let start = match limit {
            0 => 0,
            _ => history.unwrap_or(known).saturating_sub(limit as usize),
        };
        closes.drain(..start.min(closes.len()));
        let (trading_day, undated) = match trading_days(feed, &buckets, seconds, start) {
            Ok(days) => (days, None),
            Err(open) => (Vec::new(), Some(open)),
        };
        let timenow = |bucket: usize| {
            let last = buckets.bars[bucket].last_chart_bar;
            let is_live = live_from.is_some_and(|first| bucket >= first);
            match live.filter(|_| is_live) {
                Some(live) => live.timenow(|bar| feed.time_close_at(bar), chart.run_clock, last),
                None => (chart.run_clock).unwrap_or_else(|| feed.time_close_at(history_end)),
            }
        };
        let last_chart_bar = feed.bars().saturating_sub(1);
        let opened = last_chart_bar == 0 || of[last_chart_bar - 1] != of[last_chart_bar];
        Requested {
            closes,
            trading_day,
            undated,
            timenow: reads_timenow.then(|| Arc::new((start..bars).map(timenow).collect())),
            known: known.saturating_sub(start),
            live_from: live_from.map(|first| first.saturating_sub(start)),
            last_is_new: live.is_none() || (chart.bar_is_new && opened),
            buckets,
            start,
        }
    }

    /// The bars that the program sees. There are none while a replay is before them.
    fn window(&self) -> &[HtfBar] {
        self.buckets.bars.get(self.start..).unwrap_or_default()
    }

    fn bars(&self) -> usize {
        self.window().len()
    }

    /// The place in the window of requested bar `bucket`.
    fn in_window(&self, bucket: usize) -> Option<usize> {
        bucket.checked_sub(self.start)
    }

    /// How requested bar `bar` runs: the last one as the chart's bar stands
    /// now, and one before it as it ended.
    fn run_of(&self, bar: usize, live: Option<&LiveBars>) -> BarRun {
        let is_live = self.live_from.is_some_and(|first| bar >= first);
        let is_new = if bar + 1 == self.bars() {
            self.last_is_new
        } else {
            !is_live || self.ran_once(bar, live)
        };
        let last = self.window()[bar].last_chart_bar;
        let clocked = is_live && live.is_some_and(|live| live.clock(last).is_some());
        BarRun {
            prices: self.window()[bar].clone(),
            timenow: self.timenow.as_ref().map(|timenow| timenow[bar]),
            clocked: clocked && self.timenow.is_some(),
            is_live,
            is_new,
        }
    }

    /// Whether live bar `bar`, which is over, had only one tick.
    fn ran_once(&self, bar: usize, live: Option<&LiveBars>) -> bool {
        let last = self.window()[bar].last_chart_bar;
        let alone = last == 0 || self.buckets.bucket_of[last - 1] != self.start + bar;
        alone
            && live.is_none_or(|live| {
                let at = last.checked_sub(live.first);
                at.is_none_or(|at| live.ran_once.get(at).copied().unwrap_or(true))
            })
    }
}

/// The trading day on which each requested bar of `seconds` opens, where the host
/// supplies those of the chart's bars, from bar `start` on. `Err` with the open of the
/// first of them whose day they do not tell.
///
/// The first chart bar that a requested bar holds tells it when it opens with the
/// requested bar, or when that is a daily one. A bar that the host supplies can hold no
/// such chart bar. Its day is then known where the chart bars on both sides of its open
/// have the same one, and in a session of one period within one local day, where it is
/// the date. In every other session an evening can belong to the next day, and a day
/// can start at any hour.
pub(super) fn trading_days(
    feed: &MarketData,
    buckets: &Resampled,
    seconds: i64,
    start: usize,
) -> Result<Vec<i64>, i64> {
    let mut days = Vec::new();
    if feed.trading_day.is_empty() {
        return Ok(days);
    }
    let of = &buckets.bucket_of;
    let session = feed.day_session();
    // The first chart bar in the requested bar or after it.
    let mut after = 0;
    for (bucket, bar) in buckets.bars.iter().enumerate().skip(start) {
        while of[after] < bucket {
            after += 1;
        }
        let next = feed.trading_day[after];
        let tells = feed.time_at(after) == bar.time || seconds == DAY_SECONDS;
        let between = after > 0 && feed.trading_day[after - 1] == next;
        let day = if (of[after] == bucket && tells) || between {
            Some(next)
        } else {
            session.and_then(|session| session_date(feed, session, bar.time, seconds))
        };
        let day = day.filter(|day| days.last().is_none_or(|last| last <= day));
        days.push(day.ok_or(bar.time)?);
    }
    Ok(days)
}

/// The date of a bar of `seconds` that opens at `open`, in `session`. A daily bar, or a
/// longer one, can be stamped at 00:00 UTC or at local midnight.
fn session_date(feed: &MarketData, session: DaySession, open: i64, seconds: i64) -> Option<i64> {
    let zone = feed.exchange_zone();
    if seconds < DAY_SECONDS {
        return (session.holds(&zone, open)).then(|| feed.fallback_trading_day_for_time(open));
    }
    let hours = session.hours();
    let day = hours.date_of(&zone, open);
    (hours.trades_on(day)).then(|| day.saturating_mul(DAY_SECONDS * 1000))
}

/// What decides how the requested bars run on the chart's current bar.
struct ChartState<'a> {
    live: Option<&'a LiveBars>,
    bar_is_new: bool,
    /// [`RunOptions::time_now`].
    run_clock: Option<i64>,
}

impl RequestProgramRun {
    /// Let the program hold `elements` collection elements from now on. Returns whether
    /// this run can go on with that limit, because it would have been the same with it from
    /// its first bar on: it has never held more, and its garbage was collected on the same
    /// bars.
    fn set_elements(&mut self, elements: usize) -> bool {
        let heap = &self.vm.heap;
        let (limit, most) = (heap.max_elements(), heap.most_elements());
        if elements == limit {
            return true;
        }
        if most > elements {
            return false;
        }
        // The run never held so much that one of the two numbers itself decided.
        let same = rounded(limit) == rounded(elements)
            && rounded_decides(limit, most)
            && rounded_decides(elements, most);
        if !same {
            // A budget does not count before the first collection is due.
            let (due, next_due) = (first_due(limit), first_due(elements));
            if self.vm.gc_due != due || most >= due.elements.min(next_due.elements) {
                return false;
            }
            self.vm.gc_due = next_due;
        }
        self.vm.heap.set_max_elements(elements);
        if let Some(start) = self.last.as_mut().and_then(|last| last.start.as_mut()) {
            start.base.heap.set_max_elements(elements);
        }
        true
    }

    /// Whether this run can go on with `requested`: every bar before its last one
    /// is unchanged, including its closing time and trading day.
    fn continues(&self, requested: &Requested) -> bool {
        let Some(last) = self.last.as_ref().filter(|last| last.start.is_some()) else {
            return false;
        };
        let data = &self.vm.data;
        let bars = requested.window();
        data.time_close.is_empty() == requested.closes.is_empty()
            && requested.closes.starts_with(&data.time_close)
            && data.trading_day.is_empty() == requested.trading_day.is_empty()
            && requested.trading_day.starts_with(&data.trading_day)
            && data.time.get(last.bar) == bars.get(last.bar).map(|bar| &bar.time)
            && bars[..last.bar].iter().enumerate().all(|(bar, new)| {
                let own = [
                    data.open[bar],
                    data.high[bar],
                    data.low[bar],
                    data.close[bar],
                    data.volume[bar],
                ];
                own.map(f64::to_bits) == price_bits(new) && data.time[bar] == new.time
            })
    }

    /// Run the requested bars that this run has not seen in their present state.
    fn advance(
        &mut self,
        requested: &Requested,
        live: Option<&LiveBars>,
    ) -> Result<(), RuntimeError> {
        let from = self.last.as_ref().map_or(0, |last| last.bar);
        for bar in from..requested.bars() {
            let run = requested.run_of(bar, live);
            if let Some(last) = self.last.as_mut().filter(|last| last.bar == bar) {
                if last.ran.same(&run) {
                    continue;
                }
                self.vm.set_requested_bar(bar, &run);
                if let Some(start) = &last.start {
                    self.vm.restore(bar, start)?;
                }
                last.ran = run;
            } else {
                if bar < self.vm.bars {
                    self.vm.set_requested_bar(bar, &run);
                } else {
                    let day = requested.trading_day.get(bar).copied();
                    self.vm
                        .append_requested_bar(&run, day, requested.closes.get(bar).copied())?;
                }
                self.vm.bar = bar;
                self.vm.begin_bar(bar);
                // Only the last bar can run again.
                let keep = self.vm.has_realtime && bar + 1 == requested.bars();
                self.last = Some(LastBar {
                    bar,
                    ran: run,
                    start: keep.then(|| self.vm.snapshot(bar)),
                });
            }
            let ran = self.last.as_ref().map(|last| &last.ran);
            let (is_live, is_new) = ran.map_or((false, true), |run| (run.is_live, run.is_new));
            let timenow = ran.and_then(|run| Some((run.timenow?, run.clocked)));
            if let (Some(chart), Some((timenow, clocked))) =
                (&mut self.vm.requesting_chart, timenow)
            {
                chart.timenow = timenow;
                chart.recorded = requested.timenow.as_ref().filter(|_| clocked).cloned();
            }
            self.vm.bar = bar;
            self.vm.realtime_active = is_live;
            self.vm.realtime_bar = is_live.then_some(bar);
            self.vm.bar_is_new = is_new;
            self.tidy = false;
            self.vm.run_bar()?;
        }
        // A kept run holds no clocks. The next tick brings its own.
        if let Some(chart) = &mut self.vm.requesting_chart {
            chart.recorded = None;
        }
        Ok(())
    }

    /// The value of output `output` on requested bar `bar`.
    fn value(&self, output: usize, bar: usize) -> Option<f64> {
        value_as_f64(self.vm.plots.get(output)?.get(bar)?)
    }
}

impl Vm {
    /// Push output `output` of `read` on the current bar. The first read runs
    /// the program over the requested bars and keeps the mapped values.
    pub(crate) fn read_request_program(
        &mut self,
        read: RequestProgramRead,
        output: u32,
        pc: usize,
        budget: &mut u64,
    ) -> Result<(), RuntimeError> {
        if !self.request_program_memo.contains_key(&read) {
            let series = self.request_program_series(read, pc, budget)?;
            self.request_program_memo.insert(read, series);
        }
        let value = self.request_program_memo.get(&read).and_then(|series| {
            let bar = self.bar.checked_sub(series.first)?;
            let values = series.outputs.get(output as usize)?;
            values.get(bar).copied().flatten()
        });
        let lane = self
            .program
            .request_programs
            .get(read.program as usize)
            .and_then(|request| request.outputs.get(output as usize));
        let value = match (value, lane) {
            (None, lane) => missing_value(lane == Some(&Lane::Bool)),
            (Some(value), Some(Lane::I64)) if value.abs() >= INEXACT_INTS => {
                return Err(self.fail(
                    RuntimeErrorKind::Unsupported,
                    "`request.security` cannot give an int of 2^53 or more: its result travels as a float, which does not hold every int from there on. Request a float, as in `float(x)`"
                        .into(),
                    pc,
                ));
            }
            // An int that holds a fraction keeps it, as on a chart.
            (Some(value), Some(Lane::I64)) if value.fract() == 0.0 => Value::Int(value as i64),
            (Some(value), Some(Lane::Bool)) => Value::Bool(value != 0.0),
            (Some(value), _) => Value::from_f64(value),
        };
        self.push(value, pc)
    }

    fn request_program_series(
        &mut self,
        read: RequestProgramRead,
        pc: usize,
        budget: &mut u64,
    ) -> Result<RequestProgramSeries, RuntimeError> {
        let (seconds, calendar, chart_relative) = read.timeframe;
        if !chart_relative {
            self.refuse_unsettled_buckets(
                "request.security",
                seconds,
                calendar,
                true,
                &mut FeedScan::default(),
                pc,
            )?;
        }
        let outputs = self.program.request_programs[read.program as usize]
            .outputs
            .len();
        // A live tick reads the value of its own bar alone. A memo that the
        // history builds holds every bar's.
        let first = if self.realtime_active { self.bar } else { 0 };
        // Grouping the bars, then mapping each output back onto them.
        let clocks = (self.data.request_time_close.len() as u64).saturating_mul(32);
        let mapping = (self.bars.saturating_sub(first) as u64).saturating_mul(outputs as u64);
        let work = clocks
            .saturating_add(self.bars as u64)
            .saturating_add(mapping);
        self.charge_extra_work(budget, work, pc)?;
        let per_bar = outputs.saturating_mul(std::mem::size_of::<Option<f64>>());
        self.reserve_request_memo(
            RESAMPLE_CACHE_RESERVATION_BYTES_PER_BAR.saturating_add(per_bar),
            RESAMPLE_CACHE_ENTRY_RESERVATION_BYTES,
            pc,
        )?;
        let history = if read.limit > 0 && self.replaying_request_tick() {
            Some(self.replayed_history(read.timeframe, pc, budget)?)
        } else {
            None
        };
        let live = self.live_bars.take();
        let chart = ChartState {
            live: live.as_ref().filter(|_| self.realtime_active),
            bar_is_new: self.bar_is_new,
            run_clock: self.options.time_now,
        };
        let shared = self.request_program(read.program);
        let (reads_timenow, reads_close) = (shared.reads_timenow, shared.reads_close);
        let requested = self.with_run_feed(read.timeframe, |feed| {
            Requested::new(
                feed,
                read.timeframe,
                &chart,
                reads_timenow,
                reads_close,
                read.limit,
                history,
            )
        });
        let run = self.run_request_program(read, &requested, live.as_ref(), pc, budget);
        self.live_bars = live;
        let run = run?;
        let gaps = if read.gaps_on { Gaps::On } else { Gaps::Off };
        let lookahead = if read.lookahead_on {
            Lookahead::On
        } else {
            Lookahead::Off
        };
        let buckets = &requested.buckets;
        let values = |output: usize| {
            (first..buckets.bucket_of.len())
                .map(|bar| {
                    let of = &buckets.bucket_of;
                    resample::chart_bar_bucket(of, &buckets.bars, bar, gaps, lookahead)
                        .and_then(|bucket| run.value(output, requested.in_window(bucket)?))
                })
                .collect()
        };
        let series = RequestProgramSeries {
            first,
            outputs: (0..outputs).map(values).collect(),
        };
        if self.has_realtime {
            self.keep_request_run(read, run);
        }
        Ok(series)
    }

    /// Keep `run` for the next tick, if there is room. Its memory fits: it ran in what
    /// was left.
    fn keep_request_run(&mut self, read: RequestProgramRead, run: Box<RequestProgramRun>) {
        self.request_runs.keep(read, run);
        self.fit_kept_elements();
    }

    /// Give up kept runs until they hold no more collection elements, together with the
    /// script, than the script may. Their garbage goes first.
    pub(crate) fn fit_kept_elements(&mut self) {
        let limit = self.options.max_collection_elements;
        let left = limit.saturating_sub(self.heap.live_elements());
        if self.request_runs.elements() > left {
            self.request_runs.free_garbage();
        }
        while self.request_runs.elements() > left && self.request_runs.give_up(1) {}
    }

    /// How many collection elements the program of `read` may hold: what the script
    /// leaves of its limit when it first reads the request. A run over the same bars as
    /// history runs the program there, so a session stops where that run does, whatever
    /// the script holds by now.
    fn request_elements(&mut self, read: RequestProgramRead) -> usize {
        let left = self
            .options
            .max_collection_elements
            .saturating_sub(self.heap.live_elements());
        let first = self.request_runs.first_reads.entry(read);
        first.or_insert((self.bar, left)).1
    }

    /// Run the program over the requested bars. It goes on from the run that
    /// an earlier tick kept, and starts anew where that is not possible. It
    /// gets what is left of this run's limits, and what it uses is charged
    /// here, also where it runs out of memory or history and has to start again.
    fn run_request_program(
        &mut self,
        read: RequestProgramRead,
        requested: &Requested,
        live: Option<&LiveBars>,
        pc: usize,
        budget: &mut u64,
    ) -> Result<Box<RequestProgramRun>, RuntimeError> {
        let (_, _, chart_relative) = read.timeframe;
        if !chart_relative
            && requested.closes.len() != requested.bars()
            && self.request_program(read.program).reads_close
        {
            return Err(self.fail(
                RuntimeErrorKind::Unsupported,
                "The requested bar's `time_close` is unknown. Supply `requestTimeClose` or `requestBars` for the requested timeframe.".into(),
                pc,
            ));
        }
        let kept = self.request_runs.take(read);
        let kept = kept.filter(|run| run.continues(requested));
        self.run_program(
            read,
            kept,
            pc,
            budget,
            &|vm, _, elements| vm.new_request_run(read, requested, elements, pc),
            &|run| run.advance(requested, live),
        )
    }

    /// Let `advance` run the program of `read`: `kept`, or an engine that `make` builds for
    /// so many collection elements.
    fn run_program(
        &mut self,
        read: RequestProgramRead,
        kept: Option<Box<RequestProgramRun>>,
        pc: usize,
        budget: &mut u64,
        make: MakeRun<'_>,
        advance: &dyn Fn(&mut RequestProgramRun) -> Result<(), RuntimeError>,
    ) -> Result<Box<RequestProgramRun>, RuntimeError> {
        let elements = self.request_elements(read);
        let mut kept = kept.and_then(|mut run| run.set_elements(elements).then_some(run));
        let mut given_up = 1;
        loop {
            let continued = kept.is_some();
            let bar_budget = *budget;
            let mut run = match kept.take() {
                Some(run) => run,
                None => make(self, budget, elements)?,
            };
            let instructions = (*budget).min(self.instructions_remaining);
            self.share_limits(&mut run.vm, instructions);
            let string_bytes = self.string_bytes_allocated;
            let ran = advance(&mut run);
            self.string_bytes_allocated = run.vm.string_bytes_allocated;
            let used = instructions.saturating_sub(run.vm.instructions_remaining);
            let overrun = run.vm.history_overrun;
            match ran {
                Ok(()) => {
                    self.charge_program(read, budget, used, pc)?;
                    return Ok(run);
                }
                // The kept runs share the memory of the script. This one may fit without
                // some of them, or when it starts anew.
                Err(error)
                    if error.kind == RuntimeErrorKind::VmMemoryLimitExceeded
                        && (self.request_runs.give_up(given_up) || continued) =>
                {
                    self.charge_program(read, budget, used, pc)?;
                    given_up *= 2;
                }
                // A read is past a history buffer of the program. It starts again with
                // a larger one, also on a live bar: the run is over its own bars. What
                // it did so far counts toward the instructions of the whole run alone,
                // as for a script that starts again. So the program has on this bar
                // what it would have with the larger buffer from the start.
                Err(_) if overrun.is_some() && !self.hosted => {
                    self.instructions_remaining -= used;
                    // The same holds for what it took to make the engine.
                    *budget = bar_budget;
                    self.string_bytes_allocated = string_bytes;
                    drop(run);
                    let shared = self.request_programs.get_mut(&read.program);
                    if let (Some(shared), Some(offset)) = (shared, overrun) {
                        // A run over another timeframe can have raised it already.
                        if shared.program.metadata.max_bars_back < offset {
                            shared.program = crate::with_grown_history(&shared.program, offset);
                        }
                    }
                }
                // The program's run limit is what this run has left, so running
                // out of it is this run's own error, raised by the charge.
                Err(error) if error.kind == RuntimeErrorKind::RunInstructionLimitExceeded => {
                    self.charge_program(read, budget, instructions.saturating_add(1), pc)?;
                    return Err(self.request_program_error(error, read, pc));
                }
                Err(error) => {
                    // The host of a module hands the run back for this one: a module
                    // counts what its host uses against the bar and the run alike.
                    self.history_overrun = overrun;
                    return Err(self.request_program_error(error, read, pc));
                }
            }
        }
    }

    /// Charge what the program of `read` used.
    fn charge_program(
        &mut self,
        read: RequestProgramRead,
        budget: &mut u64,
        work: u64,
        pc: usize,
    ) -> Result<(), RuntimeError> {
        let request = &self.program.request_programs[read.program as usize];
        if request.intrabars.is_some() {
            self.charge_intrabars(budget, work, pc)
        } else {
            self.charge_extra_work(budget, work, pc)
        }
    }

    /// An engine for the program of `read` that has not run yet, over the bars
    /// of the chart's history. It may hold `elements` collection elements.
    fn new_request_run(
        &mut self,
        read: RequestProgramRead,
        requested: &Requested,
        elements: usize,
        pc: usize,
    ) -> Result<Box<RequestProgramRun>, RuntimeError> {
        let data = self.request_program_data(requested, read.timeframe);
        let mut run = self.new_run_on(read, &data, 0, elements, pc)?;
        if let Some(chart) = &mut run.vm.requesting_chart {
            chart.undated = requested.undated;
        }
        Ok(run)
    }

    /// An engine for the program of `read` over the bars of `data`. What the caller holds
    /// for it now takes `held` bytes.
    fn new_run_on(
        &mut self,
        read: RequestProgramRead,
        data: &MarketData,
        held: usize,
        elements: usize,
        pc: usize,
    ) -> Result<Box<RequestProgramRun>, RuntimeError> {
        let program = Arc::clone(&self.request_program(read.program).program);
        let mut options = RunOptions {
            max_instructions_per_bar: self.options.max_instructions_per_bar,
            max_string_bytes_per_run: self.options.max_string_bytes_per_run,
            max_stack_depth: self.options.max_stack_depth,
            max_collection_elements: elements,
            inputs: self.request_program_inputs(read.program, pc)?,
            ..RunOptions::default()
        };
        let made = loop {
            options.max_vm_bytes_per_run = self.memory_left().saturating_sub(held);
            match Vm::new_owned(&program, Some(&program), data, &options) {
                // It says so before it allocates anything.
                Err(error)
                    if error.kind == RuntimeErrorKind::VmMemoryLimitExceeded
                        && self.request_runs.give_up(1) => {}
                made => break made,
            }
        };
        let mut vm = made.map_err(|error| self.request_program_error(error, read, pc))?;
        vm.has_realtime = self.has_realtime;
        vm.gc_due = first_due(elements);
        vm.requesting_chart = Some(RequestingChart {
            main_period: self.main_period(),
            // Every bar of a program that reads `timenow` sets its own.
            timenow: self.timenow_at(self.bars - 1),
            recorded: None,
            undated: None,
            max_elements: self.options.max_collection_elements,
            averages: None,
        });
        let run = RequestProgramRun {
            vm,
            tidy: false,
            last: None,
            rows: None,
        };
        Ok(Box::new(run))
    }

    /// Give the engine of a request program what is left of this run's limits.
    fn share_limits(&self, vm: &mut Vm, instructions: u64) {
        let options = Arc::make_mut(&mut vm.options);
        options.max_instructions_per_run = instructions;
        options.max_vm_bytes_per_run = self.memory_left();
        vm.instructions_remaining = instructions;
        vm.string_bytes_allocated = self.string_bytes_allocated;
    }

    /// The memory that neither this run nor a kept request program holds.
    fn memory_left(&self) -> usize {
        self.options
            .max_vm_bytes_per_run
            .saturating_sub(self.bytes_reserved)
            .saturating_sub(self.transient_vm_bytes)
            .saturating_sub(self.request_runs.bytes())
    }

    /// Give up kept request programs when the script itself needs `bytes` more and
    /// the memory limit does not hold both.
    pub(crate) fn make_room(&mut self, bytes: usize) {
        while self.memory_left() < bytes && self.request_runs.give_up(1) {}
    }

    /// Why the bars of a request cannot be grouped into the days, weeks or months of
    /// `timeframe`: one of them has no known trading day.
    pub(crate) fn undated_refusal(&self, timeframe: &str) -> Option<String> {
        let open = self.requesting_chart.as_ref()?.undated?;
        let seconds = timeframe_in_seconds(timeframe);
        let by_day = seconds == DAY_SECONDS
            || crate::chart_calendar_alignment(timeframe) != CalendarAlignment::Fixed;
        (by_day && seconds > timeframe_in_seconds(&self.data.timeframe)).then(|| {
            format!("the trading day of the requested bar that opens at {open} is not known: `tradingDay` covers only the chart's bars, and none of them opens with this one")
        })
    }

    /// Request program `index`, shared by its runs.
    fn request_program(&mut self, index: u32) -> &SharedProgram {
        let request = &self.program.request_programs[index as usize];
        let inputs = &self.options.inputs;
        let shared = self.request_programs.entry(index);
        shared.or_insert_with(|| {
            let prices = match request.intrabars {
                Some(_) => intrabars::PriceSet::read_by(request, inputs),
                None => intrabars::PriceSet::default(),
            };
            let mut program = request.program.clone();
            for (declared, input) in program.inputs.iter_mut().zip(&request.inputs) {
                declared.id = *input;
            }
            SharedProgram {
                reads_timenow: reads_series(&program, BuiltinSeries::Timenow),
                reads_close: reads_series(&program, BuiltinSeries::TimeClose),
                program: Arc::new(program),
                prices,
            }
        })
    }

    /// The chart that the program starts on: the requested bars of the chart's
    /// history. Its closing times and trading days are lanes, which hands them
    /// to everything in the program that reads one.
    fn request_program_data(
        &self,
        requested: &Requested,
        timeframe: SecurityTimeframe,
    ) -> MarketData {
        let bars = &requested.window()[..requested.known];
        let lane = |value: fn(&HtfBar) -> f64| bars.iter().map(value).collect();
        let known = |lane: &[i64]| lane[..requested.known.min(lane.len())].to_vec();
        MarketData {
            open: lane(|bar| bar.open),
            high: lane(|bar| bar.high),
            low: lane(|bar| bar.low),
            close: lane(|bar| bar.close),
            volume: lane(|bar| bar.volume),
            time: bars.iter().map(|bar| bar.time).collect(),
            time_close: known(&requested.closes),
            trading_day: known(&requested.trading_day),
            mintick: self.data.mintick,
            timeframe: self.requested_period(timeframe),
            syminfo: self.data.syminfo.clone(),
            ..MarketData::default()
        }
    }

    /// The name of a requested timeframe.
    fn requested_period(&self, (seconds, calendar, chart_relative): SecurityTimeframe) -> String {
        match calendar {
            _ if chart_relative => self.data.timeframe.clone(),
            CalendarAlignment::Months(months) => format!("{months}M"),
            CalendarAlignment::Weeks(weeks) => format!("{weeks}W"),
            CalendarAlignment::Fixed => timeframe_from_seconds(seconds),
        }
    }

    /// Write what requested bar `bar` holds now.
    fn set_requested_bar(&mut self, bar: usize, run: &BarRun) {
        let data = &mut self.data;
        data.open[bar] = run.prices.open;
        data.high[bar] = run.prices.high;
        data.low[bar] = run.prices.low;
        data.close[bar] = run.prices.close;
        data.volume[bar] = run.prices.volume;
        data.time[bar] = run.prices.time;
    }

    /// Add a requested bar that opened after the chart's history, on trading day
    /// `day`. Keep the requested clock aligned when the history grows.
    fn append_requested_bar(
        &mut self,
        run: &BarRun,
        day: Option<i64>,
        close: Option<i64>,
    ) -> Result<(), RuntimeError> {
        self.reserve_realtime_append(false)?;
        if self.bars >= self.run_cells {
            self.grow_run_sized_buffers();
        }
        let data = &mut self.data;
        data.open.push(run.prices.open);
        data.high.push(run.prices.high);
        data.low.push(run.prices.low);
        data.close.push(run.prices.close);
        data.volume.push(run.prices.volume);
        data.time.push(run.prices.time);
        data.trading_day.extend(day);
        data.time_close.extend(close);
        self.append_outputs();
        Ok(())
    }

    /// The host's choices for the inputs that the program reads.
    fn request_program_inputs(
        &self,
        index: u32,
        pc: usize,
    ) -> Result<HashMap<u32, InputValue>, RuntimeError> {
        let mut chosen = HashMap::new();
        let ids = &self.program.request_programs[index as usize].inputs;
        for (own, id) in (0..).zip(ids) {
            match self.options.inputs.get(id) {
                Some(InputValue::ExternalSource(_)) => {
                    let why = match self.program.request_programs[index as usize].intrabars {
                        Some(_) => "external input.source has no lower-timeframe values in request.security_lower_tf",
                        None => "external input.source cannot be resampled in request.security",
                    };
                    return Err(self.fail(RuntimeErrorKind::Unsupported, why.into(), pc));
                }
                Some(value) => {
                    chosen.insert(own, value.clone());
                }
                None => {}
            }
        }
        Ok(chosen)
    }

    /// An error of the program, reported where the chart's script reads it. The
    /// message names the requested bar, and the span is the failing code's own.
    fn request_program_error(
        &self,
        error: RuntimeError,
        read: RequestProgramRead,
        pc: usize,
    ) -> RuntimeError {
        let request = self.program.request_programs.get(read.program as usize);
        let function = match request.and_then(|request| request.intrabars.as_ref()) {
            Some(_) => "request.security_lower_tf",
            None => "request.security",
        };
        let at = error
            .bar_index
            .map_or(String::new(), |bar| format!(", bar {bar}"));
        // Every message of this kind that a program can give names the program's limit.
        let limit = if error.kind == RuntimeErrorKind::VmMemoryLimitExceeded {
            let limit = self.options.max_vm_bytes_per_run;
            format!(". That is what the script leaves of its limit of {limit} bytes")
        } else {
            String::new()
        };
        let message = format!(
            "`{function}` on timeframe `{}`{at}: {}{limit}",
            self.requested_period(read.timeframe),
            error.message
        );
        let own = self.fail(error.kind, message, pc);
        RuntimeError {
            span: error.span.or(own.span),
            ..own
        }
    }
}
