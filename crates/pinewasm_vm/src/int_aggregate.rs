//! Integer collection reductions whose results never pass through a float.

use crate::{
    nearest_rank_index, value_as_f64, CollectionFunc, ElemType, HeapObj, RuntimeError,
    RuntimeErrorKind, Value, Vm,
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
            I::MatrixMin | I::MatrixMax | I::MatrixMode | I::MatrixTrace => {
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
                nearest_rank_index(xs.len(), pct).map(|index| *xs.select_nth_unstable(index).1)
            }
        };
        Ok(result.map_or(Value::Na, Value::Int))
    }
}
