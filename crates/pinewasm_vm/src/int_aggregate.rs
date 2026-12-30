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
            | I::ArrayPercentileLinearInterpolation
            | I::ArrayPercentRank
            | I::ArrayMedian
            | I::ArrayRange
            | I::ArrayMin
            | I::ArrayMax
            | I::ArrayAvg
            | I::ArrayStdev
            | I::ArrayVariance
            | I::ArraySum => match self.heap.get(h) {
                Some(HeapObj::Array {
                    elem_ty: ElemType::Int,
                    items,
                }) => items.as_slice(),
                _ => return Err(invalid()),
            },
            I::MatrixMin
            | I::MatrixMax
            | I::MatrixMode
            | I::MatrixMedian
            | I::MatrixAvg
            | I::MatrixDet
            | I::MatrixTrace => match self.heap.get(h) {
                Some(HeapObj::Matrix {
                    elem_ty: ElemType::Int,
                    items,
                    ..
                }) => items.as_slice(),
                _ => return Err(invalid()),
            },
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
            I::ArrayMedian | I::MatrixMedian => {
                // Select in a copy so a median never permutes the collection.
                let mut xs = numbers.collect::<Result<Vec<_>, _>>()?;
                if xs.is_empty() {
                    return Ok(Value::Na);
                }
                let mid = xs.len() / 2;
                let even = xs.len() % 2 == 0;
                let (lower, upper, _) = xs.select_nth_unstable(mid);
                if even {
                    // The left partition is unordered. Divide the wide sum toward
                    // zero like ta.median(int), including for opposite signs.
                    let left = *lower.iter().max().ok_or_else(invalid)?;
                    i64::try_from((i128::from(left) + i128::from(*upper)) / 2).ok()
                } else {
                    Some(*upper)
                }
            }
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
            I::ArrayVariance | I::ArrayStdev => {
                let biased = !matches!(args[1], Value::Bool(false));
                integer_spread(numbers, biased, kind == I::ArrayStdev)?
            }
            I::MatrixAvg | I::ArraySum | I::ArrayAvg => {
                // At most usize::MAX signed 64-bit cells fit in an i128
                // accumulator on both native and Wasm targets.
                let mut sum = 0_i128;
                let mut count = 0_i128;
                for value in numbers {
                    sum += i128::from(value?);
                    count += 1;
                }
                if count == 0 {
                    None
                } else if kind == I::ArraySum {
                    i64::try_from(sum).ok()
                } else {
                    i64::try_from(sum / count).ok()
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
                // As for the mean, allow cancellation before checking the result.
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
            I::ArrayPercentRank => {
                if items.is_empty() {
                    return Ok(Value::Na);
                }
                let idx = self.index_arg(func, &args[1], pc)?;
                let i = self.check_access_index(func, idx, items.len(), pc)?;
                let reference = match &items[i] {
                    Value::Int(n) => *n,
                    v if v.is_na() => return Ok(Value::Na),
                    _ => return Err(invalid()),
                };
                let (mut total, mut le) = (0_u128, 0_u128);
                for value in numbers {
                    total += 1;
                    le += u128::from(value? <= reference);
                }
                // As in the float overload, exclude the reference itself
                // (present in both counts) but keep other ties.
                (100 * (le - 1))
                    .checked_div(total - 1)
                    .and_then(|p| i64::try_from(p).ok())
            }
            I::ArrayPercentileNearestRank | I::ArrayPercentileLinearInterpolation => {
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
                if kind == I::ArrayPercentileLinearInterpolation {
                    interpolate(&mut xs, pct)
                } else {
                    nearest(&mut xs, pct)
                }
            }
        };
        Ok(result.map_or(Value::Na, Value::Int))
    }
}

/// Compute floor(variance) without rounding the observations or their mean.
/// For standard deviation, floor(sqrt(floor(v))) is also floor(sqrt(v)).
fn integer_spread(
    values: impl Iterator<Item = Result<i64, RuntimeError>> + Clone,
    biased: bool,
    stdev: bool,
) -> Result<Option<i64>, RuntimeError> {
    let mut sum = 0_i128;
    let mut n = 0_u64;
    for value in values.clone() {
        sum += i128::from(value?);
        n += 1;
    }
    if n == 0 || (!biased && n == 1) {
        return Ok(None);
    }

    // For integral center m, r = sum - n*m. The centered sum of squares
    // is sum((x - m)^2) - r^2/n. Divide each square by the final divisor
    // before accumulating, since their sum need not fit in 128 bits.
    let center = sum / i128::from(n);
    let r = (sum % i128::from(n)).unsigned_abs();
    let divisor = u128::from(n - u64::from(!biased));
    let mut whole = 0_u128;
    let mut remainder = 0_u128;
    for value in values {
        let distance = (i128::from(value?) - center).unsigned_abs();
        let square = distance * distance;
        whole += square / divisor;
        remainder += square % divisor;
    }

    // Each remainder is less than n. Even for the sample divisor the
    // quotient is bounded by twice the population variance plus two,
    // below 2^128 for a signed 64-bit range. The correction is less than
    // n before rounding, so it can borrow at most one whole unit.
    let correction = (r * r).div_ceil(u128::from(n));
    let variance = if remainder < correction {
        whole - 1
    } else {
        whole + (remainder - correction) / divisor
    };
    let result = if stdev { variance.isqrt() } else { variance };
    Ok(i64::try_from(result).ok())
}

/// Exact position = index + (tail + hundredths/100) / 2^shift.
struct PercentilePosition {
    index: usize,
    tail: u128,
    hundredths: u128,
    shift: u32,
}

fn position(intervals: usize, percentage: f64) -> Option<PercentilePosition> {
    if !percentage.is_finite() {
        return None;
    }
    let bits = percentage.clamp(0., 100.).to_bits();
    let exponent = u32::try_from((bits >> 52) & 0x7ff).ok()?;
    // p = mantissa / 2^shift, including subnormal percentages.
    let shift = 1075 - exponent.max(1);
    let mantissa = (bits & ((1_u64 << 52) - 1)) | (u64::from(exponent != 0) << 52);
    let position = u128::from(mantissa) * u128::try_from(intervals).ok()?;
    let scaled = position / 100;
    let rank = scaled.checked_shr(shift).unwrap_or(0);
    let index = usize::try_from(rank).ok()?;
    Some(PercentilePosition {
        index,
        tail: scaled - rank.checked_shl(shift).unwrap_or(0),
        hundredths: position % 100,
        shift,
    })
}

fn nearest(xs: &mut [i64], percentage: f64) -> Option<i64> {
    let p = position(xs.len(), percentage)?;
    // ceil(position) is a 1-based ordinal, clamped to at least 1.
    let exact = p.tail == 0 && p.hundredths == 0;
    let index = p.index.saturating_sub(usize::from(exact));
    (index < xs.len()).then(|| *xs.select_nth_unstable(index).1)
}

/// Interpolate at p*(n-1)/100 and truncate the final value toward zero.
/// Even computing just the position in f64 can put an integral rank a
/// little below its true index. Converting a neighbor can erase low bits.
pub(super) fn interpolate(xs: &mut [i64], percentage: f64) -> Option<i64> {
    let PercentilePosition {
        index,
        tail,
        hundredths,
        shift,
    } = position(xs.len().checked_sub(1)?, percentage)?;
    if index >= xs.len() {
        return None;
    }
    let (_, &mut lo, upper) = xs.select_nth_unstable(index);
    if upper.is_empty() {
        return Some(lo);
    }
    let hi = *upper.iter().min()?;
    let span = u128::from(hi.abs_diff(lo));

    // Delay the last division by 100. At most 100,000 cells give a
    // scaled position below 2^63, so even a full-width span fits.
    let hundredths = span * hundredths;
    let product = span.checked_mul(tail)?.checked_add(hundredths / 100)?;
    let units = product.checked_shr(shift).unwrap_or(0);
    let fractional = units.checked_shl(shift).unwrap_or(0) != product || hundredths % 100 != 0;
    let floor = i128::from(lo) + i128::try_from(units).ok()?;
    i64::try_from(floor + i128::from(floor < 0 && fractional)).ok()
}

/// Signed integer population z-scores. Avoid rounding the mean or using
/// the integer stdev overload, whose result may truncate to zero or overflow.
pub(super) fn standardize(items: &[Value]) -> Option<Vec<Value>> {
    if items.len() > pinewasm_mir::MAX_COLLECTION_SIZE {
        return None;
    }
    let (mut sum, mut count) = (0_i128, 0_u32);
    for item in items {
        match item {
            Value::Int(x) => {
                sum += i128::from(*x);
                count += 1;
            }
            v if v.is_na() => {}
            _ => return None,
        }
    }
    if count == 0 {
        return Some(Vec::new());
    }
    let n = u128::from(count);
    let denominator = n * n * n;
    // Write |x - mean| = a + b/n. Its square is a² + (2an + b)b/n².
    // a < 2^64 and n <= 100,000. Dividing the whole squares before
    // summing and collecting the remainders keeps both parts in u128.
    let square = |x: i64| {
        let delta = i128::from(x) * i128::from(count) - sum;
        let d = delta.unsigned_abs();
        let (a, b) = (d / n, d % n);
        (a * a, (2 * a * n + b) * b, delta < 0)
    };
    let (mut whole, mut fraction) = (0, 0);
    for item in items {
        if let Value::Int(x) = item {
            let (units, tail, _) = square(*x);
            whole += units / n;
            fraction += (units % n) * n * n + tail;
        }
    }
    let variance = (whole + fraction / denominator, fraction % denominator);
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Value::Int(x) = item else {
            out.push(Value::Na);
            continue;
        };
        if variance == (0, 0) {
            out.push(Value::Na);
            continue;
        }
        let (units, tail, negative) = square(*x);
        let squared = (units + tail * n / denominator, tail * n % denominator);
        // Compare k² * variance to the squared deviation. Overflow of
        // the whole part necessarily exceeds it. Since sum(z²) = n,
        // finding the integer magnitude takes at most nine comparisons.
        let (mut low, mut high) = (0, count.isqrt());
        while low < high {
            let mid = low + (high - low).div_ceil(2);
            let factor = u128::from(mid) * u128::from(mid);
            let extra = variance.1 * factor;
            if variance
                .0
                .checked_mul(factor)
                .and_then(|w| w.checked_add(extra / denominator))
                .is_some_and(|w| (w, extra % denominator) <= squared)
            {
                low = mid;
            } else {
                high = mid - 1;
            }
        }
        let score = i64::from(low);
        out.push(Value::Int(if negative { -score } else { score }));
    }
    Some(out)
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
