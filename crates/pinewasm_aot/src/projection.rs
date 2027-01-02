//! Conservative, standalone WebAssembly-only projection of host-owned PineWASM surfaces.
//!
//! Standalone WebAssembly deliberately has no PineWASM host.  This pass therefore does a
//! few narrowly-scoped things before standalone WebAssembly emission:
//!
//! * finite `input.string(options = [...])` declarations travel over standalone WebAssembly's
//!   existing integer parameter lane as option indexes, then become canonical
//!   constant-pool handles inside the module;
//! * computations proven to flow only into drawing/table sinks may be erased,
//!   but only when they cannot fail in the VM. Today that is the
//!   drawing lifecycle: `DeleteDrawing`, and the `NewObject` +
//!   `RegisterDrawing` pair a `*.new` call lowers to, under a program-level
//!   heap bound the artifact enforces per request (see [`certify`]). Table
//!   and string-formatting instructions can fail and are never erased; and
//! * same-symbol `request.security` reads, reads of the chart timeframe the
//!   request names, and calendar calls in a timezone a string literal names
//!   are answered by the module itself (`serve_security_sites`,
//!   `serve_chart_sites`).
//!
//! Ordinary [`crate::compile_program`] analysis and emission never consult
//! this data.  Dynamic strings, and any host value that can reach a signal,
//! remain host sites and make standalone WebAssembly compilation fail closed.

use crate::analysis::{Analysis, IntMinGuard, Term, VTy};
use crate::AotError;
use kernel::{FlowError, FlowInput, FlowOp, FlowState, InstrClass, ResultCanon, ValueFact};
use pinewasm_csil::{CsilInstr, CsilProgram};
use pinewasm_hir::htf_shape::{check_htf_payload, htf_expr_shape, htf_source_code, HtfShapeError};
use pinewasm_hir::{BuiltinSeries, InputKind, InputValue, PureFunc};
use std::collections::{BTreeMap, BTreeSet};

mod kernel;
mod period_handle;
mod wf;

#[cfg(test)]
mod aeneas_refactor_tests;
/// Aeneas extraction roots for this pass (`--features aeneas` only).
#[cfg(feature = "aeneas")]
mod aeneas_roots_aot_projection;

/// One finite string input represented on the standalone WebAssembly wire as an integer index.
#[derive(Debug, Clone)]
pub(crate) struct StringOptions {
    /// Canonical `CsilProgram::constants` handles, in declared option order.
    pub handles: Vec<u32>,
    pub default_index: u32,
}

/// Caller-supplied text held at a fixed value, by input id. `Debug` prints
/// each value's byte length only, never the text.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct HeldText(pub BTreeMap<u32, String>);

impl std::fmt::Debug for HeldText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        debug_held_lengths(&self.0, f)
    }
}

/// Formats a held-text map as `{id: <len> bytes, ...}`, so no held value
/// reaches a log or error through `Debug`.
pub(crate) fn debug_held_lengths(
    held: &BTreeMap<u32, String>,
    f: &mut std::fmt::Formatter<'_>,
) -> std::fmt::Result {
    struct Length(usize);
    impl std::fmt::Debug for Length {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "<{} bytes>", self.0)
        }
    }
    f.debug_map()
        .entries(held.iter().map(|(id, value)| (id, Length(value.len()))))
        .finish()
}

/// Facts consumed only by the standalone WebAssembly analyzer/schema/emitter.
#[derive(Debug, Clone, Default)]
pub(crate) struct StandaloneWasmProjection {
    pub string_inputs: BTreeMap<u32, StringOptions>,
    pub color_inputs: BTreeSet<u32>,
    /// Free-form text inputs the caller held at a fixed value
    /// (`StandaloneWasmBuildConfig::held_text_inputs`): input id to the
    /// canonical constant-pool handle of the held text. A held read pushes
    /// that handle, and has no wire parameter.
    pub held_strings: BTreeMap<u32, u32>,
    /// The held text itself, by input id, for the timeframe a held input
    /// gives a `request.security` ([`SecurityTimeframe::of`]).
    pub held_values: HeldText,
    pub canonical_string_cmp: BTreeSet<usize>,
    /// Host sites whose values/effects are proven chart-only.
    pub chart_only: BTreeSet<usize>,
    /// The coordinate range check of each erased drawing constructor.
    pub drawing_checks: BTreeMap<usize, DrawingCheck>,
    /// Signal-slice placeholders that carry no instruction-budget charge
    /// (see `slice::Sliced::budget_free`).
    pub budget_free: BTreeSet<usize>,
    /// Lengths of erased display code that the run still checks before its
    /// first bar (see `slice::Sliced::erased_lengths`).
    pub erased_lengths: Vec<crate::slice::ErasedLength>,
    /// Fraction-carry instructions the emitter checks for exactness (see
    /// `fraction::Carried::exact_guard`).
    pub exact_guard: BTreeSet<usize>,
    /// Same-symbol `request.security` reads the module resamples itself, in
    /// lane order. Plain series are shared between identical sites; each
    /// compound expression has its own entry and scratch lanes.
    pub security_specs: Vec<SecuritySpec>,
    /// `ReadSecurity`/`ReadSecurityExpr` site → the lane it reads, and a
    /// `time(timeframe)` call's site ([`Self::time_open_site`]).
    pub security_site: BTreeMap<usize, SecuritySite>,
    /// `ReadSecurity`/`ReadSecurityExpr` sites the module cannot serve, and
    /// why. Each stays a host site; a refusal names the reason.
    pub security_refusals: BTreeMap<usize, SecurityRefusal>,
    /// The served `CallPure(TimeOpen)` sites, with the length in seconds
    /// their timeframe literal names. Each drops its five operands and
    /// compares that length with the chart's (`body.rs`): a shorter
    /// timeframe reads `na`, the chart's own reads the bar's open time, and
    /// only a longer one reads its lane in [`Self::security_site`]. A blank
    /// literal (`""`, `" "`) is the chart's own period: 0 here, with no lane,
    /// and it always reads the bar's open time.
    pub time_open_site: BTreeMap<usize, i64>,
    /// Scratch cell index of the first request's status cell; request `k`
    /// uses cell `security_status_base + k`.
    pub security_status_base: u32,
    /// Chart-timeframe reads and fixed-timezone calendar calls the module
    /// answers itself ([`Self::serve_chart_sites`]).
    pub chart_site: BTreeMap<usize, ChartSite>,
    /// Each served [`ChartSite::StringSeconds`] call, with one entry per
    /// string its operand can hold besides `na`.
    pub timeframe_seconds: BTreeMap<usize, Vec<TimeframeSeconds>>,
    /// Current-bar period reads the flow treats as known strings, each
    /// served as a [`ChartSite::PeriodHandle`] ([`period_handle`]).
    pub period_reads: BTreeSet<usize>,
    /// The texts a served period read is matched against, by canonical
    /// handle; empty unless a [`ChartSite::PeriodHandle`] is served.
    pub period_table: BTreeMap<u32, String>,
    /// Scratch cell index of the first of the four cells the runtime writes
    /// the request's chart timeframe to: its length in seconds, its
    /// multiplier, its `timeframe.is*` bits, and what passing
    /// `timeframe.period` to `timeframe.in_seconds` adds to the call's budget
    /// charge. Meaningful when [`Self::reads_timeframe`].
    pub timeframe_cells: u32,
    /// The most bars one request may execute, when erased drawing
    /// constructors made the no-failure certificate depend on a heap bound
    /// ([`certify`]). The standalone entry point refuses a longer request.
    pub max_bars: Option<u32>,
    /// The smallest request timeframes the module can run, published in the
    /// `pinewasm_capabilities` section ([`Self::serve_security_sites`]).
    pub request_timeframes: RequestTimeframes,
}

/// The smallest timeframes, in seconds, among the module's served
/// `request.security` reads. A host compares them with the chart
/// timeframe it evaluates on: a request below the chart timeframe reads
/// the chart's own bars in the module, where the interpreter stops.
///
/// Both leave out a request for the chart's own period (`""`,
/// `timeframe.period`, or an empty option or held value), which can never be
/// below the chart, and a `time(timeframe)` lane, which is not a request.
/// They describe the program the module carries, so a request the signal
/// slice removed is not counted. `None` means no request qualifies.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct RequestTimeframes {
    /// Over the requests that run on every bar: a read in a block that every
    /// path through the bar passes, outside any loop, whose timeframe the
    /// module bytes fix (a literal, a held input, or a free-text input's
    /// declared default).
    pub smallest_always_executed_literal: Option<i64>,
    /// Over every request, where an input with options counts its smallest
    /// servable option.
    pub smallest_overall: Option<i64>,
}

impl RequestTimeframes {
    /// Fold one served request in. `always` says whether its read runs on
    /// every bar.
    fn add(&mut self, timeframe: &SecurityTimeframe, always: bool) {
        let smallest = |current: Option<i64>, seconds: i64| {
            Some(current.map_or(seconds, |current| current.min(seconds)))
        };
        // A calendar week or month counts its nominal length, the seconds
        // the interpreter compares with the chart's before it groups.
        let known = match timeframe {
            SecurityTimeframe::Fixed(seconds) => Some(*seconds),
            SecurityTimeframe::Calendar(calendar) => Some(calendar.nominal_seconds()),
            SecurityTimeframe::Input { .. } => None,
        };
        match (known, timeframe) {
            (Some(seconds), _) if seconds > 0 => {
                self.smallest_overall = smallest(self.smallest_overall, seconds);
                if always {
                    self.smallest_always_executed_literal =
                        smallest(self.smallest_always_executed_literal, seconds);
                }
            }
            // 0 is the chart's own period and a negative entry an option
            // the module refuses when selected; neither can run below the
            // chart. A calendar option's word is decoded to its nominal
            // length first: its tag bits alone would read as a huge width.
            (None, SecurityTimeframe::Input { options, .. }) => {
                if let Some(least) = options
                    .iter()
                    .filter_map(|word| ServableTimeframe::from_option_word(*word).nominal_seconds())
                    .filter(|value| *value > 0)
                    .min()
                {
                    self.smallest_overall = smallest(self.smallest_overall, least);
                }
            }
            _ => {}
        }
    }
}

/// Whether block `block` runs on every bar: it lies on no cycle
/// (`on_cycle`, from [`blocks_on_cycles`]), the entry block reaches it, and
/// with it removed the entry reaches no `Return`, so every path through the
/// bar passes it.
fn runs_every_bar(analysis: &Analysis, on_cycle: &[bool], block: usize) -> bool {
    if on_cycle[block] {
        return false;
    }
    // Whether a walk from the entry, never entering `avoid`, finds a block
    // that `found` accepts.
    let reaches = |avoid: Option<usize>, found: &dyn Fn(usize) -> bool| {
        let mut seen = vec![false; analysis.blocks.len()];
        if let Some(avoid) = avoid {
            seen[avoid] = true;
        }
        if seen[0] {
            return false;
        }
        seen[0] = true;
        let mut pending = vec![0];
        while let Some(node) = pending.pop() {
            if found(node) {
                return true;
            }
            let next = match analysis.term[node] {
                Term::Fall(next) | Term::Jump(next) => [Some(next), None],
                Term::Branch { taken, fall } => [Some(taken), Some(fall)],
                Term::Return => [None, None],
            };
            for next in next.into_iter().flatten() {
                if next < seen.len() && !std::mem::replace(&mut seen[next], true) {
                    pending.push(next);
                }
            }
        }
        false
    };
    reaches(None, &|node| node == block)
        && !reaches(Some(block), &|node| analysis.term[node] == Term::Return)
}

/// How a standalone module converts the wall clock of a `timestamp` call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TimestampZone {
    /// Old six-field CSIL, always UTC.
    Utc,
    /// The request's exchange timezone, defaulting to UTC.
    Exchange,
    Fixed(i32),
    /// A literal's transitions from the same database as the interpreter.
    Rules(&'static [u8]),
}

impl TimestampZone {
    fn literal(name: &str) -> Option<Self> {
        match pinewasm_tz::resolve(name)? {
            pinewasm_tz::TimeZone::Fixed(offset) => Some(Self::Fixed(offset)),
            pinewasm_tz::TimeZone::Rules(_) => {
                Some(Self::Rules(pinewasm_tz::bundled_tzif(name)?.1))
            }
        }
    }
}

/// A host read the module answers from the request's `timeframe` field, or
/// a calendar or timestamp call it computes itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChartSite {
    /// `timeframe.multiplier`, a `timeframe.is*` predicate, `time_close` or
    /// `timenow`.
    Builtin(BuiltinSeries),
    /// A `timeframe.period` read whose only use is the `timeframe.in_seconds`
    /// call right after it: the module pushes a placeholder the call drops.
    PeriodArgument,
    /// `timeframe.in_seconds` of the chart's own period.
    PeriodSeconds,
    /// A `timeframe.period` read whose every use is a `==` / `!=` with a
    /// string the module knows when it is built, or a `Pop`: the module
    /// pushes the handle the runtime matched the request's timeframe to
    /// ([`period_handle`]).
    PeriodHandle,
    /// `timeframe.in_seconds` of a string the module knows when it is built:
    /// a literal, an option of a finite string input or held text, or a
    /// choice between them. Its results are in
    /// [`StandaloneWasmProjection::timeframe_seconds`].
    StringSeconds,
    /// A calendar function (`year`, `dayofmonth`, `weekofyear`, ...) of a
    /// time in the timezone a string literal names.
    Calendar {
        /// The runtime's part code (`runtime/src/calendar.rs`, `part`).
        part: i32,
        /// Seconds east of UTC.
        offset: i64,
        /// What the call costs the VM beyond its dispatch unit: a
        /// unit per byte of the timezone literal after the first
        /// (`charge_pure_string_work`).
        extra: u64,
    },
    /// `timestamp(year, month, day, hour, minute, second)` on the exchange
    /// clock (UTC in legacy programs), or
    /// `timestamp(timezone, ...)` with a fixed-offset or IANA timezone literal.
    Timestamp {
        zone: TimestampZone,
        /// What the call costs the VM beyond its dispatch unit, as
        /// for [`ChartSite::Calendar`]; 0 for the UTC form.
        extra: u64,
    },
}

/// The result of a served `timeframe.in_seconds` call for one string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TimeframeLength {
    /// The string's own length ([`string_timeframe_seconds`]).
    Seconds(i64),
    /// The string trims to nothing: the length of the request's chart
    /// timeframe, as [`ChartSite::PeriodSeconds`] reads it.
    Chart,
    /// The string is malformed: the call stops the run.
    Malformed,
}

/// What a served `timeframe.in_seconds` call returns for one string its
/// operand can hold, and what the interpreter charges for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TimeframeSeconds {
    /// The string's canonical constant-pool handle.
    pub handle: u32,
    pub length: TimeframeLength,
    /// What the call costs the interpreter beyond its dispatch unit: a unit
    /// per byte of the string after the first (`charge_pure_string_work`).
    pub extra: u64,
}

/// Where a `request.security` site finds its value and its status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SecuritySite {
    /// The output lane's ordinal among the security lanes.
    pub lane: u32,
    /// Index into [`StandaloneWasmProjection::security_specs`].
    pub spec: u32,
}

/// One same-symbol `request.security` read standalone WebAssembly can serve
/// without a host: a
/// plain price series over fixed-width higher-timeframe buckets. The
/// runtime fills a lane per spec from the chart bars
/// (`runtime/src/standalone_wasm.rs`, `fill_security_lane`); a site reads its lane at
/// the current bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SecuritySpec {
    /// Source code shared with the runtime (`security_source`).
    pub source: u8,
    pub timeframe: SecurityTimeframe,
    pub gaps_on: bool,
    pub lookahead_on: bool,
    /// A compound expression's postfix program (`runtime/src/standalone_wasm.rs`,
    /// `expr_op`); empty for a plain series.
    pub program: Vec<u8>,
    /// Scratch lanes after the output lane: one per ta slot, then one per
    /// history slot, each holding that slot's value per bucket, then the
    /// TA engine's cells for the windowed functions (`engine_lanes`).
    pub ta_slots: u32,
    pub history_slots: u32,
    pub engine_lanes: u32,
    /// For a `time(timeframe)` lane, the timeframe literal as written.
    /// The VM keeps a separate lane, and a separate one-time charge, for each
    /// distinct timeframe string, so `"D"` and `"1D"` (one length) stay apart.
    /// `None` for a `request.security` read.
    pub time_open: Option<String>,
}

/// Source code of a compound expression entry.
const SECURITY_SOURCE_EXPR: u8 = 9;
/// Source code of a `time(timeframe)` lane: each bar's bucket opening time,
/// the open time of the bucket's first bar (`runtime/src/standalone_wasm.rs`,
/// `security_source::TIME_OPEN`).
const SECURITY_SOURCE_TIME_OPEN: u8 = 10;

/// Where a request's timeframe comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SecurityTimeframe {
    /// Known at compile time, in seconds; 0 is the chart's own period.
    Fixed(i64),
    /// Known at compile time: calendar weeks or months.
    Calendar(CalendarTimeframe),
    /// The selected option of a finite string input, resolved by the
    /// runtime from the input table on every evaluation. `options` has one
    /// word per option ([`ServableTimeframe::option_word`]): seconds, 0 for
    /// the chart's own period, a tagged count for calendar weeks or months,
    /// or negative for an option the module cannot serve (selecting it fails
    /// the evaluation).
    Input {
        input: u32,
        default_index: u32,
        options: Vec<i64>,
    },
}

/// The calendar unit of a [`CalendarTimeframe`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CalendarUnit {
    /// Monday-based weeks, as the interpreter's `CalendarAlignment::Weeks`.
    Weeks,
    /// Calendar months, as the interpreter's `CalendarAlignment::Months`.
    Months,
}

/// A request for `count` calendar weeks or months (`"2W"`, `"3M"`). The
/// interpreter groups such a request by the date of each bar's close on the
/// exchange clock, not by a fixed width, so the module carries the unit and
/// the count rather than seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CalendarTimeframe {
    pub unit: CalendarUnit,
    /// At least 1, and at most [`MAX_CALENDAR_WEEKS`] or
    /// [`MAX_CALENDAR_MONTHS`].
    pub count: u32,
}

/// The most weeks the module serves: the largest count whose nominal length
/// stays within [`MAX_SECURITY_SECONDS`], past which the interpreter stops.
const MAX_CALENDAR_WEEKS: u32 = (MAX_SECURITY_SECONDS / 604_800) as u32;
/// The most months the module serves, by the same rule at 30 days a month.
const MAX_CALENDAR_MONTHS: u32 = (MAX_SECURITY_SECONDS / 2_592_000) as u32;
/// Tag bits of a calendar option word ([`ServableTimeframe::option_word`]).
/// A fixed width is below [`MAX_SECURITY_SECONDS`], under `2^32`, so a tagged
/// word can never be read as one. The runtime decodes the same bits
/// (`runtime/src/standalone_wasm.rs`, `security_period`).
const OPTION_WEEKS_TAG: i64 = 1 << 40;
const OPTION_MONTHS_TAG: i64 = 1 << 41;
/// Bits of a calendar option word that hold the count.
const OPTION_COUNT_MASK: i64 = (1 << 32) - 1;
// Every fixed width fits under the tag bits, so no width reads as a tag.
const _: () = assert!(MAX_SECURITY_SECONDS <= OPTION_COUNT_MASK);
/// Key-table cell flags of a calendar timeframe (`SecuritySpec::cell`,
/// byte 1). The count is then bytes 2–5.
const CELL_CALENDAR_WEEKS: u8 = 8;
const CELL_CALENDAR_MONTHS: u8 = 16;

impl CalendarTimeframe {
    /// The nominal length the interpreter's `timeframe_in_seconds` gives this
    /// timeframe: seven days a week, thirty days a month.
    pub(crate) fn nominal_seconds(self) -> i64 {
        let per = match self.unit {
            CalendarUnit::Weeks => 604_800,
            CalendarUnit::Months => 2_592_000,
        };
        i64::from(self.count) * per
    }

    /// The calendar timeframe of trimmed `text` when it is written as an
    /// optional count without a leading zero or a sign followed by `W` or
    /// `M` in either case, within the module's caps. On exactly these the
    /// interpreter's `timeframe_parts` and `timeframe_in_seconds` read the
    /// same count; every other spelling with a `W` or `M` unit is left to
    /// the caller to refuse, which is conservative but never wrong.
    fn parse(text: &str) -> Option<Self> {
        let trimmed = text.trim();
        let (digits, unit) = match trimmed.as_bytes().split_last()? {
            (b'W' | b'w', digits) => (digits, CalendarUnit::Weeks),
            (b'M' | b'm', digits) => (digits, CalendarUnit::Months),
            _ => return None,
        };
        let count = match digits {
            [] => 1,
            [b'1'..=b'9', rest @ ..] if rest.iter().all(u8::is_ascii_digit) && rest.len() < 9 => {
                std::str::from_utf8(digits).ok()?.parse::<u32>().ok()?
            }
            _ => return None,
        };
        let max = match unit {
            CalendarUnit::Weeks => MAX_CALENDAR_WEEKS,
            CalendarUnit::Months => MAX_CALENDAR_MONTHS,
        };
        (count <= max).then_some(Self { unit, count })
    }
}

/// How the module serves one timeframe string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ServableTimeframe {
    /// A fixed width in seconds; 0 is the chart's own period.
    Fixed(i64),
    /// Calendar weeks or months.
    Calendar(CalendarTimeframe),
    /// Neither: the module cannot serve it.
    Unservable,
}

impl ServableTimeframe {
    /// The word an input's option table carries for this timeframe: its
    /// seconds, a tagged count for a calendar one, or
    /// [`UNSERVABLE_TIMEFRAME`].
    fn option_word(self) -> i64 {
        match self {
            Self::Fixed(seconds) => seconds,
            Self::Calendar(CalendarTimeframe {
                unit: CalendarUnit::Weeks,
                count,
            }) => OPTION_WEEKS_TAG | i64::from(count),
            Self::Calendar(CalendarTimeframe {
                unit: CalendarUnit::Months,
                count,
            }) => OPTION_MONTHS_TAG | i64::from(count),
            Self::Unservable => UNSERVABLE_TIMEFRAME,
        }
    }

    /// The inverse of [`Self::option_word`].
    fn from_option_word(word: i64) -> Self {
        let count = u32::try_from(word & OPTION_COUNT_MASK).unwrap_or(0);
        let calendar = |unit| Self::Calendar(CalendarTimeframe { unit, count });
        match word & !OPTION_COUNT_MASK {
            _ if word < 0 => Self::Unservable,
            0 => Self::Fixed(word),
            OPTION_WEEKS_TAG => calendar(CalendarUnit::Weeks),
            OPTION_MONTHS_TAG => calendar(CalendarUnit::Months),
            _ => Self::Unservable,
        }
    }

    /// The length the interpreter compares with the chart's, or `None` for
    /// a timeframe the module cannot serve.
    fn nominal_seconds(self) -> Option<i64> {
        match self {
            Self::Fixed(seconds) => Some(seconds),
            Self::Calendar(calendar) => Some(calendar.nominal_seconds()),
            Self::Unservable => None,
        }
    }

    /// The timeframe a value known at build serves as, or `None`.
    fn security_timeframe(self) -> Option<SecurityTimeframe> {
        match self {
            Self::Fixed(seconds) => Some(SecurityTimeframe::Fixed(seconds)),
            Self::Calendar(calendar) => Some(SecurityTimeframe::Calendar(calendar)),
            Self::Unservable => None,
        }
    }
}

/// How the module serves timeframe string `timeframe`: a calendar week or
/// month in the spelling [`CalendarTimeframe::parse`] accepts, otherwise
/// the fixed width [`servable_timeframe_seconds`] reads, or neither.
pub(crate) fn servable_timeframe(timeframe: &str) -> ServableTimeframe {
    if pinewasm_hir::check_script_timeframe(timeframe).is_err() {
        return ServableTimeframe::Unservable;
    }
    if let Some(calendar) = CalendarTimeframe::parse(timeframe) {
        return ServableTimeframe::Calendar(calendar);
    }
    match servable_timeframe_seconds(timeframe) {
        seconds if seconds >= 0 => ServableTimeframe::Fixed(seconds),
        _ => ServableTimeframe::Unservable,
    }
}

/// The module's ceiling on a request timeframe (a hundred
/// leap years), which also fits the cell's four bytes of seconds.
const MAX_SECURITY_SECONDS: i64 = pinewasm_hir::MAX_REQUEST_TIMEFRAME_SECONDS;
/// Marks an option the module cannot resample.
const UNSERVABLE_TIMEFRAME: i64 = -1;

/// Seconds of a timeframe string as a fixed width: 0 for the empty
/// string (the chart's own period), [`UNSERVABLE_TIMEFRAME`] for calendar
/// weeks and months (no fixed width; [`servable_timeframe`] reads them) and
/// out-of-range values. Otherwise the same reading as
/// `pinewasm_vm::timeframe_in_seconds`: a bare number is minutes, `S`
/// seconds, `D` days, and any other unit letter one day.
pub fn servable_timeframe_seconds(timeframe: &str) -> i64 {
    // Only the empty string is the chart's own period; a timeframe that
    // trims to empty is read as one day.
    if timeframe.is_empty() {
        return 0;
    }
    let timeframe = timeframe.trim();
    if timeframe.is_empty() {
        return 86_400;
    }
    let (digits, unit) = match timeframe.chars().last() {
        Some(c) if c.is_ascii_alphabetic() => (
            &timeframe[..timeframe.len() - 1],
            Some(c.to_ascii_uppercase()),
        ),
        _ => (timeframe, None),
    };
    let count: i64 = digits.parse().unwrap_or(1).max(1);
    let seconds = match unit {
        None => count.saturating_mul(60),
        Some('S') => count,
        Some('D') => count.saturating_mul(86_400),
        Some('W' | 'M') => return UNSERVABLE_TIMEFRAME,
        Some(_) => 86_400,
    };
    if seconds > MAX_SECURITY_SECONDS {
        UNSERVABLE_TIMEFRAME
    } else {
        seconds
    }
}

/// A month in Pine's `timeframe.in_seconds`, as `pinewasm_vm::PINE_MONTH_SECONDS`.
pub(crate) const PINE_MONTH_SECONDS: i64 = 2_628_003;

/// What `timeframe.in_seconds` returns for a string the module knows when it
/// is built, read exactly as `pinewasm_vm::pine_timeframe_in_seconds` reads it:
/// the trimmed text's last byte is its unit when it is an ASCII letter, and
/// the rest is a signed decimal count. A bare count is minutes, `S` seconds,
/// `D` days, `W` weeks, `M` months of `PINE_MONTH_SECONDS` and any other
/// letter one day;
/// a count that does not parse is one, and a count below one is one. Text
/// that trims to nothing is one day here, but the call reads the chart's
/// timeframe for it ([`TimeframeLength::Chart`]).
pub(crate) fn string_timeframe_seconds(timeframe: &str) -> i64 {
    let bytes = timeframe.trim().as_bytes();
    let Some((&last, head)) = bytes.split_last() else {
        return 86_400;
    };
    let (count, unit) = if last.is_ascii_alphabetic() {
        (head, Some(last.to_ascii_uppercase()))
    } else {
        (bytes, None)
    };
    let count = pinewasm_hir::parse_i64_decimal_bytes(count)
        .unwrap_or(1)
        .max(1);
    match unit {
        None => count.saturating_mul(60),
        Some(b'S') => count,
        Some(b'D') => count.saturating_mul(86_400),
        Some(b'W') => count.saturating_mul(7).saturating_mul(86_400),
        Some(b'M') => count.saturating_mul(PINE_MONTH_SECONDS),
        Some(_) => 86_400,
    }
}

/// How the module serves a `time(timeframe)` call ([`time_open_spec`]).
enum TimeOpen {
    /// A blank literal: the chart's own period, the bar's open time.
    ChartPeriod,
    /// A fixed-width literal: the open time of the bar's bucket, from a lane.
    Lane(SecuritySpec),
}

/// How the module serves a `time(timeframe)` call at `pc`, or `None`. Such a
/// call lowers to `CallPure(TimeOpen)` over a timeframe literal, an empty
/// session and timezone, and both `bars_back` arguments zero, pushed by the
/// five instructions before it in the same block. `timeframe.change` lowers onto exactly this call
/// (`pinewasm_semantics`, `analyze_timeframe_change`).
///
/// The literal must name a fixed width ([`servable_timeframe_seconds`]).
/// Its bucket is read as UTC, as for a `request.security` lane.
/// A literal that trims to nothing selects the chart's own period
/// (`TimeOpen::ChartPeriod`), which reads the bar's open time before any bucket.
/// A calendar week or month keeps `host.vm`, and so does a fixed width too
/// long for a lane.
fn time_open_spec(
    pc: usize,
    program: &CsilProgram,
    analysis: &Analysis,
    leaders: &BTreeSet<usize>,
) -> Option<TimeOpen> {
    let code = &program.main().code;
    if !matches!(
        code.get(pc),
        Some(CsilInstr::CallPure {
            func: PureFunc::TimeOpen,
            argc: 5,
        })
    ) || !analysis.host_site.get(pc).copied().unwrap_or(false)
        || analysis.operand_tys.get(pc).map(Vec::as_slice)
            != Some(&[VTy::Str, VTy::Str, VTy::Str, VTy::I64, VTy::I64][..])
        || analysis.result_tys.get(pc).map(Vec::as_slice) != Some(&[VTy::I64][..])
    {
        return None;
    }
    let first = pc.checked_sub(5)?;
    if (first + 1..=pc).any(|at| leaders.contains(&at)) {
        return None;
    }
    let constant = |at: usize| match code.get(at) {
        Some(CsilInstr::PushStr(handle)) => program.constants.get(*handle as usize),
        _ => None,
    };
    let timeframe = constant(first)?;
    if !constant(first + 1)?.is_empty()
        || !constant(first + 2)?.is_empty()
        || !matches!(code.get(first + 3), Some(CsilInstr::PushI64(0)))
        || !matches!(code.get(first + 4), Some(CsilInstr::PushI64(0)))
    {
        return None;
    }
    if timeframe.trim().is_empty() {
        return Some(TimeOpen::ChartPeriod);
    }
    let seconds = match servable_timeframe(timeframe) {
        ServableTimeframe::Fixed(seconds) if seconds > 0 => seconds,
        // The interpreter's `time` groups a calendar week or month by its
        // own calendar rules, which this fixed-width lane does not model:
        // never fold one into its nominal seconds here.
        ServableTimeframe::Calendar(_) => return None,
        ServableTimeframe::Fixed(_) | ServableTimeframe::Unservable => return None,
    };
    Some(TimeOpen::Lane(SecuritySpec {
        source: SECURITY_SOURCE_TIME_OPEN,
        timeframe: SecurityTimeframe::Fixed(seconds),
        gaps_on: false,
        // Every bar of a bucket reads the bucket's own opening time.
        lookahead_on: true,
        program: Vec::new(),
        ta_slots: 0,
        history_slots: 0,
        engine_lanes: 0,
        time_open: Some(timeframe.clone()),
    }))
}

/// Whether the module answers builtin `source` from the request's chart
/// timeframe ([`ChartSite::Builtin`]).
fn chart_timeframe_builtin(source: BuiltinSeries) -> bool {
    use BuiltinSeries as B;
    matches!(
        source,
        B::TimeframeMultiplier
            | B::TimeframeIsseconds
            | B::TimeframeIsminutes
            | B::TimeframeIsdaily
            | B::TimeframeIsweekly
            | B::TimeframeIsmonthly
            | B::TimeframeIsdwm
            | B::TimeframeIsintraday
            | B::TimeframeIsticks
            | B::TimeClose
            | B::Timenow
    )
}

/// The runtime's part code for a calendar function
/// (`runtime/src/calendar.rs`, `part`), or `None` for any other call.
fn calendar_part(func: PureFunc) -> Option<i32> {
    use pinewasm_hir::CalendarField as F;
    Some(match func {
        PureFunc::Calendar(F::DayOfWeek) => 0,
        PureFunc::Calendar(F::DayOfMonth) => 1,
        PureFunc::Calendar(F::Month) => 2,
        PureFunc::Calendar(F::Year) => 3,
        PureFunc::Calendar(F::Hour) => 4,
        PureFunc::Calendar(F::Minute) => 5,
        PureFunc::Calendar(F::Second) => 6,
        PureFunc::WeekOfYear => 7,
        _ => return None,
    })
}

/// The constant handle of the string literal a call at `pc` takes as its
/// first of `argc` operands, or `None` unless one `PushStr` in the call's own
/// block pushed it.
///
/// The walk goes back from the call, tracking which stack cell holds that
/// operand: an instruction that pushed it ends the walk, and one that left it
/// alone moves it by what it popped and pushed. Nothing between the literal
/// and the call may be a jump target, where a cell could come from another
/// path. Any other producer (a `Dup`, a call, a read) gives `None`, so a
/// timezone chosen at run time keeps its host site.
fn pushed_literal(
    code: &[CsilInstr],
    analysis: &Analysis,
    leaders: &BTreeSet<usize>,
    pc: usize,
    argc: usize,
) -> Option<usize> {
    let at = operand_push(analysis, pc, argc, |at| leaders.contains(&at))?;
    match &code[at] {
        CsilInstr::PushStr(handle) => Some(*handle as usize),
        _ => None,
    }
}

/// Find a single-result producer in this basic block. Depth 1 is the top
/// of the stack before the consuming instruction.
fn operand_push(
    analysis: &Analysis,
    pc: usize,
    mut depth: usize,
    leader: impl Fn(usize) -> bool,
) -> Option<usize> {
    if depth == 0 || leader(pc) {
        return None;
    }
    for at in (0..pc).rev() {
        let pushed = analysis.result_tys.get(at)?.len();
        let popped = analysis.operand_tys.get(at)?.len();
        if depth <= pushed {
            return (pushed == 1).then_some(at);
        }
        if leader(at) {
            return None;
        }
        depth = depth - pushed + popped;
    }
    None
}

/// Why the module cannot serve a `request.security` read itself, so the
/// read stays a host site. Its text completes "request.security: " in a
/// refusal message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SecurityRefusal {
    /// The instruction is not a `request.security` read that a module could
    /// serve in another form: it is something else, or the host evaluates its
    /// expression for another symbol.
    NotARequest,
    /// It reads another symbol's feed.
    OtherSymbol,
    /// Its timeframe is an expression over inputs (`timeframe_expr` with no
    /// nominal seconds).
    TimeframeExpr,
    /// [`SecurityTimeframe::of`] refused its timeframe, or a calendar week
    /// or month literal is spelled in a way the module does not read
    /// ([`CalendarTimeframe::parse`]).
    Timeframe,
    /// The shared shape check refused it.
    Shape(HtfShapeError),
    /// Its expression is a program of its own.
    Program,
    /// Its `calc_bars_count` makes its expression a program of its own.
    Limited,
}

impl SecurityRefusal {
    /// Check a read's feed and its literal calendar timeframe, if it has
    /// one: `Ok(Some(..))` for a calendar week or month literal the module
    /// serves, `Ok(None)` for a timeframe [`SecurityTimeframe::of`] reads.
    ///
    /// The front end carries a `W` literal as a `timeframe_expr` holding the
    /// literal text, with its nominal seconds, and an `M` literal as
    /// `calendar_months` (`pinewasm_semantics::requests`). The interpreter
    /// groups the first by the text's own reading, and the second by
    /// `calendar_months`, whatever the spelling; the module serves the
    /// first only in the canonical spelling and the second only when its
    /// nominal seconds are exactly `calendar_months` thirty-day months.
    fn of_feed(
        other_symbol: bool,
        htf_seconds: i64,
        timeframe_expr: Option<&str>,
        calendar_months: Option<u32>,
    ) -> Result<Option<CalendarTimeframe>, Self> {
        if other_symbol {
            return Err(Self::OtherSymbol);
        }
        let literal = match (timeframe_expr, calendar_months) {
            (Some(encoded), _) if htf_seconds > 0 => {
                literal_timeframe_text(encoded).and_then(|text| CalendarTimeframe::parse(&text))
            }
            (Some(_), _) => return Err(Self::TimeframeExpr),
            (None, Some(count)) => Some(CalendarTimeframe {
                unit: CalendarUnit::Months,
                count,
            })
            .filter(|calendar| calendar.count >= 1 && calendar.count <= MAX_CALENDAR_MONTHS),
            (None, None) => return Ok(None),
        };
        match literal {
            Some(calendar) if calendar.nominal_seconds() == htf_seconds => Ok(Some(calendar)),
            _ => Err(Self::Timeframe),
        }
    }
}

/// The text of a request timeframe literal the front end carried as an
/// encoded `timeframe_expr`: `@input_expr+`, then the hex of an
/// `InputActiveExpr::Value` holding a string. `None` for anything else.
fn literal_timeframe_text(encoded: &str) -> Option<String> {
    let hex = encoded.strip_prefix("@input_expr+")?;
    if hex.len() % 2 != 0 || hex.len() > 128 * 1024 {
        return None;
    }
    let bytes = hex
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect::<Option<Vec<u8>>>()?;
    match serde_json::from_slice::<pinewasm_hir::InputActiveExpr>(&bytes).ok()? {
        pinewasm_hir::InputActiveExpr::Value {
            value: InputValue::String(text),
        } => Some(text),
        _ => None,
    }
}

impl std::fmt::Display for SecurityRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotARequest => f.write_str("not a request.security read"),
            Self::OtherSymbol => f.write_str("it reads another symbol"),
            Self::TimeframeExpr => {
                f.write_str("its timeframe is chosen by an expression rather than one input")
            }
            Self::Timeframe => f.write_str(
                "the module cannot serve its timeframe; it serves fixed lengths up to 100 years, \
                 and calendar weeks and months written as a count and a unit, such as \"2W\" or \
                 \"3M\"",
            ),
            Self::Shape(error) => write!(f, "{error}"),
            Self::Program => f.write_str(
                "its expression runs as a program of its own, which the module does not carry",
            ),
            Self::Limited => f.write_str(
                "its `calc_bars_count` makes it run as a program of its own, which the module \
                 does not carry",
            ),
        }
    }
}

impl SecuritySpec {
    /// Lanes this spec occupies: its output lane plus its scratch lanes.
    pub fn lanes(&self) -> u32 {
        1 + self.ta_slots + self.history_slots + self.engine_lanes
    }

    /// The spec for a `ReadSecurity`/`ReadSecurityExpr` instruction, or why
    /// the module cannot serve the read: another symbol's feed, a calendar
    /// month (which needs the exchange timezone), a timeframe computed by an
    /// input expression, a timeframe input none of whose values can be
    /// served, or an expression the shared shape check
    /// ([`pinewasm_hir::htf_shape::htf_expr_shape`]) refuses.
    fn of(
        instr: &CsilInstr,
        program: &CsilProgram,
        string_inputs: &BTreeMap<u32, StringOptions>,
        held_values: &BTreeMap<u32, String>,
    ) -> Result<Self, SecurityRefusal> {
        let timeframe = |htf_seconds: i64, calendar: Option<CalendarTimeframe>| match calendar {
            Some(calendar) => Ok(SecurityTimeframe::Calendar(calendar)),
            None => SecurityTimeframe::of(htf_seconds, program, string_inputs, held_values)
                .ok_or(SecurityRefusal::Timeframe),
        };
        let spec = match instr {
            CsilInstr::ReadSecurity {
                selector,
                symbol_input: _,
                source,
                htf_seconds,
                timeframe_expr,
                calendar_months,
                gaps_on,
                lookahead_on,
            } => {
                let calendar = SecurityRefusal::of_feed(
                    selector.is_some(),
                    *htf_seconds,
                    timeframe_expr.as_deref(),
                    *calendar_months,
                )?;
                let source = htf_source_code(*source)
                    .ok_or(SecurityRefusal::Shape(HtfShapeError::Series(*source)))?;
                Self {
                    source,
                    timeframe: timeframe(*htf_seconds, calendar)?,
                    gaps_on: *gaps_on,
                    lookahead_on: *lookahead_on,
                    program: Vec::new(),
                    ta_slots: 0,
                    history_slots: 0,
                    engine_lanes: 0,
                    time_open: None,
                }
            }
            CsilInstr::ReadSecurityExpr {
                selector: Some(_), ..
            } => return Err(SecurityRefusal::NotARequest),
            CsilInstr::ReadSecurityExpr {
                expr,
                selector: None,
                symbol_input: _,
                htf_seconds,
                timeframe_expr,
                calendar_months,
                gaps_on,
                lookahead_on,
            } => {
                let calendar = SecurityRefusal::of_feed(
                    false,
                    *htf_seconds,
                    timeframe_expr.as_deref(),
                    *calendar_months,
                )?;
                let timeframe = timeframe(*htf_seconds, calendar)?;
                let shape = htf_expr_shape(expr, &program.inputs, timeframe.option_count())
                    .map_err(SecurityRefusal::Shape)?;
                Self {
                    source: SECURITY_SOURCE_EXPR,
                    timeframe,
                    gaps_on: *gaps_on,
                    lookahead_on: *lookahead_on,
                    program: shape.program,
                    ta_slots: shape.ta_slots,
                    history_slots: shape.history_slots,
                    engine_lanes: shape.engine_lanes,
                    time_open: None,
                }
            }
            CsilInstr::ReadRequestProgram { .. } => return Err(SecurityRefusal::Program),
            _ => return Err(SecurityRefusal::NotARequest),
        };
        // A plain read's payload is its header and option table; an
        // expression's was checked with its program above.
        check_htf_payload(spec.timeframe.option_count(), spec.program.len())
            .map_err(SecurityRefusal::Shape)?;
        Ok(spec)
    }

    /// The eight key-table cell bytes the runtime decodes. `status_cell` is
    /// the scratch cell the runtime reports this lane's outcome in.
    ///
    /// Byte 0 is the source; byte 1 the flags (gaps on 1, lookahead on 2,
    /// timeframe from an input 4, calendar weeks 8, calendar months 16);
    /// bytes 2–5 the fixed seconds or the calendar count (LE u32), or the
    /// input index and default option (two LE u16); bytes 6–7 the status
    /// cell.
    pub fn cell(&self, status_cell: u16) -> [u8; 8] {
        let mut cell = [0u8; 8];
        cell[0] = self.source;
        cell[1] = u8::from(self.gaps_on) | (u8::from(self.lookahead_on) << 1);
        match &self.timeframe {
            SecurityTimeframe::Fixed(seconds) => {
                cell[2..6].copy_from_slice(&(*seconds as u32).to_le_bytes());
            }
            SecurityTimeframe::Calendar(calendar) => {
                cell[1] |= match calendar.unit {
                    CalendarUnit::Weeks => CELL_CALENDAR_WEEKS,
                    CalendarUnit::Months => CELL_CALENDAR_MONTHS,
                };
                cell[2..6].copy_from_slice(&calendar.count.to_le_bytes());
            }
            SecurityTimeframe::Input {
                input,
                default_index,
                ..
            } => {
                cell[1] |= 4;
                cell[2..4].copy_from_slice(&(*input as u16).to_le_bytes());
                cell[4..6].copy_from_slice(&(*default_index as u16).to_le_bytes());
            }
        }
        cell[6..8].copy_from_slice(&status_cell.to_le_bytes());
        cell
    }

    /// The entry's payload, a whole number of 8-byte words: a header word
    /// (option count, ta slot count, engine lane count and history slot
    /// count, each LE u16), one LE i64 word per option of an
    /// input-selected timeframe ([`ServableTimeframe::option_word`]), then
    /// the expression program.
    pub fn payload(&self) -> Vec<u8> {
        let options: &[i64] = match &self.timeframe {
            SecurityTimeframe::Fixed(_) | SecurityTimeframe::Calendar(_) => &[],
            SecurityTimeframe::Input { options, .. } => options,
        };
        let mut payload = Vec::with_capacity(8 + options.len() * 8 + self.program.len());
        payload.extend_from_slice(&(options.len() as u16).to_le_bytes());
        payload.extend_from_slice(&(self.ta_slots as u16).to_le_bytes());
        payload.extend_from_slice(&(self.engine_lanes as u16).to_le_bytes());
        payload.extend_from_slice(&(self.history_slots as u16).to_le_bytes());
        for seconds in options {
            payload.extend_from_slice(&seconds.to_le_bytes());
        }
        payload.extend_from_slice(&self.program);
        payload
    }
}

impl SecurityTimeframe {
    /// Options of an input-selected timeframe, each one word of the
    /// payload; 0 for a fixed timeframe.
    fn option_count(&self) -> usize {
        match self {
            Self::Fixed(_) | Self::Calendar(_) => 0,
            Self::Input { options, .. } => options.len(),
        }
    }

    /// The timeframe a request's `htf_seconds` operand names, or `None`
    /// when the module cannot serve any value it may take.
    fn of(
        htf_seconds: i64,
        program: &CsilProgram,
        string_inputs: &BTreeMap<u32, StringOptions>,
        held_values: &BTreeMap<u32, String>,
    ) -> Option<Self> {
        if htf_seconds >= 0 {
            return (htf_seconds <= MAX_SECURITY_SECONDS).then_some(Self::Fixed(htf_seconds));
        }
        // `-(input_id + 1)` names a run-constant string input.
        let input = u32::try_from(-i128::from(htf_seconds) - 1).ok()?;
        let decl = program.inputs.get(input as usize)?;
        if decl.kind != InputKind::String || input > u32::from(u16::MAX) {
            return None;
        }
        // A held input runs the caller's value, as an interpreter override
        // would. An empty value is the chart's own period on both sides.
        if let Some(held) = held_values.get(&input) {
            return servable_timeframe(held).security_timeframe();
        }
        if let Some(options) = string_inputs.get(&input) {
            let words: Vec<i64> = decl
                .constraints
                .options
                .iter()
                .map(|option| match option {
                    InputValue::String(value) => servable_timeframe(value).option_word(),
                    _ => UNSERVABLE_TIMEFRAME,
                })
                .collect();
            if words.len() != options.handles.len() || words.iter().all(|value| *value < 0) {
                return None;
            }
            Some(Self::Input {
                input,
                default_index: options.default_index,
                options: words,
            })
        } else {
            // An unbounded string input has no wire lane, so the module
            // always runs its declared default.
            let InputValue::String(default) = &decl.defval else {
                return None;
            };
            servable_timeframe(default).security_timeframe()
        }
    }
}

/// The VM heap budgets that a standalone artifact is checked against:
/// the run-wide live element cap (`RunOptions::max_collection_elements`,
/// baked into the artifact) and the live object cap
/// (`pinewasm_mir::heap::DEFAULT_MAX_LIVE_OBJECTS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HeapBudget {
    pub max_elements: u64,
    pub max_objects: u64,
}

impl Default for HeapBudget {
    fn default() -> Self {
        Self {
            max_elements: crate::heap_defaults::MAX_ELEMENTS,
            max_objects: crate::heap_defaults::MAX_OBJECTS,
        }
    }
}

impl StandaloneWasmProjection {
    /// Clone the program and intern every finite string option.  The source
    /// program is untouched, so ordinary CSAW and VM paths keep their
    /// exact input and string-table behavior.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn prepare(program: &CsilProgram) -> Result<(CsilProgram, Self), AotError> {
        Self::prepare_with_held(program, &BTreeMap::new())
    }

    /// [`Self::prepare`], with each input in `held` resolved to its held
    /// text. The caller has checked that every id names a free-form text
    /// input (`standalone_wasm_attempts`). An empty `held` gives exactly
    /// what [`Self::prepare`] always gave.
    pub fn prepare_with_held(
        program: &CsilProgram,
        held: &BTreeMap<u32, String>,
    ) -> Result<(CsilProgram, Self), AotError> {
        let mut projected = program.clone();
        let mut out = Self::default();

        // Serialized/JS-supplied CSIL is validator-legal with duplicate string
        // contents at distinct constant-pool indexes.  The ordinary VM
        // compares their contents; standalone WebAssembly's canonical-string comparison uses
        // handles. Rewrite every PushStr in the projected clone to the first
        // handle for its content before proving handle equality.  Keeping the
        // pool itself intact preserves every externally-visible index while
        // ensuring no executed constant can carry a duplicate handle.
        let mut first_handle: BTreeMap<String, u32> = BTreeMap::new();
        let mut canonical_handle = Vec::with_capacity(projected.constants.len());
        for (index, value) in projected.constants.iter().enumerate() {
            let handle = *first_handle.entry(value.clone()).or_insert(index as u32);
            canonical_handle.push(handle);
        }
        let main = projected
            .functions
            .first_mut()
            .ok_or(AotError::NoFunctions)?;
        for instr in &mut main.code {
            if let CsilInstr::PushStr(handle) = instr {
                *handle = *canonical_handle.get(*handle as usize).ok_or_else(|| {
                    AotError::InvalidProgram(format!(
                        "string constant handle {handle} is out of range"
                    ))
                })?;
            }
        }

        for decl in &program.inputs {
            match decl.kind {
                InputKind::String if !decl.constraints.options.is_empty() => {
                    let InputValue::String(default) = &decl.defval else {
                        return Err(AotError::InvalidProgram(format!(
                            "string input {} has non-string default",
                            decl.id
                        )));
                    };
                    let mut handles = Vec::with_capacity(decl.constraints.options.len());
                    let mut default_index = None;
                    let mut seen = BTreeSet::new();
                    for (index, option) in decl.constraints.options.iter().enumerate() {
                        let InputValue::String(value) = option else {
                            return Err(AotError::InvalidProgram(format!(
                                "string input {} has a non-string option",
                                decl.id
                            )));
                        };
                        if !seen.insert(value.clone()) {
                            return Err(AotError::InvalidProgram(format!(
                                "string input {} has duplicate option {value:?}",
                                decl.id
                            )));
                        }
                        if value == default {
                            default_index = Some(index as u32);
                        }
                        let handle = match projected.constants.iter().position(|item| item == value)
                        {
                            Some(handle) => handle as u32,
                            None => {
                                projected.constants.push(value.clone());
                                (projected.constants.len() - 1) as u32
                            }
                        };
                        handles.push(handle);
                    }
                    let default_index = default_index.ok_or_else(|| {
                        AotError::InvalidProgram(format!(
                            "string input {} default {default:?} is not in its options",
                            decl.id
                        ))
                    })?;
                    out.string_inputs.insert(
                        decl.id,
                        StringOptions {
                            handles,
                            default_index,
                        },
                    );
                }
                InputKind::Color => {
                    out.color_inputs.insert(decl.id);
                }
                _ => {}
            }
        }

        // A held value takes the first handle with its content, as an option
        // does, so `held == "D"` compares equal handles exactly when the
        // interpreter compares equal text.
        for (&id, value) in held {
            let handle = match projected.constants.iter().position(|item| item == value) {
                Some(handle) => handle as u32,
                None => {
                    projected.constants.push(value.clone());
                    (projected.constants.len() - 1) as u32
                }
            };
            out.held_strings.insert(id, handle);
        }
        out.held_values = HeldText(held.clone());

        Ok((projected, out))
    }

    /// Prove canonical comparisons and chart-only value flows, then remove
    /// only those sites from the host plan.  The original typed analysis is
    /// retained; projection changes where an already-typed opcode executes,
    /// not its stack contract.
    ///
    /// This wrapper only classifies instructions and looks up the input
    /// maps; the proofs themselves run in the index-only [`kernel`].
    pub fn finish(
        &mut self,
        program: &CsilProgram,
        analysis: &mut Analysis,
        budget: HeapBudget,
    ) -> Result<(), AotError> {
        // The classification: an instruction keeps its chart class
        // only when it cannot fail in the VM, so erasing it cannot turn a VM
        // error into a completed standalone run.
        let certified = certify(program, analysis, budget);
        self.finish_with(program, analysis, certified.classes)?;
        self.drawing_checks = certified.drawing_checks;
        let code = &program.main().code;
        let erases_constructor = self
            .chart_only
            .iter()
            .any(|&pc| matches!(code[pc], CsilInstr::NewObject { .. }));
        self.max_bars = if erases_constructor {
            certified.max_bars
        } else {
            None
        };
        self.serve_security_sites(program, analysis);
        self.serve_chart_sites(program, analysis);
        Ok(())
    }

    /// A read may need the chart scratch cells even when the host is
    /// allowed to omit the timeframe field.
    pub fn reads_timeframe(&self) -> bool {
        self.requires_timeframe()
            || self
                .chart_site
                .values()
                .any(|site| matches!(site, ChartSite::Builtin(BuiltinSeries::TimeframeIsticks)))
    }

    /// An `isticks` read alone historically needed no timeframe. Keep
    /// the interpreter's daily default for callers that omit it.
    pub fn requires_timeframe(&self) -> bool {
        // A served `time(timeframe)` compares its timeframe with the chart's.
        self.time_open_site.values().any(|seconds| *seconds > 0)
            || self.chart_site.iter().any(|(pc, site)| match site {
                ChartSite::Builtin(source) => *source != BuiltinSeries::TimeframeIsticks,
                ChartSite::PeriodArgument | ChartSite::PeriodSeconds | ChartSite::PeriodHandle => {
                    true
                }
                ChartSite::StringSeconds => self
                    .timeframe_seconds
                    .get(pc)
                    .into_iter()
                    .flatten()
                    .any(|result| result.length == TimeframeLength::Chart),
                ChartSite::Calendar { .. } | ChartSite::Timestamp { .. } => false,
            })
    }

    /// The private lane of chart closing times follows all request lanes.
    pub fn reads_chart_closes(&self) -> bool {
        self.chart_site.values().any(|site| {
            matches!(
                site,
                ChartSite::Builtin(BuiltinSeries::TimeClose | BuiltinSeries::Timenow)
            )
        })
    }

    /// Whether a served site calls the runtime's calendar function.
    pub fn calls_calendar(&self) -> bool {
        self.chart_site
            .values()
            .any(|site| matches!(site, ChartSite::Calendar { .. }))
    }

    /// Only numeric timestamps without a timezone need a per-request zone.
    pub fn reads_timestamp_zone(&self) -> bool {
        self.chart_site.values().any(|site| {
            matches!(
                site,
                ChartSite::Timestamp {
                    zone: TimestampZone::Exchange,
                    ..
                }
            )
        })
    }

    /// Whether a served site calls the runtime's `timestamp` function.
    pub fn calls_timestamp(&self) -> bool {
        self.chart_site
            .values()
            .any(|site| matches!(site, ChartSite::Timestamp { .. }))
    }

    /// Reads of the chart timeframe, and calendar calls in a timezone a
    /// string literal names, stop being host sites. The request carries the
    /// timeframe (`timeframe`), and a calendar part of a time in a fixed
    /// timezone is integer arithmetic the runtime does the way the VM does.
    /// Runs after the chart-only proof, like the security sites.
    ///
    /// Served: `timeframe.multiplier`, the `timeframe.is*` predicates,
    /// `time_close` and `timenow`; `timeframe.in_seconds` of a
    /// `timeframe.period` read right before it, which is what the call with
    /// no argument compiles to, and of a string the module knows when it is
    /// built ([`ChartSite::StringSeconds`]); and `year`, `month`, `dayofmonth`,
    /// `dayofweek`, `hour`, `minute`, `second` and `weekofyear` of a time
    /// with a string literal right before the call as the timezone; and
    /// `timestamp` of six integer fields, on the exchange clock or with a string literal as
    /// the timezone, wherever in the same block that literal was pushed. A
    /// `timeframe.period` used any other way stays a host site: the module
    /// has the request's timeframe as numbers, not as the string the
    /// VM would compare or print.
    fn serve_chart_sites(&mut self, program: &CsilProgram, analysis: &mut Analysis) {
        let code = &program.main().code;
        // A pair of instructions is one unit only when nothing jumps between
        // them, so the second consumes exactly what the first pushed.
        let leaders: BTreeSet<usize> = analysis.blocks.iter().map(|block| block.start).collect();
        let hosted = |pc: usize, analysis: &Analysis| {
            analysis.host_site.get(pc).copied().unwrap_or(false) && !self.chart_only.contains(&pc)
        };
        let typed = |pc: usize, operands: &[VTy], result: VTy, analysis: &Analysis| {
            analysis.operand_tys.get(pc).map(Vec::as_slice) == Some(operands)
                && analysis.result_tys.get(pc).map(Vec::as_slice) == Some(&[result][..])
        };
        let mut served = Vec::new();
        for (pc, instr) in code.iter().enumerate() {
            if !hosted(pc, analysis) {
                continue;
            }
            match instr {
                CsilInstr::ReadBuiltin { source, .. }
                | CsilInstr::ReadBuiltinDynamic { source }
                    if chart_timeframe_builtin(*source) =>
                {
                    served.push((pc, ChartSite::Builtin(*source)));
                }
                CsilInstr::ReadBuiltin { .. } if self.period_reads.contains(&pc) => {
                    served.push((pc, ChartSite::PeriodHandle));
                }
                CsilInstr::ReadBuiltin {
                    source: BuiltinSeries::TimeframePeriod | BuiltinSeries::TimeframeMainPeriod,
                    offset: 0,
                } if matches!(
                    code.get(pc + 1),
                    Some(CsilInstr::CallPure {
                        func: PureFunc::TimeframeInSeconds,
                        argc: 1,
                    })
                ) && !leaders.contains(&(pc + 1))
                    && hosted(pc + 1, analysis)
                    && typed(pc + 1, &[VTy::Str], VTy::I64, analysis) =>
                {
                    served.push((pc, ChartSite::PeriodArgument));
                    served.push((pc + 1, ChartSite::PeriodSeconds));
                }
                CsilInstr::CallPure {
                    func: PureFunc::TimeframeInSeconds,
                    argc: 1,
                } if self.timeframe_seconds.contains_key(&pc)
                    && typed(pc, &[VTy::Str], VTy::I64, analysis) =>
                {
                    served.push((pc, ChartSite::StringSeconds));
                }
                CsilInstr::CallPure { func, argc: 2 }
                    if typed(pc, &[VTy::I64, VTy::Str], VTy::I64, analysis) =>
                {
                    let Some(part) = calendar_part(*func) else {
                        continue;
                    };
                    let timezone = match pc.checked_sub(1).and_then(|at| code.get(at)) {
                        Some(CsilInstr::PushStr(handle)) if !leaders.contains(&pc) => {
                            program.constants.get(*handle as usize)
                        }
                        _ => None,
                    };
                    // A fixed offset is read as a fixed UTC offset. An IANA
                    // name (whose clocks may change) or an unknown string
                    // keeps `host.vm`: the module carries no zone rules,
                    // and the VM stops on an unknown name.
                    let fixed = timezone.and_then(|tz| Some((tz, pinewasm_tz::parse_fixed(tz)?)));
                    if let Some((timezone, offset)) = fixed {
                        served.push((
                            pc,
                            ChartSite::Calendar {
                                part,
                                offset: i64::from(offset),
                                extra: timezone.len().saturating_sub(1) as u64,
                            },
                        ));
                    }
                }
                CsilInstr::CallPure {
                    func: func @ (PureFunc::Timestamp | PureFunc::TimestampExchange),
                    argc: 6,
                } if typed(pc, &[VTy::I64; 6], VTy::I64, analysis) => {
                    served.push((
                        pc,
                        ChartSite::Timestamp {
                            zone: if *func == PureFunc::TimestampExchange {
                                TimestampZone::Exchange
                            } else {
                                TimestampZone::Utc
                            },
                            extra: 0,
                        },
                    ));
                }
                CsilInstr::CallPure {
                    func: PureFunc::TimestampTz,
                    argc: 7,
                } if typed(
                    pc,
                    &[
                        VTy::Str,
                        VTy::I64,
                        VTy::I64,
                        VTy::I64,
                        VTy::I64,
                        VTy::I64,
                        VTy::I64,
                    ],
                    VTy::I64,
                    analysis,
                ) =>
                {
                    let timezone = pushed_literal(code, analysis, &leaders, pc, 7)
                        .and_then(|handle| program.constants.get(handle));
                    if let Some((timezone, zone)) =
                        timezone.and_then(|tz| Some((tz, TimestampZone::literal(tz)?)))
                    {
                        served.push((
                            pc,
                            ChartSite::Timestamp {
                                zone,
                                extra: timezone.len().saturating_sub(1) as u64,
                            },
                        ));
                    }
                }
                _ => {}
            }
        }
        for (pc, site) in served {
            self.chart_site.insert(pc, site);
            if let Some(host_site) = analysis.host_site.get_mut(pc) {
                *host_site = false;
            }
            // A host cell needed no guard of its own. A served time reads the
            // time lane, which is exact only below 2^53, so it takes the
            // guard `time` takes; every other served integer is a length, a
            // multiplier or a calendar part, never a present `i64::MIN`
            // (a known string's length is `na` only for `na`).
            match site {
                ChartSite::Builtin(BuiltinSeries::TimeClose | BuiltinSeries::Timenow) => {
                    analysis.int_min_guards.insert(pc, IntMinGuard::TimeLane);
                }
                _ if analysis.int_min_guards.get(&pc) == Some(&IntMinGuard::HostCell) => {
                    analysis.int_min_guards.remove(&pc);
                }
                _ => {}
            }
        }
        // Only the calls served here keep their results.
        let chart_site = &self.chart_site;
        self.timeframe_seconds
            .retain(|pc, _| chart_site.get(pc) == Some(&ChartSite::StringSeconds));
        if !self.reads_period() {
            self.period_table.clear();
        }
    }

    /// Whether a `request.security` lane can group by calendar weeks or
    /// months, a fixed one or an option of its input: the module's entry
    /// point then calls the runtime's `standalone_wasm_fill_calendar_buckets`
    /// before `standalone_wasm_fill_security_lanes`, which resamples such a
    /// lane only by the buckets it wrote.
    pub fn has_calendar_lane(&self) -> bool {
        self.security_specs
            .iter()
            .any(|spec| match &spec.timeframe {
                SecurityTimeframe::Fixed(_) => false,
                SecurityTimeframe::Calendar(_) => true,
                SecurityTimeframe::Input { options, .. } => options.iter().any(|&word| {
                    matches!(
                        ServableTimeframe::from_option_word(word),
                        ServableTimeframe::Calendar(_)
                    )
                }),
            })
    }

    /// Whether a lane can group bars, by a timeframe other than the chart's own
    /// period: a fixed one, a calendar one, or an option of its input.
    pub fn groups_bars(&self) -> bool {
        let own = ServableTimeframe::Fixed(0);
        self.security_specs
            .iter()
            .any(|spec| match &spec.timeframe {
                SecurityTimeframe::Fixed(seconds) => *seconds != 0,
                SecurityTimeframe::Calendar(_) => true,
                SecurityTimeframe::Input { options, .. } => options.iter().any(|&word| {
                    let option = ServableTimeframe::from_option_word(word);
                    option != own && option != ServableTimeframe::Unservable
                }),
            })
    }

    /// Whether a served site is a [`ChartSite::PeriodHandle`]: the module's
    /// entry point then calls the runtime's `standalone_wasm_fill_period`.
    pub fn reads_period(&self) -> bool {
        self.chart_site
            .values()
            .any(|site| *site == ChartSite::PeriodHandle)
    }

    /// Whether a run can count more requests than the interpreter allows
    /// (`docs/runtime.md`, "Counting distinct requests"). It counts the prices and
    /// expressions of one timeframe and one pair of merge modes once.
    pub fn exceeds_request_limit(&self) -> bool {
        let mut counted: Vec<(&SecurityTimeframe, bool, bool)> = Vec::new();
        for spec in &self.security_specs {
            let call = (&spec.timeframe, spec.gaps_on, spec.lookahead_on);
            if spec.time_open.is_none() && !counted.contains(&call) {
                counted.push(call);
                if counted.len() > pinewasm_hir::MAX_UNIQUE_REQUESTS {
                    return true;
                }
            }
        }
        false
    }

    /// Same-symbol requests read a lane the runtime fills, so they stop being
    /// host sites. Runs after the chart-only proof, which therefore still
    /// sees them as the host values they are everywhere else.
    fn serve_security_sites(&mut self, program: &CsilProgram, analysis: &mut Analysis) {
        let leaders: BTreeSet<usize> = analysis.blocks.iter().map(|block| block.start).collect();
        // Which blocks lie on a cycle, computed at the first request.
        let mut on_cycle: Option<Vec<bool>> = None;
        for (pc, instr) in program.main().code.iter().enumerate() {
            if self.chart_only.contains(&pc) {
                continue;
            }
            let (spec, is_time_open) = match time_open_spec(pc, program, analysis, &leaders) {
                Some(TimeOpen::ChartPeriod) => {
                    self.time_open_site.insert(pc, 0);
                    if let Some(host_site) = analysis.host_site.get_mut(pc) {
                        *host_site = false;
                    }
                    analysis.int_min_guards.insert(pc, IntMinGuard::TimeLane);
                    continue;
                }
                Some(TimeOpen::Lane(spec)) => (spec, true),
                None => {
                    match SecuritySpec::of(instr, program, &self.string_inputs, &self.held_values.0)
                    {
                        Ok(spec) => (spec, false),
                        Err(SecurityRefusal::NotARequest) => continue,
                        Err(mut refusal) => {
                            let before = pc.checked_sub(1).map(|at| &program.main().code[at]);
                            if let Some(CsilInstr::LimitRequest { .. }) = before {
                                refusal = SecurityRefusal::Limited;
                            }
                            self.security_refusals.insert(pc, refusal);
                            continue;
                        }
                    }
                }
            };
            // Identical plain requests share a lane; an expression keeps its
            // own, because its scratch lanes are its secondary context.
            let shared = if spec.program.is_empty() {
                self.security_specs.iter().position(|known| *known == spec)
            } else {
                None
            };
            let index = shared.unwrap_or_else(|| {
                self.security_specs.push(spec);
                self.security_specs.len() - 1
            });
            let lane: u32 = self.security_specs[..index]
                .iter()
                .map(SecuritySpec::lanes)
                .sum();
            self.security_site.insert(
                pc,
                SecuritySite {
                    lane,
                    spec: index as u32,
                },
            );
            if let Some(host_site) = analysis.host_site.get_mut(pc) {
                *host_site = false;
            }
            if let SecurityTimeframe::Fixed(seconds) = self.security_specs[index].timeframe {
                if is_time_open {
                    self.time_open_site.insert(pc, seconds);
                }
            }
            if is_time_open {
                // The host cell needed no guard of its own; a bucket opening
                // time is a bar's open time, exact only below 2^53, so it
                // takes the guard `time` takes.
                analysis.int_min_guards.insert(pc, IntMinGuard::TimeLane);
            } else {
                let on_cycle = on_cycle
                    .get_or_insert_with(|| blocks_on_cycles(&analysis.term, analysis.blocks.len()));
                let always = analysis
                    .blocks
                    .iter()
                    .position(|block| (block.start..block.end).contains(&pc))
                    .is_some_and(|block| runs_every_bar(analysis, on_cycle, block));
                self.request_timeframes
                    .add(&self.security_specs[index].timeframe, always);
            }
        }
    }

    /// [`Self::finish`] with the per-pc classification `classes` (from
    /// [`certify`] in production; tests also run the [`instr_class`]
    /// rule and compare the kernel with it).
    fn finish_with(
        &mut self,
        program: &CsilProgram,
        analysis: &mut Analysis,
        classes: Vec<InstrClass>,
    ) -> Result<(), AotError> {
        let code = &program.main().code;
        // One class table feeds both the precondition check in `build` and
        // the chart-only proof below. Period reads start known and drop out
        // until every one left is servable ([`period_handle`]); each round
        // leaves out at least one, so this ends.
        self.period_reads = period_handle::candidates(program, analysis);
        let flow = loop {
            let flow = FlowFacts::build(program, analysis, self, &classes)?;
            if flow.period.served == self.period_reads {
                break flow;
            }
            self.period_reads = flow.period.served;
        };
        self.period_table = flow.period.table;
        self.canonical_string_cmp = flow.canonical_string_cmp;
        // What each such call returns and costs, per string. A handle past
        // the constant pool leaves the call a host site.
        self.timeframe_seconds = flow
            .timeframe_handles
            .into_iter()
            .filter_map(|(pc, handles)| {
                let results = handles
                    .into_iter()
                    .map(|handle| {
                        let text = program.constants.get(handle as usize)?;
                        Some(TimeframeSeconds {
                            handle,
                            // Keep the handle so only a call that actually reads
                            // this option fails. Never lower a bad unit as daily.
                            length: if text.trim().is_empty() {
                                TimeframeLength::Chart
                            } else if pinewasm_hir::check_script_timeframe(text).is_ok() {
                                TimeframeLength::Seconds(string_timeframe_seconds(text))
                            } else {
                                TimeframeLength::Malformed
                            },
                            extra: text.len().saturating_sub(1) as u64,
                        })
                    })
                    .collect::<Option<Vec<_>>>()?;
                Some((pc, results))
            })
            .collect();

        // Chart producers are erased only when the use proof says every
        // downstream use is chart-only, and chart sinks and RegisterDrawing
        // are erased whenever they keep their class. Under `certify` no
        // instruction that can fail keeps a chart class, so every erased
        // site has a no-failure certificate and every other chart host site
        // stays a host site (standalone emission fails closed on it).
        let chart_only = kernel::chart_only_sites(&flow.uses, &classes);
        for (pc, &erase) in chart_only.iter().enumerate() {
            if erase {
                self.chart_only.insert(pc);
            }
        }

        let projected_input: Vec<bool> = code
            .iter()
            .map(|instr| match instr {
                CsilInstr::ReadInput { input } => {
                    self.string_inputs.contains_key(input)
                        || self.held_strings.contains_key(input)
                        || self.color_inputs.contains(input)
                }
                _ => false,
            })
            .collect();
        let canonical_cmp: Vec<bool> = (0..code.len())
            .map(|pc| self.canonical_string_cmp.contains(&pc))
            .collect();
        let chart_only: Vec<bool> = (0..code.len())
            .map(|pc| self.chart_only.contains(&pc))
            .collect();
        kernel::erase_host_sites(
            &mut analysis.host_site,
            &projected_input,
            &canonical_cmp,
            &chart_only,
        );
        Ok(())
    }
}

/// The classification the chart-only proof runs on, and the
/// request bound it depends on.
pub(crate) struct Certified {
    /// Per pc: the instruction's [`instr_class`] when it has a no-failure
    /// certificate, otherwise [`InstrClass::Other`] (a real use, so neither
    /// it nor anything it reads is erased).
    pub classes: Vec<InstrClass>,
    /// The bar bound under which the `NewObject` certificates hold; `None`
    /// when no `NewObject` is certified.
    pub max_bars: Option<u32>,
    /// The range check of each certified `NewObject`.
    pub drawing_checks: BTreeMap<usize, DrawingCheck>,
}

/// No-failure certificates for erasure.
///
/// Erasing an instruction that can fail in the VM lets a standalone run
/// complete where the VM reports an error (for example an out-of-range
/// `table.cell`). With this classification the projection is strict: the
/// standalone run fails exactly where the VM does, with equal values. The
/// classification rests on one hypothesis: a certified pc never fails in the
/// VM. A certificate is about the operands a pc can
/// actually receive in an admitted run (validated, well-typed, and at most
/// `max_bars` bars): on those runs the VM is total at every certified pc,
/// which is that hypothesis for the VM restricted to admitted runs. The
/// certificates, against `pinewasm_vm::host_exec`:
///
/// * `Pop` never fails.
/// * `DeleteDrawing` (every `DrawKind`): pops its receiver (underflow is
///   validator-excluded), returns on `na`, and otherwise fails only on a
///   receiver that is neither `na` nor a reference. The analysis types the
///   operand `Ref`, whose producers yield only references or `na`; registry
///   removal is infallible, and a kind without a registry slot is a no-op.
/// * `RegisterDrawing`: certify only after a matching `NewObject` in the
///   same basic block. Its operand is a fresh reference and pop-then-push
///   cannot overflow. It also fails on an index coordinate out of range.
///   Where [`drawing_check`] cannot rule that out, the erased `NewObject`
///   makes the comparison and stops the run at the same bar and pc.
/// * `NewObject` (that constructor pattern only) fails on fuel, on its push,
///   or on the heap caps. The erased site charges the same fuel extra
///   (`field_count - 1`, see `emit_projected_chart_site`), so fuel runs out
///   at the same pc; with `field_count >= 1` its push follows a pop of at
///   least one field. The heap caps need a program-level argument, see
///   [`drawing_heap_bound`]. A constructor on a CFG cycle, or any other
///   allocating instruction in the program, withholds every `NewObject`
///   certificate.
///
/// String producers (`str.tostring`, `StrConcat`) can exhaust the string
/// byte budget, and table sinks can fail on their coordinates or receivers,
/// so they stay uncertified: a drawing whose field needs one keeps its
/// constructor as a host site and standalone emission fails closed.
pub(crate) fn certify(program: &CsilProgram, analysis: &Analysis, budget: HeapBudget) -> Certified {
    let code = &program.main().code;
    let n = code.len();
    let mut block_of = vec![usize::MAX; n];
    let mut block_start = vec![false; n];
    for (b, block) in analysis.blocks.iter().enumerate() {
        if block.start < n {
            block_start[block.start] = true;
        }
        for slot in block_of.iter_mut().take(block.end.min(n)).skip(block.start) {
            *slot = b;
        }
    }
    let on_cycle = blocks_on_cycles(&analysis.term, analysis.blocks.len());

    // The `*.new` lowering: `NewObject` immediately followed, in the same
    // basic block, by `RegisterDrawing`.
    let constructor = |pc: usize| {
        matches!(code[pc], CsilInstr::NewObject { field_count, .. } if field_count >= 1)
            && pc + 1 < n
            && matches!(code[pc + 1], CsilInstr::RegisterDrawing { .. })
            && !block_start[pc + 1]
    };
    let candidates: Vec<usize> = (0..n)
        .filter(|&pc| constructor(pc) && block_of[pc] != usize::MAX && !on_cycle[block_of[pc]])
        .collect();
    let other_allocation =
        (0..n).any(|pc| may_allocate(&code[pc]) && candidates.binary_search(&pc).is_err());
    let max_bars = if other_allocation {
        None
    } else {
        drawing_heap_bound(code, &candidates, budget)
    };
    let drawing_checks = max_bars.and_then(|bars| {
        let checked = candidates.iter().map(|&pc| {
            let check = drawing_check(program, analysis, &block_start, pc, bars)?;
            Some((pc, check))
        });
        checked.collect::<Option<BTreeMap<_, _>>>()
    });
    let max_bars = max_bars.filter(|_| drawing_checks.is_some());

    let classes = (0..n)
        .map(|pc| {
            let certified = match &code[pc] {
                CsilInstr::Pop => true,
                CsilInstr::DeleteDrawing { .. } => analysis.operand_tys[pc] == [VTy::Ref],
                CsilInstr::NewObject { .. } => {
                    max_bars.is_some() && candidates.binary_search(&pc).is_ok()
                }
                CsilInstr::RegisterDrawing { .. } => {
                    pc > 0 && max_bars.is_some() && candidates.binary_search(&(pc - 1)).is_ok()
                }
                _ => false,
            };
            if certified {
                instr_class(&code[pc])
            } else {
                InstrClass::Other
            }
        })
        .collect();
    Certified {
        classes,
        max_bars,
        drawing_checks: drawing_checks.unwrap_or_default(),
    }
}

/// What an erased drawing constructor still checks: the range that the VM
/// requires of an index coordinate when it registers the drawing. Depth 1 is
/// the top of the stack before the constructor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DrawingCheck {
    /// The `xloc` operand, when it is not a literal, and the constant-pool
    /// handles that name the time anchor, which needs no check.
    pub anchor: Option<(u32, Vec<u32>)>,
    /// The coordinates that are not known to fit on every admitted bar.
    pub coordinates: Vec<u32>,
}

/// The range check that the constructor at `pc` needs on a run of at most
/// `bars` bars, or `None` when it cannot be erased. A literal time anchor
/// and coordinates known to fit need none. A polyline reads heap points, so
/// one with points needs the host.
fn drawing_check(
    program: &CsilProgram,
    analysis: &Analysis,
    block_start: &[bool],
    pc: usize,
    bars: u32,
) -> Option<DrawingCheck> {
    use pinewasm_hir::drawing_options::DrawingOptionDomain;
    use pinewasm_hir::DrawKind;
    use CsilInstr::{
        IntAdd, IntSub, NewObject, PushI64, PushNa, PushStr, ReadBuiltin, RegisterDrawing,
    };

    let mut check = DrawingCheck {
        anchor: None,
        coordinates: Vec::new(),
    };
    let code = &program.main().code;
    let (
        NewObject {
            type_id,
            field_count,
        },
        RegisterDrawing { kind },
    ) = (&code[pc], &code[pc + 1])
    else {
        return None;
    };
    let ty = program.object_types.get(*type_id as usize)?;
    if ty.name != kind.type_name() || *field_count as usize != kind.fields().len() {
        return None;
    }
    let depth = |name: &str| field_count.checked_sub(kind.field_index(name)?);
    let producer =
        |name: &str| operand_push(analysis, pc, depth(name)? as usize, |at| block_start[at]);
    let axes: &[&str] = match kind {
        DrawKind::Label => &["x"],
        DrawKind::Line => &["x1", "x2"],
        DrawKind::Box => &["left", "right"],
        DrawKind::Polyline => {
            return matches!(code[producer("points")?], PushNa).then_some(check);
        }
        _ => return Some(check),
    };
    let time_anchor =
        |text: &String| DrawingOptionDomain::XLoc.canonical_value(text) == Some("xloc.bar_time");
    match producer("xloc").map(|at| &code[at]) {
        Some(PushStr(handle)) => {
            if program
                .constants
                .get(*handle as usize)
                .is_some_and(time_anchor)
            {
                return Some(check);
            }
        }
        Some(PushNa) => {}
        _ => {
            let time = (0_u32..).zip(&program.constants);
            let time = time.filter(|(_, text)| time_anchor(text));
            check.anchor = Some((depth("xloc")?, time.map(|(handle, _)| handle).collect()));
        }
    }
    let fits = |name: &str| {
        let Some(at) = producer(name) else {
            return false;
        };
        match code[at] {
            PushNa => true,
            ReadBuiltin {
                source: BuiltinSeries::BarIndex,
                offset,
            } => offset <= 10_000,
            PushI64(x) => (i64::from(bars) - 1 - 10_000..=500).contains(&x),
            // The two adjacent producers and the operation must be on
            // the same path. Never infer a bound across a jump target.
            IntAdd | IntSub if at >= 2 && !block_start[at] && !block_start[at - 1] => {
                let (
                    ReadBuiltin {
                        source: BuiltinSeries::BarIndex,
                        offset: 0,
                    },
                    PushI64(delta),
                ) = (&code[at - 2], &code[at - 1])
                else {
                    return false;
                };
                match code[at] {
                    IntAdd => (-10_000..=500).contains(delta),
                    _ => (-500..=10_000).contains(delta),
                }
            }
            _ => false,
        }
    };
    for name in axes.iter().filter(|name| !fits(name)) {
        check.coordinates.push(depth(name)?);
    }
    Some(check)
}

/// The most bars a request may execute while the certified drawing
/// constructors at `sites` provably stay inside the VM heap caps, or `None`
/// when no bar is admissible (or there is nothing to bound).
///
/// Each site is off every CFG cycle, and every program that reaches
/// standalone emission runs its bar body exactly once per bar
/// (`calc_on_order_fills` and `calc_on_every_history_tick` are refused), so
/// each site allocates at most one object of `field_count` elements per bar.
/// The caller has checked that nothing else in the program allocates on the
/// VM heap. After `bars` bars at most `bars * sites.len()` objects and
/// `bars * sum(field_count)` elements were ever allocated, which bounds the
/// live counts whatever the VM's bar-boundary sweeps have or have not
/// collected yet. `Heap::alloc` fails only when the live object count is
/// already at its cap or the live elements would exceed theirs, so
/// `bars <= max_objects / sites` and `bars <= max_elements / fields` make
/// every allocation succeed.
fn drawing_heap_bound(code: &[CsilInstr], sites: &[usize], budget: HeapBudget) -> Option<u32> {
    if sites.is_empty() {
        return None;
    }
    let fields: u64 = sites
        .iter()
        .map(|&pc| match code[pc] {
            CsilInstr::NewObject { field_count, .. } => u64::from(field_count),
            _ => 0,
        })
        .sum();
    let by_objects = budget.max_objects / sites.len() as u64;
    let by_elements = budget.max_elements / fields.max(1);
    let bars = by_objects.min(by_elements).min(u64::from(u32::MAX));
    (bars > 0).then_some(bars as u32)
}

/// Whether `instr` may allocate on the VM heap. Deliberately
/// broad: any listed opcode other than a certified drawing constructor
/// withholds every `NewObject` certificate.
fn may_allocate(instr: &CsilInstr) -> bool {
    matches!(
        instr,
        CsilInstr::NewObject { .. }
            | CsilInstr::CopyObject { .. }
            | CsilInstr::CallCollection { .. }
            | CsilInstr::ReadDrawingsAll { .. }
            | CsilInstr::ReadDynamicSecurity { .. }
            | CsilInstr::ReadDynamicRequest { .. }
            | CsilInstr::ReadSecurity { .. }
            | CsilInstr::ReadSecurityExpr { .. }
            | CsilInstr::ReadSecurityLowerTf { .. }
            | CsilInstr::ReadLowerTfProgram { .. }
            | CsilInstr::ReadRequest { .. }
            | CsilInstr::BuildFootprint { .. }
            | CsilInstr::BuildFootprintRows { .. }
            | CsilInstr::FootprintRowByPrice
            | CsilInstr::ReadPivotLevels { .. }
            | CsilInstr::BuildFootprintRequest
            | CsilInstr::CallPivotPointLevels { .. }
    )
}

/// Per block of the `blocks` whose terminators are `term`: whether it lies
/// on a cycle of the control-flow graph (it can reach itself). Computed from
/// the graph rather than from natural loops, so an irreducible cycle counts
/// too.
///
/// A block reaches itself exactly when it has an edge to itself or shares
/// its strongly connected component with another block. The components come
/// from one depth-first walk (Tarjan's algorithm, on an explicit stack), so
/// the cost is linear in the blocks and edges. A target outside the graph is
/// no edge.
fn blocks_on_cycles(term: &[Term], blocks: usize) -> Vec<bool> {
    const NONE: usize = usize::MAX;
    let successors = |b: usize| match term.get(b) {
        Some(Term::Branch { taken, fall }) => [*taken, *fall],
        Some(Term::Fall(next) | Term::Jump(next)) => [*next, NONE],
        Some(Term::Return) | None => [NONE, NONE],
    };
    let mut on_cycle = vec![false; blocks];
    // Discovery order, and the earliest block of the walk's path each block
    // reaches.
    let mut order = vec![NONE; blocks];
    let mut low = vec![0; blocks];
    let mut discovered = 0;
    // The blocks whose component is not complete yet, in discovery order.
    let mut open = Vec::new();
    let mut is_open = vec![false; blocks];
    // The walk's path: each block with the next of its successors to follow.
    let mut path: Vec<(usize, usize)> = Vec::new();
    for root in 0..blocks {
        if order[root] != NONE {
            continue;
        }
        path.push((root, 0));
        while let Some(&(b, edge)) = path.last() {
            if edge == 0 {
                order[b] = discovered;
                low[b] = discovered;
                discovered += 1;
                open.push(b);
                is_open[b] = true;
            }
            if edge < 2 {
                if let Some(frame) = path.last_mut() {
                    frame.1 = edge + 1;
                }
                let target = successors(b)[edge];
                if target >= blocks {
                    continue;
                }
                if target == b {
                    on_cycle[b] = true;
                } else if order[target] == NONE {
                    path.push((target, 0));
                } else if is_open[target] {
                    low[b] = low[b].min(order[target]);
                }
                continue;
            }
            path.pop();
            if let Some(&(parent, _)) = path.last() {
                low[parent] = low[parent].min(low[b]);
            }
            if low[b] == order[b] {
                // `b` is the first block of its component, which is `b` and
                // every block opened after it.
                let first = open.iter().rposition(|member| *member == b).unwrap_or(0);
                let shared = open.len() - first > 1;
                for member in open.drain(first..) {
                    is_open[member] = false;
                    on_cycle[member] |= shared;
                }
            }
        }
    }
    on_cycle
}

/// The chart-only proof's view of one instruction.
fn instr_class(instr: &CsilInstr) -> InstrClass {
    match instr {
        CsilInstr::Pop => InstrClass::Pop,
        CsilInstr::SetCell { .. }
        | CsilInstr::ClearCells
        | CsilInstr::MergeCells
        | CsilInstr::DeleteDrawing { .. } => InstrClass::ChartSink,
        CsilInstr::CallPure {
            func: PureFunc::StrTostring,
            ..
        }
        | CsilInstr::StrConcat
        | CsilInstr::NewObject { .. } => InstrClass::ChartProducer,
        CsilInstr::RegisterDrawing { .. } => InstrClass::RegisterDrawing,
        _ => InstrClass::Other,
    }
}

/// The data flow's view of one instruction.
fn flow_op(instr: &CsilInstr) -> FlowOp {
    match instr {
        CsilInstr::Dup => FlowOp::Dup,
        CsilInstr::ReadUserSlot { slot, .. } => FlowOp::ReadSlot(*slot as usize),
        CsilInstr::ReadUserSlotDynamic { slot } => FlowOp::ReadSlotDynamic(*slot as usize),
        CsilInstr::StoreUserSlotCurrent { slot } => FlowOp::StoreSlot(*slot as usize),
        _ => FlowOp::Generic,
    }
}

/// Canonical-string status of each result of `instr` (typed `result_tys`).
fn result_canons(
    instr: &CsilInstr,
    result_tys: &[VTy],
    projection: &StandaloneWasmProjection,
) -> Vec<ResultCanon> {
    result_tys
        .iter()
        .map(|ty| {
            if *ty != VTy::Str {
                return ResultCanon::No;
            }
            match instr {
                CsilInstr::PushStr(_) | CsilInstr::PushNa => ResultCanon::Yes,
                CsilInstr::ReadInput { input }
                    if projection.string_inputs.contains_key(input)
                        || projection.held_strings.contains_key(input) =>
                {
                    ResultCanon::Yes
                }
                CsilInstr::Select => ResultCanon::SelectArms,
                _ => ResultCanon::No,
            }
        })
        .collect()
}

struct FlowFacts {
    /// Consumers of each producer pc, strictly increasing.
    uses: Vec<Vec<usize>>,
    canonical_string_cmp: BTreeSet<usize>,
    /// Each `timeframe.in_seconds` call whose string operand the module
    /// knows when it is built, with the handles that operand can hold
    /// besides `na` ([`known_string_handles`]).
    timeframe_handles: BTreeMap<usize, BTreeSet<u32>>,
    /// Which period reads can be served, and their match table.
    period: period_handle::PeriodFacts,
}

impl FlowFacts {
    /// A small forward data-flow proof over the validated stack machine.
    /// Slot reads/writes and `dup` are transparent, so a producer's recorded
    /// consumers are its real semantic uses rather than storage plumbing.
    /// Tables are built here; the fixpoint runs in [`kernel::flow_fixpoint`].
    ///
    /// The tables must pass [`wf::kernel_input_ok`] (the preconditions of
    /// the kernel's proofs, for these tables and the per-pc `classes`);
    /// otherwise the projection fails closed, like a kernel `FlowError`.
    fn build(
        program: &CsilProgram,
        analysis: &Analysis,
        projection: &StandaloneWasmProjection,
        classes: &[InstrClass],
    ) -> Result<Self, AotError> {
        let code = &program.main().code;
        let (input, slot_canonical, cmp_candidate) = flow_tables(program, analysis, projection);
        if !wf::kernel_input_ok(&input, code.len(), &slot_canonical, &cmp_candidate, classes) {
            return Err(AotError::InvalidProgram(
                "standalone WebAssembly projection tables are not well formed".to_string(),
            ));
        }
        let mut state = kernel::flow_init(
            input.blocks.len(),
            code.len(),
            &slot_canonical,
            &cmp_candidate,
        );
        let cap = analysis.blocks.len() + code.len() + program.series_slots.len() + 4;
        kernel::flow_fixpoint(&input, &mut state, cap).map_err(flow_error)?;
        let mut timeframe_handles = BTreeMap::new();
        for (pc, instr) in code.iter().enumerate() {
            let in_seconds = matches!(
                instr,
                CsilInstr::CallPure {
                    func: PureFunc::TimeframeInSeconds,
                    argc: 1,
                }
            ) && analysis.operand_tys[pc] == [VTy::Str];
            if !in_seconds {
                continue;
            }
            let Some(operands) = operands_at(&input, &state, pc).map_err(flow_error)? else {
                continue;
            };
            let Ok([operand]) = <[ValueFact; 1]>::try_from(operands) else {
                continue;
            };
            let mut handles = BTreeSet::new();
            let known =
                known_string_handles(operand, code, &input, &state, projection, &mut handles)
                    .map_err(flow_error)?;
            if known {
                timeframe_handles.insert(pc, handles);
            }
        }
        let period = period_handle::PeriodFacts::build(program, &input, &state, projection)?;
        Ok(Self {
            timeframe_handles,
            period,
            uses: state.uses,
            canonical_string_cmp: state
                .cmp_ok
                .iter()
                .enumerate()
                .filter_map(|(pc, ok)| ok.then_some(pc))
                .collect(),
        })
    }
}

/// The operands `pc` pops on the converged flow `state`, found by replaying
/// its block from the block's entry. `None` when no path enters the block.
fn operands_at(
    input: &FlowInput,
    state: &FlowState,
    pc: usize,
) -> Result<Option<Vec<ValueFact>>, FlowError> {
    let Some(block) = input
        .blocks
        .iter()
        .position(|block| block.start <= pc && pc < block.end)
    else {
        return Ok(None);
    };
    if !state.entry_set[block] {
        return Ok(None);
    }
    // The converged slot facts, and uses and comparison flags that the
    // replay writes and nothing reads.
    let mut replay = FlowState {
        entry: Vec::new(),
        entry_set: Vec::new(),
        slots: state.slots.clone(),
        uses: vec![Vec::new(); input.ops.len()],
        cmp_ok: vec![false; input.ops.len()],
    };
    let mut stack = state.entry[block].clone();
    for at in input.blocks[block].start..pc {
        kernel::step_instr(input, &mut replay, &mut stack, at)?;
    }
    let pops = input.pops[pc];
    if stack.len() < pops {
        return Err(FlowError::StackUnderflow(pc));
    }
    Ok(Some(stack.split_off(stack.len() - pops)))
}

/// Adds to `handles` the canonical handles the string `fact` can hold
/// besides `na`, and says whether every one of its producers is a string the
/// module knows when it is built: a literal, `na`, held text, a finite string
/// input's options, or a `Select` of two such strings. The walk keeps its own
/// list of facts still to look at, so a long chain of choices through slots
/// cannot exhaust the stack, and follows each `Select` once, so a choice that
/// feeds itself through a slot ends.
fn known_string_handles(
    fact: ValueFact,
    code: &[CsilInstr],
    input: &FlowInput,
    state: &FlowState,
    projection: &StandaloneWasmProjection,
    handles: &mut BTreeSet<u32>,
) -> Result<bool, FlowError> {
    let mut pending = vec![fact];
    let mut selects = BTreeSet::new();
    while let Some(fact) = pending.pop() {
        if !fact.canonical_string {
            return Ok(false);
        }
        for producer in fact.producers {
            match &code[producer] {
                CsilInstr::PushStr(handle) => {
                    handles.insert(*handle);
                }
                CsilInstr::PushNa => {}
                // In the order the read is lowered: a held input pushes its
                // held handle whatever else it declares.
                CsilInstr::ReadInput { input: id } => {
                    if let Some(&held) = projection.held_strings.get(id) {
                        handles.insert(held);
                    } else if let Some(options) = projection.string_inputs.get(id) {
                        handles.extend(options.handles.iter().copied());
                    } else {
                        return Ok(false);
                    }
                }
                CsilInstr::Select => {
                    if !selects.insert(producer) {
                        continue;
                    }
                    let Some(operands) = operands_at(input, state, producer)? else {
                        return Ok(false);
                    };
                    let Ok([_, then, otherwise]) = <[ValueFact; 3]>::try_from(operands) else {
                        return Ok(false);
                    };
                    pending.push(then);
                    pending.push(otherwise);
                }
                _ => return Ok(false),
            }
        }
    }
    Ok(true)
}

/// The kernel's input tables, and the per-slot canonical and per-pc
/// comparison flags, for `program` under `analysis`.
fn flow_tables(
    program: &CsilProgram,
    analysis: &Analysis,
    projection: &StandaloneWasmProjection,
) -> (FlowInput, Vec<bool>, Vec<bool>) {
    let code = &program.main().code;
    let ops: Vec<FlowOp> = code.iter().map(flow_op).collect();
    let pops: Vec<usize> = analysis.operand_tys.iter().map(Vec::len).collect();
    let mut results: Vec<Vec<ResultCanon>> = code
        .iter()
        .zip(&analysis.result_tys)
        .map(|(instr, tys)| result_canons(instr, tys, projection))
        .collect();
    period_handle::mark_known(&mut results, projection);
    // Every series slot begins as na.  It stays canonical exactly while
    // every value ever stored into a string slot is too.
    let slot_canonical: Vec<bool> = analysis.slot_ty.iter().map(|ty| *ty == VTy::Str).collect();
    let cmp_candidate: Vec<bool> = code
        .iter()
        .enumerate()
        .map(|(pc, instr)| {
            matches!(instr, CsilInstr::CmpEq | CsilInstr::CmpNe)
                && analysis.operand_tys[pc].first() == Some(&VTy::Str)
        })
        .collect();
    let mut rpo_order: Vec<usize> = (0..analysis.blocks.len())
        .filter(|&block| analysis.rpo[block] != usize::MAX)
        .collect();
    rpo_order.sort_by_key(|&block| analysis.rpo[block]);

    // Owned tables: Aeneas cannot join loop/branch contexts that hold a
    // struct of borrowed slices, so the kernel input owns copies.
    let input = FlowInput {
        ops,
        pops,
        results,
        blocks: analysis.blocks.clone(),
        terms: analysis.term.clone(),
        rpo_order,
    };
    (input, slot_canonical, cmp_candidate)
}

fn flow_error(error: FlowError) -> AotError {
    AotError::InvalidProgram(match error {
        FlowError::StackUnderflow(pc) => {
            format!("standalone WebAssembly projection stack underflow at instruction {pc}")
        }
        FlowError::MissingTerminator(block_id) => {
            format!("standalone WebAssembly projection has no terminator for block {block_id}")
        }
        FlowError::InconsistentDepth => {
            "standalone WebAssembly projection saw inconsistent stack depth".to_string()
        }
        FlowError::NoConvergence => {
            "standalone WebAssembly projection data-flow did not converge".to_string()
        }
    })
}

/// Differential tests for [`blocks_on_cycles`]: the one walk against a search
/// from every block, used as the expected result.
#[cfg(test)]
mod cycle_tests {
    use super::{blocks_on_cycles, Term};

    /// A direct per-block search, used as the expected result for these tests.
    fn reference(term: &[Term], nb: usize) -> Vec<bool> {
        let successors = |b: usize| -> Vec<usize> {
            match term.get(b) {
                Some(Term::Branch { taken, fall }) => vec![*taken, *fall],
                Some(Term::Fall(next) | Term::Jump(next)) => vec![*next],
                Some(Term::Return) | None => Vec::new(),
            }
        };
        (0..nb)
            .map(|b| {
                let mut seen = vec![false; nb];
                let mut work = successors(b);
                while let Some(next) = work.pop() {
                    if next == b {
                        return true;
                    }
                    if next < nb && !seen[next] {
                        seen[next] = true;
                        work.extend(successors(next));
                    }
                }
                false
            })
            .collect()
    }

    fn assert_same(term: &[Term], blocks: usize) -> Vec<bool> {
        let on_cycle = blocks_on_cycles(term, blocks);
        assert_eq!(on_cycle, reference(term, blocks), "{term:?} over {blocks}");
        on_cycle
    }

    #[test]
    fn shapes_with_known_answers() {
        // No block.
        assert_eq!(assert_same(&[], 0), Vec::<bool>::new());
        // A straight line.
        let line = [Term::Fall(1), Term::Jump(2), Term::Return];
        assert_eq!(assert_same(&line, 3), [false, false, false]);
        // A block that jumps to itself, then leaves.
        let own = [Term::Branch { taken: 0, fall: 1 }, Term::Return];
        assert_eq!(assert_same(&own, 2), [true, false]);
        // A loop with a preheader and an exit.
        let looped = [
            Term::Fall(1),
            Term::Branch { taken: 3, fall: 2 },
            Term::Jump(1),
            Term::Return,
        ];
        assert_eq!(assert_same(&looped, 4), [false, true, true, false]);
        // A diamond: two paths meet, nothing returns.
        let diamond = [
            Term::Branch { taken: 1, fall: 2 },
            Term::Jump(3),
            Term::Fall(3),
            Term::Return,
        ];
        assert_eq!(assert_same(&diamond, 4), [false; 4]);
        // An irreducible cycle: two entries into the pair `1 <-> 2`.
        let irreducible = [
            Term::Branch { taken: 1, fall: 2 },
            Term::Jump(2),
            Term::Branch { taken: 1, fall: 3 },
            Term::Return,
        ];
        assert_eq!(assert_same(&irreducible, 4), [false, true, true, false]);
        // A cycle no block before it reaches, found from its own root.
        let detached = [Term::Return, Term::Jump(2), Term::Jump(1)];
        assert_eq!(assert_same(&detached, 3), [false, true, true]);
        // Targets outside the graph, and fewer terminators than blocks.
        let ragged = [Term::Jump(7), Term::Branch { taken: 9, fall: 1 }];
        assert_eq!(assert_same(&ragged, 4), [false, true, false, false]);
        // Nested loops sharing a header.
        let nested = [
            Term::Fall(1),
            Term::Branch { taken: 2, fall: 5 },
            Term::Branch { taken: 3, fall: 4 },
            Term::Jump(2),
            Term::Jump(1),
            Term::Return,
        ];
        assert_eq!(
            assert_same(&nested, 6),
            [false, true, true, true, true, false]
        );
    }

    /// SplitMix64: a fixed stream per seed, with no dependency.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        }

        fn below(&mut self, bound: usize) -> usize {
            (self.next() % bound as u64) as usize
        }
    }

    #[test]
    fn deterministic_sweep_matches_reference() {
        let mut rng = Rng(0x00c0_ffee);
        let (mut graphs, mut cyclic) = (0, 0);
        for _ in 0..20_000 {
            let blocks = rng.below(24);
            // Sometimes fewer or more terminators than blocks, and targets a
            // little past the end: the function is total over both.
            let terms = (blocks + rng.below(3)).saturating_sub(rng.below(2));
            let bound = blocks + 2;
            // Mostly forward edges, so that many blocks are off every cycle.
            let forward = rng.below(4) != 0;
            let target = |rng: &mut Rng, from: usize| {
                if forward && rng.below(5) != 0 {
                    (from + 1 + rng.below(3)).min(bound - 1)
                } else {
                    rng.below(bound)
                }
            };
            let term: Vec<Term> = (0..terms)
                .map(|from| match rng.below(4) {
                    0 => Term::Return,
                    1 => Term::Fall(target(&mut rng, from)),
                    2 => Term::Jump(target(&mut rng, from)),
                    _ => Term::Branch {
                        taken: target(&mut rng, from),
                        fall: target(&mut rng, from),
                    },
                })
                .collect();
            let on_cycle = assert_same(&term, blocks);
            graphs += 1;
            cyclic += usize::from(on_cycle.contains(&true));
        }
        // Both answers have to be common for the sweep to mean anything.
        assert!(
            cyclic > graphs / 5,
            "{cyclic} of {graphs} graphs had a cycle"
        );
        assert!(
            cyclic < graphs * 4 / 5,
            "{cyclic} of {graphs} graphs had a cycle"
        );
    }

    #[test]
    fn a_long_chain_is_walked_once() {
        // Linear-time walk; this test checks a 200000-block chain.
        let blocks = 200_000;
        let mut term: Vec<Term> = (0..blocks).map(|b| Term::Fall(b + 1)).collect();
        term[blocks - 1] = Term::Jump(blocks / 2);
        let on_cycle = blocks_on_cycles(&term, blocks);
        assert!(on_cycle[..blocks / 2].iter().all(|flag| !flag));
        assert!(on_cycle[blocks / 2..].iter().all(|flag| *flag));
    }
}

/// The request lane reservation and the payload header the runtime reads it
/// back from.
#[cfg(test)]
mod security_spec_tests {
    use super::{SecuritySpec, SecurityTimeframe, SECURITY_SOURCE_EXPR};
    use pinewasm_csil::{CsilInstr, CsilProgram};
    use pinewasm_hir::htf_shape::htf_engine_lanes as engine_lanes;
    use pinewasm_hir::HtfExpr;
    use std::collections::BTreeMap;

    fn program(source: &str) -> CsilProgram {
        let result = pinewasm_compiler::compile(source, pinewasm_compiler::CompileOptions::all());
        result.program.expect("program")
    }

    /// Engine lanes summed over every `ta.*` node, walked independently of
    /// the encoder.
    fn engine_sum(expr: &HtfExpr) -> u32 {
        match expr {
            HtfExpr::Ta { func, source, .. }
            | HtfExpr::TaInput { func, source, .. }
            | HtfExpr::TaFormula { func, source, .. } => engine_lanes(*func) + engine_sum(source),
            HtfExpr::BoolResult(inner)
            | HtfExpr::Neg(inner)
            | HtfExpr::History { source: inner, .. }
            | HtfExpr::HistoryInput { source: inner, .. }
            | HtfExpr::HistoryRealtime { source: inner, .. } => engine_sum(inner),
            HtfExpr::Binary { lhs, rhs, .. } => engine_sum(lhs) + engine_sum(rhs),
            _ => 0,
        }
    }

    fn u16_at(payload: &[u8], at: usize) -> u32 {
        u32::from(u16::from_le_bytes([payload[at], payload[at + 1]]))
    }

    #[test]
    fn the_reserved_lanes_are_exactly_the_counts_the_payload_header_encodes() {
        let expressions = [
            ("close", 0),
            ("ta.ema(close, 5) + close[2]", 0),
            ("ta.rsi(close, 14)", 0),
            ("ta.atr(14)", 0),
            ("ta.wma(close, 9)", 1),
            ("ta.hma(close, 9)", 2),
            ("ta.vwma(close, 9)", 2),
            ("ta.wma(close, 5)[2] + ta.hma(close, 4)", 3),
            (
                "ta.rsi(ta.wma(close, 5), 7) - ta.vwma(hl2, 4)[1] + ta.sma(close, 3)",
                3,
            ),
            (
                "ta.hma(close, n) + ta.wma(close, n)[3] + ta.change(close, 2)[1]",
                3,
            ),
        ];
        let mut seen = 0;
        for (expression, expected_engine) in expressions {
            let source = format!(
                "indicator(\"S\")\nn = input.int(5)\nh = request.security(syminfo.tickerid, \"240\", {expression})\nplot(h)\n"
            );
            let program = program(&source);
            let mut found = false;
            for instr in &program.main().code {
                let expr = match instr {
                    CsilInstr::ReadSecurityExpr { expr, .. } => Some(expr),
                    CsilInstr::ReadSecurity { .. } => None,
                    _ => continue,
                };
                let spec = SecuritySpec::of(instr, &program, &BTreeMap::new(), &BTreeMap::new())
                    .unwrap_or_else(|refusal| panic!("{expression}: servable, got {refusal}"));
                found = true;
                if let Some(expr) = expr {
                    assert_eq!(spec.source, SECURITY_SOURCE_EXPR);
                    assert_eq!(spec.ta_slots, expr.ta_slot_count(), "{expression}");
                    assert_eq!(
                        spec.history_slots,
                        expr.history_slot_count(),
                        "{expression}"
                    );
                    assert_eq!(spec.engine_lanes, engine_sum(expr), "{expression}");
                }
                assert_eq!(spec.engine_lanes, expected_engine, "{expression}");
                assert_eq!(
                    spec.lanes(),
                    1 + spec.ta_slots + spec.history_slots + spec.engine_lanes,
                    "{expression}"
                );
                let payload = spec.payload();
                assert_eq!(u16_at(&payload, 0), 0, "{expression}: no options");
                assert_eq!(u16_at(&payload, 2), spec.ta_slots, "{expression}");
                assert_eq!(u16_at(&payload, 4), spec.engine_lanes, "{expression}");
                assert_eq!(u16_at(&payload, 6), spec.history_slots, "{expression}");
            }
            assert!(found, "{expression}: a request");
            seen += 1;
        }
        assert_eq!(seen, expressions.len());
    }

    #[test]
    fn the_payload_header_round_trips_each_count_in_its_own_field() {
        let spec = SecuritySpec {
            source: SECURITY_SOURCE_EXPR,
            timeframe: SecurityTimeframe::Fixed(14_400),
            gaps_on: false,
            lookahead_on: false,
            program: Vec::new(),
            ta_slots: 3,
            history_slots: 2,
            engine_lanes: 4,
            time_open: None,
        };
        assert_eq!(spec.payload(), [0, 0, 3, 0, 4, 0, 2, 0]);
        assert_eq!(spec.lanes(), 10);
    }

    #[test]
    fn a_literal_hma_length_below_two_is_never_encoded() {
        use pinewasm_hir::htf_shape::{htf_expr_shape, HtfShapeError};
        use pinewasm_hir::{BuiltinSeries, HtfExpr};
        use pinewasm_ta::TaFunc;
        let program = program("indicator(\"S\")\nplot(close)\n");
        let hma = |length| HtfExpr::Ta {
            func: TaFunc::Hma,
            ta_slot: 0,
            length,
            source: Box::new(HtfExpr::Source(BuiltinSeries::Close)),
        };
        let encode = |expr: &HtfExpr| {
            htf_expr_shape(expr, &program.inputs, 0).map(|shape| shape.engine_lanes)
        };
        assert_eq!(
            encode(&hma(1)),
            Err(HtfShapeError::TaLength {
                func: TaFunc::Hma,
                length: 1,
                min: 2
            })
        );
        assert_eq!(encode(&hma(2)), Ok(2));
    }
}

#[cfg(test)]
mod calendar_timeframe_tests {
    use super::{
        servable_timeframe, CalendarTimeframe, CalendarUnit, SecuritySpec, SecurityTimeframe,
        ServableTimeframe, MAX_CALENDAR_MONTHS, MAX_CALENDAR_WEEKS, MAX_SECURITY_SECONDS,
        UNSERVABLE_TIMEFRAME,
    };

    fn calendar(unit: CalendarUnit, count: u32) -> ServableTimeframe {
        ServableTimeframe::Calendar(CalendarTimeframe { unit, count })
    }

    /// Every count the module serves reads, in the interpreter, as the same
    /// count of the same unit, with the nominal length the module reports;
    /// one past the cap is past the interpreter's ceiling.
    #[test]
    fn every_served_count_agrees_with_the_interpreter() {
        for (unit, letter, max, per) in [
            (CalendarUnit::Weeks, 'W', MAX_CALENDAR_WEEKS, 604_800),
            (CalendarUnit::Months, 'M', MAX_CALENDAR_MONTHS, 2_592_000),
        ] {
            for count in 1..=max {
                let text = format!("{count}{letter}");
                let served = servable_timeframe(&text);
                assert_eq!(served, calendar(unit, count), "{text}");
                let seconds = pinewasm_vm::timeframe_in_seconds(&text);
                assert_eq!(seconds, i64::from(count) * per, "{text}");
                assert_eq!(served.nominal_seconds(), Some(seconds), "{text}");
                assert!(seconds <= MAX_SECURITY_SECONDS, "{text}");
            }
            let past = format!("{}{letter}", max + 1);
            assert_eq!(servable_timeframe(&past), ServableTimeframe::Unservable);
            assert!(pinewasm_vm::timeframe_in_seconds(&past) > MAX_SECURITY_SECONDS);
        }
    }

    #[test]
    fn only_the_plain_spelling_of_a_calendar_count_is_served() {
        for (text, expected) in [
            ("W", calendar(CalendarUnit::Weeks, 1)),
            ("w", calendar(CalendarUnit::Weeks, 1)),
            (" 2W ", calendar(CalendarUnit::Weeks, 2)),
            ("\t3w\n", calendar(CalendarUnit::Weeks, 3)),
            ("M", calendar(CalendarUnit::Months, 1)),
            ("12m", calendar(CalendarUnit::Months, 12)),
            ("+2W", ServableTimeframe::Unservable),
            ("-2W", ServableTimeframe::Unservable),
            ("02W", ServableTimeframe::Unservable),
            ("0W", ServableTimeframe::Unservable),
            ("0M", ServableTimeframe::Unservable),
            ("1.5M", ServableTimeframe::Unservable),
            ("9999999999W", ServableTimeframe::Unservable),
            ("2 W", ServableTimeframe::Unservable),
            // Not calendar units at all: the fixed reading is unchanged.
            ("", ServableTimeframe::Fixed(0)),
            (" ", ServableTimeframe::Fixed(86_400)),
            ("240", ServableTimeframe::Fixed(14_400)),
            ("1D", ServableTimeframe::Fixed(86_400)),
            ("40000D", ServableTimeframe::Unservable),
        ] {
            assert_eq!(servable_timeframe(text), expected, "{text:?}");
        }
    }

    #[test]
    fn option_words_round_trip_and_never_collide_with_a_width() {
        let samples = [
            ServableTimeframe::Fixed(0),
            ServableTimeframe::Fixed(60),
            ServableTimeframe::Fixed(MAX_SECURITY_SECONDS),
            calendar(CalendarUnit::Weeks, 1),
            calendar(CalendarUnit::Weeks, MAX_CALENDAR_WEEKS),
            calendar(CalendarUnit::Months, 1),
            calendar(CalendarUnit::Months, MAX_CALENDAR_MONTHS),
            ServableTimeframe::Unservable,
        ];
        for sample in samples {
            assert_eq!(
                ServableTimeframe::from_option_word(sample.option_word()),
                sample,
                "{sample:?}"
            );
        }
        assert_eq!(
            ServableTimeframe::Unservable.option_word(),
            UNSERVABLE_TIMEFRAME
        );
        assert_eq!(
            calendar(CalendarUnit::Weeks, 2).option_word(),
            (1 << 40) | 2
        );
        assert_eq!(
            calendar(CalendarUnit::Months, 3).option_word(),
            (1 << 41) | 3
        );
    }

    fn spec(timeframe: SecurityTimeframe) -> SecuritySpec {
        SecuritySpec {
            source: 3,
            timeframe,
            gaps_on: true,
            lookahead_on: false,
            program: Vec::new(),
            ta_slots: 0,
            history_slots: 0,
            engine_lanes: 0,
            time_open: None,
        }
    }

    #[test]
    fn a_calendar_cell_carries_its_unit_flag_and_count() {
        let weeks = spec(SecurityTimeframe::Calendar(CalendarTimeframe {
            unit: CalendarUnit::Weeks,
            count: 3,
        }));
        assert_eq!(weeks.cell(7), [3, 1 | 8, 3, 0, 0, 0, 7, 0]);
        assert_eq!(weeks.payload(), [0; 8]);
        let months = spec(SecurityTimeframe::Calendar(CalendarTimeframe {
            unit: CalendarUnit::Months,
            count: 1220,
        }));
        assert_eq!(months.cell(7), [3, 1 | 16, 0xC4, 0x04, 0, 0, 7, 0]);
        // A fixed width keeps the encoding it had: no calendar flag.
        let fixed = spec(SecurityTimeframe::Fixed(14_400));
        assert_eq!(fixed.cell(7), [3, 1, 0x40, 0x38, 0, 0, 7, 0]);
        // An input's option table carries one word per option.
        let input = spec(SecurityTimeframe::Input {
            input: 2,
            default_index: 1,
            options: vec![
                14_400,
                calendar(CalendarUnit::Weeks, 1).option_word(),
                UNSERVABLE_TIMEFRAME,
            ],
        });
        assert_eq!(input.cell(7), [3, 1 | 4, 2, 0, 1, 0, 7, 0]);
        let payload = input.payload();
        assert_eq!(&payload[..8], &[3, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(&payload[8..16], &14_400_i64.to_le_bytes());
        assert_eq!(&payload[16..24], &((1_i64 << 40) | 1).to_le_bytes());
        assert_eq!(&payload[24..32], &(-1_i64).to_le_bytes());
    }
}

#[cfg(test)]
mod held_text_tests {
    use super::{
        servable_timeframe_seconds, string_timeframe_seconds, StandaloneWasmProjection,
        UNSERVABLE_TIMEFRAME,
    };
    use std::collections::BTreeMap;

    /// The module's reading of a timeframe string against the interpreter's,
    /// row by row. A held timeframe reaches `request.security` through
    /// [`servable_timeframe_seconds`], and the interpreter reads the same
    /// override with `timeframe_in_seconds`, so every row must agree except
    /// the pinned ones below.
    #[test]
    fn servable_timeframe_seconds_agrees_with_interpreter_table() {
        let agreeing = [
            "1",
            "5",
            "60",
            "240",
            "1440",
            "1S",
            "30S",
            "1D",
            "3D",
            "d",
            "3d",
            "30s",
            " 60 ",
            "\t1D\n",
            " ",
            "  ",
            "abc",
            "1.5",
            "1x5",
            "+5",
            "-5",
            "+2D",
            "-2D",
            "0",
            "0D",
            "0S",
            "-0",
            "1H",
            "4h",
            "Q",
            "1Y",
            "5é",
            "99999999999999999999",
            "D",
        ];
        for timeframe in agreeing {
            assert_eq!(
                servable_timeframe_seconds(timeframe),
                pinewasm_vm::timeframe_in_seconds(timeframe),
                "{timeframe:?}"
            );
        }
        // Calendar weeks and months need the exchange timezone, and a
        // timeframe beyond a hundred years is past the module's ceiling: the
        // module cannot serve them, so a `request.security` that reads one
        // stays a host site.
        for timeframe in ["W", "1W", "2w", "M", "1M", "12M", "40000D", "99999999999"] {
            assert_eq!(
                servable_timeframe_seconds(timeframe),
                UNSERVABLE_TIMEFRAME,
                "{timeframe:?}"
            );
            assert!(
                pinewasm_vm::timeframe_in_seconds(timeframe) > 0,
                "{timeframe:?}"
            );
        }
        // The empty string is the chart's own period to the module. The raw
        // parser reads it as one day, but the interpreter never calls it
        // with "" for an input-backed request: `security_input_timeframe`
        // substitutes the chart timeframe first.
        assert_eq!(servable_timeframe_seconds(""), 0);
        assert_eq!(pinewasm_vm::timeframe_in_seconds(""), 86_400);
    }

    #[test]
    fn string_timeframe_seconds_agrees_with_the_interpreter() {
        // Every unit and case, padding the interpreter trims (Unicode
        // whitespace included), signs, zero, numerals that do not parse or
        // overflow, counts that saturate, a non-ASCII last byte, and text
        // that trims to nothing.
        let timeframes = [
            "",
            " ",
            "\t\n",
            "\u{3000}",
            "1",
            "60",
            "240",
            " 240 ",
            "\u{3000}60\u{3000}",
            "1S",
            "30s",
            "D",
            "1D",
            "3d",
            "W",
            "1W",
            "2w",
            "M",
            "1M",
            "12M",
            "3m",
            "1H",
            "4h",
            "Q",
            "1Y",
            "X",
            "+5",
            "-5",
            "+2D",
            "-2W",
            "0",
            "0D",
            "0S",
            "-0",
            "1x5",
            "1 0",
            "5é",
            "é",
            "S1",
            "99999999999999999999",
            "9223372036854775807",
            "9223372036854775807W",
            "9223372036854775807M",
            "106751991167300D",
            "153722867280912931",
        ];
        for timeframe in timeframes {
            assert_eq!(
                string_timeframe_seconds(timeframe),
                pinewasm_vm::pine_timeframe_in_seconds(timeframe),
                "{timeframe:?}"
            );
        }
        // And a fixed sweep of short strings over the characters the
        // parsers tell apart, so the two cannot drift on a case the list
        // above misses.
        let alphabet = [
            "0", "1", "7", "9", "+", "-", " ", "\t", "\u{3000}", "S", "s", "D", "d", "W", "w", "M",
            "m", "H", "x", "é", ".",
        ];
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        for _ in 0..20_000 {
            let mut timeframe = String::new();
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let length = state % 7;
            for _ in 0..length {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                timeframe.push_str(alphabet[(state % alphabet.len() as u64) as usize]);
            }
            assert_eq!(
                string_timeframe_seconds(&timeframe),
                pinewasm_vm::pine_timeframe_in_seconds(&timeframe),
                "{timeframe:?}"
            );
        }
    }

    #[test]
    fn projection_debug_prints_held_lengths_only() {
        let source = "indicator(\"H\")\nmode = input.string(\"a\")\nplot(mode == \"a\" ? 1 : 0)\n";
        let program =
            pinewasm_compiler::compile(source, pinewasm_compiler::CompileOptions::default())
                .program
                .expect("program");
        let held = BTreeMap::from([(0, "held-marker".to_string())]);
        let (projected, projection) =
            StandaloneWasmProjection::prepare_with_held(&program, &held).expect("prepare");
        let debug = format!("{projection:?}");
        assert!(debug.contains("{0: <11 bytes>}"), "{debug}");
        assert!(!debug.contains("held-marker"), "{debug}");
        // The value is a constant like any literal, at the first handle with
        // its content.
        let handle = projection.held_strings[&0] as usize;
        assert_eq!(projected.constants[handle], "held-marker");
        assert_eq!(
            projected
                .constants
                .iter()
                .position(|item| item == "held-marker"),
            Some(handle)
        );
        // A held value equal to a literal takes the literal's handle.
        let held = BTreeMap::from([(0, "a".to_string())]);
        let (projected, projection) =
            StandaloneWasmProjection::prepare_with_held(&program, &held).expect("prepare");
        assert_eq!(projected.constants.len(), program.constants.len());
        assert_eq!(
            Some(projection.held_strings[&0] as usize),
            program.constants.iter().position(|item| item == "a")
        );
    }
}

#[cfg(test)]
mod corpus_flow_tests;
#[cfg(test)]
mod kernel_pin_tests;
