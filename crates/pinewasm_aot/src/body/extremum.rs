//! Run-time-length extrema scan the source's bar-indexed slot history.

use super::{BodyEmitter, SlotIndex, VTy, NA_I64};
use crate::emit;
use wasm_encoder::{BlockType, Instruction as I, ValType};

impl BodyEmitter<'_, '_> {
    /// The dispatch unit was charged by the caller. Validate the length,
    /// then charge its remaining cost before considering warmup or missing
    /// source values, in the same order as the interpreter.
    pub(super) fn emit_window_extremum_dynamic(&mut self, pc: usize, slot: u32, highest: bool) {
        let l = self.ctx.locals;
        let source_ty = self.ctx.analysis.slot_ty[slot as usize];
        self.want(1);
        if self.consumed() == VTy::F64 {
            // Pine integer division can leave a float in a length lane.
            // Truncate toward zero. Saturation maps NaN to zero and outlying
            // values to an endpoint, all outside the legal positive range.
            self.f.instruction(&I::I64TruncSatF64S);
        }
        self.f.instruction(&I::LocalSet(l.ti0));
        emit::emit_ta_integer_out_of_range(
            self.f,
            l.ti0,
            1,
            i64::from(pinewasm_csil::MAX_WINDOW_LENGTH),
        );
        self.f.instruction(&I::If(BlockType::Empty));
        self.reached_ta_length_stop(pc as u32);
        self.f
            .instruction(&I::End)
            .instruction(&I::LocalGet(l.ti0))
            .instruction(&I::I64Const(1))
            .instruction(&I::I64Sub)
            .instruction(&I::LocalTee(l.ti0))
            .instruction(&I::LocalSet(l.ti3));
        self.emit_budget_charge_local(pc as u32);

        // The current cell must exist and be present. Older missing cells
        // are skipped, but they still count toward the window's time span.
        self.f.instruction(&l.cur_get(slot));
        self.extremum_cell_as_float(source_ty);
        self.f
            .instruction(&I::LocalTee(l.tf0))
            .instruction(&I::LocalGet(l.tf0))
            .instruction(&I::F64Eq)
            .instruction(&I::LocalGet(l.ti0))
            .instruction(&I::LocalGet(l.bar))
            .instruction(&I::I64ExtendI32U)
            .instruction(&I::I64LeS)
            .instruction(&I::I32And)
            .instruction(&I::If(BlockType::Result(ValType::F64)));

        // A present current value guarantees a present result. Iterate
        // through the preceding cells within the same bounded slot ring.
        self.f
            .instruction(&I::Block(BlockType::Empty))
            .instruction(&I::Loop(BlockType::Empty))
            .instruction(&I::LocalGet(l.ti0))
            .instruction(&I::I64Eqz)
            .instruction(&I::BrIf(1));
        self.push_slot_addr(slot, SlotIndex::DynamicTi0);
        self.emit_typed_load(source_ty);
        self.extremum_cell_as_float(source_ty);
        self.f
            .instruction(&I::LocalTee(l.tf1))
            .instruction(&I::LocalGet(l.tf1))
            .instruction(&I::F64Eq)
            .instruction(&I::If(BlockType::Empty))
            .instruction(&I::LocalGet(l.tf0))
            .instruction(&I::LocalGet(l.tf1))
            .instruction(if highest { &I::F64Max } else { &I::F64Min })
            .instruction(&I::LocalSet(l.tf0))
            .instruction(&I::End)
            .instruction(&I::LocalGet(l.ti0))
            .instruction(&I::I64Const(1))
            .instruction(&I::I64Sub)
            .instruction(&I::LocalSet(l.ti0))
            .instruction(&I::Br(0))
            .instruction(&I::End)
            .instruction(&I::End)
            // Addition with positive zero canonically clears a negative zero.
            .instruction(&I::LocalGet(l.tf0))
            .instruction(&I::F64Const(0.0.into()))
            .instruction(&I::F64Add)
            .instruction(&I::Else);
        self.na_const(VTy::F64);
        self.f.instruction(&I::End);
        self.pushed(VTy::F64);
    }

    /// Preserve the integer lane's missing sentinel when reading a numeric
    /// slot. The front end normally materializes the source as a float.
    fn extremum_cell_as_float(&mut self, ty: VTy) {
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
