//! Slot-based window averages and extrema use a dense observation clock, separate from
//! bar history: the fixed and run-time-length `ta.sma`, and the
//! run-time-length `ta.wma`, `ta.highest`, `ta.lowest`, `ta.mom` and `ta.roc`.
//! Dynamic `ta.change` shares their length check and reads bar history.
use super::{mem_f64, mem_u32_at, BodyEmitter, VTy, NA_I64};
use crate::emit::{self, SmaLayout, SMA_META_BYTES};
use wasm_encoder::{BlockType, Instruction as I, MemArg, ValType};

fn float_at(offset: u32) -> MemArg {
    MemArg {
        offset: u64::from(offset),
        ..mem_f64()
    }
}

/// The length in ti0 when the script's is `na`. Read as an unsigned i32 it is
/// more than a run can have bars or observations, so every window below finds
/// too few of them and gives `na`, after it has recorded its source.
const MISSING_LENGTH: i64 = u32::MAX as i64;

impl BodyEmitter<'_, '_> {
    /// Push a cell address and return the offset for its load or store.
    /// Fixed cells follow the metadata at t32a. Run-sized cells begin at
    /// their lane global, which `prepare` recomputes on every evaluation.
    pub(super) fn observation_cell_addr(&mut self, observation: u32, state: SmaLayout) -> MemArg {
        let (base, offset) = match state.lane {
            Some(lane) => (
                I::GlobalGet(self.ctx.globals.observation_lane[lane as usize]),
                0,
            ),
            None => (I::LocalGet(self.ctx.locals.t32a), SMA_META_BYTES),
        };
        self.f
            .instruction(&base)
            .instruction(&I::LocalGet(observation))
            .instruction(&I::I32Const(state.mask as i32))
            .instruction(&I::I32And)
            .instruction(&I::I32Const(3))
            .instruction(&I::I32Shl)
            .instruction(&I::I32Add);
        float_at(offset)
    }

    pub(super) fn emit_window_mean(&mut self, slot: u32, length: u32) {
        self.emit_ta_parameter(pinewasm_hir::TaInputTarget::Sma { slot }, i64::from(length));
        self.f.instruction(&I::LocalSet(self.ctx.locals.ti0));
        self.begin_observation(slot);
        self.record_observation(slot, true);
        self.emit_observation_mean(slot);
    }

    /// `ta.sma` whose length is on the stack: the fixed form's window over a
    /// ring that holds the longest legal length.
    pub(super) fn emit_window_mean_dynamic(&mut self, pc: usize, slot: u32) {
        self.emit_window_length(pc as u32);
        self.begin_observation(slot);
        self.record_observation(slot, true);
        self.emit_observation_mean(slot);
    }

    /// Weight the same present observations as the runtime SMA.
    pub(super) fn emit_window_weighted_mean_dynamic(&mut self, pc: usize, slot: u32) {
        self.emit_window_length(pc as u32);
        self.begin_observation(slot);
        self.record_observation(slot, true);
        self.emit_observation_weighted_mean(slot);
    }

    /// Pop a run-time length into ti0. The dispatch unit was charged by the
    /// caller. Validate the length, then charge its remaining cost before
    /// touching the observations, in the same order as the interpreter. A
    /// missing length costs no more than the dispatch.
    pub(super) fn emit_window_length(&mut self, pc: u32) {
        self.check_window_length(pc);
        let l = self.ctx.locals;
        self.f
            .instruction(&I::LocalGet(l.ti0))
            .instruction(&I::I64Const(1))
            .instruction(&I::I64Sub)
            .instruction(&I::I64Const(0))
            .instruction(&I::LocalGet(l.ti0))
            .instruction(&I::I64Const(MISSING_LENGTH))
            .instruction(&I::I64Ne)
            .instruction(&I::Select)
            .instruction(&I::LocalSet(l.ti3));
        self.emit_budget_charge_local(pc);
    }

    /// Pop a run-time length into ti0. An `na` becomes [`MISSING_LENGTH`], and
    /// any other length outside the range stops the run. A lag needs only the
    /// dispatch charge, independent of its length.
    fn check_window_length(&mut self, pc: u32) {
        let l = self.ctx.locals;
        self.want(1);
        if self.consumed() == VTy::F64 {
            // Truncate toward zero. Saturation maps outlying values to an
            // endpoint outside the legal range, and only NaN is missing.
            self.f
                .instruction(&I::LocalTee(l.tf0))
                .instruction(&I::I64TruncSatF64S)
                .instruction(&I::LocalSet(l.ti0))
                .instruction(&I::LocalGet(l.tf0))
                .instruction(&I::LocalGet(l.tf0))
                .instruction(&I::F64Ne);
        } else {
            self.f
                .instruction(&I::LocalTee(l.ti0))
                .instruction(&I::I64Const(NA_I64))
                .instruction(&I::I64Eq);
        }
        self.f
            .instruction(&I::If(BlockType::Empty))
            .instruction(&I::I64Const(MISSING_LENGTH))
            .instruction(&I::LocalSet(l.ti0))
            .instruction(&I::Else);
        emit::emit_ta_integer_out_of_range(
            self.f,
            l.ti0,
            1,
            i64::from(pinewasm_csil::MAX_WINDOW_LENGTH),
        );
        self.f.instruction(&I::If(BlockType::Empty));
        self.reached_ta_length_stop(pc);
        self.f.instruction(&I::End).instruction(&I::End);
    }

    /// Read the two endpoints in the same order as the interpreter. For
    /// momentum and ROC the observation count includes the current source.
    pub(super) fn emit_dynamic_lag(&mut self, pc: usize, slot: u32, func: pinewasm_hir::TaFunc) {
        use pinewasm_hir::TaFunc;
        let l = self.ctx.locals;
        self.check_window_length(pc as u32);
        if func == TaFunc::Change {
            self.f.instruction(&I::LocalGet(l.bar));
        } else {
            self.begin_observation(slot);
            self.record_observation(slot, false);
            self.f
                .instruction(&I::LocalGet(l.t32b))
                .instruction(&I::I32Const(1))
                .instruction(&I::I32Sub);
        }
        self.f
            .instruction(&I::LocalTee(l.wm_i))
            .instruction(&I::LocalGet(l.ti0))
            .instruction(&I::I32WrapI64)
            .instruction(&I::I32LtU)
            .instruction(&I::If(BlockType::Result(ValType::F64)))
            .instruction(&I::F64Const(f64::NAN.into()))
            .instruction(&I::Else)
            .instruction(&l.cur_get(slot));
        if func == TaFunc::Change {
            self.push_slot_addr(slot, super::SlotIndex::DynamicTi0);
            self.emit_typed_load(VTy::F64);
        } else {
            self.f
                .instruction(&I::LocalGet(l.wm_i))
                .instruction(&I::LocalGet(l.ti0))
                .instruction(&I::I32WrapI64)
                .instruction(&I::I32Sub)
                .instruction(&I::LocalSet(l.wm_i));
            let cell = self.observation_cell_addr(l.wm_i, self.ctx.slots.sma(slot));
            self.f.instruction(&I::F64Load(cell));
        }
        if func == TaFunc::Roc {
            self.f.instruction(&I::LocalTee(l.tf1));
        }
        self.f.instruction(&I::F64Sub);
        if func == TaFunc::Roc {
            self.f
                .instruction(&I::F64Const(100.0.into()))
                .instruction(&I::F64Mul)
                .instruction(&I::LocalGet(l.tf1))
                .instruction(&I::F64Div);
        }
        self.canonicalize_carried_f64();
        self.f.instruction(&I::End);
        self.pushed(VTy::F64);
    }

    /// Push the slot's cell a run-time number of bars back in the slot's own
    /// lane. A bar before the first one is `na`.
    pub(super) fn emit_past_cell(&mut self, pc: usize, slot: u32) {
        let l = self.ctx.locals;
        let ty = self.ctx.analysis.slot_ty[slot as usize];
        self.check_window_length(pc as u32);
        self.f
            .instruction(&I::LocalGet(l.bar))
            .instruction(&I::LocalGet(l.ti0))
            .instruction(&I::I32WrapI64)
            .instruction(&I::I32LtU)
            .instruction(&I::If(BlockType::Result(super::val_type(ty))));
        self.na_const(ty);
        self.f.instruction(&I::Else);
        self.push_slot_addr(slot, super::SlotIndex::DynamicTi0);
        self.emit_typed_load(ty);
        self.f.instruction(&I::End);
        self.pushed(ty);
    }

    /// Leave the state's base in t32a and the number of observations before
    /// this evaluation in t32b, undoing an earlier evaluation on this bar.
    pub(super) fn begin_observation(&mut self, slot: u32) {
        let l = self.ctx.locals;
        let state = self.ctx.slots.sma(slot);
        self.f
            .instruction(&I::GlobalGet(self.ctx.globals.slot_global(slot)))
            .instruction(&I::I32Const(state.relative_offset as i32))
            .instruction(&I::I32Add)
            .instruction(&I::LocalTee(l.t32a))
            .instruction(&I::I32Load(mem_u32_at(4)))
            .instruction(&I::LocalSet(l.t32b))
            .instruction(&I::LocalGet(l.t32a))
            .instruction(&I::I32Load(mem_u32_at(0)))
            .instruction(&I::LocalGet(l.bar))
            .instruction(&I::I32Const(1))
            .instruction(&I::I32Add)
            .instruction(&I::I32Eq)
            .instruction(&I::If(BlockType::Empty));
        // Undo the preceding evaluation on this bar before replacing its
        // source. A loop never creates several historical observations.
        self.f
            .instruction(&I::LocalGet(l.t32a))
            .instruction(&I::I32Load(mem_u32_at(8)))
            .instruction(&I::LocalTee(l.t32c))
            .instruction(&I::LocalGet(l.t32b))
            .instruction(&I::I32Ne)
            .instruction(&I::If(BlockType::Empty));
        let cell = self.observation_cell_addr(l.t32c, state);
        self.f
            .instruction(&I::LocalGet(l.t32a))
            .instruction(&I::F64Load(float_at(16)))
            .instruction(&I::F64Store(cell))
            .instruction(&I::End)
            .instruction(&I::LocalGet(l.t32c))
            .instruction(&I::LocalSet(l.t32b))
            .instruction(&I::Else)
            .instruction(&I::LocalGet(l.t32a))
            .instruction(&I::LocalGet(l.t32b))
            .instruction(&I::I32Store(mem_u32_at(8)))
            .instruction(&I::LocalGet(l.t32a))
            .instruction(&I::LocalGet(l.bar))
            .instruction(&I::I32Const(1))
            .instruction(&I::I32Add)
            .instruction(&I::I32Store(mem_u32_at(0)))
            .instruction(&I::End);
    }

    /// Append the slot's current value and store the new count, also left in
    /// t32b. With `skip_missing`, a missing value appends nothing; a lag that
    /// counts executions records it as NaN instead. Save the
    /// overwritten cell so a second evaluation on this bar can restore the
    /// prior history.
    pub(super) fn record_observation(&mut self, slot: u32, skip_missing: bool) {
        let l = self.ctx.locals;
        let state = self.ctx.slots.sma(slot);
        self.f.instruction(&l.cur_get(slot));
        self.numeric_cell_as_float(self.ctx.analysis.slot_ty[slot as usize]);
        if skip_missing {
            self.f
                .instruction(&I::LocalTee(l.tf0))
                .instruction(&I::LocalGet(l.tf0))
                .instruction(&I::F64Eq)
                .instruction(&I::If(BlockType::Empty));
        } else {
            self.f.instruction(&I::LocalSet(l.tf0));
        }
        self.f.instruction(&I::LocalGet(l.t32a));
        let cell = self.observation_cell_addr(l.t32b, state);
        self.f
            .instruction(&I::F64Load(cell))
            .instruction(&I::F64Store(float_at(16)));
        let cell = self.observation_cell_addr(l.t32b, state);
        self.f
            .instruction(&I::LocalGet(l.tf0))
            .instruction(&I::F64Store(cell))
            .instruction(&I::LocalGet(l.t32b))
            .instruction(&I::I32Const(1))
            .instruction(&I::I32Add)
            .instruction(&I::LocalSet(l.t32b));
        if skip_missing {
            self.f.instruction(&I::End);
        }
        self.f
            .instruction(&I::LocalGet(l.t32a))
            .instruction(&I::LocalGet(l.t32b))
            .instruction(&I::I32Store(mem_u32_at(4)));
    }

    /// Push the mean of the newest ti0 observations, `na` while there are
    /// fewer.
    fn emit_observation_mean(&mut self, slot: u32) {
        let l = self.ctx.locals;
        let state = self.ctx.slots.sma(slot);
        self.f
            .instruction(&I::LocalGet(l.t32b))
            .instruction(&I::LocalGet(l.ti0))
            .instruction(&I::I32WrapI64)
            .instruction(&I::I32LtU)
            .instruction(&I::If(BlockType::Result(ValType::F64)))
            .instruction(&I::F64Const(f64::NAN.into()))
            .instruction(&I::Else)
            .instruction(&I::F64Const(0.0.into()))
            .instruction(&I::LocalSet(l.wm_sum))
            .instruction(&I::LocalGet(l.t32b))
            .instruction(&I::LocalGet(l.ti0))
            .instruction(&I::I32WrapI64)
            .instruction(&I::I32Sub)
            .instruction(&I::LocalSet(l.wm_i))
            .instruction(&I::Loop(BlockType::Empty));
        // Sum oldest to newest in exactly the interpreter's arithmetic order.
        let cell = self.observation_cell_addr(l.wm_i, state);
        self.f
            .instruction(&I::F64Load(cell))
            .instruction(&I::LocalGet(l.wm_sum))
            .instruction(&I::F64Add)
            .instruction(&I::LocalSet(l.wm_sum))
            .instruction(&I::LocalGet(l.wm_i))
            .instruction(&I::I32Const(1))
            .instruction(&I::I32Add)
            .instruction(&I::LocalTee(l.wm_i))
            .instruction(&I::LocalGet(l.t32b))
            .instruction(&I::I32LtU)
            .instruction(&I::BrIf(0))
            .instruction(&I::End)
            .instruction(&I::LocalGet(l.wm_sum))
            .instruction(&I::LocalGet(l.ti0))
            .instruction(&I::F64ConvertI64S)
            .instruction(&I::F64Div);
        self.canonicalize_f64();
        self.f.instruction(&I::End);
        self.pushed(VTy::F64);
    }

    /// Push the linearly weighted mean of the newest ti0 observations, oldest
    /// weight 1, `na` while there are fewer. The operations and their order
    /// are the interpreter's (`sma::States::weighted_mean`); the weight counts
    /// in f64, which is exact up to the longest legal length.
    fn emit_observation_weighted_mean(&mut self, slot: u32) {
        let l = self.ctx.locals;
        let state = self.ctx.slots.sma(slot);
        let weight = l.tf1;
        self.f
            .instruction(&I::LocalGet(l.t32b))
            .instruction(&I::LocalGet(l.ti0))
            .instruction(&I::I32WrapI64)
            .instruction(&I::I32LtU)
            .instruction(&I::If(BlockType::Result(ValType::F64)))
            .instruction(&I::F64Const(f64::NAN.into()))
            .instruction(&I::Else)
            .instruction(&I::F64Const(0.0.into()))
            .instruction(&I::LocalSet(l.wm_sum))
            .instruction(&I::F64Const(1.0.into()))
            .instruction(&I::LocalSet(weight))
            .instruction(&I::LocalGet(l.t32b))
            .instruction(&I::LocalGet(l.ti0))
            .instruction(&I::I32WrapI64)
            .instruction(&I::I32Sub)
            .instruction(&I::LocalSet(l.wm_i))
            .instruction(&I::Loop(BlockType::Empty))
            .instruction(&I::LocalGet(l.wm_sum))
            .instruction(&I::LocalGet(weight));
        let cell = self.observation_cell_addr(l.wm_i, state);
        self.f
            .instruction(&I::F64Load(cell))
            .instruction(&I::F64Mul)
            .instruction(&I::F64Add)
            .instruction(&I::LocalSet(l.wm_sum))
            .instruction(&I::LocalGet(weight))
            .instruction(&I::F64Const(1.0.into()))
            .instruction(&I::F64Add)
            .instruction(&I::LocalSet(weight))
            .instruction(&I::LocalGet(l.wm_i))
            .instruction(&I::I32Const(1))
            .instruction(&I::I32Add)
            .instruction(&I::LocalTee(l.wm_i))
            .instruction(&I::LocalGet(l.t32b))
            .instruction(&I::I32LtU)
            .instruction(&I::BrIf(0))
            .instruction(&I::End)
            .instruction(&I::LocalGet(l.wm_sum))
            // (n * (n + 1)) / 2
            .instruction(&I::LocalGet(l.ti0))
            .instruction(&I::F64ConvertI64S)
            .instruction(&I::LocalTee(weight))
            .instruction(&I::LocalGet(weight))
            .instruction(&I::F64Const(1.0.into()))
            .instruction(&I::F64Add)
            .instruction(&I::F64Mul)
            .instruction(&I::F64Const(2.0.into()))
            .instruction(&I::F64Div)
            .instruction(&I::F64Div);
        // A non-finite arithmetic result becomes one canonical na.
        self.canonicalize_carried_f64();
        self.f.instruction(&I::End);
        self.pushed(VTy::F64);
    }
}
