//! Port of Sure's test/helpers/securities_helper_test.rb and test/helpers/portfolios_helper_test.rb.
//!
//! The helpers return the markup or path a view renders; the tests assert on the same text the
//! Ruby ones do.

use feat_investments::investment::portfolio_sections::{holdings_aria_sort, holdings_sort_link};
use feat_investments::security::current_price_with_quote;
use kernel::money::Money;
use rust_decimal_macros::dec;

fn usd(amount: rust_decimal::Decimal) -> Money {
    Money::new(amount, "USD")
}

fn eur(amount: rust_decimal::Decimal) -> Money {
    Money::new(amount, "EUR")
}

/// Sure: test/helpers/securities_helper_test.rb: "shows the converted price with the quote beside it"
#[test]
fn shows_the_converted_price_with_the_quote_beside_it() {
    let quote = usd(dec!(200));
    let converted = eur(dec!(180));

    let html = current_price_with_quote(Some(&quote), Some(&converted)).expect("a quote is shown");

    assert!(html.contains(&eur(dec!(180)).format()));
    assert!(html.contains(&format!("({})", usd(dec!(200)).format())));
}

/// Sure: test/helpers/securities_helper_test.rb: "shows only the quote when it is in the currency asked for"
#[test]
fn shows_only_the_quote_when_it_is_in_the_currency_asked_for() {
    let quote = usd(dec!(200));
    let converted = usd(dec!(200));

    assert_eq!(
        Some(usd(dec!(200)).format()),
        current_price_with_quote(Some(&quote), Some(&converted))
    );
}

/// Sure: test/helpers/securities_helper_test.rb: "shows only the quote, under its own currency, without a rate"
#[test]
fn shows_only_the_quote_under_its_own_currency_without_a_rate() {
    let quote = usd(dec!(200));

    assert_eq!(
        Some(usd(dec!(200)).format()),
        current_price_with_quote(Some(&quote), None)
    );
}

/// Sure: test/helpers/securities_helper_test.rb: "shows nothing without a quote"
#[test]
fn shows_nothing_without_a_quote() {
    let converted = eur(dec!(180));

    assert_eq!(None, current_price_with_quote(None, Some(&converted)));
}

/// Sure: test/helpers/portfolios_helper_test.rb: "a holdings header flips its own direction and opens another column on its natural one"
#[test]
fn a_holdings_header_flips_its_own_direction_and_opens_another_column_on_its_natural_one() {
    assert_eq!(
        "/portfolio?dir=asc&sort=value",
        holdings_sort_link("value", "value", "desc")
    );
    assert_eq!(
        "/portfolio?dir=desc&sort=value",
        holdings_sort_link("value", "value", "asc")
    );
    assert_eq!(
        "/portfolio?dir=asc&sort=name",
        holdings_sort_link("name", "value", "desc")
    );
    assert_eq!(
        "/portfolio?dir=desc&sort=weight",
        holdings_sort_link("weight", "value", "desc")
    );
}

/// Sure: test/helpers/portfolios_helper_test.rb: "only the active holdings column carries an aria-sort value"
#[test]
fn only_the_active_holdings_column_carries_an_aria_sort_value() {
    assert_eq!(
        Some("ascending"),
        holdings_aria_sort(Some("name"), "name", "asc")
    );
    assert_eq!(
        Some("descending"),
        holdings_aria_sort(Some("name"), "name", "desc")
    );
    assert_eq!(None, holdings_aria_sort(Some("value"), "name", "asc"));
    assert_eq!(None, holdings_aria_sort(None, "name", "asc"));
}
