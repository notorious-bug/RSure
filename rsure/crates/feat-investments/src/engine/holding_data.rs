//! `Holding::HoldingData` (one day's figures a calculator produces) and the split ratio the
//! holding readers apply.
//!
//! `cost_basis_unknown` is not the same as a `None` `cost_basis`. `None` means "this calculation
//! produced nothing", and the materializer is right to leave an earlier figure standing. Unknown
//! means "this position contains a transfer, so no cost basis can be known here", and a stale
//! calculated figure has to go.

use chrono::NaiveDate;
use rust_decimal::Decimal;
use uuid::Uuid;

use kernel::money::round;

/// The scale of the `qty` columns on `holdings` and `trades` (`Security::Split::QTY_SCALE`).
pub const QTY_SCALE: u32 = 18;

// TODO(merge): use engine::split::Ratio. Same shape: a reduced fraction of i64 numerator and
// denominator, with the denominator positive.
/// New shares per old one, as a reduced fraction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ratio {
    numerator: i64,
    denominator: i64,
}

impl Ratio {
    /// One share stays one share: what an unsplit position multiplies by.
    pub const ONE: Ratio = Ratio {
        numerator: 1,
        denominator: 1,
    };

    /// `Rational(numerator, denominator)`, reduced. Panics on a non-positive part, as the
    /// `security_splits` validations do for stored splits.
    pub fn new(numerator: i64, denominator: i64) -> Ratio {
        assert!(numerator > 0, "a ratio's numerator is positive");
        assert!(denominator > 0, "a ratio's denominator is positive");
        let divisor = gcd(numerator, denominator);
        Ratio {
            numerator: numerator / divisor,
            denominator: denominator / divisor,
        }
    }

    pub fn numerator(self) -> i64 {
        self.numerator
    }

    pub fn denominator(self) -> i64 {
        self.denominator
    }

    pub fn is_one(self) -> bool {
        self.numerator == self.denominator
    }

    /// The product of two ratios, reduced: a `Rational` multiplied by another.
    pub fn times(self, other: Ratio) -> Ratio {
        Ratio::new(
            self.numerator * other.numerator,
            self.denominator * other.denominator,
        )
    }
}

fn gcd(a: i64, b: i64) -> i64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// A share count after a split of `ratio`: `Security::Split.scale`. Multiplying by the numerator
/// before dividing keeps it exact whenever the answer is, and rounds to the stored scale otherwise.
pub fn scale(qty: Decimal, ratio: Ratio) -> Decimal {
    round(
        qty * Decimal::from(ratio.numerator) / Decimal::from(ratio.denominator),
        QTY_SCALE,
    )
}

/// A share count before a split of `ratio`, or a per-share price after it: `Security::Split.unscale`.
pub fn unscale(qty: Decimal, ratio: Ratio) -> Decimal {
    round(
        qty * Decimal::from(ratio.denominator) / Decimal::from(ratio.numerator),
        QTY_SCALE,
    )
}

/// One day's holding figures. Calculators produce these; gapfill fills the days between them.
#[derive(Debug, Clone, PartialEq)]
pub struct HoldingData {
    pub account_id: Uuid,
    pub security_id: Uuid,
    pub date: NaiveDate,
    pub qty: Decimal,
    pub price: Decimal,
    pub currency: String,
    pub amount: Decimal,
    pub cost_basis: Option<Decimal>,
    pub cost_basis_unknown: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    #[test]
    fn ratio_is_reduced() {
        assert_eq!(Ratio::new(4, 2), Ratio::new(2, 1));
        assert!(Ratio::new(3, 3).is_one());
    }

    #[test]
    fn scale_is_exact_when_the_answer_is() {
        assert_eq!(scale(dec!(3), Ratio::new(1, 3)), dec!(1));
        assert_eq!(unscale(dec!(1), Ratio::new(1, 3)), dec!(3));
    }
}
