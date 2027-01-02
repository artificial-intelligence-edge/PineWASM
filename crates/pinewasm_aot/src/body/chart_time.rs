//! Native lowering of the chart-timeframe reads and fixed-timezone calendar
//! calls a standalone projection serves (`projection::ChartSite`).
//!
//! The runtime writes the request's `timeframe` into four scratch cells
//! before the run (`standalone_wasm_fill_timeframe`): the nominal length in
//! seconds, the multiplier, one bit per `timeframe.is*` predicate, and the
//! budget the interpreter charges for passing `timeframe.period` to a call.
//! A read of the chart timeframe loads one of them. A `timeframe.period`
//! compared with known strings loads a fifth, the handle the runtime matched
//! the timeframe to (`standalone_wasm_fill_period`). A calendar part is a
//! call into the runtime (`runtime/src/calendar.rs`), which computes it as
//! the interpreter does.
//!
//! A served call is charged what the interpreter charges for it: its
//! dispatch unit, then a unit per byte of its string argument after the
//! first (`charge_pure_string_work`), so a budget runs out at the same
//! instruction. For a calendar call that is the timezone literal's length,
//! known now; for `timeframe.in_seconds` of the chart's period it is the
//! trimmed timeframe's, which the runtime leaves in the fourth cell; and for
//! `timeframe.in_seconds` of a string known when the module is built it is
//! that string's, picked by its handle with the result. An empty one has the
//! result of the chart's period.

use super::{mem_f64, mem_i64, BodyEmitter, Loc, NA_I64, NA_STR};
use crate::analysis::{host_builtin_vty, VTy};
use crate::projection::{ChartSite, TimeframeLength, TimestampZone};
use crate::AotError;
use pinewasm_hir::BuiltinSeries;
use wasm_encoder::{BlockType, Instruction as I, MemArg, ValType};

/// The chart timeframe's scratch cells, from `timeframe_cells`.
const SECONDS: u32 = 0;
const MULTIPLIER: u32 = 1;
const FLAGS: u32 = 2;
const PERIOD_EXTRA: u32 = 3;
/// Written only in a module with a [`ChartSite::PeriodHandle`].
const PERIOD_HANDLE: u32 = 4;

/// The bit of a `timeframe.is*` predicate in the flags cell
/// (`runtime/src/calendar.rs`, `flag`).
fn timeframe_flag(source: BuiltinSeries) -> Option<i64> {
    use BuiltinSeries as B;
    Some(match source {
        B::TimeframeIsseconds => 1 << 0,
        B::TimeframeIsminutes => 1 << 1,
        B::TimeframeIsdaily => 1 << 2,
        B::TimeframeIsweekly => 1 << 3,
        B::TimeframeIsmonthly => 1 << 4,
        B::TimeframeIsdwm => 1 << 5,
        B::TimeframeIsintraday => 1 << 6,
        B::TimeframeIsticks => 1 << 7,
        _ => return None,
    })
}

impl BodyEmitter<'_, '_> {
    /// What the projection serves at `pc`, if anything.
    pub(super) fn chart_site(&self, pc: usize) -> Option<ChartSite> {
        self.ctx
            .projection
            .and_then(|projection| projection.chart_site.get(&pc).copied())
    }

    /// The lane type of a builtin read the projection serves at `pc`: the
    /// type the interpreter's host (`pinewasm_vm`) would have answered in.
    pub(super) fn chart_builtin_vty(&self, pc: usize, source: BuiltinSeries) -> Option<VTy> {
        match self.chart_site(pc)? {
            ChartSite::Builtin(_) | ChartSite::PeriodArgument | ChartSite::PeriodHandle => {
                host_builtin_vty(source)
            }
            ChartSite::PeriodSeconds
            | ChartSite::StringSeconds
            | ChartSite::Calendar { .. }
            | ChartSite::Timestamp { .. } => None,
        }
    }

    /// Push the chart timeframe's length in seconds.
    pub(super) fn timeframe_seconds_cell(&mut self) {
        self.timeframe_cell(SECONDS);
    }

    /// Push chart timeframe cell `cell`.
    fn timeframe_cell(&mut self, cell: u32) {
        let first = self
            .ctx
            .projection
            .map_or(0, |projection| projection.timeframe_cells);
        self.f
            .instruction(&I::GlobalGet(self.ctx.globals.scratch_base))
            .instruction(&I::I64Load(MemArg {
                offset: u64::from(first + cell) * 8,
                align: 3,
                memory_index: 0,
            }));
    }

    /// Push what `timeframe.in_seconds` returns for the chart's own period.
    /// Overwrites `ti0`.
    fn push_period_seconds(&mut self) {
        let l = self.ctx.locals;
        // A monthly chart counts `PINE_MONTH_SECONDS` a month,
        // saturating as the interpreter does; any other chart its
        // nominal length.
        let month = crate::projection::PINE_MONTH_SECONDS;
        self.timeframe_cell(FLAGS);
        self.f
            .instruction(&I::I64Const(
                timeframe_flag(BuiltinSeries::TimeframeIsmonthly).expect("a flag"),
            ))
            .instruction(&I::I64And)
            .instruction(&I::I64Eqz)
            .instruction(&I::If(BlockType::Result(ValType::I64)));
        self.timeframe_cell(SECONDS);
        self.f.instruction(&I::Else);
        self.timeframe_cell(MULTIPLIER);
        self.f
            .instruction(&I::LocalTee(l.ti0))
            .instruction(&I::I64Const(i64::MAX / month))
            .instruction(&I::I64GtS)
            .instruction(&I::If(BlockType::Result(ValType::I64)))
            .instruction(&I::I64Const(i64::MAX))
            .instruction(&I::Else)
            .instruction(&I::LocalGet(l.ti0))
            .instruction(&I::I64Const(month))
            .instruction(&I::I64Mul)
            .instruction(&I::End)
            .instruction(&I::End);
    }

    /// The served builtin read at `pc` of the bar in `t32a`: one value of
    /// its lane type. `Ok(false)` when the projection serves nothing at `pc`.
    pub(super) fn emit_chart_read_at(&mut self, pc: usize) -> Result<bool, AotError> {
        use BuiltinSeries as B;
        let Some(site) = self.chart_site(pc) else {
            return Ok(false);
        };
        let l = self.ctx.locals;
        let g = self.ctx.globals;
        match site {
            // Only the call after it reads it, and that call drops it.
            ChartSite::PeriodArgument => {
                self.f.instruction(&I::I32Const(NA_STR));
            }
            // A canonical handle, or a value no other string has; never `na`.
            ChartSite::PeriodHandle => {
                self.timeframe_cell(PERIOD_HANDLE);
                self.f.instruction(&I::I32WrapI64);
            }
            ChartSite::Builtin(B::TimeframeMultiplier) => self.timeframe_cell(MULTIPLIER),
            // The runtime filled one i64 lane of chart closes. Keep the
            // exactness guard on the f64 bar open used to compute each one.
            ChartSite::Builtin(B::TimeClose | B::Timenow) => {
                let lane = *g.security_lanes().last().expect("reserved chart closes");
                if site == ChartSite::Builtin(B::Timenow) {
                    self.f
                        .instruction(&I::GlobalGet(g.bars))
                        .instruction(&I::I32Const(1))
                        .instruction(&I::I32Sub);
                } else {
                    self.f.instruction(&I::LocalGet(l.t32a));
                }
                self.f
                    .instruction(&I::I32Const(3))
                    .instruction(&I::I32Shl)
                    .instruction(&I::LocalTee(l.t32b))
                    .instruction(&I::GlobalGet(g.builtin_global(5)))
                    .instruction(&I::I32Add)
                    .instruction(&I::F64Load(mem_f64()));
                self.emit_time_lane_guard(pc);
                self.f
                    .instruction(&I::Drop)
                    .instruction(&I::GlobalGet(lane))
                    .instruction(&I::LocalGet(l.t32b))
                    .instruction(&I::I32Add)
                    .instruction(&I::I64Load(mem_i64()));
            }
            ChartSite::Builtin(predicate) => {
                let bit = timeframe_flag(predicate).ok_or_else(|| {
                    AotError::InvalidProgram(format!(
                        "no chart timeframe lowering for {} at pc {pc}",
                        predicate.name()
                    ))
                })?;
                // bool3: 2 when the bit is set, else 0.
                self.timeframe_cell(FLAGS);
                self.f
                    .instruction(&I::I64Const(bit))
                    .instruction(&I::I64And)
                    .instruction(&I::I64Eqz)
                    .instruction(&I::I32Eqz)
                    .instruction(&I::I32Const(1))
                    .instruction(&I::I32Shl);
            }
            ChartSite::PeriodSeconds
            | ChartSite::StringSeconds
            | ChartSite::Calendar { .. }
            | ChartSite::Timestamp { .. } => {
                return Err(AotError::InvalidProgram(format!(
                    "served call at pc {pc} lowered as a builtin read"
                )));
            }
        }
        Ok(true)
    }

    /// Lower the call the projection serves at `pc`: `timeframe.in_seconds`
    /// of the chart's own period or of a string known when the module is
    /// built, a calendar part of a time in a fixed timezone, or a
    /// `timestamp` in UTC or a literal timezone.
    pub(super) fn emit_chart_call(&mut self, pc: usize, site: ChartSite) -> Result<(), AotError> {
        let l = self.ctx.locals;
        match site {
            ChartSite::PeriodSeconds => {
                self.timeframe_cell(PERIOD_EXTRA);
                self.f.instruction(&I::LocalSet(l.ti3));
                self.emit_budget_charge_local(pc as u32);
                // The `timeframe.period` placeholder.
                self.discard_top();
                self.push_period_seconds();
                self.pushed(VTy::I64);
            }
            ChartSite::StringSeconds => {
                let ctx = self.ctx;
                let results = ctx
                    .projection
                    .and_then(|projection| projection.timeframe_seconds.get(&pc))
                    .ok_or_else(|| {
                        AotError::InvalidProgram(format!(
                            "timeframe.in_seconds at pc {pc} without its results"
                        ))
                    })?;
                // The operand's handle: one of `results`, or `na`, whose
                // result is `na` and which costs nothing beyond the dispatch.
                // Any other handle means the projection missed a value, so
                // the run stops rather than return one the interpreter would
                // not.
                self.want(1);
                self.consumed();
                self.f
                    .instruction(&I::LocalSet(l.t32a))
                    .instruction(&I::I64Const(NA_I64))
                    .instruction(&I::LocalSet(l.ti0))
                    .instruction(&I::I64Const(0))
                    .instruction(&I::LocalSet(l.ti3));
                for result in results {
                    self.f
                        .instruction(&I::LocalGet(l.t32a))
                        .instruction(&I::I32Const(result.handle as i32))
                        .instruction(&I::I32Eq)
                        .instruction(&I::If(BlockType::Empty));
                    match result.length {
                        TimeframeLength::Seconds(seconds) => {
                            self.f.instruction(&I::I64Const(seconds));
                        }
                        TimeframeLength::Chart => self.push_period_seconds(),
                        TimeframeLength::Malformed => {
                            // The frozen runtime has a single unavailable-timeframe
                            // status. Do not include a held input in a diagnostic.
                            self.err_exit(crate::status::SECURITY_TIMEFRAME_UNAVAILABLE, pc as u32);
                            self.f.instruction(&I::End);
                            continue;
                        }
                    }
                    self.f
                        .instruction(&I::LocalSet(l.ti0))
                        .instruction(&I::I64Const(result.extra as i64))
                        .instruction(&I::LocalSet(l.ti3));
                    self.f.instruction(&I::End);
                }
                // A stored result is at least one second, so `ti0` is still
                // `na` only when no handle matched.
                self.f
                    .instruction(&I::LocalGet(l.t32a))
                    .instruction(&I::I32Const(NA_STR))
                    .instruction(&I::I32Ne)
                    .instruction(&I::LocalGet(l.ti0))
                    .instruction(&I::I64Const(NA_I64))
                    .instruction(&I::I64Eq)
                    .instruction(&I::I32And)
                    .instruction(&I::If(BlockType::Empty));
                self.err_exit(crate::status::ABI_MISMATCH, pc as u32);
                self.f.instruction(&I::End);
                self.emit_budget_charge_local(pc as u32);
                self.f.instruction(&I::LocalGet(l.ti0));
                self.pushed(VTy::I64);
            }
            ChartSite::Calendar {
                part,
                offset,
                extra,
            } => {
                let calendar = self.ctx.hosts.calendar.ok_or_else(|| {
                    AotError::InvalidProgram(format!(
                        "calendar call at pc {pc} without the runtime's calendar function"
                    ))
                })?;
                if extra > 0 {
                    self.emit_budget_charge(extra, pc as u32);
                }
                // The timezone literal: its offset is already known.
                self.discard_top();
                // An `na` time is an `na` part.
                self.want(1);
                let valid = self.integer_valid_local(self.vstack.len() - 1);
                self.consumed();
                self.f
                    .instruction(&I::LocalSet(l.ti0))
                    .instruction(&I::LocalGet(valid))
                    .instruction(&I::If(BlockType::Result(ValType::I64)))
                    .instruction(&I::I32Const(part))
                    .instruction(&I::LocalGet(l.ti0))
                    .instruction(&I::I64Const(offset))
                    .instruction(&I::Call(calendar))
                    .instruction(&I::Else)
                    .instruction(&I::I64Const(NA_I64))
                    .instruction(&I::End);
                self.pushed(VTy::I64);
            }
            ChartSite::Timestamp { zone, extra } => {
                let timestamp = self.ctx.hosts.timestamp.ok_or_else(|| {
                    AotError::InvalidProgram(format!(
                        "timestamp call at pc {pc} without the runtime's timestamp function"
                    ))
                })?;
                if extra > 0 {
                    self.emit_budget_charge(extra, pc as u32);
                }
                // The six fields, year first, and whether all are present:
                // one `na` field makes the time `na`, as in the interpreter.
                self.want(6);
                let first = self.vstack.len() - 6;
                let valid: Vec<u32> = (first..first + 6)
                    .map(|depth| self.integer_valid_local(depth))
                    .collect();
                // The emitter supplies both zone operands.
                match zone {
                    TimestampZone::Exchange => {
                        let (offset_or_address, tag) =
                            self.ctx.globals.timestamp_zone.ok_or_else(|| {
                                AotError::InvalidProgram(format!(
                                    "missing exchange zone at pc {pc}"
                                ))
                            })?;
                        self.f
                            .instruction(&I::GlobalGet(offset_or_address))
                            .instruction(&I::I64ExtendI32U)
                            .instruction(&I::GlobalGet(tag));
                    }
                    TimestampZone::Utc => {
                        self.f
                            .instruction(&I::I64Const(0))
                            .instruction(&I::I32Const(0));
                    }
                    TimestampZone::Fixed(seconds) => {
                        self.f
                            .instruction(&I::I64Const(i64::from(seconds)))
                            .instruction(&I::I32Const(1));
                    }
                    TimestampZone::Rules(bytes) => {
                        let &(address, length) =
                            self.ctx.hosts.timestamp_zones.get(bytes).ok_or_else(|| {
                                AotError::InvalidProgram(format!(
                                    "missing timestamp zone at pc {pc}"
                                ))
                            })?;
                        self.f
                            .instruction(&I::I64Const(i64::from(address)))
                            .instruction(&I::I32Const(length as i32));
                    }
                }
                self.f
                    .instruction(&I::Call(timestamp))
                    .instruction(&I::I64Const(NA_I64))
                    .instruction(&I::LocalGet(valid[0]));
                for &local in &valid[1..] {
                    self.f
                        .instruction(&I::LocalGet(local))
                        .instruction(&I::I32And);
                }
                self.f.instruction(&I::Select);
                for _ in 0..6 {
                    self.consumed();
                }
                if matches!(zone, TimestampZone::Fixed(_) | TimestampZone::Rules(_)) {
                    // The module has already used the literal under the six fields.
                    self.f.instruction(&I::LocalSet(l.ti0));
                    self.discard_top();
                    self.f.instruction(&I::LocalGet(l.ti0));
                }
                self.pushed(VTy::I64);
            }
            ChartSite::Builtin(_) | ChartSite::PeriodArgument | ChartSite::PeriodHandle => {
                return Err(AotError::InvalidProgram(format!(
                    "served builtin read at pc {pc} lowered as a call"
                )));
            }
        }
        Ok(())
    }

    /// Drop the top operand, wherever it lives.
    pub(super) fn discard_top(&mut self) {
        if self.vstack.last().map(|cell| cell.1) == Some(Loc::Phys) {
            self.f.instruction(&I::Drop);
            self.consumed();
        } else {
            self.vstack.pop();
        }
    }
}
