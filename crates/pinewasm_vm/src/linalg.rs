//! Matrix numeric kernels (row-major `Vec<f64>`; `NaN` cells are treated as the
//! arithmetic value they carry, i.e. propagate to `na` results). All are pure
//! and browser-agnostic — no external BLAS, no `unsafe`.

use pinewasm_hir::CollectionFunc;

mod schur;
use schur::{real_eigen, Eigenpairs};

/// The `n × n` identity as a row-major `Vec<f64>`.
pub(crate) fn identity_matrix(n: usize) -> Vec<f64> {
    let mut m = vec![0.0; n * n];
    for i in 0..n {
        m[i * n + i] = 1.0;
    }
    m
}

/// The product of an `ar × ac` matrix `a` and an `ac × bc` matrix `b`,
/// row-major.
pub(crate) fn matmul(a: &[f64], b: &[f64], ar: usize, ac: usize, bc: usize) -> Vec<f64> {
    let mut out = vec![0.0; ar * bc];
    for i in 0..ar {
        for k in 0..ac {
            let aik = a[i * ac + k];
            for j in 0..bc {
                out[i * bc + j] += aik * b[k * bc + j];
            }
        }
    }
    out
}

/// The determinant of an `n × n` matrix via LU decomposition with partial
/// pivoting. `None` when a cell is non-finite (`na` propagation). A singular
/// matrix yields `0.0` (a defined determinant, not an error).
pub(crate) fn lu_determinant(a: &[f64], n: usize) -> Option<f64> {
    if a.iter().any(|x| !x.is_finite()) {
        return None;
    }
    if n == 0 {
        return Some(1.0);
    }
    let mut m = a.to_vec();
    let mut det = 1.0;
    for col in 0..n {
        // Partial pivot: pick the largest-magnitude entry in this column.
        let mut pivot = col;
        let mut best = m[col * n + col].abs();
        for r in (col + 1)..n {
            let v = m[r * n + col].abs();
            if v > best {
                best = v;
                pivot = r;
            }
        }
        if m[pivot * n + col] == 0.0 {
            return Some(0.0); // singular
        }
        if pivot != col {
            for c in 0..n {
                m.swap(col * n + c, pivot * n + c);
            }
            det = -det;
        }
        let diag = m[col * n + col];
        det *= diag;
        for r in (col + 1)..n {
            let factor = m[r * n + col] / diag;
            if factor != 0.0 {
                for c in col..n {
                    m[r * n + c] -= factor * m[col * n + c];
                }
            }
        }
    }
    Some(det)
}

/// The inverse of an `n × n` matrix via Gauss-Jordan elimination with partial
/// pivoting. `None` when the matrix is singular or carries a non-finite cell.
pub(crate) fn lu_inverse(a: &[f64], n: usize) -> Option<Vec<f64>> {
    if a.iter().any(|x| !x.is_finite()) {
        return None;
    }
    if n == 0 {
        return Some(Vec::new());
    }
    let mut m = a.to_vec();
    let mut inv = identity_matrix(n);
    for col in 0..n {
        // Partial pivot.
        let mut pivot = col;
        let mut best = m[col * n + col].abs();
        for r in (col + 1)..n {
            let v = m[r * n + col].abs();
            if v > best {
                best = v;
                pivot = r;
            }
        }
        if m[pivot * n + col].abs() < 1e-12 {
            return None; // singular
        }
        if pivot != col {
            for c in 0..n {
                m.swap(col * n + c, pivot * n + c);
                inv.swap(col * n + c, pivot * n + c);
            }
        }
        let diag = m[col * n + col];
        for c in 0..n {
            m[col * n + c] /= diag;
            inv[col * n + c] /= diag;
        }
        for r in 0..n {
            if r == col {
                continue;
            }
            let factor = m[r * n + col];
            if factor != 0.0 {
                for c in 0..n {
                    m[r * n + c] -= factor * m[col * n + c];
                    inv[r * n + c] -= factor * inv[col * n + c];
                }
            }
        }
    }
    Some(inv)
}

/// The numerical rank of a `rows × cols` matrix (row-major `f64`) via Gaussian
/// elimination with partial pivoting: the count of non-zero pivot rows. A small
/// epsilon guards the float pivot comparison. `None` when any cell is
/// non-finite (`na` propagation). No panic: indices stay within the grid.
pub(crate) fn matrix_rank(a: &[f64], rows: usize, cols: usize) -> Option<usize> {
    if a.iter().any(|x| !x.is_finite()) {
        return None;
    }
    if rows == 0 || cols == 0 {
        return Some(0);
    }
    let mut m = a.to_vec();
    let mut rank = 0usize;
    let mut pivot_col = 0usize;
    // Reduce to row echelon form, one pivot column at a time.
    while rank < rows && pivot_col < cols {
        // Partial pivot: largest-magnitude entry at or below the current row.
        let mut pivot = rank;
        let mut best = m[rank * cols + pivot_col].abs();
        for r in (rank + 1)..rows {
            let v = m[r * cols + pivot_col].abs();
            if v > best {
                best = v;
                pivot = r;
            }
        }
        if best < 1e-12 {
            // No usable pivot in this column; advance to the next column.
            pivot_col += 1;
            continue;
        }
        if pivot != rank {
            for c in 0..cols {
                m.swap(rank * cols + c, pivot * cols + c);
            }
        }
        let diag = m[rank * cols + pivot_col];
        for r in (rank + 1)..rows {
            let factor = m[r * cols + pivot_col] / diag;
            if factor != 0.0 {
                for c in pivot_col..cols {
                    m[r * cols + c] -= factor * m[rank * cols + c];
                }
            }
        }
        rank += 1;
        pivot_col += 1;
    }
    Some(rank)
}

/// A power of two no larger than `|x|`. It preserves the significands while
/// scaling: rounding every cell by an arbitrary common divisor can change the
/// sign of a nearly vanishing two-by-two discriminant.
fn binary_scale(x: f64) -> f64 {
    f64::from_bits((x.abs().to_bits() & 0x7ff0_0000_0000_0000).max(f64::MIN_POSITIVE.to_bits()))
}

fn largest_magnitude(a: &[f64]) -> f64 {
    a.iter().fold(0.0_f64, |m, x| m.max(x.abs()))
}

/// The symmetric part of an `n × n` matrix, or `None` when two mirrored cells
/// differ by more than `tol`.
fn symmetric_part(a: &[f64], n: usize, tol: f64) -> Option<Vec<f64>> {
    let mut out = a.to_vec();
    for i in 0..n {
        for j in (i + 1)..n {
            let (upper, lower) = (a[i * n + j], a[j * n + i]);
            let gap = lower - upper;
            if gap.abs() > tol {
                return None;
            }
            let mean = upper + gap * 0.5;
            out[i * n + j] = mean;
            out[j * n + i] = mean;
        }
    }
    Some(out)
}

/// The transpose of an `ar × ac` row-major matrix `a` (result is `ac × ar`).
pub(crate) fn transpose(a: &[f64], ar: usize, ac: usize) -> Vec<f64> {
    let mut out = vec![0.0; ar * ac];
    for i in 0..ar {
        for j in 0..ac {
            out[j * ar + i] = a[i * ac + j];
        }
    }
    out
}

/// The eigendecomposition of a SYMMETRIC `n × n` matrix (row-major `f64`) via
/// the cyclic Jacobi rotation algorithm. Returns `(eigenvalues, eigenvectors)`
/// where the eigenvalues are sorted in DESCENDING order (an implementation
/// choice) and `eigenvectors` is the `n × n` matrix
/// whose COLUMN `k` is the unit eigenvector for eigenvalue `k`.
///
/// Iterations are capped so the routine is deterministic and cannot hang; the
/// caller has already rejected non-finite cells and made the input symmetric.
fn jacobi_eigen(a: &[f64], n: usize) -> Eigenpairs {
    // `d` accumulates the (rotated) matrix; `v` accumulates the rotations and
    // becomes the eigenvector matrix (columns are eigenvectors).
    // The thresholds below are absolute, so bring small matrices up to them.
    let unit = binary_scale(largest_magnitude(a)).min(1.0);
    let mut d: Vec<f64> = a.iter().map(|x| x / unit).collect();
    let mut v = identity_matrix(n);
    if n == 0 {
        return (Vec::new(), v);
    }
    // Cyclic sweeps zeroing each off-diagonal in turn. 100 sweeps is far beyond
    // convergence for any heap-bounded matrix; the threshold check exits early.
    const MAX_SWEEPS: usize = 100;
    for _ in 0..MAX_SWEEPS {
        // Sum of squared off-diagonal magnitudes — the convergence measure.
        let mut off = 0.0;
        for p in 0..n {
            for q in (p + 1)..n {
                off += d[p * n + q] * d[p * n + q];
            }
        }
        if off <= 1e-30 {
            break;
        }
        for p in 0..n {
            for q in (p + 1)..n {
                let apq = d[p * n + q];
                if apq.abs() <= 1e-300 {
                    continue;
                }
                let app = d[p * n + p];
                let aqq = d[q * n + q];
                // Jacobi rotation angle: theta = (aqq - app) / (2*apq).
                let theta = (aqq - app) / (2.0 * apq);
                // t = sign(theta) / (|theta| + sqrt(theta^2 + 1)); stable form.
                let t = theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt());
                let c = 1.0 / (t * t + 1.0).sqrt();
                let s = t * c;
                // Apply the rotation to rows/cols p and q of `d`.
                for k in 0..n {
                    let dkp = d[k * n + p];
                    let dkq = d[k * n + q];
                    d[k * n + p] = c * dkp - s * dkq;
                    d[k * n + q] = s * dkp + c * dkq;
                }
                for k in 0..n {
                    let dpk = d[p * n + k];
                    let dqk = d[q * n + k];
                    d[p * n + k] = c * dpk - s * dqk;
                    d[q * n + k] = s * dpk + c * dqk;
                }
                // Accumulate the rotation into the eigenvector matrix.
                for k in 0..n {
                    let vkp = v[k * n + p];
                    let vkq = v[k * n + q];
                    v[k * n + p] = c * vkp - s * vkq;
                    v[k * n + q] = s * vkp + c * vkq;
                }
            }
        }
    }
    // Eigenvalues are the diagonal of the rotated matrix.
    let mut idx: Vec<usize> = (0..n).collect();
    let eig: Vec<f64> = (0..n).map(|i| d[i * n + i] * unit).collect();
    // Descending order; ties keep the natural index.
    idx.sort_by(|&i, &j| {
        eig[j]
            .partial_cmp(&eig[i])
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let values: Vec<f64> = idx.iter().map(|&i| eig[i]).collect();
    // Reorder the eigenvector columns to match the sorted eigenvalues.
    let mut vectors = vec![0.0; n * n];
    for (new_col, &old_col) in idx.iter().enumerate() {
        for row in 0..n {
            vectors[row * n + new_col] = v[row * n + old_col];
        }
    }
    (values, vectors)
}

/// The real eigenvalues (descending) and, for `vectors`, the unit eigenvectors
/// of an `n × n` matrix with finite cells. `None` when the solver finds no real
/// decomposition.
///
/// The asymmetry that rounding leaves in an inverse or a product grows with
/// the condition of its inputs, so it can be far above `n * EPSILON`. A
/// tolerance of `MATRIX_EPS` times the largest cell covers it for large cells.
/// For cells below one, the absolute tolerance of `matrix.is_symmetric` is
/// wider. It counts too, up to a thousandth of the largest cell, so that a
/// matrix of unrelated tiny cells still goes to the nonsymmetric solver.
/// Rounding can hide the real roots of a matrix that passes only the absolute
/// test. It gets the symmetric solver instead of an error.
pub(crate) fn eigenpairs<E>(
    a: &[f64],
    n: usize,
    vectors: bool,
    charge: impl FnMut(u64) -> Result<(), E>,
) -> Result<Option<Eigenpairs>, E> {
    let largest = largest_magnitude(a);
    let tolerance = (MATRIX_EPS * largest).max(MATRIX_EPS.min(1e-3 * largest));
    if let Some(s) = symmetric_part(a, n, tolerance) {
        return Ok(Some(jacobi_eigen(&s, n)));
    }
    let pairs = real_eigen(a, n, vectors, charge)?;
    Ok(pairs.or_else(|| symmetric_part(a, n, MATRIX_EPS).map(|s| jacobi_eigen(&s, n))))
}

/// Whether `x` proves that the `n × n` matrix `a` is nonsingular. For a
/// singular `a` the product `a·x` is singular, so every norm of `a·x - I` is
/// at least one. The test adds a bound on its own rounding, so it never
/// accepts a singular matrix.
fn proves_nonsingular(a: &[f64], x: &[f64], n: usize) -> bool {
    let rounding = (n + 2) as f64 * f64::EPSILON;
    let mut error = vec![0.0; n * n];
    let mut size = vec![0.0; n];
    for (i, (row, out)) in a.chunks_exact(n).zip(error.chunks_exact_mut(n)).enumerate() {
        out[i] = -1.0;
        size.fill(1.0);
        for (&u, line) in row.iter().zip(x.chunks_exact(n)) {
            for ((e, s), &v) in out.iter_mut().zip(&mut size).zip(line) {
                *e += u * v;
                *s += (u * v).abs();
            }
        }
        for (e, s) in out.iter_mut().zip(&size) {
            *e = e.abs() + rounding * s;
        }
    }
    // Find weights `w` for which each weighted row sum is at most `w / 2`.
    // They define a norm of the error below one. With fixed weights, a row in
    // small units next to one in large units could fail the test.
    let mut weights = vec![1.0_f64; n];
    for _ in 0..=n {
        let mut settled = true;
        for (i, row) in error.chunks_exact(n).enumerate() {
            let sum: f64 = row.iter().zip(&weights).map(|(e, w)| e * w).sum();
            if !sum.is_finite() {
                return false;
            }
            if 2.0 * sum > weights[i] {
                weights[i] = 2.0 * sum;
                settled = false;
            }
        }
        if settled {
            return true;
        }
    }
    false
}

/// Compute the Moore-Penrose inverse. `charge` pays for `cells * min(rows,
/// cols)` units of work and runs before each part of that size.
///
/// A nonsingular square matrix gives the result of `matrix.inv`. For every
/// other matrix the question is whether a small singular value is real or
/// zero. A full-rank tall matrix satisfies `pinv(A·D) = D⁻¹·pinv(A)` for each
/// diagonal `D`, so the units of a column must not decide: the columns (the
/// rows of a wide matrix) get unit length first. If all singular values are
/// then above the cutoff, the matrix has full rank and the small values come
/// from the units alone. A column below the pivot limit of `matrix.rank` is
/// an exception. It counts as rounding residue, not as a small unit. When
/// either test finds a lower rank, that identity does not hold, and the
/// decomposition of the unscaled matrix gives the result.
pub(crate) fn pseudoinverse<E>(
    a: &[f64],
    rows: usize,
    cols: usize,
    mut charge: impl FnMut() -> Result<(), E>,
) -> Result<Option<Vec<f64>>, E> {
    if a.iter().any(|x| !x.is_finite()) {
        return Ok(None);
    }
    let scale = largest_magnitude(a);
    if scale == 0.0 {
        return Ok(Some(vec![0.0; a.len()]));
    }
    if rows == cols {
        charge()?;
        if let Some(inverse) = lu_inverse(a, rows) {
            charge()?;
            if proves_nonsingular(a, &inverse, rows) {
                return Ok(Some(inverse));
            }
        }
    }
    // Work on the taller orientation to keep the rotation matrix no larger
    // than the input. Each column occupies one contiguous row.
    let (m, n) = (rows.max(cols), rows.min(cols));
    let tall = if rows >= cols {
        transpose(a, rows, cols)
    } else {
        a.to_vec()
    };
    let orient = |out: Vec<f64>| {
        if rows >= cols {
            out
        } else {
            transpose(&out, n, m)
        }
    };
    charge()?;
    if matrix_rank(a, rows, cols) == Some(n) {
        let mut b = tall.clone();
        // Two divisors per column, because their product can overflow.
        let mut units = Vec::with_capacity(n);
        for column in b.chunks_exact_mut(m) {
            let unit = binary_scale(largest_magnitude(column));
            let length = column.iter().map(|x| (x / unit).powi(2)).sum::<f64>();
            let length = length.sqrt();
            for x in column {
                *x = *x / unit / length;
            }
            units.push((unit, length));
        }
        if let Some((mut out, rank)) = jacobi_pseudoinverse(b, m, n, &mut charge)? {
            if rank == n {
                for (row, (unit, length)) in out.chunks_exact_mut(m).zip(units) {
                    for x in row {
                        *x = *x / length / unit;
                    }
                }
                if out.iter().all(|x| x.is_finite()) {
                    return Ok(Some(orient(out)));
                }
            }
        }
    }
    let b = tall.iter().map(|x| x / scale).collect();
    let Some((mut out, _)) = jacobi_pseudoinverse(b, m, n, charge)? else {
        return Ok(None);
    };
    for x in &mut out {
        *x /= scale;
        if !x.is_finite() {
            return Ok(None);
        }
    }
    Ok(Some(orient(out)))
}

/// The pseudoinverse and the numerical rank of a matrix with `n` columns of
/// `m >= n` cells, from a one-sided Jacobi SVD. `b` holds one column after the
/// other. Its largest singular value must be at least one. Singular values at
/// or below `m * EPSILON` times the largest count as zero. `None` when the
/// rotations do not converge.
fn jacobi_pseudoinverse<E>(
    mut b: Vec<f64>,
    m: usize,
    n: usize,
    mut charge: impl FnMut() -> Result<(), E>,
) -> Result<Option<(Vec<f64>, usize)>, E> {
    let mut v = identity_matrix(n);
    // Ignore columns below the absolute floor while rotating, then use the
    // largest measured singular value for the final relative rank decision.
    let tolerance = m as f64 * f64::EPSILON;
    let floor = tolerance * tolerance;
    let mut converged = n == 1;
    if n > 1 {
        for _ in 0..64 {
            charge()?;
            let mut rotated = false;
            for p in 0..n {
                for q in p + 1..n {
                    let x = &b[p * m..(p + 1) * m];
                    let y = &b[q * m..(q + 1) * m];
                    let (mut xx, mut yy, mut xy) = (0.0, 0.0, 0.0);
                    for (&u, &w) in x.iter().zip(y) {
                        xx += u * u;
                        yy += w * w;
                        xy += u * w;
                    }
                    if xx <= floor || yy <= floor || xy.abs() <= tolerance * (xx * yy).sqrt() {
                        continue;
                    }
                    let theta = (yy - xx) / (2.0 * xy);
                    let t = theta.signum() / (theta.abs() + (1.0 + theta * theta).sqrt());
                    let c = 1.0 / (1.0 + t * t).sqrt();
                    let s = t * c;
                    for (buf, width) in [(&mut b, m), (&mut v, n)] {
                        for k in 0..width {
                            let i = p * width + k;
                            let j = q * width + k;
                            (buf[i], buf[j]) = (c * buf[i] - s * buf[j], s * buf[i] + c * buf[j]);
                        }
                    }
                    rotated = true;
                }
            }
            if !rotated {
                converged = true;
                break;
            }
        }
    }
    if !converged {
        return Ok(None);
    }

    // B = A V contains the left singular vectors multiplied by sigma.
    // Form V diag(1/sigma²) Bᵀ.
    charge()?;
    let norms: Vec<f64> = b
        .chunks_exact(m)
        .map(|x| x.iter().map(|u| u * u).sum())
        .collect();
    let cutoff = floor * norms.iter().copied().fold(0.0, f64::max);
    let mut out = vec![0.0; b.len()];
    let mut rank = 0;
    for (k, &sigma_sq) in norms.iter().enumerate() {
        if sigma_sq <= cutoff {
            continue;
        }
        rank += 1;
        let column = &b[k * m..(k + 1) * m];
        for (row, &right) in out.chunks_exact_mut(m).zip(&v[k * n..(k + 1) * n]) {
            let coeff = right / sigma_sq;
            for (element, &left) in row.iter_mut().zip(column) {
                *element += coeff * left;
            }
        }
    }
    Ok(Some((out, rank)))
}

/// The tolerance for the near-zero / equality comparisons in the matrix
/// predicates and `is_stochastic`.
pub(crate) const MATRIX_EPS: f64 = 1e-9;

/// Evaluate a `matrix.is_*` predicate over a row-major `f64` snapshot. Any
/// non-finite (`na`) cell makes a numeric predicate false (defined behavior).
pub(crate) fn matrix_predicate(func: CollectionFunc, a: &[f64], rows: usize, cols: usize) -> bool {
    use CollectionFunc as F;
    let at = |r: usize, c: usize| a[r * cols + c];
    let square = rows == cols;
    let finite = || a.iter().all(|x| x.is_finite());
    match func {
        F::MatrixIsZero => finite() && a.iter().all(|&x| x.abs() < MATRIX_EPS),
        F::MatrixIsBinary => {
            finite()
                && a.iter()
                    .all(|&x| (x).abs() < MATRIX_EPS || (x - 1.0).abs() < MATRIX_EPS)
        }
        F::MatrixIsIdentity => {
            square
                && finite()
                && (0..rows).all(|i| {
                    (0..cols).all(|j| {
                        let want = if i == j { 1.0 } else { 0.0 };
                        (at(i, j) - want).abs() < MATRIX_EPS
                    })
                })
        }
        F::MatrixIsDiagonal => {
            square
                && finite()
                && (0..rows).all(|i| (0..cols).all(|j| i == j || at(i, j).abs() < MATRIX_EPS))
        }
        F::MatrixIsAntidiagonal => {
            // Every entry off the main anti-diagonal (i + j == n - 1) is zero.
            square
                && finite()
                && (0..rows)
                    .all(|i| (0..cols).all(|j| i + j == rows - 1 || at(i, j).abs() < MATRIX_EPS))
        }
        F::MatrixIsSymmetric => {
            square
                && finite()
                && (0..rows).all(|i| (0..cols).all(|j| (at(i, j) - at(j, i)).abs() < MATRIX_EPS))
        }
        F::MatrixIsAntisymmetric => {
            square
                && finite()
                && (0..rows).all(|i| (0..cols).all(|j| (at(i, j) + at(j, i)).abs() < MATRIX_EPS))
        }
        F::MatrixIsTriangular => {
            // Upper- or lower-triangular: either shape satisfies the predicate.
            let upper = square
                && finite()
                && (0..rows).all(|i| (0..cols).all(|j| j >= i || at(i, j).abs() < MATRIX_EPS));
            let lower = square
                && finite()
                && (0..rows).all(|i| (0..cols).all(|j| j <= i || at(i, j).abs() < MATRIX_EPS));
            upper || lower
        }
        F::MatrixIsStochastic => {
            // Right-stochastic: square, all entries non-negative, and every
            // row summing to 1. (Non-negativity is part of the definition —
            // a row of [2, -1] sums to 1 but is not stochastic.)
            square
                && finite()
                && (0..rows).all(|i| (0..cols).all(|j| at(i, j) >= -MATRIX_EPS))
                && (0..rows).all(|i| {
                    let s: f64 = (0..cols).map(|j| at(i, j)).sum();
                    (s - 1.0).abs() < MATRIX_EPS
                })
        }
        _ => false,
    }
}
