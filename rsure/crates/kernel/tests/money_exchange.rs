//! Port of the conversion tests in `test/lib/money_test.rb`. Sure stubs `ExchangeRate`; here the
//! rate comes from a stored row (or none), which is the same seam.

use chrono::NaiveDate;
use kernel::fx;
use kernel::money::{ConversionError, ExchangeError, Money};
use kernel::test_support::{self, TestDb};
use rust_decimal_macros::dec;

fn today() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, 7).unwrap()
}

async fn db_with_rate(from: &str, to: &str, rate: rust_decimal::Decimal) -> TestDb {
    let db = test_support::test_db().await;
    sqlx::query(
        "INSERT INTO exchange_rates (from_currency, to_currency, date, rate, created_at, updated_at)
         VALUES ($1, $2, $3, $4, now(), now())",
    )
    .bind(from)
    .bind(to)
    .bind(today())
    .bind(rate)
    .execute(&*db)
    .await
    .unwrap();
    db
}

fn conversion_error(result: Result<Money, ExchangeError>) -> ConversionError {
    match result {
        Err(ExchangeError::Conversion(error)) => error,
        other => panic!("expected a ConversionError, got {other:?}"),
    }
}

#[tokio::test]
async fn converts_currency_when_rate_available() {
    let db = db_with_rate("USD", "EUR", dec!(1.2)).await;

    let converted = Money::new(dec!(1000), "USD")
        .exchange_to(&db, "EUR", today(), None)
        .await
        .unwrap();

    assert_eq!(converted, Money::new(dec!(1200.0), "EUR"));
    assert_eq!(
        fx::convert(&db, Money::new(dec!(1000), "USD"), "EUR", today())
            .await
            .unwrap(),
        converted
    );
}

#[tokio::test]
async fn raises_when_no_conversion_rate_available_and_no_fallback_provided() {
    let db = test_support::test_db().await;

    let result = Money::new(dec!(1000), "USD")
        .exchange_to(&db, "JPY", today(), None)
        .await;

    conversion_error(result);
}

#[test]
fn conversion_error_names_the_currency_pair_and_date_it_failed_on() {
    let error = ConversionError {
        from_currency: "EUR".into(),
        to_currency: "UAH".into(),
        date: NaiveDate::from_ymd_opt(2026, 9, 10).unwrap(),
    };

    assert_eq!(
        error.to_string(),
        "Couldn't find exchange rate from EUR to UAH on 2026-09-10"
    );
}

#[tokio::test]
async fn conversion_error_raised_by_exchange_to_carries_a_descriptive_message() {
    let db = test_support::test_db().await;
    let date = NaiveDate::from_ymd_opt(2026, 9, 10).unwrap();

    let error = conversion_error(
        Money::new(dec!(1000), "USD")
            .exchange_to(&db, "JPY", date, None)
            .await,
    );

    assert_eq!(
        error.to_string(),
        "Couldn't find exchange rate from USD to JPY on 2026-09-10"
    );
    assert_eq!(
        (
            error.from_currency.as_str(),
            error.to_currency.as_str(),
            error.date
        ),
        ("USD", "JPY", date)
    );
}

#[tokio::test]
async fn uses_custom_rate_when_provided() {
    // The database holds a different rate; the custom one must win.
    let db = db_with_rate("USD", "JPY", dec!(999)).await;

    let converted = Money::new(dec!(1000), "USD")
        .exchange_to(&db, "JPY", today(), Some(dec!(1.25)))
        .await
        .unwrap();

    assert_eq!(converted, Money::new(dec!(1250), "JPY"));
}

#[tokio::test]
async fn raises_error_when_custom_rate_is_invalid() {
    let db = db_with_rate("USD", "JPY", dec!(150)).await;

    for rate in [dec!(0), dec!(-1)] {
        let result = Money::new(dec!(1000), "USD")
            .exchange_to(&db, "JPY", today(), Some(rate))
            .await;
        conversion_error(result);
    }
}

#[tokio::test]
async fn exchanging_into_the_same_currency_needs_no_rate() {
    let db = test_support::test_db().await;

    let same = Money::new(dec!(12.5), "USD")
        .exchange_to(&db, "USD", today(), None)
        .await
        .unwrap();

    assert_eq!(same, Money::new(dec!(12.5), "USD"));
}

#[tokio::test]
async fn exchanging_into_an_unknown_currency_is_an_error_not_a_panic() {
    let db = test_support::test_db().await;

    let result = Money::new(dec!(1), "USD")
        .exchange_to(&db, "XXQ", today(), None)
        .await;

    assert!(matches!(result, Err(ExchangeError::UnknownCurrency(_))));
}
