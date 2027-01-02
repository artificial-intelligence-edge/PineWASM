//! One historical calculation per confirmed declaration bar. The script
//! sees the aggregate market. Only the final output uses chart coordinates.
use crate::{
    request_program,
    resample::{self, CalendarAlignment, HtfBar, Resampled},
    vm_layout, vm_memory_limit_error, CsilProgram, MarketData, PlotColorSeries, RunOptions,
    RunOutcome, RuntimeError, RuntimeErrorKind, Value,
};
use pinewasm_csil::CsilInstr;
use pinewasm_hir::IndicatorInfo;
use std::mem::size_of;

pub(super) struct Plan {
    pub(super) data: MarketData,
    pub(super) reserved: usize,
    visible: Vec<Option<usize>>,
    published: Vec<u32>,
}

pub(super) fn unsupported(message: impl Into<String>) -> RuntimeError {
    RuntimeError {
        kind: RuntimeErrorKind::Unsupported,
        message: message.into(),
        bar_index: None,
        instruction_offset: None,
        span: None,
    }
}

pub(super) fn validate(program: &CsilProgram) -> Result<(), RuntimeError> {
    pinewasm_csil::validate_indicator_timeframe(program).map_err(|message| RuntimeError {
        kind: RuntimeErrorKind::InvalidProgram,
        message: message.into(),
        bar_index: None,
        instruction_offset: None,
        span: None,
    })
}

/// Whether the script calculates on other bars than the chart's. The two
/// periods can be the same one in different words: `1440`, `D` and `1D` all
/// name a day. A calendar unit stays distinct from a fixed width that is as
/// long (`1W` and `7D`), as it does in a request.
pub(super) fn changes_frame(program: &CsilProgram, data: &MarketData) -> bool {
    let chart = &data.timeframe;
    program
        .metadata
        .indicator
        .as_ref()
        .and_then(|info| info.timeframe.as_deref())
        .is_some_and(|tf| match resample::host_timeframe_key(tf) {
            Some(period) => resample::host_timeframe_key(chart) != Some(period),
            None => pinewasm_hir::indicator_period(chart).as_deref() != Some(tf),
        })
}

/// Only a run over history can change the bars that the script calculates on.
pub(super) fn refuse_other_frame(
    program: &CsilProgram,
    data: &MarketData,
) -> Result<(), RuntimeError> {
    if changes_frame(program, data) {
        return Err(unsupported(
            "indicator timeframe projection requires a historical batch",
        ));
    }
    Ok(())
}

/// Whether `instruction` reads rows of the host that are aligned to the chart's
/// bars. They have no meaning on other bars, and the calculation feed leaves
/// them out, so the read would give `na` in silence. An instruction that is not
/// listed counts as one that does.
fn reads_host_rows(instruction: &CsilInstr, has_host_clock: bool) -> bool {
    use CsilInstr as I;
    match instruction {
        // A fixed request for the script's own feed can run again over the
        // confirmed bars, but not with a clock that the host made for the chart.
        I::ReadSecurity {
            selector,
            symbol_input,
            ..
        }
        | I::ReadSecurityExpr {
            selector,
            symbol_input,
            ..
        } => has_host_clock || selector.is_some() || symbol_input.is_some(),
        // So can one that counts its bars from the last confirmed one.
        I::ReadRequestProgram { .. } | I::LimitRequest { .. } => has_host_clock,
        I::PushNa
        | I::PushBool(_)
        | I::PushI64(_)
        | I::PushF64(_)
        | I::PushStr(_)
        | I::PushColor { .. }
        | I::Dup
        | I::Pop
        | I::ReadBuiltin { .. }
        | I::ReadUserSlot { .. }
        | I::ReadBuiltinDynamic { .. }
        | I::ReadUserSlotDynamic { .. }
        | I::StoreUserSlotCurrent { .. }
        | I::ReadInput { .. }
        | I::ReadPivotLevels { .. }
        | I::CallPivotPointLevels { .. }
        | I::ReadTimeTf { .. }
        | I::FootprintRowByPrice
        | I::WindowMean { .. }
        | I::WindowMeanDynamic { .. }
        | I::WindowExtremumDynamic { .. }
        | I::WindowStatisticDynamic { .. }
        | I::WindowPivotDynamic { .. }
        | I::EmaSimpleDynamic { .. }
        | I::CallPure { .. }
        | I::CallCollection { .. }
        | I::CallTa { .. }
        | I::IntAdd
        | I::IntSub
        | I::IntMul
        | I::IntDiv
        | I::PineIntDiv
        | I::IntRem
        | I::IntNeg
        | I::F64Add
        | I::F64Sub
        | I::F64Mul
        | I::F64Div
        | I::F64Rem
        | I::F64Neg
        | I::IntToF64
        | I::StrConcat
        | I::Select
        | I::CmpGt
        | I::CmpGe
        | I::CmpLt
        | I::CmpLe
        | I::CmpEq
        | I::CmpNe
        | I::BoolAnd
        | I::BoolOr
        | I::BoolNot
        | I::Jump { .. }
        | I::JumpIfFalse { .. }
        | I::JumpIfExact { .. }
        | I::JumpIfSlotWritten { .. }
        | I::PlotF64 { .. }
        | I::PlotStyledF64 { .. }
        | I::VisualColor { .. }
        | I::FillColor { .. }
        | I::RuntimeError
        | I::NewObject { .. }
        | I::CopyObject { .. }
        | I::GetField { .. }
        | I::SetField { .. }
        | I::ReadDrawingsAll { .. }
        | I::Log { .. }
        | I::AlertCondition
        | I::Return => false,
        _ => true,
    }
}

// Include the resampling workspace, projected OHLCV and clock lanes,
// lookup tables, and the expanded plots, colors and palette indices.
// The ordinary VM separately budgets its own feed clone and output.
fn reservation(p: &CsilProgram, d: &MarketData, groups: usize, rows: usize) -> Option<usize> {
    let roles = p
        .plots
        .iter()
        .map(|p| p.color_roles.len())
        .chain(p.visuals.iter().map(|v| v.color_roles.len()))
        .chain(p.fills.iter().map(|f| f.color_roles.len()))
        .try_fold(0usize, usize::checked_add)?;
    let lane = p
        .plots
        .len()
        .checked_mul(size_of::<Value>())?
        .checked_add(roles.checked_mul(size_of::<Value>() + size_of::<Option<u32>>())?)?;
    let workspace = groups.checked_mul(
        size_of::<HtfBar>() + 5 * size_of::<f64>() + 5 * size_of::<i64>() + size_of::<u32>(),
    )?;
    let chart = d
        .bars()
        .checked_mul(size_of::<usize>() + 3 * size_of::<i64>())?;
    let projection = rows.checked_mul(lane.checked_add(size_of::<Option<usize>>())?)?;
    let s = &d.syminfo;
    let symbol = [
        &s.ticker,
        &s.tickerid,
        &s.currency,
        &s.kind,
        &s.timezone,
        &s.basecurrency,
        &s.description,
        &s.country,
        &s.industry,
        &s.sector,
        &s.root,
        &s.prefix,
        &s.session,
        &s.session_hours,
        &s.regular_session_hours,
        &s.volumetype,
        &s.main_tickerid,
        &s.isin,
        &s.current_contract,
    ]
    .into_iter()
    .try_fold(0usize, |n, text| n.checked_add(text.len()))?;
    workspace
        .checked_add(chart)?
        .checked_add(projection)?
        .checked_add(symbol.checked_mul(2)?)
}

// A missing opening trade must not change the clock or the prices. Host
// bars already have authoritative opens. A close-only host lane identifies
// groups, but can place them off the exchange grid. Keep the first observed
// chart open in that case. `days` holds the trading day on which each bar
// opened as grouped, and follows the open to an earlier date.
fn set_clock(
    data: &MarketData,
    buckets: &mut Resampled,
    days: &mut [i64],
    seconds: i64,
    calendar: CalendarAlignment,
) -> Result<Vec<i64>, RuntimeError> {
    let supplied = resample::supplied_closes(data, seconds, calendar, buckets);
    if !supplied.is_empty() || buckets.bars.is_empty() {
        return Ok(supplied);
    }
    if let Some(ends) = request_program::continuous_closes(data, seconds, calendar, buckets) {
        // continuous_closes verified the UTC grid. Work from the period
        // containing the trade, since the final period can be shortened.
        const DAY: i64 = 86_400_000;
        for (index, bar) in buckets.bars.iter_mut().enumerate() {
            let open = match calendar {
                CalendarAlignment::Fixed => bar
                    .time
                    .checked_sub(bar.time.rem_euclid(DAY).rem_euclid(seconds * 1000)),
                CalendarAlignment::Weeks(_) | CalendarAlignment::Months(_) => {
                    resample::calendar_bucket_dates(data, seconds, calendar, bar.last_chart_bar)
                        .and_then(|(start, _)| start.checked_mul(DAY))
                }
            };
            bar.time =
                open.ok_or_else(|| unsupported("indicator timeframe open is out of range"))?;
            // continuous_closes verified that a trading day is a UTC date.
            if let Some(day) = days.get_mut(index) {
                *day = bar.time - bar.time.rem_euclid(DAY);
            }
        }
        return Ok(ends);
    }
    if let (CalendarAlignment::Fixed, Some(session)) = (calendar, data.day_session()) {
        if seconds <= 86_400 {
            let zone = data.exchange_zone();
            return buckets
                .bars
                .iter_mut()
                .map(|bar| {
                    session
                        .bucket(&zone, bar.time, seconds * 1000)
                        .map(|b| {
                            bar.time = b.open_ms;
                            b.close_ms
                        })
                        .map_err(|_| {
                            unsupported(
                                "indicator timeframe needs unambiguous session opens and closes",
                            )
                        })
                })
                .collect();
        }
    }
    Err(unsupported("indicator timeframe needs a confirmed closing clock. Supply requestTimeClose or requestBars for this period, or declare supported session hours"))
}

impl Plan {
    pub(super) fn prepare(
        program: &CsilProgram,
        info: &IndicatorInfo,
        data: &MarketData,
        options: &RunOptions,
    ) -> Result<Option<Self>, RuntimeError> {
        if !changes_frame(program, data) {
            return Ok(None);
        }
        let tf = info.timeframe.as_deref().unwrap_or_default();
        let (seconds, calendar) = resample::host_timeframe_key(tf)
            .ok_or_else(|| unsupported("indicator calculation requires a time-based timeframe"))?;
        let (chart, _) = resample::host_timeframe_key(&data.timeframe)
            .ok_or_else(|| unsupported("indicator calculation requires a time-based chart"))?;
        if seconds <= chart {
            return Err(unsupported(
                "indicator timeframe requires a higher period or the chart's exact period",
            ));
        }
        if options
            .realtime
            .as_ref()
            .is_some_and(|sim| !sim.ticks.is_empty())
        {
            return Err(unsupported(
                "indicator timeframe projection requires historical bars",
            ));
        }
        if !options.external_sources.is_empty()
            || options
                .inputs
                .values()
                .any(|v| matches!(v, crate::InputValue::ExternalSource(_)))
        {
            return Err(unsupported(
                "external input sources need values on the indicator timeframe",
            ));
        }
        // Never reinterpret host rows in a new frame or silently discard a
        // supplied grouping clock for a nested read.
        let has_host_clock = !data.request_bars.is_empty() || !data.request_time_close.is_empty();
        let requested = program.request_programs.iter().map(|r| &r.program);
        let requires_host = std::iter::once(program)
            .chain(requested)
            .flat_map(|program| &program.functions)
            .flat_map(|function| &function.code)
            .any(|instruction| reads_host_rows(instruction, has_host_clock));
        if requires_host {
            return Err(unsupported(
                "host-backed requests need feeds on the indicator timeframe",
            ));
        }
        if data.bars() > 0 && data.time.is_empty() {
            return Err(unsupported(
                "indicator timeframe projection requires chart timestamps",
            ));
        }
        let rows = vm_layout::run_bars(options.max_bars, data.bars());
        if u32::try_from(rows).is_err() {
            return Err(unsupported(
                "too many chart bars for indicator timeframe projection",
            ));
        }
        let groups = data
            .request_bars
            .iter()
            .find(|(key, _)| resample::host_timeframe_key(key) == Some((seconds, calendar)))
            .map_or(data.bars(), |(_, bars)| bars.time.len().max(data.bars()));
        let reserved = reservation(program, data, groups, rows)
            .filter(|&n| n <= options.max_vm_bytes_per_run)
            .ok_or_else(|| {
                vm_memory_limit_error(
                    options.max_vm_bytes_per_run,
                    "indicator timeframe projection exceeds the memory budget",
                )
            })?;
        if let Some(detail) = data.bucket_refusal(seconds, calendar, true) {
            return Err(unsupported(detail));
        }
        let mut buckets = resample::resample_aligned_security(data, seconds, calendar);
        let count = buckets.bucket_of.last().map_or(0, |last| last + 1);
        buckets.bars.truncate(count);
        if buckets.bucket_of.first().is_some_and(|&i| i != 0)
            || buckets
                .bucket_of
                .windows(2)
                .any(|pair| pair[1] > pair[0] + 1)
        {
            return Err(unsupported("indicator timeframe requires at least one chart bar in each supplied calculation bar"));
        }
        // The host's lane has the days of the bars that traded, so read it
        // before the opens move to where their periods start.
        let mut days = request_program::trading_days(data, &buckets, seconds, 0).map_err(|_| {
            unsupported("indicator timeframe needs a trading day for each calculation bar")
        })?;
        let mut ends = set_clock(data, &mut buckets, &mut days, seconds, calendar)?;
        if ends.len() != count || ends.windows(2).any(|w| w[0] >= w[1]) {
            return Err(unsupported(
                "indicator timeframe requires increasing close times",
            ));
        }
        if (0..rows).any(|i| {
            data.time_close_at(i) > ends[buckets.bucket_of[i]]
                || (i + 1 < rows && data.time_close_at(i) > data.time_at(i + 1))
        }) {
            return Err(unsupported(
                "chart bars must not straddle indicator timeframe boundaries",
            ));
        }
        // A missing last trade never implies an early close. Confirm on
        // the first supplied chart close reaching the end, or leave the
        // trailing calculation bar unexecuted. Respect the host's prefix.
        // One monotone cursor bounds the scan even on a sparse time axis.
        let mut at = 0;
        let mut published = Vec::with_capacity(count);
        for (bucket, &end) in buckets.bars.iter().zip(&ends) {
            at = at.max(bucket.last_chart_bar);
            // A daily bar without a supplied close reaches over the hours after
            // its session, as it does for a request.
            while at < rows && data.span_end_at(at) < end {
                at += 1;
            }
            if at < rows {
                published.push(
                    u32::try_from(at)
                        .map_err(|_| unsupported("indicator chart index exceeds u32"))?,
                );
            }
        }
        // Derive every output from the actual publication schedule. After
        // a trading gap two closes can first be observable on the same row.
        // Show the newest one there, while keeping both events below.
        let mut visible = vec![None; rows];
        for (index, &row) in published.iter().enumerate() {
            visible[row as usize] = Some(index);
        }
        if info.timeframe_gaps == Some(false) {
            let mut latest = None;
            for point in &mut visible {
                latest = point.or(latest);
                *point = latest;
            }
        }
        let confirmed = published.len();
        ends.truncate(confirmed);
        days.truncate(confirmed);
        let bars = &buckets.bars[..confirmed];
        let lane = |f: fn(&HtfBar) -> f64| bars.iter().map(f).collect();
        // The session flags of an intraday period follow the host's daily closes.
        let daily = data.daily_clock_key().filter(|_| seconds < 86_400);
        let daily = daily.map(|key| {
            let closes = &data.request_time_close[key];
            let day = bars.iter().zip(&ends);
            let day = day.map(|(bar, &end)| closes[bar.last_chart_bar].max(end));
            (key.clone(), day.collect())
        });
        let frame = MarketData {
            open: lane(|b| b.open),
            high: lane(|b| b.high),
            low: lane(|b| b.low),
            close: lane(|b| b.close),
            volume: lane(|b| b.volume),
            time: bars.iter().map(|b| b.time).collect(),
            time_close: ends,
            trading_day: days,
            mintick: data.mintick,
            syminfo: data.syminfo.clone(),
            timeframe: tf.to_owned(),
            chart_left_visible_bar_time: data.chart_left_visible_bar_time,
            chart_right_visible_bar_time: data.chart_right_visible_bar_time,
            upcoming_events: data.upcoming_events.clone(),
            request_time_close: daily.into_iter().collect(),
            ..MarketData::default()
        };
        frame.validate()?;
        Ok(Some(Self {
            data: frame,
            reserved,
            visible,
            published,
        }))
    }

    pub(super) fn project(self, mut out: RunOutcome) -> RunOutcome {
        let mut rows = self.visible.len();
        for e in &mut out.errors {
            let Some(bar) = e.bar_index else { return out };
            let Some(&at) = self.published.get(bar as usize) else {
                return out;
            };
            e.bar_index = Some(at);
            rows = rows.min(at as usize);
        }
        let visible = &self.visible[..rows];
        for plot in &mut out.plots {
            plot.values = project(visible, &plot.values, Value::Na);
        }
        for lane in out
            .plots
            .iter_mut()
            .flat_map(|p| &mut p.colors)
            .chain(out.visuals.iter_mut().flat_map(|v| &mut v.colors))
            .chain(out.fills.iter_mut().flat_map(|f| &mut f.colors))
        {
            project_color(visible, lane);
        }
        for bar in out
            .logs
            .iter_mut()
            .map(|l| &mut l.bar)
            .chain(out.alerts.iter_mut().map(|a| &mut a.bar))
        {
            if let Some(&at) = self.published.get(*bar as usize) {
                *bar = at;
            }
        }
        out.bars_executed = u32::try_from(rows).unwrap_or(u32::MAX);
        out
    }
}

fn project<T: Clone>(visible: &[Option<usize>], values: &[T], gap: T) -> Vec<T> {
    visible
        .iter()
        .map(|idx| idx.and_then(|i| values.get(i)).unwrap_or(&gap).clone())
        .collect()
}

fn project_color(visible: &[Option<usize>], lane: &mut PlotColorSeries) {
    lane.values = project(visible, &lane.values, Value::Na);
    lane.palette_indices = project(visible, &lane.palette_indices, None);
}
