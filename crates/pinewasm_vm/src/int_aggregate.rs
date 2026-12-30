//! Integer collection reductions whose results never pass through a float.

use crate::{
    value_as_f64, CollectionFunc, ElemType, HeapObj, RuntimeError, RuntimeErrorKind, Value, Vm,
};
use pinewasm_hir::IntAggregate as I;

impl Vm {
    pub(super) fn int_aggregate(
        &self,
        kind: I,
        args: &[Value],
        pc: usize,
    ) -> Result<Value, RuntimeError> {
        let func = CollectionFunc::IntAggregate(kind);
        let (min, max) = func.argc_bounds();
        if !(usize::from(min)..=usize::from(max)).contains(&args.len()) {
            return Err(self.fail(
                RuntimeErrorKind::InvalidProgram,
                format!("`{}` has an invalid argument count", func.name()),
                pc,
            ));
        }
        let h = self.receiver_handle(func, &args[0], pc)?;
        let invalid = || {
            self.fail(
                RuntimeErrorKind::TypeMismatch,
                format!(
                    "`{}` requires an integer collection of the expected kind",
                    func.name()
                ),
                pc,
            )
        };
        let items = match kind {
            I::ArrayMode
            | I::ArrayPercentileNearestRank
            | I::ArrayRange
            | I::ArrayMin
            | I::ArrayMax
            | I::ArraySum => match self.heap.get(h) {
                Some(HeapObj::Array {
                    elem_ty: ElemType::Int,
                    items,
                }) => items.as_slice(),
                _ => return Err(invalid()),
            },
            I::MatrixMin | I::MatrixMax | I::MatrixMode | I::MatrixDet | I::MatrixTrace => {
                match self.heap.get(h) {
                    Some(HeapObj::Matrix {
                        elem_ty: ElemType::Int,
                        items,
                        ..
                    }) => items.as_slice(),
                    _ => return Err(invalid()),
                }
            }
        };
        // The receiver tag alone does not validate a malformed heap. Keep
        // integer values out of the floating lane, even during comparisons.
        let numbers = items.iter().filter(|v| !v.is_na()).map(|value| {
            if let Value::Int(i) = value {
                Ok(*i)
            } else {
                Err(invalid())
            }
        });
        let result = match kind {
            I::ArrayRange => {
                let mut numbers = numbers;
                let Some(first) = numbers.next().transpose()? else {
                    return Ok(Value::Na);
                };
                let (mut lo, mut hi) = (first, first);
                for value in numbers {
                    let v = value?;
                    lo = lo.min(v);
                    hi = hi.max(v);
                }
                hi.checked_sub(lo)
            }
            I::ArraySum => {
                // At most usize::MAX signed 64-bit cells fit in an i128
                // accumulator on both native and Wasm targets.
                let mut sum = 0_i128;
                let mut any = false;
                for value in numbers {
                    sum += i128::from(value?);
                    any = true;
                }
                if any {
                    i64::try_from(sum).ok()
                } else {
                    None
                }
            }
            I::MatrixDet => {
                let Some(HeapObj::Matrix { rows, cols, .. }) = self.heap.get(h) else {
                    return Err(invalid());
                };
                if rows != cols {
                    return Err(self.dim_err(func, "determinant requires a square matrix", pc));
                }
                if rows.checked_mul(*cols) != Some(items.len()) {
                    return Err(invalid());
                }
                let cells = numbers
                    .map(|v| v.map(i128::from))
                    .collect::<Result<Vec<_>, _>>()?;
                if cells.len() != items.len() {
                    return Ok(Value::Na);
                }
                integer_determinant(cells, *rows)
            }
            I::MatrixTrace => {
                let Some(HeapObj::Matrix { rows, cols, .. }) = self.heap.get(h) else {
                    return Err(invalid());
                };
                if rows.checked_mul(*cols) != Some(items.len()) {
                    return Err(invalid());
                }
                // As for the sum, allow cancellation before checking the result.
                let mut sum = 0_i128;
                let mut any = false;
                for row in 0..(*rows).min(*cols) {
                    match &items[row * cols + row] {
                        Value::Int(n) => {
                            sum += i128::from(*n);
                            any = true;
                        }
                        v if v.is_na() => {}
                        _ => return Err(invalid()),
                    }
                }
                if any {
                    i64::try_from(sum).ok()
                } else {
                    None
                }
            }
            I::MatrixMin | I::MatrixMax | I::ArrayMin | I::ArrayMax => {
                let minimum = matches!(kind, I::MatrixMin | I::ArrayMin);
                if matches!(kind, I::ArrayMin | I::ArrayMax) {
                    let nth = match args[1] {
                        Value::Int(n) => n,
                        ref v if v.is_na() => 0,
                        _ => {
                            return Err(self.fail(
                                RuntimeErrorKind::TypeMismatch,
                                "nth requires an integer".to_owned(),
                                pc,
                            ))
                        }
                    };
                    let Ok(nth) = usize::try_from(nth) else {
                        return Ok(Value::Na);
                    };
                    if nth != 0 {
                        let mut xs = numbers.collect::<Result<Vec<_>, _>>()?;
                        if nth >= xs.len() {
                            return Ok(Value::Na);
                        }
                        let index = if minimum { nth } else { xs.len() - 1 - nth };
                        return Ok(Value::Int(*xs.select_nth_unstable(index).1));
                    }
                }
                let mut best: Option<i64> = None;
                for value in numbers {
                    let v = value?;
                    best = Some(match best {
                        Some(prev) if minimum => prev.min(v),
                        Some(prev) => prev.max(v),
                        None => v,
                    });
                }
                best
            }
            I::ArrayMode | I::MatrixMode => {
                let mut xs = numbers.collect::<Result<Vec<_>, _>>()?;
                xs.sort_unstable();
                // Sorted runs and strict improvement choose the smallest tie.
                let mut best = None;
                let mut count = 0;
                for run in xs.chunk_by(|x, y| x == y) {
                    if run.len() > count {
                        count = run.len();
                        best = Some(run[0]);
                    }
                }
                best
            }
            I::ArrayPercentileNearestRank => {
                let mut xs = numbers.collect::<Result<Vec<_>, _>>()?;
                let pct = match &args[1] {
                    v if v.is_na() => return Ok(Value::Na),
                    Value::Int(_) | Value::Float(_) => {
                        value_as_f64(&args[1]).ok_or_else(invalid)?
                    }
                    _ => {
                        return Err(self.fail(
                            RuntimeErrorKind::TypeMismatch,
                            "a percentile requires a numeric percentage".to_string(),
                            pc,
                        ))
                    }
                };
                nearest(&mut xs, pct)
            }
        };
        Ok(result.map_or(Value::Na, Value::Int))
    }
}

/// The element at the 1-based rank `ceil(percentage * n / 100)`, at least 1.
/// The rank is computed without rounding: `28.0 / 100.0 * 25.0` is a little
/// above 7 in floating point and would select the eighth element.
fn nearest(xs: &mut [i64], percentage: f64) -> Option<i64> {
    if !percentage.is_finite() {
        return None;
    }
    let bits = percentage.clamp(0., 100.).to_bits();
    let exponent = u32::try_from((bits >> 52) & 0x7ff).ok()?;
    // percentage = mantissa / 2^shift, including subnormal percentages.
    let shift = 1075 - exponent.max(1);
    let mantissa = (bits & ((1_u64 << 52) - 1)) | (u64::from(exponent != 0) << 52);
    let rank = if shift > 120 {
        // Below 2^-67 percent: the first element for any array length.
        1
    } else {
        u128::from(mantissa)
            .checked_mul(u128::try_from(xs.len()).ok()?)?
            .div_ceil(100 << shift)
    };
    let index = usize::try_from(rank).ok()?.saturating_sub(1);
    (index < xs.len()).then(|| *xs.select_nth_unstable(index).1)
}

/// Fraction-free elimination. Each pivot divides the following minor
/// exactly, including after a row exchange. Reject an unrepresentable
/// intermediate instead of converting a nearly singular matrix to f64.
fn integer_determinant(mut a: Vec<i128>, n: usize) -> Option<i64> {
    if n == 0 {
        return Some(1);
    }
    let mut sign = 1_i128;
    let mut divisor = 1_i128;
    for col in 0..n - 1 {
        let Some(pivot) = (col..n)
            .filter(|&row| a[row * n + col] != 0)
            .min_by_key(|&row| a[row * n + col].unsigned_abs())
        else {
            return Some(0);
        };
        if pivot != col {
            for k in col..n {
                a.swap(col * n + k, pivot * n + k);
            }
            sign = -sign;
        }
        let diagonal = a[col * n + col];
        for row in col + 1..n {
            let left = a[row * n + col];
            for k in col + 1..n {
                let value = diagonal
                    .checked_mul(a[row * n + k])?
                    .checked_sub(left.checked_mul(a[col * n + k])?)?;
                a[row * n + k] = value.checked_div(divisor)?;
            }
        }
        divisor = diagonal;
    }
    i64::try_from(sign.checked_mul(*a.last()?)?).ok()
}
