//! The stored-rate lookup and `Money::exchange_to` on the caller's own connection. Not a port of a
//! Sure test: Rails reads through the one connection a request holds, so a rate or a conversion
//! inside a transaction sees that transaction's writes. Here the `_in` variants give a caller
//! that holds a transaction the same reading, without taking a second pool connection.

use chrono::NaiveDate;
use kernel::fx;
use kernel::money::{ConversionError, ExchangeError, Money};
use kernel::test_support;
use rust_decimal_macros::dec;

fn day() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, 7).unwrap()
}

async fn store_rate(
    conn: &mut sqlx::PgConnection,
    from: &str,
    to: &str,
    rate: rust_decimal::Decimal,
) {
    sqlx::query(
        "INSERT INTO exchange_rates (from_currency, to_currency, date, rate, created_at, updated_at)
         VALUES ($1, $2, $3, $4, now(), now())",
    )
    .bind(from)
    .bind(to)
    .bind(day())
    .bind(rate)
    .execute(conn)
    .await
    .unwrap();
}

#[tokio::test]
async fn a_rate_stored_in_the_callers_transaction_is_found_through_its_connection() {
    let db = test_support::test_db().await;
    let mut tx = db.begin().await.unwrap();
    store_rate(&mut tx, "USD", "EUR", dec!(1.2)).await;

    let found = fx::find_rate_in(&mut tx, "USD", "EUR", day())
        .await
        .unwrap();
    let rate = fx::rate_in(&mut tx, "USD", "EUR", day()).await.unwrap();

    assert_eq!(found.map(|row| row.rate), Some(dec!(1.2)));
    assert_eq!(rate, Some(dec!(1.2)));
    assert_eq!(
        fx::rate(&db, "USD", "EUR", day()).await.unwrap(),
        None,
        "the pool does not see the uncommitted rate"
    );
}

#[tokio::test]
async fn a_rate_outside_the_lookback_window_is_not_found_through_the_connection() {
    let db = test_support::test_db().await;
    let mut conn = db.acquire().await.unwrap();
    store_rate(&mut conn, "USD", "EUR", dec!(1.2)).await;
    let later = day() + chrono::Duration::days(fx::NEAREST_RATE_LOOKBACK_DAYS + 1);

    assert_eq!(
        fx::rate_in(&mut conn, "USD", "EUR", later).await.unwrap(),
        None
    );
    assert_eq!(
        fx::rate_in(&mut conn, "USD", "EUR", day() + chrono::Duration::days(1))
            .await
            .unwrap(),
        Some(dec!(1.2)),
        "the nearest earlier rate within the window still counts"
    );
}

#[tokio::test]
async fn money_converts_at_a_rate_stored_in_the_callers_transaction() {
    let db = test_support::test_db().await;
    let mut tx = db.begin().await.unwrap();
    store_rate(&mut tx, "USD", "EUR", dec!(1.2)).await;

    let converted = Money::new(dec!(1000), "USD")
        .exchange_to_in(&mut tx, "EUR", day(), None)
        .await
        .unwrap();

    assert_eq!(converted, Money::new(dec!(1200.0), "EUR"));
    let from_pool = Money::new(dec!(1000), "USD")
        .exchange_to(&db, "EUR", day(), None)
        .await;
    assert!(
        matches!(
            from_pool,
            Err(ExchangeError::Conversion(ConversionError { .. }))
        ),
        "the pool cannot convert at an uncommitted rate: {from_pool:?}"
    );
}

#[tokio::test]
async fn converting_on_a_connection_keeps_the_pool_conversions_rules() {
    let db = test_support::test_db().await;
    let mut conn = db.acquire().await.unwrap();

    let same = Money::new(dec!(5), "USD")
        .exchange_to_in(&mut conn, "USD", day(), None)
        .await
        .unwrap();
    let custom = Money::new(dec!(5), "USD")
        .exchange_to_in(&mut conn, "EUR", day(), Some(dec!(2)))
        .await
        .unwrap();
    let unknown = Money::new(dec!(5), "USD")
        .exchange_to_in(&mut conn, "ZZZ", day(), None)
        .await;
    let missing = Money::new(dec!(5), "USD")
        .exchange_to_in(&mut conn, "JPY", day(), None)
        .await;

    assert_eq!(same, Money::new(dec!(5), "USD"));
    assert_eq!(custom, Money::new(dec!(10), "EUR"));
    assert!(matches!(unknown, Err(ExchangeError::UnknownCurrency(_))));
    assert!(matches!(missing, Err(ExchangeError::Conversion(_))));
}
