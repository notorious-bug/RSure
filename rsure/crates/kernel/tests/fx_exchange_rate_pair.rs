//! Port of `test/models/exchange_rate_pair_test.rb`. The provider is an argument here, so the
//! tests that only change which provider the settings and environment name (Twelve Data key added
//! or removed, falling back to Frankfurter) are not ported.

use chrono::{Duration, NaiveDate};
use kernel::models::ExchangeRatePair;
use kernel::test_support::{self, TestDb};

fn today() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, 7).unwrap()
}

async fn db_without_pairs() -> TestDb {
    let db = test_support::test_db().await;
    test_support::fixtures_at(&db, today().and_hms_opt(10, 30, 0).unwrap())
        .await
        .unwrap();
    sqlx::query("DELETE FROM exchange_rate_pairs")
        .execute(&*db)
        .await
        .unwrap();
    db
}

async fn count(db: &TestDb) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM exchange_rate_pairs")
        .fetch_one(&**db)
        .await
        .unwrap()
}

async fn create(
    db: &TestDb,
    from: &str,
    to: &str,
    first: Option<NaiveDate>,
    quoted_directly: bool,
    provider: &str,
) {
    sqlx::query(
        "INSERT INTO exchange_rate_pairs
           (from_currency, to_currency, first_provider_rate_on, quoted_directly, provider_name, created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, now(), now())",
    )
    .bind(from)
    .bind(to)
    .bind(first)
    .bind(quoted_directly)
    .bind(provider)
    .execute(&**db)
    .await
    .unwrap();
}

#[tokio::test]
async fn for_pair_creates_a_new_pair_if_none_exists() {
    let db = db_without_pairs().await;

    let pair = ExchangeRatePair::for_pair(&db, "USD", "EUR", "twelve_data")
        .await
        .unwrap();

    assert_eq!(pair.from_currency, "USD");
    assert_eq!(pair.to_currency, "EUR");
    assert_eq!(pair.first_provider_rate_on, None);
}

#[tokio::test]
async fn for_pair_returns_existing_pair_idempotently() {
    let db = db_without_pairs().await;

    let first = ExchangeRatePair::for_pair(&db, "USD", "EUR", "twelve_data")
        .await
        .unwrap();
    let second = ExchangeRatePair::for_pair(&db, "USD", "EUR", "twelve_data")
        .await
        .unwrap();

    assert_eq!(first.id, second.id);
    assert_eq!(count(&db).await, 1);
}

#[tokio::test]
async fn for_pair_auto_resets_clamp_when_provider_changes() {
    let db = db_without_pairs().await;
    create(
        &db,
        "USD",
        "EUR",
        Some(today() - Duration::days(365)),
        false,
        "twelve_data",
    )
    .await;

    let refreshed = ExchangeRatePair::for_pair(&db, "USD", "EUR", "yahoo_finance")
        .await
        .unwrap();

    assert_eq!(refreshed.first_provider_rate_on, None);
    assert_eq!(refreshed.provider_name.as_deref(), Some("yahoo_finance"));
}

#[tokio::test]
async fn for_pair_keeps_what_the_same_provider_taught_it() {
    let db = db_without_pairs().await;
    let first = today() - Duration::days(365);
    create(&db, "USD", "EUR", Some(first), false, "twelve_data").await;

    let pair = ExchangeRatePair::for_pair(&db, "USD", "EUR", "twelve_data")
        .await
        .unwrap();

    assert_eq!(pair.first_provider_rate_on, Some(first));
}

#[tokio::test]
async fn record_direct_quote_flags_the_pair_for_the_current_provider() {
    let db = db_without_pairs().await;

    ExchangeRatePair::record_direct_quote(&db, "KZT", "RUB", "yahoo_finance")
        .await
        .unwrap();

    let pair = ExchangeRatePair::find_by_pair(&db, "KZT", "RUB")
        .await
        .unwrap()
        .unwrap();
    assert!(pair.quoted_directly);
    assert_eq!(pair.provider_name.as_deref(), Some("yahoo_finance"));
}

#[tokio::test]
async fn record_direct_quote_leaves_a_pair_with_a_usd_side_alone_as_it_is_never_derived() {
    let db = db_without_pairs().await;

    ExchangeRatePair::record_direct_quote(&db, "USD", "EUR", "yahoo_finance")
        .await
        .unwrap();
    ExchangeRatePair::record_direct_quote(&db, "EUR", "USD", "yahoo_finance")
        .await
        .unwrap();

    assert_eq!(count(&db).await, 0);
}

#[tokio::test]
async fn for_pair_forgets_a_direct_quote_when_the_provider_changes() {
    let db = db_without_pairs().await;
    create(&db, "KZT", "RUB", None, true, "twelve_data").await;

    let refreshed = ExchangeRatePair::for_pair(&db, "KZT", "RUB", "yahoo_finance")
        .await
        .unwrap();

    assert!(!refreshed.quoted_directly);
    assert_eq!(refreshed.provider_name.as_deref(), Some("yahoo_finance"));
}

#[tokio::test]
async fn record_first_provider_rate_on_sets_date_on_null() {
    let db = db_without_pairs().await;
    ExchangeRatePair::for_pair(&db, "USD", "EUR", "twelve_data")
        .await
        .unwrap();
    let six_months_ago = NaiveDate::from_ymd_opt(2026, 6, 7).unwrap();

    ExchangeRatePair::record_first_provider_rate_on(
        &db,
        "USD",
        "EUR",
        Some(six_months_ago),
        "twelve_data",
    )
    .await
    .unwrap();

    let pair = ExchangeRatePair::find_by_pair(&db, "USD", "EUR")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pair.first_provider_rate_on, Some(six_months_ago));
}

#[tokio::test]
async fn record_first_provider_rate_on_moves_earlier_but_not_forward() {
    let db = db_without_pairs().await;
    let six_months_ago = NaiveDate::from_ymd_opt(2026, 6, 7).unwrap();
    let a_year_ago = NaiveDate::from_ymd_opt(2025, 12, 7).unwrap();
    let three_months_ago = NaiveDate::from_ymd_opt(2026, 9, 7).unwrap();
    create(
        &db,
        "USD",
        "EUR",
        Some(six_months_ago),
        false,
        "twelve_data",
    )
    .await;

    ExchangeRatePair::record_first_provider_rate_on(
        &db,
        "USD",
        "EUR",
        Some(a_year_ago),
        "twelve_data",
    )
    .await
    .unwrap();
    let pair = ExchangeRatePair::find_by_pair(&db, "USD", "EUR")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pair.first_provider_rate_on, Some(a_year_ago));

    ExchangeRatePair::record_first_provider_rate_on(
        &db,
        "USD",
        "EUR",
        Some(three_months_ago),
        "twelve_data",
    )
    .await
    .unwrap();
    let pair = ExchangeRatePair::find_by_pair(&db, "USD", "EUR")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pair.first_provider_rate_on, Some(a_year_ago));
}

#[tokio::test]
async fn record_first_provider_rate_on_ignores_a_blank_date() {
    let db = db_without_pairs().await;

    ExchangeRatePair::record_first_provider_rate_on(&db, "USD", "EUR", None, "twelve_data")
        .await
        .unwrap();

    assert_eq!(count(&db).await, 0);
}
