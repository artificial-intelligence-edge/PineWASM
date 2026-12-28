//! Compute log10(x) by scaling both parts of the natural logarithm before
//! rounding. If the interval straddles a midpoint, scale the 192-bit
//! logarithm instead. This also handles cancellation next to one.
use super::{approximate_log, decompose, log_magnitude, unique_rounding, Approximation, Fixed};
use core::f64::consts::LOG10_E;

// log10(e) minus its nearest binary64 approximation, rounded to nearest.
const SCALE_LOW: f64 = f64::from_bits(0x3c69_5355_baaa_fad3);
// floor(2^192 / ln(10)), least significant limb first.
const FACTOR: Fixed<4> = Fixed([
    0x1f71_a301_22e4_d101,
    0x9aad_d557_d699_ee19,
    0x6f2d_ec54_9b94_38ca,
    0,
]);

fn fast(significand: u64, exponent: i32) -> Option<f64> {
    // Split both operands for a Dekker product. These values are
    // bounded away from overflow and underflow, even for x next to 1.
    fn split(x: f64) -> (f64, f64) {
        let c = 134_217_729.0 * x;
        let top = c - (c - x);
        (top, x - top)
    }
    let a = approximate_log(significand, exponent);
    let (h, l) = split(a.sum);
    let (u, v) = split(LOG10_E);
    let product = a.sum * LOG10_E;
    let residual = (((h * u - product) + h * v) + l * u) + l * v;
    let low = residual + (a.sum * SCALE_LOW + a.tail * LOG10_E);
    let sum = product + low;
    let tail = (product - sum) + low;
    // The scale is below one. The product of the leading parts is exact
    // in two components. The cross terms and the residual are each below
    // 2^-52 * |a.sum|, and only these terms undergo rounded additions.
    // Allow 2^-90 * |a.sum| for those roundings, the omitted product of
    // the tails and the scale's remaining error (< 2^-110).
    let bound = a.bound + a.sum.abs() * f64::from_bits((1023 - 90) << 52);
    unique_rounding(Approximation { sum, tail, bound })
}

#[cold]
#[inline(never)]
fn precise(significand: u64, exponent: i32) -> f64 {
    let (mut magnitude, radius) = log_magnitude::<4>(significand, exponent);
    let whole = magnitude.0[3];
    magnitude.0[3] = 0;
    let scaled = FACTOR
        .multiply_small(whole)
        .add(FACTOR.multiply_fractions(magnitude));
    // |ln(x)| < 745. Truncating the factor costs < 745 low units,
    // truncating the fractional product < 1 more.
    let error = radius.add(Fixed::small(746));
    let lower = scaled.sub(error).to_nearest();
    // For a positive binary64 input other than one, |ln(x)| >= 2^-53.
    // Since ln(10) < 4, the decimal result has magnitude above 2^-55.
    // The radius is (3 * 192 + 1100 + 746) * 2^-192. Even twice that
    // divided by 2^-55 is below 2^-124, inside the 2^-122 bound for
    // rounding log10 in the CRlibm manual, section 5.1, page 71.
    // https://mirrors.nju.edu.cn/freebsd-ports/distfiles/crlibm/crlibm-1.0beta3.pdf
    debug_assert_eq!(
        lower,
        scaled.add(error).to_nearest(),
        "192-bit decimal logarithm interval must round uniquely"
    );
    lower
}

pub(crate) fn log10(x: f64) -> f64 {
    if !x.is_finite() || x <= 0.0 {
        return libm::log10(x);
    }
    if x == 1.0 {
        return 0.0;
    }
    let (sig, e) = decompose(x);
    fast(sig, e).unwrap_or_else(|| {
        let rounded = precise(sig, e);
        if x < 1.0 {
            -rounded
        } else {
            rounded
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_avoids_rounding_the_natural_log_first() {
        // MPFR at 256 bits, rounded once to binary64.
        for (x, bits) in [
            (1.328_125, 0x3fbf_8c96_8346_8191),
            (0.78, 0xbfbb_9fb0_2881_9b1b),
            (1.43, 0x3fc3_e20d_2066_bdee),
            (3.52, 0x3fe1_7d47_0a30_3bdb),
            (1.0_f64.next_down(), 0xbc8b_cb7b_1526_e50f),
            (1.0_f64.next_up(), 0x3c9b_cb7b_1526_e50d),
            (f64::from_bits(1), 0xc074_34e6_420f_4374),
            (f64::MIN_POSITIVE, 0xc073_3a71_46f7_2a42),
            (f64::MAX, 0x4073_4413_509f_79ff),
            // Too close to a rounding boundary for `fast`, and below one.
            // This one is from 80 decimal digits.
            (0.935_762_221_799_501_1, 0xbf9d_86c9_ff99_8a02),
        ] {
            assert_eq!(crate::raw::log10(x).to_bits(), bits, "{x}");
            let (s, e) = decompose(x);
            assert_eq!(precise(s, e).to_bits(), bits & !super::super::SIGN);
        }
    }

    /// The quick path gives up near a rounding boundary. Where it answers, it
    /// has to agree with the 192-bit one, and both signs have to give up.
    #[test]
    fn the_quick_and_the_precise_logarithm_agree() {
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut gave_up = [0; 2];
        for _ in 0..200_000 {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            // Any significand, with an exponent near one or anywhere.
            let bits = seed.rotate_left(17);
            let exponent = if bits & 1 == 0 {
                1021 + (bits >> 8) % 4
            } else {
                1 + (bits >> 8) % 2045
            };
            let x = f64::from_bits(exponent << 52 | seed >> 12);
            let (significand, power) = decompose(x);
            let expected = precise(significand, power);
            match fast(significand, power) {
                Some(value) => assert_eq!(value.abs().to_bits(), expected.to_bits(), "{x:e}"),
                None => gave_up[usize::from(x < 1.0)] += 1,
            }
            assert_eq!(log10(x).is_sign_negative(), x < 1.0, "{x:e}");
        }
        assert!(gave_up.iter().all(|count| *count > 0), "{gave_up:?}");
    }

    #[test]
    fn domain_and_powers_of_ten() {
        for x in [0.0, -0.0, -1.0, f64::NEG_INFINITY, f64::INFINITY, f64::NAN] {
            assert_eq!(log10(x).to_bits(), libm::log10(x).to_bits());
        }
        let mut x = 1.0;
        for n in 0..=22 {
            assert_eq!(log10(x).to_bits(), f64::from(n).to_bits());
            x *= 10.0;
        }
    }
}
