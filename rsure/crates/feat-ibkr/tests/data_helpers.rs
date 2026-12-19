// Port of test/models/ibkr_account/data_helpers_test.rb.

use feat_ibkr::data_helpers::parse_decimal;
use rust_decimal_macros::dec;

#[test]
fn parse_decimal_returns_nil_for_nil_input() {
    assert_eq!(parse_decimal(None), None);
}

#[test]
fn parse_decimal_returns_nil_for_blank_string() {
    assert_eq!(parse_decimal(Some("")), None);
    assert_eq!(parse_decimal(Some("   ")), None);
}

#[test]
fn parse_decimal_returns_nil_for_dash_placeholder() {
    assert_eq!(parse_decimal(Some("-")), None);
}

#[test]
fn parse_decimal_converts_parentheses_notation_to_negative() {
    assert_eq!(parse_decimal(Some("(1234.56)")), Some(dec!(-1234.56)));
}

#[test]
fn parse_decimal_converts_parentheses_notation_with_comma_separated_number() {
    assert_eq!(parse_decimal(Some("(1,234.56)")), Some(dec!(-1234.56)));
}

#[test]
fn parse_decimal_strips_commas_from_positive_numbers() {
    assert_eq!(parse_decimal(Some("1,234.56")), Some(dec!(1234.56)));
}

#[test]
fn parse_decimal_parses_plain_decimal_string() {
    assert_eq!(parse_decimal(Some("3351.00")), Some(dec!(3351.00)));
}

#[test]
fn parse_decimal_returns_nil_for_empty_parentheses() {
    assert_eq!(parse_decimal(Some("()")), None);
}

#[test]
fn parse_decimal_returns_nil_for_unclosed_parenthesis() {
    assert_eq!(parse_decimal(Some("(123")), None);
}

#[test]
fn parse_decimal_returns_nil_for_non_numeric_string() {
    assert_eq!(parse_decimal(Some("N/A")), None);
    assert_eq!(parse_decimal(Some("not_a_number")), None);
}
