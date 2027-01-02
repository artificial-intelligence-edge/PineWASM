//! Select one of 16 exponential table entries and work on the small
//! residual. A power carries the logarithm interval through multiplication.
//! Results too near a midpoint take the integer interval path instead.
use super::{approximate_log, decompose, interval};
use crate::wide::Pair;

// For a binary rational power with an exactly representable root,
// move powers of two from the exponent denominator into the base.
// This exposes exact halfway cases to integer multiplication.
fn integral_root(mut x: f64, mut y: f64) -> Option<(f64, u32)> {
    if !(0.0..=34.0).contains(&y) {
        return None;
    }
    while y != libm::trunc(y) {
        let (s, e) = decompose(x);
        let twos = s.trailing_zeros();
        if (e - 52 + twos as i32) & 1 != 0 {
            return None;
        }
        let odd = s >> twos;
        let root = libm::sqrt(odd as f64) as u64;
        if root * root != odd {
            return None;
        }
        x = libm::sqrt(x);
        y *= 2.0;
        if y > 34.0 {
            return None;
        }
    }
    Some((x, y as u32))
}

// A split 16-cell reduction in the normal range.
#[path = "pow2bits.rs"]
mod pow2bits;

#[inline]
fn small_exponential(x: Pair, uncertainty: f64) -> Option<f64> {
    if x.0.abs() > 700.0 {
        return None;
    }
    let n = libm::round(x.0 * (16.0 * core::f64::consts::LOG2_E));
    let k = n as i32;
    let (h, l) = pow2bits::POW2[(k & 15) as usize];
    let (b, tail) = (f64::from_bits(h), f64::from_bits(l));
    let Pair(r, extra) = Pair::sum(
        x.0 - n * f64::from_bits(0x3fa6_2e42_fee0_0000),
        x.1 - n * f64::from_bits(0x3daa_39ef_3579_3c76),
    );
    // |r| <= ln(2)/32 plus the low part of the input.
    let poly = 0.5
        + r * (1. / 6.
            + r * (1. / 24.
                + r * (1. / 120.
                    + r * (1. / 720.
                        + r * (1. / 5040.
                            + r * (1. / 40320. + r * (1. / 362880. + r / 3628800.)))))));
    let Pair(product, residual) = Pair::product(b, r);
    let Pair(v, e) = Pair::sum(b, product);
    let Pair(answer, error) = Pair::sum(
        v,
        e + residual + (tail + tail * r + b * (r * r * poly + extra * (1. + r))),
    );
    // The high part of ln(2)/16 has 32 significant bits and |n|
    // is below 2^14, so their product is exact. |r| is below 0.02167.
    // Allow 2^-59 for the rounded polynomial correction and reduction.
    // The next term is below 2^-85. Scale input uncertainty by three
    // since the derivative of the unscaled exponential is below 2.1.
    let step = answer - f64::from_bits(answer.to_bits() - 1);
    let answer = if error.abs() + 3.0 * uncertainty + f64::from_bits((1023 - 59) << 52) < step * 0.5
    {
        answer
    } else {
        // Retain the low terms through the degree-13 polynomial. The
        // ln(2)/16 split contributes less than 2^-76 after scaling.
        let t = Pair(r, extra);
        let mut p = super::FACTORIAL[11];
        for &coefficient in super::FACTORIAL[..11].iter().rev() {
            p = p.times(t).plus(coefficient);
        }
        let one = Pair(1.0, 0.0);
        let Pair(hi, lo) = one.plus(t.times(one.plus(t.times(p)))).times(Pair(b, tail));
        let step = hi - f64::from_bits(hi.to_bits() - 1);
        if lo.abs() + 3.0 * uncertainty + f64::from_bits((1023 - 72) << 52) >= step * 0.5 {
            return None;
        }
        hi
    };
    Some(answer * f64::from_bits((((k >> 4) + 1023) as u64) << 52))
}

fn reduction_index(x: f64) -> i32 {
    libm::round(x * core::f64::consts::LOG2_E) as i32
}

pub(crate) fn exp(x: f64) -> f64 {
    if x > 710.0 {
        return f64::INFINITY;
    }
    if x < -746.0 {
        return 0.0;
    }
    if x.is_nan() {
        return x + x;
    }
    if x.abs() < f64::from_bits((1023 - 55) << 52) {
        return 1.0;
    }
    small_exponential(Pair(x, 0.0), 0.0).unwrap_or_else(|| interval::exp(x, reduction_index(x)))
}

// If x^y lies exactly halfway between two binary64 values, its odd
// significand fits in 54 bits. Apart from powers of two, its positive
// integer exponent after extracting dyadic roots is then at most 34.
// Round the odd significand directly, including for subnormal results.
fn exact_power(x: f64, y: f64) -> Option<f64> {
    let (m, e) = decompose(x);
    if m == 1 << 52 {
        let p = Pair::product(f64::from(e), y);
        if p.1 == 0.0 && p.0 == libm::trunc(p.0) {
            return Some(libm::scalbn(1.0, p.0.clamp(-1076.0, 1025.0) as i32));
        }
        return None;
    }
    let (root, n) = integral_root(x, y)?;
    let (m, e) = decompose(root);
    let twos = m.trailing_zeros();
    let odd = (m >> twos).checked_pow(n)?;
    if odd >= 1 << 54 {
        return None;
    }
    Some(interval::dyadic(odd, (e - 52 + twos as i32) * n as i32))
}

pub(crate) fn pow(x: f64, y: f64) -> f64 {
    // Keep the platform-independent pinned library's exceptional-value
    // policy, including signed zero and non-integral powers of a negative.
    if !x.is_finite()
        || !y.is_finite()
        || x == 0.0
        || x.abs() == 1.0
        || y == 0.0
        || y == 1.0
        || y == 2.0
        || y == 0.5
        || (x < 0.0 && y != libm::trunc(y))
    {
        return libm::pow(x, y);
    }
    let negative = x < 0.0 && libm::fmod(y.abs(), 2.0) == 1.0;
    let x = x.abs();
    // |ln(x)| lies between 2^-53 and 745 away from x == 1.
    if y.abs() < f64::from_bits((1023 - 65) << 52) {
        return 1.0;
    }
    if y.abs() >= f64::from_bits((1023 + 63) << 52) {
        return if (x > 1.0) == (y > 0.0) {
            f64::INFINITY
        } else {
            0.0
        };
    }
    let (m, e) = decompose(x);
    let log = approximate_log(m, e);
    let product = Pair(log.sum, log.tail).times(Pair(y, 0.0));
    // The logarithm's interval scales with the exponent. The compensated
    // multiply rounds the two cross terms and the low sum at order u².
    let radius = log.bound * y.abs() + product.0.abs() * f64::from_bits((1023 - 90) << 52);
    let magnitude = if product.0 > 710.0 {
        f64::INFINITY
    } else if product.0 < -746.0 {
        0.0
    } else {
        small_exponential(product, radius)
            .or_else(|| interval::power(x, y, reduction_index(product.0)))
            .or_else(|| exact_power(x, y))
            .unwrap_or_else(|| libm::pow(x, y))
    };
    if negative {
        -magnitude
    } else {
        magnitude
    }
}
