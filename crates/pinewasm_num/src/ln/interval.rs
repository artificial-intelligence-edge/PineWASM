//! High-precision fallback for reduced exponential and trigonometric values.
//! A word above the binary point and five below it keep the loops bounded.
//! All rounding decisions compare the two endpoints, including at the
//! normal/subnormal boundary. Neither fused operations nor host math are used.

use super::{decompose, log_magnitude, Fixed, LN_2};
use core::cmp::Ordering;
#[path = "reduction.rs"]
mod reduction;

type Wide = Fixed<6>;
const ONE: Wide = Fixed([0, 0, 0, 0, 0, 1]);
const BITS: i32 = 320;

fn word(limbs: &[u64], shift: usize) -> u64 {
    let index = shift / 64;
    let offset = shift % 64;
    let high = if offset == 0 {
        0
    } else {
        limbs.get(index + 1).copied().unwrap_or(0) << (64 - offset)
    };
    high | (limbs.get(index).copied().unwrap_or(0) >> offset)
}

impl Fixed<6> {
    fn cmp(self, other: Self) -> Ordering {
        self.0.iter().rev().cmp(other.0.iter().rev())
    }

    fn zero(self) -> bool {
        self.0 == [0; 6]
    }

    /// Truncate the product by 2^shift. Only a positive shift can overflow.
    fn shift(self, shift: i32) -> Option<Self> {
        let mut result = Self::ZERO;
        if shift > 0 {
            let n = u32::try_from(shift).ok()?;
            if n >= 64 || self.0[5].leading_zeros() < n {
                return None;
            }
            return Some(self.multiply_small(1 << n));
        }
        let n = shift.unsigned_abs() as usize;
        for (i, limb) in result.0.iter_mut().enumerate() {
            *limb = word(&self.0, n + 64 * i);
        }
        Some(result)
    }

    /// Round self * 2^scale directly to binary64. In the subnormal range
    /// the last place is always 2^-1074, independent of the highest set bit.
    fn rounded(self, scale: i32) -> f64 {
        let Some(i) = self.0.iter().rposition(|&limb| limb != 0) else {
            return 0.0;
        };
        let high = (64 * i + 63) as i32 - self.0[i].leading_zeros() as i32;
        let exponent = high + scale - BITS;
        if exponent > 1023 {
            return f64::INFINITY;
        }
        if exponent < -1075 {
            return 0.0;
        }
        let discard = (high - 52).max(BITS - 1074 - scale);
        let mut mantissa = if discard <= 0 {
            self.0[0] << discard.unsigned_abs()
        } else {
            word(&self.0, discard as usize)
        };
        if discard > 0 {
            let guard = (discard - 1) as usize;
            let lower = self.0[guard / 64] & ((1_u64 << (guard % 64)) - 1);
            if word(&self.0, guard) & 1 != 0
                && (mantissa & 1 != 0 || lower != 0 || self.0[..guard / 64].iter().any(|&v| v != 0))
            {
                mantissa += 1;
            }
        }
        f64::from_bits((((exponent + 1022).max(0) as u64) << 52) + mantissa)
    }

    fn enclosed(self, radius: Self, scale: i32) -> Option<f64> {
        if self.cmp(radius) != Ordering::Greater {
            return None;
        }
        let lo = self.sub(radius).rounded(scale);
        let hi = self.add(radius).rounded(scale);
        (lo == hi).then_some(lo)
    }
}

/// For a plain exponential, the input after the small-argument and
/// overflow checks is a normal number between 2^-55 and 746 in magnitude.
/// Its complete significand fits at bits 213 through 329 of the fixed
/// value. Form it directly without linking the logarithm or power kernel.
#[cold]
pub(super) fn exp(x: f64, k: i32) -> f64 {
    let (sig, e) = decompose(x.abs());
    let bit = (BITS + e - 52) as usize;
    let mut value = Wide::ZERO;
    value.0[bit / 64] = sig << (bit % 64);
    if bit % 64 != 0 {
        value.0[bit / 64 + 1] = sig >> (64 - bit % 64);
    }
    let result = reduced_exp(value, x < 0.0, k);
    // The 158-bit sufficient accuracy for exp is reported in section
    // 2.1 of https://www.numdam.org/item/10.1051/ita%3A2007003.pdf .
    // Over this reduced interval the result exceeds 1/2. Even the
    // wider error used for powers leaves over 238 significant bits.
    let rounded = result.rounded(k);
    debug_assert_eq!(result.enclosed(RADIUS, k), Some(rounded));
    rounded
}

const RADIUS: Wide = Fixed([0, 1 << 16, 0, 0, 0, 0]);

#[cold]
pub(super) fn power(base: f64, x: f64, k: i32) -> Option<f64> {
    let (sig, e) = decompose(x.abs());
    let (m, p) = decompose(base);
    let (log, _) = log_magnitude::<6>(m, p);
    let value = log.multiply_small(sig).shift(e - 52)?;
    let negative = (x < 0.0) != (base < 1.0);
    reduced_exp(value, negative, k).enclosed(RADIUS, k)
}

impl Fixed<6> {
    // Taylor divisors fit in 15 bits. Two half-words per limb therefore
    // leave room for the remainder in a native 64-bit dividend.
    fn divide_term(self, divisor: u64) -> Self {
        debug_assert!(divisor > 0 && divisor < 1 << 15);
        let mut out = Self::ZERO;
        let mut rem = 0;
        for i in (0..6).rev() {
            let top = (rem << 32) | (self.0[i] >> 32);
            let low = ((top % divisor) << 32) | (self.0[i] & 0xffff_ffff);
            out.0[i] = ((top / divisor) << 32) | (low / divisor);
            rem = low % divisor;
        }
        out
    }
}

// k is the nearest multiple of ln(2) up to the error of the preliminary
// binary64 product. Either neighbor at a halfway value gives |r| < 0.35.
#[cold]
#[inline(never)]
fn reduced_exp(value: Wide, negative: bool, k: i32) -> Wide {
    let mut ln2 = Wide::ZERO;
    ln2.0[..5].copy_from_slice(&LN_2);
    let multiple = ln2.multiply_small(u64::from(k.unsigned_abs()));
    let (r, minus) = if value.cmp(multiple) == Ordering::Less {
        (multiple.sub(value), !negative)
    } else {
        (value.sub(multiple), negative)
    };
    debug_assert_eq!(r.cmp(ONE), Ordering::Less);
    let mut sum = ONE;
    let mut term = r;
    for i in 1..=128_u64 {
        if term.zero() {
            break;
        }
        sum = if minus && i % 2 != 0 {
            sum.sub(term)
        } else {
            sum.add(term)
        };
        term = term.multiply_fractions(r).divide_term(i + 1);
    }
    // In units of 2^-320, the log kernel has error at most 2060.
    // Multiplication by |x| < 2^63, truncation, and reduction by at most
    // 1077 ln(2) terms cost less than 2^75 units together. exp has slope
    // below three here. Each recurrence truncates twice and contracts by
    // at least one half. The omitted tail is smaller than 3/129!.
    sum
}

/// Compute the quadrant and |remainder| of a positive binary64 angle.
/// Only the low two integer bits of x * (2/pi) matter. Using 1,408
/// fractional bits makes the constant error smaller than 2^-384 even
/// when |x| approaches 2^1024.
fn reduce(x: f64) -> (u64, Wide, bool) {
    let (m, e) = decompose(x);
    let mut product = [0_u64; 23];
    let mut carry = 0;
    for (i, &v) in reduction::TWO_OVER_PI.iter().enumerate() {
        let value = u128::from(v) * u128::from(m) + carry;
        product[i] = value as u64;
        carry = value >> 64;
    }
    product[22] = carry as u64;
    let point = (1408 + 52 - e) as usize;
    let mut fraction = Wide::ZERO;
    for i in 0..5 {
        fraction.0[i] = word(&product, point - 320 + i * 64);
    }
    let above_half = fraction.0[4] >> 63 != 0;
    if above_half {
        fraction = ONE.sub(fraction);
    }
    let quadrant = (word(&product, point).wrapping_add(u64::from(above_half))) & 3;
    let r = fraction.add(fraction.multiply_fractions(Fixed(reduction::HALF_PI_FRACTION)));
    (quadrant, r, above_half)
}

fn component(r: Wide, cosine: bool) -> Wide {
    let z = r.multiply_fractions(r);
    let (mut sum, mut term, first) = if cosine {
        (ONE, z.divide_term(2), 2)
    } else {
        (r, r.multiply_fractions(z).divide_term(6), 3)
    };
    for k in (first..=130_u64).step_by(2) {
        if term.zero() {
            break;
        }
        sum = if k & 2 != 0 {
            sum.sub(term)
        } else {
            sum.add(term)
        };
        term = term.multiply_fractions(z).divide_term((k + 1) * (k + 2));
    }
    sum
}

// Reduction costs under 6 last-place units. The slope of either function
// is at most one. The series uses |r| <= pi/4 and each update contracts,
// accumulating under 5 units per term, including a truncated square.
const TRIG_RADIUS: Wide = Fixed([1024, 0, 0, 0, 0, 0]);

#[cold]
pub(super) fn trigonometric(x: f64, cosine: bool) -> Option<f64> {
    let (quadrant, r, negative) = reduce(x.abs());
    let index = (quadrant + u64::from(cosine)) & 3;
    let component_is_cosine = index & 1 != 0;
    let value = component(r, component_is_cosine).enclosed(TRIG_RADIUS, 0)?;
    let negate = (index >= 2) ^ (negative && !component_is_cosine) ^ (x < 0.0 && !cosine);
    Some(if negate { -value } else { value })
}

/// Long division of two positive fixed-point values near or below one.
/// Normalize by powers of two, then keep 53 significant bits and round
/// from the exact remainder. The smaller input exceeds 2^-320.
fn quotient(mut n: Wide, mut d: Wide) -> f64 {
    let mut e = 0_i32;
    while n.cmp(d) == Ordering::Less {
        n = n.multiply_small(2);
        e -= 1;
    }
    while n.cmp(d.multiply_small(2)) != Ordering::Less {
        d = d.multiply_small(2);
        e += 1;
    }
    let mut bits = 1_u64;
    n = n.sub(d);
    for _ in 0..52 {
        n = n.multiply_small(2);
        let ge = n.cmp(d) != Ordering::Less;
        if ge {
            n = n.sub(d);
        }
        bits = (bits << 1) | u64::from(ge);
    }
    let compare = n.multiply_small(2).cmp(d);
    bits +=
        u64::from(compare == Ordering::Greater || (compare == Ordering::Equal && bits & 1 != 0));
    f64::from_bits((((e + 1022) as u64) << 52) + bits)
}

#[cold]
pub(super) fn tangent(x: f64) -> Option<f64> {
    let (quadrant, r, negative) = reduce(x.abs());
    let odd = quadrant & 1 != 0;
    let (s, c) = (component(r, false), component(r, true));
    if s.cmp(TRIG_RADIUS) != Ordering::Greater || c.cmp(TRIG_RADIUS) != Ordering::Greater {
        return None;
    }
    let (n, d) = if odd { (c, s) } else { (s, c) };
    let lo = quotient(n.sub(TRIG_RADIUS), d.add(TRIG_RADIUS));
    let hi = quotient(n.add(TRIG_RADIUS), d.sub(TRIG_RADIUS));
    if lo != hi {
        return None;
    }
    Some(if odd ^ negative ^ (x < 0.0) { -lo } else { lo })
}

pub(super) fn dyadic(odd: u64, scale: i32) -> f64 {
    ONE.multiply_small(odd).rounded(scale)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raw;

    #[test]
    fn table_reductions_agree_with_the_integer_path_near_cell_edges() {
        // Reach every table cell from both sides of its halfway point.
        // Use the full-width reduction as a reference for small angles too.
        for cell in 0..=256 {
            let mid = (f64::from(cell) + 0.5) * core::f64::consts::FRAC_PI_2 / 32.0;
            for bits in mid.to_bits() - 1..=mid.to_bits() + 1 {
                for x in [f64::from_bits(bits), -f64::from_bits(bits)] {
                    assert_eq!(Some(raw::sin(x)), trigonometric(x, false), "sin {x}");
                    assert_eq!(Some(raw::cos(x)), trigonometric(x, true), "cos {x}");
                    assert_eq!(Some(raw::tan(x)), tangent(x), "tan {x}");
                }
            }
        }
        for cell in -256..=256 {
            let mid = (f64::from(cell) + 0.5) * core::f64::consts::LN_2 / 16.0;
            for bits in mid.to_bits() - 1..=mid.to_bits() + 1 {
                let x = f64::from_bits(bits);
                let k = libm::round(x * core::f64::consts::LOG2_E) as i32;
                assert_eq!(raw::exp(x), exp(x, k), "exp {x}");
            }
        }
    }

    #[test]
    fn power_and_logarithm_share_the_unrounded_reduction() {
        for n in 1..=64 {
            for base in [
                0.125 + f64::from(n) / 16.0,
                1.0 + f64::from(n) * f64::EPSILON,
            ] {
                for y in [-13.125, -0.75, 1.375, 5.125, 26.25] {
                    let k = libm::round(raw::ln(base) * y * core::f64::consts::LOG2_E) as i32;
                    assert_eq!(
                        Some(raw::powf(base, y)),
                        power(base, y, k),
                        "pow({base},{y})"
                    );
                }
            }
        }
    }

    #[test]
    fn small_divisors_preserve_every_bit_of_the_integer_quotient() {
        let all = Fixed([u64::MAX; 6]);
        for d in [1, 2, 3, 6, 128, 129, 13_200, 17_292, 32_767] {
            assert_eq!(all.divide_term(d).0, all.divide_small(d).0);
        }
    }
}
