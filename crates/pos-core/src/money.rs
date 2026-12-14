//! Exact integer centavo money representation and legacy float rounding.

use std::fmt;
use std::iter::Sum;
use std::ops::{Add, AddAssign, Neg, Sub, SubAssign};

use serde::{Deserialize, Serialize};

/// Exact currency amount stored in integer centavos (`$59.00` == `Money(5900)`).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Money(pub i64);

impl Money {
    pub const ZERO: Self = Self(0);

    #[inline]
    pub const fn from_cents(cents: i64) -> Self {
        Self(cents)
    }

    #[inline]
    pub const fn cents(self) -> i64 {
        self.0
    }

    /// Converts a legacy Firebird 32-bit `FLOAT` value into exact centavos.
    ///
    /// Widens to `f64` before scaling and rounding to eliminate IEEE-754 `f32`
    /// fractional drift (e.g. `45855.77931213379_f32` -> `4585578`).
    #[inline]
    pub fn from_legacy_f32(value: f32) -> Self {
        Self(((value as f64) * 100.0).round() as i64)
    }

    /// Converts an `f64` monetary amount into exact centavos with nearest rounding.
    #[inline]
    pub fn from_f64(value: f64) -> Self {
        Self((value * 100.0).round() as i64)
    }

    /// Computes the discount amount for `bps` basis points (100 bps = 1.00%, max 10_000)
    /// using half-up centavo rounding away from zero.
    #[inline]
    pub fn discount_amount_bps(self, bps: u16) -> Self {
        let clamped_bps = i128::from(bps.min(10_000));
        let abs_cents = i128::from(self.0).abs();
        let rounded = (abs_cents * clamped_bps + 5_000) / 10_000;
        let signed = if self.0 < 0 { -rounded } else { rounded };
        Self(signed as i64)
    }

    /// Returns the net amount after subtracting `bps` basis points with half-up rounding.
    #[inline]
    pub fn apply_discount_bps(self, bps: u16) -> Self {
        Self(self.0 - self.discount_amount_bps(bps).0)
    }

    #[inline]
    pub const fn checked_add(self, rhs: Self) -> Option<Self> {
        match self.0.checked_add(rhs.0) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }

    #[inline]
    pub const fn checked_sub(self, rhs: Self) -> Option<Self> {
        match self.0.checked_sub(rhs.0) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }

    #[inline]
    pub const fn saturating_add(self, rhs: Self) -> Self {
        Self(self.0.saturating_add(rhs.0))
    }

    #[inline]
    pub const fn saturating_sub(self, rhs: Self) -> Self {
        Self(self.0.saturating_sub(rhs.0))
    }

    #[inline]
    pub const fn checked_mul_qty(self, qty: i64) -> Option<Self> {
        match self.0.checked_mul(qty) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }

    #[inline]
    pub const fn abs(self) -> Self {
        Self(self.0.abs())
    }

    /// Formats the amount as plain decimal string without currency symbol (e.g. `59.00`).
    pub fn to_decimal_string(self) -> String {
        let sign = if self.0 < 0 { "-" } else { "" };
        let abs = self.0.unsigned_abs();
        format!("{sign}{}.{:02}", abs / 100, abs % 100)
    }
}

impl fmt::Display for Money {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sign = if self.0 < 0 { "-" } else { "" };
        let abs = self.0.unsigned_abs();
        write!(f, "{sign}${}.{:02}", abs / 100, abs % 100)
    }
}

impl Add for Money {
    type Output = Self;

    #[inline]
    fn add(self, rhs: Self) -> Self::Output {
        Self(self.0 + rhs.0)
    }
}

impl AddAssign for Money {
    #[inline]
    fn add_assign(&mut self, rhs: Self) {
        self.0 += rhs.0;
    }
}

impl Sub for Money {
    type Output = Self;

    #[inline]
    fn sub(self, rhs: Self) -> Self::Output {
        Self(self.0 - rhs.0)
    }
}

impl SubAssign for Money {
    #[inline]
    fn sub_assign(&mut self, rhs: Self) {
        self.0 -= rhs.0;
    }
}

impl Neg for Money {
    type Output = Self;

    #[inline]
    fn neg(self) -> Self::Output {
        Self(-self.0)
    }
}

impl Sum for Money {
    fn sum<I: Iterator<Item = Self>>(iter: I) -> Self {
        Self(iter.map(|m| m.0).sum())
    }
}

#[cfg(test)]
mod tests {
    use super::Money;

    #[test]
    fn legacy_f32_rounding_eliminates_drift() {
        let legacy: f32 = 45855.77931213379_f64 as f32;
        assert_eq!(Money::from_legacy_f32(legacy), Money(4_585_578));
        assert_eq!(Money::from_legacy_f32(59.00_f32), Money(5900));
        assert_eq!(Money::from_legacy_f32(19.99_f32), Money(1999));
    }

    #[test]
    fn arithmetic_and_display() {
        let a = Money(5900);
        let b = Money(1250);
        assert_eq!(a + b, Money(7150));
        assert_eq!(a - b, Money(4650));
        assert_eq!(b - a, Money(-4650));
        assert_eq!(a.to_string(), "$59.00");
        assert_eq!((b - a).to_string(), "-$46.50");
        assert_eq!(a.to_decimal_string(), "59.00");
        assert_eq!(a.checked_mul_qty(3), Some(Money(17700)));
    }

    #[test]
    fn discount_bps_half_up_rounding() {
        // $10.10 * 5% = $0.505 -> rounds half-up to $0.51 -> net $9.59
        let price = Money(1010);
        assert_eq!(price.discount_amount_bps(500), Money(51));
        assert_eq!(price.apply_discount_bps(500), Money(959));

        // $10.05 * 5% = $0.5025 -> rounds to $0.50 -> net $9.55
        assert_eq!(Money(1005).apply_discount_bps(500), Money(955));
    }
}
