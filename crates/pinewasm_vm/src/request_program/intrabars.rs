//! `request.security_lower_tf` expressions that run as programs of their own.
//!
//! The host supplies the lower-timeframe values of each price in rows, one row for each
//! chart bar ([`MarketData::security_lower_tf_data`]). The rows of all chart bars, one
//! after the other, are the bars of one calculation: the program runs over them like a
//! script on a chart of that timeframe, and a read gives an array of its values on the
//! bars in the current row.
//!
//! The prices that the program reads must have equally long rows, because one of its
//! bars has a value of each. Without one of them there are no bars, and every array is
//! empty.
//!
//! While live ticks can follow, the engine is kept between them. New chart bars add their
//! rows to it. If the row of the last chart bar that ran is another one now, or that
//! bar has become live, a new engine runs all rows again. The program is
//! deterministic, so this gives what going back to the start of the chart bar would.

use std::cmp::Ordering;
use std::collections::HashMap;

use pinewasm_csil::{CsilInstr, InputDecl, InputKind, InputValue, Lane};
use pinewasm_hir::{BuiltinSeries, FeedLane, RequestProgram};
use pinewasm_mir::heap::{CollectionKind, ElemType, HeapObj};
use pinewasm_mir::Value;

use super::{RequestProgramRead, RequestProgramRun, INEXACT_INTS};
use crate::{
    chart_calendar_alignment, input_value_matches_decl, session::timeframe_in_seconds,
    value_as_f64, CsilProgram, MarketData, RuntimeError, RuntimeErrorKind, SecurityTimeframe, Vm,
    RESAMPLE_CACHE_ENTRY_RESERVATION_BYTES,
};

/// The host's table of rows: for each price an entry with one row for each chart bar.
type Table = HashMap<String, Vec<Vec<f64>>>;

/// Every price that can have an entry. The first five are lanes of the market data, and
/// the last four are the averages that a supplied entry replaces
/// ([`super::RequestingChart::averages`]).
const PRICES: [BuiltinSeries; 9] = [
    BuiltinSeries::Open,
    BuiltinSeries::High,
    BuiltinSeries::Low,
    BuiltinSeries::Close,
    BuiltinSeries::Volume,
    BuiltinSeries::Hl2,
    BuiltinSeries::Hlc3,
    BuiltinSeries::Ohlc4,
    BuiltinSeries::Hlcc4,
];
const FIRST_AVERAGE: usize = 5;

/// The prices that a program reads, by their place in [`PRICES`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PriceSet([bool; PRICES.len()]);

impl PriceSet {
    fn add(&mut self, price: BuiltinSeries) {
        if let Some(place) = PRICES.iter().position(|own| *own == price) {
            self.0[place] = true;
        }
    }

    /// The places of its prices, in order.
    fn places(self) -> impl Iterator<Item = usize> {
        (0..PRICES.len()).filter(move |&place| self.0[place])
    }

    /// The prices that the program of `request` reads with the inputs that the host
    /// chose: by name, through an `input.source`, or in an indicator that takes the bar
    /// itself. A program that reads none has as many bars as there are closes.
    pub(crate) fn read_by(
        request: &RequestProgram<CsilProgram>,
        inputs: &HashMap<u32, InputValue>,
    ) -> Self {
        let mut read = Self::default();
        let program = &request.program;
        let selected = |input: u32| -> Option<BuiltinSeries> {
            let declared: &InputDecl = program.inputs.get(input as usize)?;
            if declared.kind != InputKind::Source {
                return None;
            }
            let chosen = request.inputs.get(input as usize);
            let chosen = chosen.and_then(|id| inputs.get(id));
            let chosen = chosen.filter(|chosen| input_value_matches_decl(chosen, declared));
            match chosen.unwrap_or(&declared.defval) {
                InputValue::Source(series) => Some(*series),
                _ => None,
            }
        };
        for instruction in program.functions.iter().flat_map(|function| &function.code) {
            match instruction {
                CsilInstr::ReadBuiltin { source, .. }
                | CsilInstr::ReadBuiltinDynamic { source } => {
                    read.add(*source);
                }
                CsilInstr::ReadInput { input } => {
                    if let Some(price) = selected(*input) {
                        read.add(price);
                    }
                }
                CsilInstr::CallTa { state } => {
                    let state = program.ta_states.get(*state as usize);
                    let lanes = state.map_or(&[][..], |state| state.func.feed_lanes(&state.params));
                    for lane in lanes {
                        read.add(match lane {
                            FeedLane::Open => BuiltinSeries::Open,
                            FeedLane::High => BuiltinSeries::High,
                            FeedLane::Low => BuiltinSeries::Low,
                            FeedLane::Close => BuiltinSeries::Close,
                            FeedLane::Volume => BuiltinSeries::Volume,
                            // The validator refuses a program that needs the time.
                            FeedLane::Time => continue,
                        });
                    }
                }
                // A period of pivot levels takes the four prices of each of its bars.
                CsilInstr::CallPivotPointLevels { .. } => {
                    for price in [
                        BuiltinSeries::Open,
                        BuiltinSeries::High,
                        BuiltinSeries::Low,
                        BuiltinSeries::Close,
                    ] {
                        read.add(price);
                    }
                }
                _ => {}
            }
        }
        if read == Self::default() {
            read.add(BuiltinSeries::Close);
        }
        read
    }
}

/// The rows of the prices that one program reads.
struct Rows<'t> {
    /// The entry of each price, by its place in [`PRICES`]. Only these are read.
    entries: Vec<(usize, &'t [Vec<f64>])>,
    /// How many chart bars the chart's history has.
    history: usize,
    /// How many chart bars there are now.
    chart_bars: usize,
    /// The first chart bar that has run on a live tick.
    live_from: Option<usize>,
    /// Where the bars that the program sees start: the chart bar, and how many bars of
    /// its row come before them. The rows before are as good as empty.
    window: (usize, usize),
}

impl<'t> Rows<'t> {
    /// The part of the row of `entry` for `chart_bar` that is in the window.
    fn cut(&self, entry: &'t [Vec<f64>], chart_bar: usize) -> &'t [f64] {
        let (first, before) = self.window;
        let row = entry.get(chart_bar).map_or(&[][..], Vec::as_slice);
        match chart_bar.cmp(&first) {
            Ordering::Less => &[],
            Ordering::Equal => row.get(before..).unwrap_or_default(),
            Ordering::Greater => row,
        }
    }

    /// Each price with its row for `chart_bar`.
    fn row(&self, chart_bar: usize) -> impl Iterator<Item = (usize, &'t [f64])> + '_ {
        let entries = self.entries.iter();
        entries.map(move |&(place, entry)| (place, self.cut(entry, chart_bar)))
    }

    /// How many bars the row for `chart_bar` has.
    fn bars_in(&self, chart_bar: usize) -> usize {
        self.row(chart_bar).next().map_or(0, |(_, row)| row.len())
    }

    fn is_live(&self, chart_bar: usize) -> bool {
        self.live_from.is_some_and(|first| chart_bar >= first)
    }

    /// The first of the chart bars from `from` on whose rows have different lengths,
    /// with two prices that differ and their lengths.
    fn uneven(&self, from: usize) -> Option<(usize, [(usize, usize); 2])> {
        (from..self.chart_bars).find_map(|chart_bar| {
            let mut row = self.row(chart_bar).map(|(place, row)| (place, row.len()));
            let first = row.next()?;
            let other = row.find(|(_, length)| *length != first.1)?;
            Some((chart_bar, [first, other]))
        })
    }

    /// The prices of bar `at` in the row for `chart_bar`. One that is not read is NaN.
    fn prices(&self, chart_bar: usize, at: usize) -> [f64; PRICES.len()] {
        let mut prices = [f64::NAN; PRICES.len()];
        for (place, row) in self.row(chart_bar) {
            prices[place] = row.get(at).copied().unwrap_or(f64::NAN);
        }
        prices
    }
}

/// The last chart bar whose rows an engine has run.
#[derive(Clone, Copy, Debug)]
pub(super) struct RanRows {
    chart_bar: usize,
    /// The first of the program's bars in it.
    first: usize,
    is_live: bool,
}

/// The values of a program that runs on lower-timeframe bars.
struct IntrabarSeries {
    /// The chart bar of the first row.
    first: usize,
    /// Where each row ends in the outputs. Empty without the host's entries.
    ends: Vec<usize>,
    /// For each output its value on every bar. NaN is `na`.
    outputs: Vec<Vec<f64>>,
}

/// The values of each program that runs on lower-timeframe bars, by its number and how
/// many of the last bars it sees ([`RequestProgramRead::limit`]). On a live
/// tick they are those in the tick's bar alone. The rows do not change while the ticks
/// of a history bar are replayed, so only a live tick clears them.
#[derive(Default)]
pub(crate) struct IntrabarMemo {
    series: HashMap<(u32, u32), IntrabarSeries>,
    /// The memory of `series`, and what is reserved for it. The next tick uses that again.
    used: usize,
    reserved: usize,
}

impl IntrabarMemo {
    pub(crate) fn clear(&mut self) {
        self.series.clear();
        self.used = 0;
    }

    pub(crate) fn holds(&self, program: u32, limit: u32) -> bool {
        self.series.contains_key(&(program, limit))
    }
}

impl RequestProgramRun {
    /// Whether this run can go on with `rows`: the last chart bar that it ran has the
    /// same row, and it is live as it was then. Older rows cannot change.
    fn goes_on_with(&self, rows: &Rows<'_>) -> bool {
        let Some(ran) = self.rows else {
            return false;
        };
        let data = &self.vm.data;
        let averages = self.vm.requesting_chart.as_ref();
        let averages = averages.and_then(|chart| chart.averages.as_deref());
        let lanes = [&data.open, &data.high, &data.low, &data.close, &data.volume];
        let lane = |place: usize| match lanes.get(place) {
            Some(lane) => Some(*lane),
            None => averages?.get(place - FIRST_AVERAGE)?.as_ref(),
        };
        let same = |lane: &Vec<f64>, row: &[f64]| {
            let own = lane[ran.first..].iter().map(|value| value.to_bits());
            own.eq(row.iter().map(|value| value.to_bits()))
        };
        rows.is_live(ran.chart_bar) == ran.is_live
            && rows.bars_in(ran.chart_bar) == self.vm.bars - ran.first
            && (rows.row(ran.chart_bar))
                .all(|(place, row)| lane(place).is_some_and(|lane| same(lane, row)))
    }

    /// Run the rows of the chart bars that this run has not seen.
    fn advance_rows(&mut self, rows: &Rows<'_>) -> Result<(), RuntimeError> {
        let from = self.rows.map_or(0, |ran| ran.chart_bar + 1);
        // The first engine has the bars of the history from the start.
        let mut bar = match self.rows {
            Some(_) => self.vm.bars,
            None => 0,
        };
        for chart_bar in from..rows.chart_bars {
            let is_live = rows.is_live(chart_bar);
            self.rows = Some(RanRows {
                chart_bar,
                first: bar,
                is_live,
            });
            for at in 0..rows.bars_in(chart_bar) {
                if bar == self.vm.bars {
                    self.vm.append_intrabar(rows.prices(chart_bar, at))?;
                }
                self.vm.bar = bar;
                self.vm.begin_bar(bar);
                self.vm.realtime_active = is_live;
                self.vm.realtime_bar = is_live.then_some(bar);
                self.vm.bar_is_new = true;
                self.tidy = false;
                self.vm.run_bar()?;
                bar += 1;
            }
        }
        Ok(())
    }
}

impl Vm {
    /// `READ_LOWER_TF_PROGRAM`: push a new array with the values of output `output` of
    /// request program `program` on the bars in the current row.
    pub(crate) fn read_lower_tf_program(
        &mut self,
        program: u32,
        output: u32,
        pc: usize,
        budget: &mut u64,
    ) -> Result<(), RuntimeError> {
        // The program runs over the rows of the whole chart, and its memo and its first
        // read count the bars of the chart.
        self.on_chart_feed(|vm| vm.read_intrabars(program, output, pc, budget))
    }

    fn read_intrabars(
        &mut self,
        program: u32,
        output: u32,
        pc: usize,
        budget: &mut u64,
    ) -> Result<(), RuntimeError> {
        self.count_intrabar_program(program, pc, budget)?;
        let request = self.program.request_programs.get(program as usize);
        let feed = request.and_then(|request| request.intrabars.as_ref());
        let limit = match feed.filter(|_| self.request_limits.applies()) {
            Some(feed) => self.request_limit(self.intrabar_timeframe(&feed.timeframe), pc)?,
            None => 0,
        };
        let key = (program, limit);
        if !self.intrabar_memo.holds(program, limit) {
            // The table lies beside the script while its programs run on it.
            let table = std::mem::take(&mut self.data.security_lower_tf_data);
            let series = self.intrabar_series(program, limit, &table, pc, budget);
            self.data.security_lower_tf_data = table;
            self.intrabar_memo.series.insert(key, series?);
        }
        let row = self.intrabar_memo.series.get(&key).and_then(|series| {
            let at = self.bar.checked_sub(series.first)?;
            let end = *series.ends.get(at)?;
            let start = at.checked_sub(1).map_or(0, |before| series.ends[before]);
            Some(start..end)
        });
        let row = row.unwrap_or(0..0);
        self.charge_extra_work(budget, row.len() as u64, pc)?;
        self.check_capacity(CollectionKind::Array, row.len(), pc)?;
        let request = self.program.request_programs.get(program as usize);
        let lane = request.and_then(|request| request.outputs.get(output as usize));
        let elem_ty = match lane {
            Some(Lane::I64) => ElemType::Int,
            Some(Lane::Bool) => ElemType::Bool,
            _ => ElemType::Float,
        };
        let series = self.intrabar_memo.series.get(&key);
        let values = series.and_then(|series| series.outputs.get(output as usize));
        let values = values.map_or(&[][..], |values| &values[row]);
        if elem_ty == ElemType::Int && values.iter().any(|value| value.abs() >= INEXACT_INTS) {
            return Err(self.fail(
                RuntimeErrorKind::Unsupported,
                "`request.security_lower_tf` cannot give an int of 2^53 or more: its result travels as a float, which does not hold every int from there on. Request a float, as in `float(x)`"
                    .into(),
                pc,
            ));
        }
        let items = values.iter().map(|&value| match elem_ty {
            _ if value.is_nan() => Value::Na,
            // Like every other store in an int array, this keeps the whole part.
            ElemType::Int => Value::Int(value as i64),
            ElemType::Bool => Value::Bool(value != 0.0),
            _ => Value::from_f64(value),
        });
        let array = HeapObj::Array {
            elem_ty,
            items: items.collect(),
        };
        let array = self.heap.alloc(array);
        let array = array.map_err(|error| self.heap_limit_err(error, pc))?;
        self.push(Value::Ref(array), pc)
    }

    /// Run program `index` over the rows of `table` and keep its values. It sees the last
    /// `limit` bars of the history, or all if that is zero.
    fn intrabar_series(
        &mut self,
        index: u32,
        limit: u32,
        table: &Table,
        pc: usize,
        budget: &mut u64,
    ) -> Result<IntrabarSeries, RuntimeError> {
        if !self.request_programs.contains_key(&index) {
            // Another script's series has no lower-timeframe values.
            self.request_program_inputs(index, pc)?;
        }
        let prices = self.request_program(index).prices;
        let request = &self.program.request_programs[index as usize];
        let outputs = request.outputs.len();
        let Some(feed) = request.intrabars.clone() else {
            return Err(self.fail(
                RuntimeErrorKind::InvalidProgram,
                format!("request program {index} has no lower-timeframe bars"),
                pc,
            ));
        };
        let live = self.live_bars.as_ref().filter(|_| self.realtime_active);
        let first = if live.is_some() { self.bar } else { 0 };
        let entries = prices.places().map(|place| {
            let entry = table.get(&feed.key(PRICES[place]))?;
            Some((place, entry.as_slice()))
        });
        let Some(entries) = entries.collect::<Option<Vec<_>>>() else {
            // A price without an entry leaves no bar on which every price is known.
            return Ok(IntrabarSeries {
                first,
                ends: Vec::new(),
                outputs: Vec::new(),
            });
        };
        let mut rows = Rows {
            entries,
            history: live.map_or(self.bars, |live| live.history),
            chart_bars: self.bars,
            live_from: live.map(|live| live.first),
            window: (0, 0),
        };
        let read = RequestProgramRead {
            program: index,
            timeframe: self.intrabar_timeframe(&feed.timeframe),
            gaps_on: false,
            lookahead_on: false,
            limit,
        };
        let key = |place: usize| feed.key(PRICES[place]);

        // The rows that a kept engine ran are checked already. Only its last one can
        // be another one now.
        let kept = self.request_runs.take(read);
        let seen = kept
            .as_ref()
            .and_then(|run| run.rows)
            .map(|ran| ran.chart_bar);
        self.check_rows(&rows, seen.unwrap_or(0), &key, pc, budget)?;
        let bars_in = |chart_bar: usize| rows.bars_in(chart_bar);
        rows.window = self.intrabar_window(index, limit, rows.history, &bars_in, pc, budget)?;
        let compared = seen.map_or(0, |ran| rows.bars_in(ran));
        self.charge_intrabars(budget, product([compared, rows.entries.len()]), pc)?;
        let kept = kept.filter(|run| run.goes_on_with(&rows));

        // Every value goes in and out once. A live tick reads those in its own bar.
        self.charge_intrabars(budget, (self.bars - first) as u64, pc)?;
        let counted = (first..rows.chart_bars).try_fold(0_usize, |sum, chart_bar| {
            sum.checked_add(rows.bars_in(chart_bar))
        });
        let copied = counted.unwrap_or(usize::MAX);
        self.charge_intrabars(budget, product([copied, outputs]), pc)?;
        let bytes = copied
            .checked_mul(outputs)
            .and_then(|values| values.checked_add(self.bars - first))
            .and_then(|words| words.checked_mul(size_of::<u64>()))
            .and_then(|bytes| bytes.checked_add(RESAMPLE_CACHE_ENTRY_RESERVATION_BYTES));
        self.reserve_intrabar_memo(bytes, pc)?;

        let run = self.run_program(
            read,
            kept,
            pc,
            budget,
            &|vm, budget, elements| vm.new_intrabar_run(read, &rows, elements, pc, budget),
            &|run| run.advance_rows(&rows),
        )?;
        let mut end = 0;
        let ends = (first..rows.chart_bars).map(|chart_bar| {
            end += rows.bars_in(chart_bar);
            end
        });
        let ends: Vec<usize> = ends.collect();
        let own = run.vm.bars.saturating_sub(end);
        let values = |output: usize| {
            let plot = run.vm.plots.get(output).map_or(&[][..], Vec::as_slice);
            let values = plot.iter().skip(own);
            values
                .map(|value| value_as_f64(value).unwrap_or(f64::NAN))
                .collect()
        };
        let series = IntrabarSeries {
            first,
            ends,
            outputs: (0..outputs).map(values).collect(),
        };
        if self.has_realtime {
            self.keep_request_run(read, run);
        }
        Ok(series)
    }

    /// Stop the run where the rows of a chart bar from `from` on have different lengths.
    fn check_rows(
        &mut self,
        rows: &Rows<'_>,
        from: usize,
        key: &dyn Fn(usize) -> String,
        pc: usize,
        budget: &mut u64,
    ) -> Result<(), RuntimeError> {
        let work = product([rows.chart_bars.saturating_sub(from), rows.entries.len()]);
        self.charge_intrabars(budget, work, pc)?;
        let Some((chart_bar, [(one, own), (other, length)])) = rows.uneven(from) else {
            return Ok(());
        };
        let message = format!(
            "`request.security_lower_tf` needs the same number of values of each price on a chart bar: on bar {chart_bar} `{}` has {own} and `{}` has {length}",
            key(one),
            key(other)
        );
        Err(self.fail(RuntimeErrorKind::MalformedMarketData, message, pc))
    }

    /// Charge `work` of a program on lower-timeframe bars. The bars of the whole history
    /// count on one chart bar, so the error says what used the limit.
    pub(crate) fn charge_intrabars(
        &mut self,
        budget: &mut u64,
        work: u64,
        pc: usize,
    ) -> Result<(), RuntimeError> {
        let charged = self.charge_extra_work(budget, work, pc);
        charged.map_err(|mut error| {
            error.message.push_str(
                " in the program of `request.security_lower_tf`: its first read runs the lower-timeframe bars of all chart bars",
            );
            error
        })
    }

    /// The timeframe of a lower-timeframe request. A blank one is the chart's.
    fn intrabar_timeframe(&self, timeframe: &str) -> SecurityTimeframe {
        let blank = timeframe.trim().is_empty();
        let timeframe = if blank {
            &self.data.timeframe
        } else {
            timeframe
        };
        let alignment = chart_calendar_alignment(timeframe);
        (timeframe_in_seconds(timeframe), alignment, blank)
    }

    /// Reserve `bytes` for the values of one more program. `None` is more than fits in
    /// a `usize`.
    fn reserve_intrabar_memo(
        &mut self,
        bytes: Option<usize>,
        pc: usize,
    ) -> Result<(), RuntimeError> {
        let used = bytes.and_then(|bytes| self.intrabar_memo.used.checked_add(bytes));
        let used = used.unwrap_or(usize::MAX);
        let more = used.saturating_sub(self.intrabar_memo.reserved);
        if more > 0 {
            self.reserve_vm_bytes(more, pc)?;
            self.intrabar_memo.reserved = used;
        }
        self.intrabar_memo.used = used;
        Ok(())
    }

    /// An engine for the program of `read` that has not run yet, over the rows of the
    /// chart's history. It may hold `elements` collection elements.
    fn new_intrabar_run(
        &mut self,
        read: RequestProgramRead,
        rows: &Rows<'_>,
        elements: usize,
        pc: usize,
        budget: &mut u64,
    ) -> Result<Box<RequestProgramRun>, RuntimeError> {
        self.charge_intrabars(budget, rows.history as u64, pc)?;
        let bars = (0..rows.history).try_fold(0_usize, |sum, chart_bar| {
            sum.checked_add(rows.bars_in(chart_bar))
        });
        let averages = rows
            .entries
            .iter()
            .filter(|(place, _)| *place >= FIRST_AVERAGE);
        let averages = averages.count();
        // The lanes of the market data, with one of times that nothing reads. The engine
        // copies them, and takes over the averages.
        let lane = bars.and_then(|bars| bars.checked_mul(size_of::<f64>()));
        let bytes = lane.and_then(|lane| lane.checked_mul(FIRST_AVERAGE + 1 + averages));
        let bytes = bytes.unwrap_or(usize::MAX);
        self.make_room(bytes);
        if bytes > self.memory_left() {
            return Err(self.fail(
                RuntimeErrorKind::VmMemoryLimitExceeded,
                format!(
                    "`request.security_lower_tf` needs {bytes} bytes for the lower-timeframe bars; VM memory limit is {} bytes",
                    self.options.max_vm_bytes_per_run
                ),
                pc,
            ));
        }
        let bars = bars.unwrap_or(0);
        self.charge_intrabars(budget, product([bars, rows.entries.len()]), pc)?;
        let lane = |place: usize| -> Vec<f64> {
            let Some(&(_, entry)) = rows.entries.iter().find(|(own, _)| *own == place) else {
                return vec![f64::NAN; bars];
            };
            let mut lane = Vec::with_capacity(bars);
            for chart_bar in rows.window.0..rows.history {
                lane.extend_from_slice(rows.cut(entry, chart_bar));
            }
            lane
        };
        let data = MarketData {
            open: lane(0),
            high: lane(1),
            low: lane(2),
            close: lane(3),
            volume: lane(4),
            // An empty lane would be filled in again for each bar that is added.
            time: (0..bars as i64).collect(),
            mintick: self.data.mintick,
            timeframe: self.requested_period(read.timeframe),
            syminfo: self.data.syminfo.clone(),
            ..MarketData::default()
        };
        let average = |place: usize| {
            let read = rows.entries.iter().any(|(own, _)| *own == place);
            read.then(|| lane(place))
        };
        let supplied = Box::new([average(5), average(6), average(7), average(8)]);
        let mut run = self.new_run_on(read, &data, bytes, elements, pc)?;
        drop(data);
        let own = bars
            .saturating_mul(averages)
            .saturating_mul(size_of::<f64>());
        run.vm.bytes_reserved = run.vm.bytes_reserved.saturating_add(own);
        if let Some(chart) = &mut run.vm.requesting_chart {
            chart.averages = Some(supplied);
        }
        Ok(run)
    }

    /// Add a lower-timeframe bar that came after the chart's history.
    fn append_intrabar(&mut self, prices: [f64; PRICES.len()]) -> Result<(), RuntimeError> {
        self.reserve_realtime_append(false)?;
        if self.bars >= self.run_cells {
            self.grow_run_sized_buffers();
        }
        let data = &mut self.data;
        let [open, high, low, close, volume, averages @ ..] = prices;
        data.open.push(open);
        data.high.push(high);
        data.low.push(low);
        data.close.push(close);
        data.volume.push(volume);
        data.time.push(self.bars as i64);
        let chart = self.requesting_chart.as_mut();
        if let Some(lanes) = chart.and_then(|chart| chart.averages.as_mut()) {
            for (lane, value) in lanes.iter_mut().zip(averages) {
                if let Some(lane) = lane {
                    lane.push(value);
                }
            }
        }
        self.append_outputs();
        Ok(())
    }
}

/// How much work `counts` make together.
fn product(counts: [usize; 2]) -> u64 {
    (counts[0] as u64).saturating_mul(counts[1] as u64)
}
