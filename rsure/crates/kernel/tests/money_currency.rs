//! `test/lib/money/currency_test.rb`

use kernel::money::Currency;
use rust_decimal_macros::dec;

fn usd() -> &'static Currency {
    Currency::find("usd").unwrap()
}

#[test]
fn has_many_currencies() {
    assert!(Currency::all().len() > 100);
}

#[test]
fn can_test_equality_of_currencies() {
    assert_eq!(Currency::find("usd"), Currency::find("USD"));
    assert_ne!(Currency::find("usd"), Currency::find("eur"));
}

#[test]
fn unknown_currencies_are_not_found() {
    assert!(Currency::find("zzz").is_none());
}

#[test]
fn can_get_metadata_about_a_currency() {
    let currency = usd();
    assert_eq!(currency.iso_code, "USD");
    assert_eq!(currency.name, "United States Dollar");
    assert_eq!(currency.symbol, "$");
    assert_eq!(currency.priority, 1);
    assert_eq!(currency.minor_unit, "Cent");
    assert_eq!(currency.minor_unit_conversion, 100);
    assert_eq!(currency.smallest_denomination, Some(1));
    assert_eq!(currency.separator, ".");
    assert_eq!(currency.delimiter, ",");
    assert_eq!(currency.default_format, "%u%n");
    assert_eq!(currency.default_precision, 2);
}

#[test]
fn step_returns_the_smallest_value_of_the_currency() {
    assert_eq!(usd().step(), dec!(0.01));
}

#[test]
fn ethereum_uses_wei_native_scale() {
    let eth = Currency::find("eth").unwrap();
    assert_eq!(eth.name, "Ethereum");
    assert_eq!(eth.iso_code, "ETH");
    assert_eq!(eth.symbol, "Ξ");
    assert_eq!(eth.minor_unit, "Wei");
    assert_eq!(eth.minor_unit_conversion, 1_000_000_000_000_000_000);
    assert_eq!(eth.default_precision, 8);
}

#[test]
fn ethereum_step_represents_display_precision() {
    assert_eq!(Currency::find("eth").unwrap().step(), dec!(0.00000001));
}
