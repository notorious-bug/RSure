//! `test/lib/money_test.rb`: arithmetic, comparison and strict-currency behaviour.
//! Formatting is in `money_formatting.rs`, conversion in `fx_*.rs`.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Mutex, MutexGuard};

use kernel::money::{CurrencyMismatchError, Money};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

/// The strict-currency switch and the mismatch memory are process-wide.
static GLOBAL_STATE: Mutex<()> = Mutex::new(());

fn global_state() -> MutexGuard<'static, ()> {
    GLOBAL_STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn usd(amount: Decimal) -> Money {
    Money::new(amount, "usd")
}

#[test]
fn can_create_with_custom_currency() {
    let values = [
        Money::new(dec!(1000), "EUR"),
        Money::new(dec!(1000), "eur"),
        Money::new(dec!(1000), "Eur"),
    ];
    for value in values {
        assert_eq!(value.currency().iso_code, "EUR");
    }
}

#[test]
fn an_unknown_currency_is_an_error() {
    assert!(Money::try_new(dec!(1), "ZZZ").is_err());
}

#[test]
fn equality_tests_amount_and_currency() {
    assert_eq!(usd(dec!(1000)), usd(dec!(1000)));
    assert_ne!(usd(dec!(1000)), usd(dec!(1001)));
    assert_ne!(usd(dec!(1000)), Money::new(dec!(1000), "eur"));
}

#[test]
fn can_compare_with_zero_numeric() {
    assert!(usd(dec!(0)) == Decimal::ZERO);
}

#[test]
fn can_negate() {
    assert_eq!(-usd(dec!(1000)), usd(dec!(-1000)));
}

#[test]
fn can_use_comparison_operators() {
    assert!(usd(dec!(1000)) > usd(dec!(999)));
    assert!(usd(dec!(1000)) >= usd(dec!(1000)));
    assert!(usd(dec!(1000)) < usd(dec!(1001)));
    assert!(usd(dec!(1000)) <= usd(dec!(1000)));
}

#[test]
fn can_add_and_subtract() {
    assert_eq!(usd(dec!(1000)) + usd(dec!(1000)), usd(dec!(2000)));
    assert_eq!(usd(dec!(1000)) + dec!(1000), usd(dec!(2000)));
    assert_eq!(usd(dec!(1000)) - usd(dec!(1000)), usd(dec!(0)));
    assert_eq!(usd(dec!(1000)) - dec!(1000), usd(dec!(0)));
}

/// Money times Money does not compile, which is the Rust form of Sure's TypeError.
#[test]
fn can_multiply() {
    assert_eq!(usd(dec!(1000)) * dec!(2), usd(dec!(2000)));
}

/// Dividing a number by Money does not compile, which is the Rust form of Sure's TypeError.
#[test]
fn can_divide() {
    assert_eq!(usd(dec!(1000)) / dec!(2), usd(dec!(500)));
    assert_eq!(usd(dec!(1000)) / usd(dec!(500)), dec!(2));
}

fn drop_result<T>(_: T) {}

fn mismatch(operation: impl FnOnce()) -> CurrencyMismatchError {
    let payload =
        catch_unwind(AssertUnwindSafe(operation)).expect_err("mixing currencies must raise");
    *payload
        .downcast::<CurrencyMismatchError>()
        .expect("the panic carries a CurrencyMismatchError")
}

#[test]
fn mixing_currencies_raises_in_strict_mode() {
    let _state = global_state();
    let usd = usd(dec!(200));
    let eur = Money::new(dec!(180), "eur");

    assert!(
        Money::strict_currency(),
        "development and test run in strict mode"
    );

    let errors = [
        ("+", mismatch(|| drop_result(usd + eur))),
        ("-", mismatch(|| drop_result(usd - eur))),
        ("/", mismatch(|| drop_result(usd / eur))),
        ("<=>", mismatch(|| drop_result(usd.partial_cmp(&eur)))),
        (">", mismatch(|| drop_result(usd > eur))),
        ("<", mismatch(|| drop_result(usd < eur))),
        (">=", mismatch(|| drop_result(usd >= eur))),
        ("<=", mismatch(|| drop_result(usd <= eur))),
    ];
    for (name, error) in errors {
        assert_eq!(error.left_currency, "USD", "{name} must not mix currencies");
        assert_eq!(
            error.right_currency, "EUR",
            "{name} must not mix currencies"
        );
    }
}

#[test]
fn amounts_in_different_currencies_are_not_equal_without_raising() {
    let _state = global_state();
    assert_ne!(usd(dec!(100)), Money::new(dec!(100), "eur"));
    assert!(!(usd(dec!(100)) == Money::new(dec!(100), "eur")));
}

#[test]
fn same_currency_and_numeric_operands_are_unaffected_by_strict_mode() {
    let _state = global_state();
    let eur = |amount| Money::new(amount, "eur");
    assert_eq!(eur(dec!(380)), eur(dec!(200)) + eur(dec!(180)));
    assert_eq!(eur(dec!(20)), eur(dec!(200)) - dec!(180));
    assert!(eur(dec!(1)) > Decimal::ZERO);
}

#[test]
fn outside_strict_mode_a_mismatch_is_reported_once_per_call_site_and_keeps_the_legacy_result() {
    let _state = global_state();
    let strict = Money::strict_currency();
    Money::set_strict_currency(false);
    Money::reset_reported_mismatches();

    let mut results = Vec::new();
    for _ in 0..3 {
        results.push(usd(dec!(200)) - Money::new(dec!(180), "eur"));
    }
    let reports = Money::reported_mismatches();

    Money::set_strict_currency(strict);
    Money::reset_reported_mismatches();
    assert_eq!(results, vec![usd(dec!(20)); 3]);
    assert_eq!(reports, 1);
}

#[test]
fn mismatch_reports_keep_coming_once_the_per_process_memory_is_full() {
    let _state = global_state();
    Money::reset_reported_mismatches();
    for i in 0..Money::REPORTED_MISMATCHES_LIMIT {
        assert!(Money::first_mismatch_report(&format!("-|USD|EUR|site {i}")));
    }

    assert!(
        Money::first_mismatch_report("-|USD|EUR|a new call site"),
        "a new call site must still be reported"
    );
    assert!(!Money::first_mismatch_report("-|USD|EUR|a new call site"));
    Money::reset_reported_mismatches();
}

#[test]
fn operator_order_does_not_matter() {
    assert_eq!(usd(dec!(1000)) + dec!(1000), dec!(1000) + usd(dec!(1000)));
    assert_eq!(usd(dec!(1000)) - dec!(1000), dec!(1000) - usd(dec!(1000)));
    assert_eq!(usd(dec!(1000)) * dec!(2), dec!(2) * usd(dec!(1000)));
}

#[test]
fn can_get_absolute_value() {
    assert_eq!(usd(dec!(1000)).abs(), usd(dec!(1000)));
    assert_eq!(usd(dec!(-1000)).abs(), usd(dec!(1000)));
}

#[test]
fn can_test_if_zero() {
    assert!(usd(dec!(0)).is_zero());
    assert!(!usd(dec!(1000)).is_zero());
}

#[test]
fn can_test_if_negative() {
    assert!(usd(dec!(-1000)).is_negative());
    assert!(!usd(dec!(1000)).is_negative());
}

#[test]
fn can_test_if_positive() {
    assert!(usd(dec!(1000)).is_positive());
    assert!(!usd(dec!(-1000)).is_positive());
}

#[test]
fn rounds_for_display_using_currency_precision() {
    assert_eq!(usd(dec!(1000.9)), usd(dec!(1000.899)).for_display());
    assert_eq!(
        Money::new(dec!(1001), "jpy"),
        Money::new(dec!(1000.6), "jpy").for_display()
    );
}
