//! Real eigenpairs of a nonsymmetric matrix. The VM has no complex lane.
//! Reduce to upper Hessenberg form, chase one shifted QR bulge at a time,
//! then solve the triangular system for each right eigenvector.

use super::identity_matrix;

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

// A power of two preserves the input significands while scaling. Rounding
// every cell by an arbitrary common divisor can change the sign of a
// nearly vanishing two-by-two discriminant.
fn binary_scale(x: f64) -> f64 {
    f64::from_bits((x.abs().to_bits() & 0x7ff0_0000_0000_0000).max(f64::MIN_POSITIVE.to_bits()))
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

    fn eigenvector(&self, k: usize, lambda: f64, out: &mut [f64]) -> bool {
        let n = self.n;
        let mut x = vec![0.0; k + 1];
        x[k] = 1.0;
        for i in (0..k).rev() {
            let rhs: f64 = (i + 1..=k).map(|j| self.h[i * n + j] * x[j]).sum();
            let pivot = lambda - self.h[i * n + i];
            if pivot == 0.0 {
                // A Jordan block may have no independent vector in this column.
                if rhs != 0.0 {
                    return false;
                }
                continue;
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
        for (v, row) in out.iter_mut().zip(self.q.as_ref().unwrap().chunks_exact(n)) {
            *v = row.iter().zip(&x).map(|(a, b)| a * b).sum::<f64>() / length;
        }
        true
    }
}

type Eigenpairs = (Vec<f64>, Vec<f64>);

pub(crate) fn real_eigen<E>(
    a: &[f64],
    n: usize,
    vectors: bool,
    mut charge: impl FnMut(u64) -> Result<(), E>,
) -> Result<Option<Eigenpairs>, E> {
    let grid = a.len() as u64;
    let cubic = grid.saturating_mul(n as u64);
    charge(cubic)?;
    let scale = binary_scale(a.iter().fold(0.0_f64, |m, x| m.max(x.abs())));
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
        result.resize(a.len(), 0.0);
        let mut v = vec![0.0; n];
        for (col, &k) in order.iter().enumerate() {
            let lambda = diagonal(k);
            if !form.eigenvector(k, lambda, &mut v) {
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
}
