//! Exact integer variance and standard deviation for the native heap.

use super::{agg_op, m32, m64, ARR_BUF, ARR_LEN};
use wasm_encoder::{BlockType, Function, Instruction as I, ValType};

/// `(handle, biased, stdev) -> i64`. The result is nonnegative, so the
/// sentinel is unambiguous. The heap's producer guards exclude a present
/// minimum from the elements, as for `exact_agg_fn`.
pub fn exact_var_fn(exact_agg: u32) -> Function {
    let (h, biased, stdev) = (0, 1, 2);
    let (buf, end) = (3, 4);
    let (mean, n, r, x, lo, hi, cross, tmp) = (5, 6, 7, 8, 9, 10, 11, 12);
    let digits = [13, 14, 15, 16, 17];
    let (carry, divisor, q_lo, q_hi, root, bit) = (18, 19, 20, 21, 22, 23);
    let mut f = Function::new([(2, ValType::I32), (19, ValType::I64)]);
    let mask = i64::from(u32::MAX);
    let missing = |f: &mut Function| {
        f.instruction(&I::If(BlockType::Empty))
            .instruction(&I::I64Const(i64::MIN))
            .instruction(&I::Return)
            .instruction(&I::End);
    };
    // Unsigned x² = hi:lo. Split x into halves a and b. The middle
    // coefficient (a² >> 32) + 2 * low32(ab) needs at most 34 bits.
    let square = |f: &mut Function| {
        f.instruction(&I::LocalGet(x))
            .instruction(&I::I64Const(mask))
            .instruction(&I::I64And)
            .instruction(&I::LocalTee(lo))
            .instruction(&I::LocalGet(x))
            .instruction(&I::I64Const(32))
            .instruction(&I::I64ShrU)
            .instruction(&I::LocalTee(hi))
            .instruction(&I::I64Mul)
            .instruction(&I::LocalSet(cross))
            .instruction(&I::LocalGet(lo))
            .instruction(&I::LocalGet(lo))
            .instruction(&I::I64Mul)
            .instruction(&I::LocalTee(lo))
            .instruction(&I::I64Const(32))
            .instruction(&I::I64ShrU)
            .instruction(&I::LocalGet(cross))
            .instruction(&I::I64Const(mask))
            .instruction(&I::I64And)
            .instruction(&I::I64Const(1))
            .instruction(&I::I64Shl)
            .instruction(&I::I64Add)
            .instruction(&I::LocalSet(tmp));
        f.instruction(&I::LocalGet(hi))
            .instruction(&I::LocalGet(hi))
            .instruction(&I::I64Mul)
            .instruction(&I::LocalGet(cross))
            .instruction(&I::I64Const(32))
            .instruction(&I::I64ShrU)
            .instruction(&I::I64Const(1))
            .instruction(&I::I64Shl)
            .instruction(&I::I64Add)
            .instruction(&I::LocalGet(tmp))
            .instruction(&I::I64Const(32))
            .instruction(&I::I64ShrU)
            .instruction(&I::I64Add)
            .instruction(&I::LocalSet(hi))
            .instruction(&I::LocalGet(lo))
            .instruction(&I::I64Const(mask))
            .instruction(&I::I64And)
            .instruction(&I::LocalGet(tmp))
            .instruction(&I::I64Const(32))
            .instruction(&I::I64Shl)
            .instruction(&I::I64Or)
            .instruction(&I::LocalSet(lo));
    };

    // m is the exact mean truncated toward zero. A missing mean implies
    // that the array is empty or every element is missing.
    f.instruction(&I::LocalGet(h))
        .instruction(&I::I32Const(agg_op::AVG))
        .instruction(&I::Call(exact_agg))
        .instruction(&I::Drop)
        .instruction(&I::LocalTee(mean))
        .instruction(&I::I64Const(i64::MIN))
        .instruction(&I::I64Eq);
    missing(&mut f);
    f.instruction(&I::LocalGet(h))
        .instruction(&I::I32Load(m32(ARR_BUF)))
        .instruction(&I::LocalTee(buf))
        .instruction(&I::LocalGet(h))
        .instruction(&I::I32Load(m32(ARR_LEN)))
        .instruction(&I::I32Const(3))
        .instruction(&I::I32Shl)
        .instruction(&I::I32Add)
        .instruction(&I::LocalSet(end));
    f.instruction(&I::Block(BlockType::Empty))
        .instruction(&I::Loop(BlockType::Empty))
        .instruction(&I::LocalGet(buf))
        .instruction(&I::LocalGet(end))
        .instruction(&I::I32Eq)
        .instruction(&I::BrIf(1))
        .instruction(&I::LocalGet(buf))
        .instruction(&I::I64Load(m64(0)))
        .instruction(&I::LocalTee(x))
        .instruction(&I::I64Const(i64::MIN))
        .instruction(&I::I64Ne)
        .instruction(&I::If(BlockType::Empty))
        .instruction(&I::LocalGet(n))
        .instruction(&I::I64Const(1))
        .instruction(&I::I64Add)
        .instruction(&I::LocalSet(n));
    // r = sum(x - m) may wrap en route, but |r| < n at the end. Compare
    // before subtracting to obtain even an unsigned 64-bit distance.
    f.instruction(&I::LocalGet(x))
        .instruction(&I::LocalGet(mean))
        .instruction(&I::I64Sub)
        .instruction(&I::LocalTee(tmp))
        .instruction(&I::LocalGet(r))
        .instruction(&I::I64Add)
        .instruction(&I::LocalSet(r))
        .instruction(&I::I64Const(0))
        .instruction(&I::LocalGet(tmp))
        .instruction(&I::I64Sub)
        .instruction(&I::LocalGet(tmp))
        .instruction(&I::LocalGet(x))
        .instruction(&I::LocalGet(mean))
        .instruction(&I::I64LtS)
        .instruction(&I::Select)
        .instruction(&I::LocalSet(x));
    square(&mut f);
    // Sum at most u32::MAX squares in five little-endian base-2^32 digits.
    for (i, half) in [lo, lo, hi, hi].into_iter().enumerate() {
        f.instruction(&I::LocalGet(digits[i]))
            .instruction(&I::LocalGet(half));
        if i % 2 == 0 {
            f.instruction(&I::I64Const(mask)).instruction(&I::I64And);
        } else {
            f.instruction(&I::I64Const(32)).instruction(&I::I64ShrU);
        }
        f.instruction(&I::I64Add);
        if i != 0 {
            f.instruction(&I::LocalGet(carry)).instruction(&I::I64Add);
        }
        f.instruction(&I::LocalTee(tmp))
            .instruction(&I::I64Const(mask))
            .instruction(&I::I64And)
            .instruction(&I::LocalSet(digits[i]))
            .instruction(&I::LocalGet(tmp))
            .instruction(&I::I64Const(32))
            .instruction(&I::I64ShrU)
            .instruction(&I::LocalSet(carry));
    }
    f.instruction(&I::LocalGet(digits[4]))
        .instruction(&I::LocalGet(carry))
        .instruction(&I::I64Add)
        .instruction(&I::LocalSet(digits[4]))
        .instruction(&I::End)
        .instruction(&I::LocalGet(buf))
        .instruction(&I::I32Const(8))
        .instruction(&I::I32Add)
        .instruction(&I::LocalSet(buf))
        .instruction(&I::Br(0))
        .instruction(&I::End)
        .instruction(&I::End);

    // Only false selects a sample. Reject a singleton sample before division.
    f.instruction(&I::LocalGet(n))
        .instruction(&I::LocalGet(biased))
        .instruction(&I::I32Eqz)
        .instruction(&I::I64ExtendI32U)
        .instruction(&I::I64Sub)
        .instruction(&I::LocalTee(divisor))
        .instruction(&I::I64Eqz);
    missing(&mut f);
    // The true squared deviation sum is S - r²/n. We only need its
    // floor, S - ceil(r²/n). The correction fits one digit since |r| < n.
    f.instruction(&I::LocalGet(r))
        .instruction(&I::LocalGet(r))
        .instruction(&I::I64Mul)
        .instruction(&I::LocalGet(n))
        .instruction(&I::I64Add)
        .instruction(&I::I64Const(1))
        .instruction(&I::I64Sub)
        .instruction(&I::LocalGet(n))
        .instruction(&I::I64DivU)
        .instruction(&I::LocalSet(carry));
    for digit in digits {
        f.instruction(&I::LocalGet(digit))
            .instruction(&I::LocalGet(carry))
            .instruction(&I::I64Sub)
            .instruction(&I::LocalTee(tmp))
            .instruction(&I::I64Const(mask))
            .instruction(&I::I64And)
            .instruction(&I::LocalSet(digit))
            .instruction(&I::LocalGet(tmp))
            .instruction(&I::I64Const(63))
            .instruction(&I::I64ShrU)
            .instruction(&I::LocalSet(carry));
    }

    // Long division. The top digit is already a remainder: for n >= 2,
    // variance is the sum of pairwise squared distances over n * divisor,
    // hence less than 2^128 even for a sample.
    f.instruction(&I::LocalGet(digits[4]))
        .instruction(&I::LocalSet(carry));
    for &digit in digits[..4].iter().rev() {
        f.instruction(&I::LocalGet(carry))
            .instruction(&I::I64Const(32))
            .instruction(&I::I64Shl)
            .instruction(&I::LocalGet(digit))
            .instruction(&I::I64Or)
            .instruction(&I::LocalTee(tmp))
            .instruction(&I::LocalGet(divisor))
            .instruction(&I::I64DivU)
            .instruction(&I::LocalSet(digit))
            .instruction(&I::LocalGet(tmp))
            .instruction(&I::LocalGet(divisor))
            .instruction(&I::I64RemU)
            .instruction(&I::LocalSet(carry));
    }
    for (out, pair) in [q_lo, q_hi].into_iter().zip(digits.chunks_exact(2)) {
        f.instruction(&I::LocalGet(pair[1]))
            .instruction(&I::I64Const(32))
            .instruction(&I::I64Shl)
            .instruction(&I::LocalGet(pair[0]))
            .instruction(&I::I64Or)
            .instruction(&I::LocalSet(out));
    }
    f.instruction(&I::LocalGet(stdev))
        .instruction(&I::If(BlockType::Result(ValType::I64)));
    // Build the unsigned integer square root, retaining each bit exactly
    // when the candidate square is no greater than the full quotient.
    f.instruction(&I::I64Const(i64::MIN))
        .instruction(&I::LocalSet(bit))
        .instruction(&I::Loop(BlockType::Empty))
        .instruction(&I::LocalGet(root))
        .instruction(&I::LocalGet(bit))
        .instruction(&I::I64Or)
        .instruction(&I::LocalSet(x));
    square(&mut f);
    f.instruction(&I::LocalGet(x))
        .instruction(&I::LocalGet(root))
        .instruction(&I::LocalGet(hi))
        .instruction(&I::LocalGet(q_hi))
        .instruction(&I::I64LtU)
        .instruction(&I::LocalGet(hi))
        .instruction(&I::LocalGet(q_hi))
        .instruction(&I::I64Eq)
        .instruction(&I::LocalGet(lo))
        .instruction(&I::LocalGet(q_lo))
        .instruction(&I::I64LeU)
        .instruction(&I::I32And)
        .instruction(&I::I32Or)
        .instruction(&I::Select)
        .instruction(&I::LocalSet(root))
        .instruction(&I::LocalGet(bit))
        .instruction(&I::I64Const(1))
        .instruction(&I::I64ShrU)
        .instruction(&I::LocalTee(bit))
        .instruction(&I::I64Eqz)
        .instruction(&I::I32Eqz)
        .instruction(&I::BrIf(0))
        .instruction(&I::End)
        .instruction(&I::LocalGet(root))
        .instruction(&I::Else)
        .instruction(&I::LocalGet(q_hi))
        .instruction(&I::I64Const(0))
        .instruction(&I::I64Ne);
    missing(&mut f);
    f.instruction(&I::LocalGet(q_lo))
        .instruction(&I::End)
        .instruction(&I::LocalTee(tmp))
        .instruction(&I::I64Const(0))
        .instruction(&I::I64LtS);
    missing(&mut f);
    f.instruction(&I::LocalGet(tmp)).instruction(&I::End);
    f
}
