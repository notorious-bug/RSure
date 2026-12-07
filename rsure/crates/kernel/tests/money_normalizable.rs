//! `test/models/concerns/currency_normalizable_test.rb`, and `round`.

use kernel::money::{parse_currency, round};
use rust_decimal_macros::dec;

fn parse(value: &str) -> Option<String> {
    parse_currency(Some(value))
}

#[test]
fn parse_currency_normalizes_lowercase_to_uppercase() {
    assert_eq!(parse("usd").as_deref(), Some("USD"));
    assert_eq!(parse("eur").as_deref(), Some("EUR"));
    assert_eq!(parse("gbp").as_deref(), Some("GBP"));
}

#[test]
fn parse_currency_handles_whitespace() {
    assert_eq!(parse("  usd  ").as_deref(), Some("USD"));
    assert_eq!(parse("\teur\n").as_deref(), Some("EUR"));
}

#[test]
fn parse_currency_returns_nil_for_blank_values() {
    assert_eq!(parse_currency(None), None);
    assert_eq!(parse(""), None);
    assert_eq!(parse("   "), None);
}

#[test]
fn parse_currency_returns_nil_for_invalid_format() {
    assert_eq!(parse("US"), None); // too short
    assert_eq!(parse("USDD"), None); // too long
    assert_eq!(parse("123"), None); // numbers
    assert_eq!(parse("US1"), None); // mixed
}

/// XXX is ISO 4217's "no currency": three letters, but not valid for monetary operations.
#[test]
fn parse_currency_returns_nil_for_xxx() {
    assert_eq!(parse("XXX"), None);
    assert_eq!(parse("xxx"), None);
}

#[test]
fn parse_currency_returns_nil_for_unknown_three_letter_codes() {
    assert_eq!(parse("ZZZ"), None);
    assert_eq!(parse("ABC"), None);
}

#[test]
fn parse_currency_accepts_valid_iso_currencies() {
    for code in [
        "USD", "EUR", "GBP", "JPY", "CHF", "CAD", "AUD", "PLN", "SEK", "NOK",
    ] {
        assert_eq!(parse(code).as_deref(), Some(code));
    }
}

/// Ruby's `BigDecimal#round` and Postgres `ROUND` round halves away from zero; `round_dp` rounds them to even.
#[test]
fn round_rounds_halves_away_from_zero() {
    assert_eq!(round(dec!(2.5), 0), dec!(3));
    assert_eq!(round(dec!(-2.5), 0), dec!(-3));
    assert_eq!(round(dec!(0.125), 2), dec!(0.13));
    assert_eq!(round(dec!(2.675), 2), dec!(2.68));
    assert_eq!(round(dec!(-999.995), 2), dec!(-1000.00));
    assert_eq!(round(dec!(1.004), 2), dec!(1.00));
}
