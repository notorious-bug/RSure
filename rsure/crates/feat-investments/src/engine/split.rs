//! A change in a security's share count that no trade made, and the exact
//! arithmetic that applies it to quantities. Port of the pure parts of Sure's
//! `Security::Split`.
//!
//! A 2-for-1 split turns 10 shares into 20 on its ex-date; the money invested
//! does not change, so cost per share moves by the inverse of the ratio.

use rust_decimal::Decimal;
use thiserror::Error;

use kernel::money::round;

/// The scale of the `qty` columns on `holdings` and `trades`. Anything finer
/// is a number no position can actually be in.
pub const QTY_SCALE: u32 = 18;

/// New shares per old, as a reduced fraction with a positive denominator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Ratio {
    numerator: i64,
    denominator: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SplitError {
    #[error("numerator must be greater than 0")]
    NumeratorNotPositive,
    #[error("denominator must be greater than 0")]
    DenominatorNotPositive,
    #[error("denominator must be other than {numerator}")]
    ChangesShareCount { numerator: i64 },
    #[error("denominator must not be zero")]
    ZeroDenominator,
    #[error("split ratio does not fit in 64 bits")]
    Overflow,
}

impl Ratio {
    /// One share stays one share: what an unsplit position multiplies by.
    pub const ONE: Ratio = Ratio {
        numerator: 1,
        denominator: 1,
    };

    pub fn is_one(&self) -> bool {
        self.numerator == self.denominator
    }

    /// Reduces `numerator / denominator` by their gcd, keeping the sign on the
    /// numerator. Fails when the denominator is zero, as Ruby's `Rational` does.
    pub fn new(numerator: i64, denominator: i64) -> Result<Self, SplitError> {
        if denominator == 0 {
            return Err(SplitError::ZeroDenominator);
        }
        reduced(i128::from(numerator), i128::from(denominator))
    }

    pub fn numerator(&self) -> i64 {
        self.numerator
    }

    pub fn denominator(&self) -> i64 {
        self.denominator
    }

    /// The product of two ratios, reduced. Fails when a term leaves 64 bits.
    pub fn checked_mul(self, other: Ratio) -> Result<Ratio, SplitError> {
        reduced(
            i128::from(self.numerator) * i128::from(other.numerator),
            i128::from(self.denominator) * i128::from(other.denominator),
        )
    }
}

/// # Panics
///
/// Panics when the reduced product leaves 64 bits. Use
/// [`Ratio::checked_mul`] for input that can be that large.
impl std::ops::Mul for Ratio {
    type Output = Ratio;

    fn mul(self, other: Ratio) -> Ratio {
        self.checked_mul(other)
            .expect("split ratio product fits in 64 bits")
    }
}

/// Checks the two terms the way Sure's model validations do: both positive,
/// and not one-for-one. Returns the first rule that fails.
pub fn validate_terms(numerator: i64, denominator: i64) -> Result<Ratio, SplitError> {
    if numerator <= 0 {
        return Err(SplitError::NumeratorNotPositive);
    }
    if denominator <= 0 {
        return Err(SplitError::DenominatorNotPositive);
    }
    if numerator == denominator {
        return Err(SplitError::ChangesShareCount { numerator });
    }
    Ratio::new(numerator, denominator)
}

/// A share count after a split of `ratio`. Multiplying by the numerator and
/// then dividing by the denominator is exact whenever the answer is; when it
/// is not, the result is rounded to the stored scale.
pub fn scale(qty: Decimal, ratio: Ratio) -> Decimal {
    round(
        qty * Decimal::from(ratio.numerator) / Decimal::from(ratio.denominator),
        QTY_SCALE,
    )
}

/// The inverse of [`scale`].
pub fn unscale(qty: Decimal, ratio: Ratio) -> Decimal {
    round(
        qty * Decimal::from(ratio.denominator) / Decimal::from(ratio.numerator),
        QTY_SCALE,
    )
}

/// Reduces `numerator / denominator`, with `denominator` non-zero, and moves
/// the sign onto the numerator.
fn reduced(numerator: i128, denominator: i128) -> Result<Ratio, SplitError> {
    let sign = if denominator < 0 { -1 } else { 1 };
    let (numerator, denominator) = (numerator * sign, denominator * sign);
    let divisor = gcd(numerator.unsigned_abs(), denominator.unsigned_abs());
    let divisor = i128::try_from(divisor).map_err(|_| SplitError::Overflow)?;
    Ok(Ratio {
        numerator: i64::try_from(numerator / divisor).map_err(|_| SplitError::Overflow)?,
        denominator: i64::try_from(denominator / divisor).map_err(|_| SplitError::Overflow)?,
    })
}

fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}
