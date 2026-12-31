//! Real eigenpairs of a nonsymmetric matrix. The VM has no complex lane.
//! Reduce to upper Hessenberg form, chase one shifted QR bulge at a time,
//! then solve the triangular system for each right eigenvector.

use super::{binary_scale, identity_matrix, largest_magnitude};

struct Schur {
    n: usize,
    h: Vec<f64>,
    // Accumulate the orthogonal transformations only for eigenvectors.
    q: Option<Vec<f64>>,
}

fn norm(x: f64, y: f64) -> f64 {
    let scale = x.abs().max(y.abs());
    if scale == 0.0 {
        return 0.0;
    }
    let (a, b) = (x / scale, y / scale);
    scale * (a * a + b * b).sqrt()
}

// The off-diagonal product is negative. Near cancellation, rounding both
// square roots first can turn a complex pair into a repeated real root.
// Normalize locally and keep the rounding errors from both the diagonal
// difference (FastTwoSum) and the product (fused multiply-add).
fn opposed_gap(a: f64, b: f64, c: f64, d: f64, half: f64, coupling: f64) -> Option<f64> {
    if half.abs() < 0.5 * coupling {
        return None;
    }
    if coupling == 0.0 || half.abs() > 2.0 * coupling {
        return Some((half.abs() - coupling).sqrt() * (half.abs() + coupling).sqrt());
    }
    let unit = binary_scale(half);
    let (x, y) = if a.abs() >= d.abs() {
        (a / unit, -d / unit)
    } else {
        (-d / unit, a / unit)
    };
    let sum = x + y;
    let hi = sum * 0.5;
    let lo = ((x - sum) + y) * 0.5;
    let (u, v) = (b / unit, c / unit);
    let product = u * v;
    let rounding = u.mul_add(v, -product);
    let delta = hi.mul_add(hi, product) + (rounding + lo * (2.0 * hi + lo));
    (delta >= 0.0).then(|| unit * delta.sqrt())
}

// A bound on the rounding of a reduction, for a form whose largest input cell
// is between 1 and 2.
fn rounding(n: usize) -> f64 {
    32.0 * n as f64 * f64::EPSILON
}

impl Schur {
    // Givens similarity H <- G H G^T, Q <- Q G^T, with G(x,y) = (r,0).
    fn rotate(&mut self, i: usize, x: f64, y: f64) {
        let r = norm(x, y);
        if r == 0.0 {
            return;
        }
        let (c, s) = (x / r, y / r);
        let rotate = |a: &mut [f64], p, q| {
            (a[p], a[q]) = (c * a[p] + s * a[q], c * a[q] - s * a[p]);
        };
        let n = self.n;
        for j in 0..n {
            rotate(&mut self.h, i * n + j, (i + 1) * n + j);
        }
        for j in 0..n {
            let p = j * n + i;
            rotate(&mut self.h, p, p + 1);
            if let Some(q) = &mut self.q {
                rotate(q, p, p + 1);
            }
        }
    }

    fn hessenberg(&mut self) {
        let n = self.n;
        for j in 0..n {
            for i in (j + 2..n).rev() {
                let p = i * n + j;
                if self.h[p] != 0.0 {
                    self.rotate(i - 1, self.h[p - n], self.h[p]);
                    self.h[p] = 0.0;
                }
            }
        }
    }

    // Return the two real roots, taking the larger magnitude first so the
    // other root can be computed from the determinant without cancellation.
    fn roots(&self, i: usize) -> Option<(f64, f64)> {
        let p = i * (self.n + 1);
        let [a, b, c, d] = [
            self.h[p],
            self.h[p + 1],
            self.h[p + self.n],
            self.h[p + self.n + 1],
        ];
        let half = (a - d) * 0.5;
        let mid = (a + d) * 0.5;
        let coupling = b.abs().sqrt() * c.abs().sqrt();
        let gap = if b.is_sign_negative() == c.is_sign_negative() {
            norm(half, coupling)
        } else {
            opposed_gap(a, b, c, d, half, coupling)?
        };
        let root = mid + gap.copysign(mid);
        let small = mid - gap.copysign(mid);
        let second = if small.abs() >= 0.25 * root.abs() {
            small
        } else {
            // Divide the smaller factor first to avoid spurious overflow
            // for strongly unbalanced off-diagonal entries.
            let product = |x: f64, y: f64| {
                if x.abs() < y.abs() {
                    (x / root) * y
                } else {
                    x * (y / root)
                }
            };
            product(a, d) - product(b, c)
        };
        Some((root, second))
    }

    fn triangularize<E>(&mut self, mut charge: impl FnMut() -> Result<(), E>) -> Result<bool, E> {
        let n = self.n;
        let mut end = n;
        let mut steps = 0usize;
        while end > 1 {
            let mut lo = end - 1;
            while lo > 0 {
                let p = lo * (n + 1);
                let sub = self.h[p - 1].abs();
                let scale = self.h[p].abs() + self.h[p - n - 1].abs();
                // A small lower cell may interact with a large upper one.
                // Check both before splitting off a converged block.
                let isolated_pair = lo == end - 1 && (lo == 1 || self.h[p - n - 2] == 0.0);
                if sub == 0.0
                    || (!isolated_pair
                        && sub <= f64::EPSILON * scale
                        && sub * self.h[p - n].abs() <= f64::EPSILON * scale * scale)
                {
                    self.h[p - 1] = 0.0;
                    break;
                }
                lo -= 1;
            }
            if lo == end - 1 {
                end -= 1;
                steps = 0;
                continue;
            }
            let last = (end - 1) * (n + 1);
            let d = self.h[last];
            let roots = self.roots(end - 2);
            if lo == end - 2 {
                let Some((u, v)) = roots else {
                    // Rounding can split a repeated root with independent
                    // eigenvectors into a complex pair. The block is then a
                    // multiple of the identity to working precision. A block
                    // that rounding did not produce keeps its complex roots.
                    let tol = rounding(n);
                    let gap = self.h[last - n - 1] - d;
                    if n > 2
                        && [gap, self.h[last - n], self.h[last - 1]]
                            .iter()
                            .all(|x| x.abs() <= tol)
                    {
                        self.h[last - 1] = 0.0;
                        end -= 2;
                        steps = 0;
                        continue;
                    }
                    return Ok(false);
                };
                // Either row of H-uI determines a perpendicular vector.
                // Use the better resolved one for the first Schur column.
                let x = (self.h[last - n], u - self.h[last - n - 1]);
                let y = (u - d, self.h[last - 1]);
                let (a, b) = if norm(x.0, x.1) >= norm(y.0, y.1) {
                    x
                } else {
                    y
                };
                self.rotate(lo, a, b);
                self.h[last - n - 1] = u;
                self.h[last - 1] = 0.0;
                self.h[last] = v;
                end -= 2;
                steps = 0;
                continue;
            }
            if steps >= 96 {
                return Ok(false);
            }
            charge()?;
            steps += 1;
            let shift = if steps % 12 == 0 {
                d + self.h[last - 1].abs()
            } else if let Some((u, v)) = roots {
                if (u - d).abs() < (v - d).abs() {
                    u
                } else {
                    v
                }
            } else {
                d
            };
            let p = lo * (n + 1);
            self.rotate(lo, self.h[p] - shift, self.h[p + n]);
            for i in lo + 1..end - 1 {
                let p = i * (n + 1) - 1;
                self.rotate(i, self.h[p], self.h[p + n]);
                self.h[p + n] = 0.0;
            }
        }
        Ok(true)
    }

    // Solve for the right eigenvector of diagonal entry `k`. `tol` bounds the
    // rounding of the reduction, relative to the largest cell. `reduced` says
    // that the form came from a general reduction, so entries within `tol` of
    // each other cannot be told apart.
    fn eigenvector(&self, k: usize, tol: f64, reduced: bool, out: &mut [f64]) -> bool {
        let n = self.n;
        let lambda = self.h[k * (n + 1)];
        let mut x = vec![0.0; k + 1];
        x[k] = 1.0;
        let mut nearest = f64::INFINITY;
        for i in (0..k).rev() {
            let rhs: f64 = (i + 1..=k).map(|j| self.h[i * n + j] * x[j]).sum();
            let pivot = lambda - self.h[i * n + i];
            nearest = nearest.min(pivot.abs());
            // The largest entry of `x` is 1. For a repeated eigenvalue, a
            // coupling this small is rounding, and zero keeps the new vector
            // independent of the earlier ones.
            if rhs.abs() <= tol && (pivot == 0.0 || reduced && pivot.abs() <= tol) {
                continue;
            }
            if pivot == 0.0 {
                // A Jordan block has no independent vector in this column.
                return false;
            }
            if rhs.abs() > pivot.abs() {
                let scale = pivot.abs() / rhs.abs();
                for t in &mut x[i + 1..] {
                    *t *= scale;
                }
                x[i] = rhs.signum() * pivot.signum();
            } else {
                x[i] = rhs / pivot;
            }
        }
        let length = x.iter().map(|t| t * t).sum::<f64>().sqrt();
        // The earlier vectors span the first `k` axes, so this is the sine of
        // the angle between the new vector and that span. Rounding splits an
        // `m`-fold Jordan block into roots about `tol^(1/m)` apart and leaves
        // a sine near `tol^((m-1)/m)`. A block with both signs is defective
        // to working precision.
        let sine = x[k].abs() / length;
        if reduced && sine * sine <= tol && sine * nearest <= tol {
            return false;
        }
        for (v, row) in out.iter_mut().zip(self.q.as_ref().unwrap().chunks_exact(n)) {
            *v = row.iter().zip(&x).map(|(a, b)| a * b).sum::<f64>() / length;
        }
        true
    }
}

pub(super) type Eigenpairs = (Vec<f64>, Vec<f64>);

pub(super) fn real_eigen<E>(
    a: &[f64],
    n: usize,
    vectors: bool,
    mut charge: impl FnMut(u64) -> Result<(), E>,
) -> Result<Option<Eigenpairs>, E> {
    let grid = a.len() as u64;
    let cubic = grid.saturating_mul(n as u64);
    charge(cubic)?;
    let scale = binary_scale(largest_magnitude(a));
    // The caller routes symmetric inputs (including zero) to Jacobi.
    let mut form = Schur {
        n,
        h: a.iter().map(|x| x / scale).collect(),
        q: vectors.then(|| identity_matrix(n)),
    };
    if a.iter().zip(&form.h).any(|(&x, &y)| y * scale != x) {
        return Ok(None);
    }
    form.hessenberg();
    if !form.triangularize(|| charge(grid))? {
        return Ok(None);
    }
    let diagonal = |k: usize| form.h[k * (n + 1)];
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&i, &j| diagonal(j).total_cmp(&diagonal(i)));
    let values: Vec<_> = order.iter().map(|&i| diagonal(i) * scale).collect();
    if values.iter().any(|v| !v.is_finite()) {
        return Ok(None);
    }
    let mut result = Vec::new();
    if vectors {
        charge(cubic)?;
        // A triangular input is used as given, and the two-by-two roots carry
        // their own rounding errors. Every other form is a rounded reduction.
        let triangular = (1..n).all(|i| a[i * n..i * (n + 1)].iter().all(|x| *x == 0.0));
        let reduced = n > 2 && !triangular;
        let tol = rounding(n);
        result.resize(a.len(), 0.0);
        let mut v = vec![0.0; n];
        for (col, &k) in order.iter().enumerate() {
            let lambda = diagonal(k);
            if !form.eigenvector(k, tol, reduced, &mut v) {
                return Ok(None);
            }
            for (row, data) in a.chunks_exact(n).enumerate() {
                let av: f64 = data.iter().zip(&v).map(|(x, y)| (x / scale) * y).sum();
                let residual = av - lambda * v[row];
                if !residual.is_finite() || residual.abs() > 256.0 * n as f64 * f64::EPSILON {
                    return Ok(None);
                }
                result[row * n + col] = v[row];
            }
        }
    }
    Ok(Some((values, result)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linalg::{eigenpairs, symmetric_part, MATRIX_EPS};

    #[test]
    fn real_eigen_dense_and_scaled() {
        // Companion matrix for (x-1)(x-2)(x-3).
        for scale in [1.0, 1e-210, 1e210] {
            let a = [0.0, 0.0, 6.0, 1.0, 0.0, -11.0, 0.0, 1.0, 6.0].map(|x| x * scale);
            let (w, v) = real_eigen::<()>(&a, 3, true, |_| Ok(())).unwrap().unwrap();
            for (j, lambda) in [3.0, 2.0, 1.0].into_iter().enumerate() {
                assert!((w[j] / scale - lambda).abs() < 1e-11);
                let mut length = 0.0;
                for i in 0..3 {
                    let av = (0..3).map(|k| a[3 * i + k] * v[3 * k + j]).sum::<f64>();
                    assert!((av / scale - lambda * v[3 * i + j]).abs() < 1e-11);
                    length += v[3 * i + j].powi(2);
                }
                assert!((length - 1.0).abs() < 1e-12);
            }
        }
    }

    #[test]
    fn real_eigen_preserves_the_sign_of_a_nearly_cancelled_discriminant() {
        let solve = |a: &[f64]| real_eigen::<()>(a, 2, false, |_| Ok(())).unwrap();
        for k in [-400, 0, 400] {
            let s = 2.0_f64.powi(k);
            let roots = |c: f64| solve(&[s, 2.0 * s, c * s, -s]);
            assert!(roots((-0.5_f64).next_down()).is_none());
            assert_eq!(roots(-0.5).unwrap().0, [0., 0.]);
            let r = roots((-0.5_f64).next_up()).unwrap().0;
            assert!(r[0] > 0. && r[1] < 0.);
        }
        // Both diagonal subtraction and off-diagonal multiplication round.
        assert!(solve(&[
            0.5551524843583588,
            1.5897581497599826,
            -0.19244359421795246,
            -0.5510821603298157
        ])
        .is_none());
    }

    #[test]
    fn real_eigen_repeated_values_and_complex_pairs() {
        let jordan = [2.0, 1.0, 0.0, 2.0];
        let solve = |a: &[f64], vectors| real_eigen::<()>(a, 2, vectors, |_| Ok(())).unwrap();
        assert_eq!(solve(&jordan, false).unwrap().0, [2.0, 2.0]);
        assert!(solve(&jordan, true).is_none());
        for d in [0.0, 1e20] {
            assert!(solve(&[d, -1.0, 1.0, d], false).is_none());
        }
        let roots = solve(&[0., 1., 1e-240, 0.], true).unwrap().0;
        assert!((roots[0] / 1e-120 - 1.0).abs() < 1e-12);
        assert!((roots[1] / 1e-120 + 1.0).abs() < 1e-12);
    }

    // A small xorshift generator keeps the sweeps deterministic.
    struct Draw(u64);

    impl Draw {
        fn unit(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        }
        fn signed(&mut self) -> f64 {
            2.0 * self.unit() - 1.0
        }
        fn below(&mut self, n: usize) -> usize {
            (self.unit() * n as f64) as usize
        }
    }

    // The largest `A·v - λ·v` entry, relative to the largest cell.
    fn residual(a: &[f64], n: usize, values: &[f64], v: &[f64]) -> f64 {
        let unit = largest_magnitude(a);
        let mut worst = 0.0_f64;
        for (col, lambda) in values.iter().enumerate() {
            for (row, data) in a.chunks_exact(n).enumerate() {
                let av: f64 = (0..n).map(|k| data[k] / unit * v[k * n + col]).sum();
                worst = worst.max((av - lambda / unit * v[row * n + col]).abs());
            }
        }
        worst
    }

    fn overlap(v: &[f64], n: usize, a: usize, b: usize) -> f64 {
        (0..n).map(|k| v[k * n + a] * v[k * n + b]).sum()
    }

    #[test]
    fn rounded_symmetric_matrices_keep_orthogonal_eigenvectors() {
        use crate::linalg::{lu_inverse, matmul, transpose};
        let mut draw = Draw(88_172_645_463_325_252);
        let mut rounded = 0;
        for case in 0..6_000 {
            let n = 2 + draw.below(7);
            let mut a: Vec<f64> = (0..n * n).map(|_| draw.signed()).collect();
            let rho = draw.unit();
            match case % 3 {
                0 => {}
                1 => a = matmul(&a, &transpose(&a, n, n), n, n, n),
                _ => a.fill(rho),
            }
            for i in 0..n {
                if case % 3 != 1 {
                    // Dominant enough to keep the inverse well conditioned.
                    a[i * (n + 1)] = if case % 3 == 0 { n as f64 } else { 1.0 };
                } else {
                    a[i * (n + 1)] += 1.0;
                }
                for j in 0..i {
                    a[i * n + j] = a[j * n + i];
                }
            }
            let inverse = lu_inverse(&a, n).unwrap();
            let cube = matmul(&matmul(&a, &a, n, n, n), &a, n, n, n);
            let scale = [1e-200, 1e-40, 1e-20, 1e-6, 1.0, 1e6, 1e40, 1e120][draw.below(8)];
            for m in [a, inverse, cube] {
                let m: Vec<f64> = m.iter().map(|x| x * scale).collect();
                rounded += usize::from(m != transpose(&m, n, n));
                let (values, v) = eigenpairs::<()>(&m, n, true, |_| panic!("not symmetric: {m:?}"))
                    .unwrap()
                    .unwrap();
                assert!(residual(&m, n, &values, &v) < 1e-12, "{m:?}");
                for i in 0..n {
                    for j in 0..n {
                        let want = f64::from(u8::from(i == j));
                        assert!((overlap(&v, n, i, j) - want).abs() < 1e-12, "{m:?}");
                    }
                }
            }
        }
        assert!(rounded > 1_000, "{rounded}");
    }

    #[test]
    fn small_nonsymmetric_matrices_are_not_treated_as_symmetric() {
        let mut draw = Draw(2_463_534_242);
        for _ in 0..5_000 {
            let n = 2 + draw.below(7);
            let scale = [1e-200, 1e-40, 1e-12, 1.0, 1e120][draw.below(5)];
            let a: Vec<f64> = (0..n * n).map(|_| draw.signed() * scale).collect();
            let tol = MATRIX_EPS * largest_magnitude(&a);
            assert!(symmetric_part(&a, n, tol).is_none(), "{a:?}");
            // Without a real decomposition, tiny cells still get a result.
            let real = real_eigen::<()>(&a, n, true, |_| Ok(())).unwrap();
            let got = eigenpairs::<()>(&a, n, true, |_| Ok(())).unwrap();
            assert_eq!(got.is_some(), real.is_some() || scale <= 1e-12);
            assert!(real.is_none() || got == real);
        }
        for scale in [1e-200, 1e-12, 1.0] {
            let a = [3.0 * scale, scale, 0.0, 2.0 * scale];
            let (w, v) = eigenpairs::<()>(&a, 2, true, |_| Ok(())).unwrap().unwrap();
            assert!((w[0] / scale - 3.0).abs() < 1e-12 && (w[1] / scale - 2.0).abs() < 1e-12);
            assert!((v[1] + v[3]).abs() < 1e-12);
        }
    }

    // `P·D·P⁻¹` in exact integers, from row additions.
    fn similar(draw: &mut Draw, n: usize, d: &[f64]) -> Vec<f64> {
        let mut a = d.to_vec();
        for _ in 0..n + 2 {
            let i = draw.below(n);
            let j = (i + 1 + draw.below(n - 1)) % n;
            let f = [-2.0, -1.0, 1.0, 2.0][draw.below(4)];
            for k in 0..n {
                a[i * n + k] += f * a[j * n + k];
            }
            for k in 0..n {
                a[k * n + j] -= f * a[k * n + i];
            }
        }
        a
    }

    #[test]
    fn repeated_eigenvalues_keep_their_independent_eigenvectors() {
        let example = [5., -6., 3., 3., -4., 3., 6., -12., 8.];
        let mut cases = vec![(3, example.to_vec())];
        let mut draw = Draw(88_172_645_463_325_252);
        for case in 0..2_000 {
            let n = 3 + case % 4;
            let mut d = vec![0.0; n * n];
            for i in 0..n {
                d[i * (n + 1)] = if i < 2 { 2.0 } else { 3.0 + i as f64 };
            }
            cases.push((n, similar(&mut draw, n, &d)));
        }
        for (n, a) in cases {
            let (w, v) = real_eigen::<()>(&a, n, true, |_| Ok(()))
                .unwrap()
                .unwrap_or_else(|| panic!("{a:?}"));
            assert!((w[n - 1] - 2.0).abs() < 1e-7 && (w[n - 2] - 2.0).abs() < 1e-7);
            assert!(residual(&a, n, &w, &v) < 1e-12, "{a:?}");
            assert!(overlap(&v, n, n - 1, n - 2).abs() < 1.0 - 1e-9, "{a:?}");
        }
    }

    #[test]
    fn a_defective_block_does_not_return_parallel_eigenvectors() {
        let a = [0., 2., -1., 1., 1., 2., 6., -6., 8.];
        assert!(real_eigen::<()>(&a, 3, true, |_| Ok(())).unwrap().is_none());
        // Threefold blocks split further apart than twofold ones.
        let mut draw = Draw(88_172_645_463_325_252);
        for _ in 0..1_000 {
            let mut d = vec![0.0; 16];
            (d[0], d[5], d[10], d[15]) = (2.0, 2.0, 2.0, 7.0);
            (d[1], d[6]) = (1.0, 1.0);
            let a = similar(&mut draw, 4, &d);
            if let Some((_, v)) = real_eigen::<()>(&a, 4, true, |_| Ok(())).unwrap() {
                panic!("{a:?} {v:?}");
            }
        }
    }
}
