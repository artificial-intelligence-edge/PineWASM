//! Run-time-length `ta.highest` and `ta.lowest`. Each call site keeps an
//! observation ring of its own, laid out like the one of a run-time average
//! (`sma.rs`). Missing bars count toward warm-up but never displace a present
//! value.
use super::{BodyEmitter, VTy, NA_I64};
use wasm_encoder::{BlockType, Instruction as I, ValType};

impl BodyEmitter<'_, '_> {
    pub(super) fn emit_window_extremum_dynamic(&mut self, pc: usize, slot: u32, highest: bool) {
        let l = self.ctx.locals;
        let state = self.ctx.slots.sma(slot);
        self.emit_window_length(pc as u32);
        self.begin_observation(slot);
        self.record_observation(slot, true);

        // ti0 is the length, above every bar count when it is missing, and
        // t32b is the number of observations.
        self.f
            .instruction(&I::LocalGet(l.bar))
            .instruction(&I::I32Const(1))
            .instruction(&I::I32Add)
            .instruction(&I::LocalGet(l.ti0))
            .instruction(&I::I32WrapI64)
            .instruction(&I::I32LtU)
            .instruction(&I::LocalGet(l.t32b))
            .instruction(&I::I32Eqz)
            .instruction(&I::I32Or)
            .instruction(&I::If(BlockType::Result(ValType::F64)));
        self.na_const(VTy::F64);
        self.f.instruction(&I::Else);

        // Start at the latest valid observation and stop after the requested
        // count or when the first observation has been reached.
        self.f
            .instruction(&I::LocalGet(l.t32b))
            .instruction(&I::I32Const(1))
            .instruction(&I::I32Sub)
            .instruction(&I::LocalSet(l.wm_i));
        let cell = self.observation_cell_addr(l.wm_i, state);
        self.f
            .instruction(&I::F64Load(cell))
            .instruction(&I::LocalSet(l.tf0))
            .instruction(&I::Block(BlockType::Empty))
            .instruction(&I::Loop(BlockType::Empty))
            .instruction(&I::LocalGet(l.wm_i))
            .instruction(&I::I32Eqz)
            .instruction(&I::BrIf(1))
            .instruction(&I::LocalGet(l.ti0))
            .instruction(&I::I64Const(1))
            .instruction(&I::I64Sub)
            .instruction(&I::LocalTee(l.ti0))
            .instruction(&I::I64Eqz)
            .instruction(&I::BrIf(1))
            .instruction(&I::LocalGet(l.wm_i))
            .instruction(&I::I32Const(1))
            .instruction(&I::I32Sub)
            .instruction(&I::LocalSet(l.wm_i))
            .instruction(&I::LocalGet(l.tf0));
        let cell = self.observation_cell_addr(l.wm_i, state);
        self.f
            .instruction(&I::F64Load(cell))
            .instruction(if highest { &I::F64Max } else { &I::F64Min })
            .instruction(&I::LocalSet(l.tf0))
            .instruction(&I::Br(0))
            .instruction(&I::End)
            .instruction(&I::End)
            .instruction(&I::LocalGet(l.tf0))
            .instruction(&I::F64Const(0.0.into()))
            .instruction(&I::F64Add)
            .instruction(&I::End);
        self.pushed(VTy::F64);
    }

    /// Preserve the integer lane's missing sentinel when reading a numeric
    /// slot. The front end normally materializes the source as a float.
    pub(super) fn numeric_cell_as_float(&mut self, ty: VTy) {
        if ty == VTy::I64 {
            let value = self.ctx.locals.ti1;
            self.f
                .instruction(&I::LocalTee(value))
                .instruction(&I::F64ConvertI64S)
                .instruction(&I::F64Const(f64::NAN.into()))
                .instruction(&I::LocalGet(value))
                .instruction(&I::I64Const(NA_I64))
                .instruction(&I::I64Ne)
                .instruction(&I::Select);
        }
    }
}
