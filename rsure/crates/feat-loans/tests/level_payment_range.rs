//! RSure addition (not a Sure test): a Decimal holds less than a BigDecimal, so the growth factor
//! of the longest, dearest loan Sure accepts (100% over 1,200 periods) must not overflow.
mod common;

use common::dec;
use feat_loans::engine::amortization_math::{LevelPaymentArgs, level_payment};

#[test]
fn a_growth_factor_beyond_decimal_range_sizes_the_payment_as_interest_alone() {
    let payment = level_payment(LevelPaymentArgs {
        balance: dec("100000"),
        monthly_rate: dec("100") / dec("100") / dec("12"),
        remaining_payments: 1200,
        currency_precision: 2,
        first_period_interest: None,
    });

    assert_eq!(dec("8333.33"), payment);
}

#[test]
fn a_resize_beyond_decimal_range_does_not_panic() {
    let payment = level_payment(LevelPaymentArgs {
        balance: dec("100000"),
        monthly_rate: dec("1") / dec("12"),
        remaining_payments: 1200,
        currency_precision: 2,
        first_period_interest: Some(dec("8333.33")),
    });

    assert!(payment > dec("8333"));
}
