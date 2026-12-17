//! Sure: test/models/loan/extra_repayment_test.rb
//!
//! The Extra repayments tab's input. Pure: no ledger is read.

mod common;

use common::dec;
use feat_loans::engine::extra_repayment::ExtraRepayment;

fn t(key: &str) -> String {
    kernel::i18n::ensure_loaded();
    kernel::i18n::t(key)
}

/// The messages refused on `field`, as ActiveModel's `errors[field]` gives them.
fn errors_on(extra: &ExtraRepayment, field: &str) -> Vec<String> {
    extra
        .errors()
        .iter()
        .filter(|error| error.field == field)
        .map(|error| error.message.clone())
        .collect()
}

/// Sure: test/models/loan/extra_repayment_test.rb: "a blank or zero amount is no extra, and no error"
#[test]
fn a_blank_or_zero_amount_is_no_extra_and_no_error() {
    // Blank and zero both mean "no extra": the tab then shows the loan without one.
    for input in [None, Some(""), Some("  "), Some("0"), Some("0.00")] {
        let extra = ExtraRepayment::new(input, "USD", None);

        assert!(extra.is_valid(), "{input:?} is not an error");
        assert!(!extra.applied(), "{input:?} applies no extra");
        assert_eq!(extra.amount(), None);
    }
}

/// Sure: test/models/loan/extra_repayment_test.rb: "a negative or non-numeric amount is refused, not coerced"
#[test]
fn a_negative_or_non_numeric_amount_is_refused_not_coerced() {
    // A negative extra would shrink each repayment and manufacture a balloon; it is refused rather
    // than coerced to zero or to its absolute value.
    for input in ["-1", "-0.01", "abc", "12abc", "1e3", "Infinity", "NaN"] {
        let extra = ExtraRepayment::new(Some(input), "USD", None);

        assert!(!extra.is_valid(), "{input:?} must be refused");
        assert!(!extra.applied());
        assert_eq!(extra.amount(), None);
        assert_eq!(
            errors_on(&extra, "amount"),
            vec![t("loans.tabs.extra_repayments.invalid_amount")]
        );
    }
}

/// Sure: test/models/loan/extra_repayment_test.rb: "the smallest positive amount applies"
#[test]
fn the_smallest_positive_amount_applies() {
    let extra = ExtraRepayment::new(Some("0.01"), "USD", None);

    assert!(extra.is_valid());
    assert!(extra.applied());
    assert_eq!(extra.amount(), Some(dec("0.01")));
}

/// Sure: test/models/loan/extra_repayment_test.rb: "an amount keeps what was typed for the field"
#[test]
fn an_amount_keeps_what_was_typed_for_the_field() {
    assert_eq!(
        ExtraRepayment::new(Some(" 250.50 "), "USD", None).input(),
        "250.50"
    );
    assert_eq!(ExtraRepayment::new(Some("abc"), "USD", None).input(), "abc");
}

/// Sure: test/models/loan/extra_repayment_test.rb: "an amount is taken to the currency's precision"
#[test]
fn an_amount_is_taken_to_the_currency_s_precision() {
    // More decimals than the currency has would ask the engine for a repayment nobody can pay.
    assert_eq!(
        ExtraRepayment::new(Some("10.125"), "USD", None).amount(),
        Some(dec("10.13"))
    );
    assert!(!ExtraRepayment::new(Some("0.004"), "USD", None).applied());
    assert_eq!(
        ExtraRepayment::new(Some("10.4"), "JPY", None).amount(),
        Some(dec("10"))
    );
}

/// Sure: test/models/loan/extra_repayment_test.rb: "blank frequency is monthly, and each offered frequency is accepted"
#[test]
fn blank_frequency_is_monthly_and_each_offered_frequency_is_accepted() {
    // Blank is monthly, the tab's default, so a form submitted before the choice existed models what
    // it always did.
    assert_eq!(
        ExtraRepayment::new(Some("100"), "USD", None).frequency(),
        "monthly"
    );
    assert_eq!(
        ExtraRepayment::new(Some("100"), "USD", Some("")).frequency(),
        "monthly"
    );

    for frequency in ["weekly", "fortnightly", "monthly"] {
        let extra = ExtraRepayment::new(Some("100"), "USD", Some(frequency));

        assert!(extra.is_valid(), "{frequency}");
        assert!(extra.applied(), "{frequency}");
        assert_eq!(extra.frequency(), frequency);
    }
}

/// Sure: test/models/loan/extra_repayment_test.rb: "a frequency the form does not offer is refused, not coerced"
#[test]
fn a_frequency_the_form_does_not_offer_is_refused_not_coerced() {
    // Anything the select does not offer is refused, not read as monthly: that would quote a figure
    // for a schedule nobody chose.
    for input in ["daily", "Weekly", "weekly ", "yearly"] {
        let extra = ExtraRepayment::new(Some("100"), "USD", Some(input));

        assert!(!extra.is_valid(), "{input:?} must be refused");
        assert!(!extra.applied());
        assert_eq!(
            errors_on(&extra, "frequency"),
            vec![t("loans.tabs.extra_repayments.invalid_frequency")]
        );
    }
}
