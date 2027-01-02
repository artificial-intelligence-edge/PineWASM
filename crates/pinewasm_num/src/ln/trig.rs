//! Reduce moderate arguments by a multiple of pi/2, then use the
//! nearest point on an evenly spaced quarter-wave table. Large angles
//! and ambiguous roundings use the full-width integer reduction.
use super::{interval, FACTORIAL};
use crate::wide::Pair;
use core::f64::consts::FRAC_2_PI;

fn reduced(x: f64) -> Option<(i32, Pair)> {
    if !(0.0..262_144.0).contains(&x.abs()) {
        return None;
    }
    let n = libm::round(x * FRAC_2_PI);
    // The leading pieces of pi/2 have at most 33 significant bits each.
    // With |n| < 2^18 their products are exact and the first subtraction
    // is exact by Sterbenz's lemma. Preserve the residual of the second.
    let hi = x - n * f64::from_bits(0x3ff9_21fb_5440_0000);
    let Pair(u, v) = Pair::sum(hi, -n * f64::from_bits(0x3dd0_b461_1a60_0000));
    // Two more pieces protect near-zero results at large multiples of pi/2.
    let Pair(u, w) = Pair::sum(u, -n * f64::from_bits(0x3ba3_198a_2e00_0000));
    let t = Pair::sum(u, (v + w) - n * f64::from_bits(0x397b_839a_2520_49c1));
    Some((n as i32, t))
}

#[path = "sinebits.rs"]
mod sinebits;

/// For a table angle `a`, return sin(a), cos(a), and the displacement
/// x from a. For the cosine use sin(pi/2 + a) = cos(a).
#[inline]
fn terms(t: Pair, cosine: bool) -> (Pair, Pair, Pair) {
    let u = if t.0 < 0.0 { t.negative() } else { t };
    let n = libm::round(u.0 * (32.0 * FRAC_2_PI));
    let j = (n as usize).min(32);
    let point = |j: usize| {
        let (hi, lo) = sinebits::SINE[j];
        Pair(f64::from_bits(hi), f64::from_bits(lo))
    };
    let x = Pair::sum(
        u.0 - n * f64::from_bits(0x3fa9_21fb_5444_2000),
        u.1 - n * f64::from_bits(0x3d1a_308d_3131_98a3),
    );
    let (sin, cos) = (point(j), point(32 - j));
    if cosine {
        (cos, sin.negative(), x)
    } else if t.0 < 0.0 {
        (sin.negative(), cos.negative(), x)
    } else {
        (sin, cos, x)
    }
}

#[inline]
fn combined(t: Pair, cosine: bool) -> (Pair, f64) {
    let (Pair(a, b), Pair(c, d), Pair(x, e)) = terms(t, cosine);
    let z = -x * x;
    let s = x * z * (1. / 6. + z * (1. / 120. + z * (1. / 5040. + z / 362880.)));
    let h = z * (0.5 + z * (1. / 24. + z * (1. / 720. + z / 40320.)));
    let Pair(m, tail) = Pair::product(c, x);
    let Pair(top, rem) = Pair::sum(a, m);
    let low = (tail + rem) + (b + (d * x + (c * s + a * h)) + e * (c - a * x));
    // After the exact product c*x and sum a+c*x, the largest rounded
    // terms are a*h and c*s. Their magnitudes are bounded by |a|*x²/2
    // and |x|³/6. Allow 16 roundoffs on x²*(|a|+|x|) for both
    // polynomials and their sums. The next terms cost less than one
    // such roundoff at |x| <= pi/128. Keep an absolute floor for
    // argument reduction and products of the low components.
    let error = (-z) * (a.abs() + x.abs()) * f64::from_bits((1023 - 49) << 52)
        + f64::from_bits((1023 - 84) << 52);
    (Pair::sum(top, low), error)
}

#[cold]
fn refine(t: Pair, cosine: bool) -> Pair {
    let (a, b, x) = terms(t, cosine);
    let z = x.times(x).negative();
    let one = Pair(1.0, 0.0);
    let (mut c, mut s) = (FACTORIAL[10], FACTORIAL[11]);
    for i in (0..5).rev() {
        c = c.times(z).plus(FACTORIAL[2 * i]);
        s = s.times(z).plus(FACTORIAL[2 * i + 1]);
    }
    let co = one.plus(z.times(c));
    let si = x.times(one.plus(z.times(s)));
    a.times(co).plus(b.times(si))
}

// The split of pi/64 is accurate to 2^-101 before scaling by at
// most 16. The order-14 tail at pi/128 is under 2^-108. Allow 2^-88
// for reduction and the accumulated low parts of the pair operations.
const REFINED_ERROR: f64 = f64::from_bits((1023 - 88) << 52);

const TINY: f64 = f64::from_bits((1023 - 27) << 52);

fn tentative(v: Pair, radius: f64) -> Option<f64> {
    let bits = v.0.abs().to_bits();
    let step = v.0.abs() - f64::from_bits(bits.checked_sub(1)?);
    (v.1.abs() + radius < step * 0.5).then_some(v.0)
}

fn component(x: f64, cosine: bool) -> f64 {
    if x.abs() < TINY {
        return if cosine { 1.0 } else { x };
    }
    if let Some((n, t)) = reduced(x) {
        let quadrant = n + i32::from(cosine);
        let cos = quadrant & 1 != 0;
        let (initial, radius) = combined(t, cos);
        if let Some(v) =
            tentative(initial, radius).or_else(|| tentative(refine(t, cos), REFINED_ERROR))
        {
            return if quadrant & 2 == 0 { v } else { -v };
        }
    }
    if x.is_finite() {
        if let Some(v) = interval::trigonometric(x, cosine) {
            return v;
        }
    }
    if cosine {
        libm::cos(x)
    } else {
        libm::sin(x)
    }
}

pub(crate) fn sin(x: f64) -> f64 {
    component(x, false)
}
pub(crate) fn cos(x: f64) -> f64 {
    component(x, true)
}

fn ratio((num, num_error): (Pair, f64), (den, den_error): (Pair, f64)) -> Option<f64> {
    if den.0.abs() <= 2.0 * den_error {
        return None;
    }
    let q = num.0 / den.0;
    let Pair(p, tail) = Pair::product(q, den.0);
    let low = ((num.0 - p) + (num.1 - tail) - q * den.1) / den.0;
    let radius = 2.0 * (num_error + q.abs() * den_error) / den.0.abs();
    tentative(Pair::sum(q, low), radius)
}

pub(crate) fn tan(x: f64) -> f64 {
    if x.abs() < TINY {
        return x;
    }
    if !x.is_finite() {
        return libm::tan(x);
    }
    if let Some((n, t)) = reduced(x) {
        let divide = |sin: (Pair, f64), cos: (Pair, f64)| {
            if n & 1 == 0 {
                ratio(sin, cos)
            } else {
                ratio((cos.0.negative(), cos.1), sin)
            }
        };
        if let Some(v) = divide(combined(t, false), combined(t, true)).or_else(|| {
            divide(
                (refine(t, false), REFINED_ERROR),
                (refine(t, true), REFINED_ERROR),
            )
        }) {
            return v;
        }
    }
    interval::tangent(x).unwrap_or_else(|| libm::tan(x))
}
