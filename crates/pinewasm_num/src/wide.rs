//! Two-component arithmetic for range reduction and polynomial evaluation.
//! Each pair stores the rounded leading value and its low-order correction.
//! The kernels keep operands away from overflow and underflow.

#[derive(Clone, Copy)]
pub(crate) struct Pair(pub f64, pub f64);

impl Pair {
    #[inline]
    pub fn sum(a: f64, b: f64) -> Self {
        let high = a + b;
        let right = high - a;
        Self(high, (a - (high - right)) + (b - right))
    }

    /// Dekker product. Split the operands before multiplication so the
    /// result does not depend on whether the platform has a fused operation.
    #[inline]
    pub fn product(a: f64, b: f64) -> Self {
        fn split(x: f64) -> (f64, f64) {
            let c = 134_217_729.0 * x;
            let top = c - (c - x);
            (top, x - top)
        }
        let (a_high, a_low) = split(a);
        let (b_high, b_low) = split(b);
        let high = a * b;
        let low = (((a_high * b_high - high) + a_high * b_low) + a_low * b_high) + a_low * b_low;
        Self(high, low)
    }

    #[inline]
    pub fn plus(self, other: Self) -> Self {
        let Self(high, low) = Self::sum(self.0, other.0);
        Self::sum(high, low + (self.1 + other.1))
    }

    #[inline]
    pub fn times(self, other: Self) -> Self {
        let Self(high, low) = Self::product(self.0, other.0);
        Self::sum(high, low + (self.0 * other.1 + self.1 * other.0))
    }

    #[inline]
    pub fn negative(self) -> Self {
        Self(-self.0, -self.1)
    }
}
