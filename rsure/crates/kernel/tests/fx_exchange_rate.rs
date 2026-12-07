//! Port of `test/models/exchange_rate_test.rb`: the stored-rate rules (exact day, nearest earlier
//! rate within the lookback, latest stored, earliest later, `rate_sql`, staleness). Everything
//! that fetches (providers, keyless fallback, balance refresh jobs, race handling after a fetch)
//! is out of scope and listed in the report.

use std::collections::HashMap;

use chrono::{Duration, NaiveDate};
use kernel::fx::{self, NEAREST_RATE_LOOKBACK_DAYS};
use kernel::test_support::{self, TestDb};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

fn today() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, 7).unwrap()
}

fn days_ago(days: i64) -> NaiveDate {
    today() - Duration::days(days)
}

async fn fixture_db() -> TestDb {
    let db = test_support::test_db().await;
    let now = today().and_hms_opt(10, 30, 0).unwrap();
    test_support::fixtures_at(&db, now).await.unwrap();
    db
}

async fn empty_rates() -> TestDb {
    let db = fixture_db().await;
    sqlx::query("DELETE FROM exchange_rates")
        .execute(&*db)
        .await
        .unwrap();
    db
}

async fn create(db: &TestDb, from: &str, to: &str, date: NaiveDate, rate: Decimal) {
    sqlx::query(
        "INSERT INTO exchange_rates (from_currency, to_currency, date, rate, created_at, updated_at)
         VALUES ($1, $2, $3, $4, now(), now())",
    )
    .bind(from)
    .bind(to)
    .bind(date)
    .bind(rate)
    .execute(&**db)
    .await
    .unwrap();
}

#[tokio::test]
async fn finds_rate_in_db() {
    let db = fixture_db().await;

    let found = fx::find_rate(&db, "EUR", "GBP", today())
        .await
        .unwrap()
        .unwrap();

    assert_eq!(found.rate, dec!(1.0986));
    assert_eq!(found.date, today());
}

#[tokio::test]
async fn returns_none_when_no_rate_is_stored() {
    let db = empty_rates().await;

    assert!(
        fx::find_rate(&db, "USD", "EUR", today())
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn reuses_nearest_cached_rate_within_lookback_window_instead_of_calling_provider() {
    let db = empty_rates().await;
    let friday = days_ago(1);
    create(&db, "USD", "JPY", friday, dec!(150.5)).await;

    let found = fx::find_rate(&db, "USD", "JPY", today())
        .await
        .unwrap()
        .unwrap();

    assert_eq!(found.rate, dec!(150.5));
    assert_eq!(found.date, friday);
}

#[tokio::test]
async fn does_not_reuse_cached_rate_outside_lookback_window() {
    let db = empty_rates().await;
    let old = days_ago(NEAREST_RATE_LOOKBACK_DAYS + 1);
    create(&db, "USD", "JPY", old, dec!(140.0)).await;

    assert!(
        fx::find_rate(&db, "USD", "JPY", today())
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn a_stored_rate_of_zero_or_below_is_no_rate() {
    let db = empty_rates().await;
    // The table's CHECK refuses these, so the constraint is lifted for the row's lifetime.
    sqlx::query("ALTER TABLE exchange_rates DROP CONSTRAINT chk_exchange_rates_rate_positive")
        .execute(&*db)
        .await
        .unwrap();
    create(&db, "USD", "JPY", today(), dec!(0)).await;
    create(&db, "USD", "JPY", days_ago(1), dec!(-1)).await;
    create(&db, "USD", "JPY", days_ago(2), dec!(150)).await;

    let found = fx::find_rate(&db, "USD", "JPY", today())
        .await
        .unwrap()
        .unwrap();

    assert_eq!(found.rate, dec!(150));
    assert_eq!(
        fx::rates_for(&db, &["USD"], "JPY", today())
            .await
            .unwrap()
            .get("USD"),
        Some(&dec!(150))
    );
}

#[tokio::test]
async fn rates_for_leaves_out_a_currency_it_has_no_rate_for_rather_than_returning_1() {
    let db = empty_rates().await;
    create(&db, "EUR", "USD", today(), dec!(1.08)).await;

    let rates = fx::rates_for(&db, &["EUR", "JPY"], "USD", today())
        .await
        .unwrap();

    assert_eq!(rates, HashMap::from([("EUR".to_string(), dec!(1.08))]));
    assert!(!rates.contains_key("JPY"));
}

#[tokio::test]
async fn rates_for_falls_back_to_the_latest_stored_rate_however_old() {
    let db = empty_rates().await;
    create(&db, "JPY", "USD", days_ago(90), dec!(0.0067)).await;

    let rates = fx::rates_for(&db, &["JPY"], "USD", today()).await.unwrap();

    assert_eq!(rates["JPY"], dec!(0.0067));
}

#[tokio::test]
async fn rates_for_falls_back_to_the_earliest_later_rate_when_there_is_none_before() {
    let db = empty_rates().await;
    create(&db, "JPY", "USD", days_ago(10), dec!(0.0068)).await;
    create(&db, "JPY", "USD", days_ago(5), dec!(0.0069)).await;

    let rates = fx::rates_for(&db, &["JPY"], "USD", days_ago(30))
        .await
        .unwrap();

    assert_eq!(rates["JPY"], dec!(0.0068));
}

#[tokio::test]
async fn rates_for_converts_the_target_currency_itself_at_1() {
    let db = empty_rates().await;

    let rates = fx::rates_for(&db, &["USD"], "USD", today()).await.unwrap();

    assert_eq!(rates, HashMap::from([("USD".to_string(), dec!(1))]));
}

#[tokio::test]
async fn rate_sql_is_1_for_the_same_currency_the_latest_earlier_rate_else_the_earliest_later_else_null()
 {
    let db = empty_rates().await;
    create(&db, "JPY", "USD", days_ago(10), dec!(0.0068)).await;
    create(&db, "JPY", "USD", days_ago(5), dec!(0.0069)).await;

    let sql = format!(
        "SELECT {}",
        fx::rate_sql("$1::varchar", "'USD'::varchar", "$2::date")
    );
    let rate_on = |from: &'static str, on: NaiveDate| {
        let sql = sql.clone();
        let db = &db;
        async move {
            sqlx::query_scalar::<_, Option<Decimal>>(sqlx::AssertSqlSafe(sql))
                .bind(from)
                .bind(on)
                .fetch_one(&**db)
                .await
                .unwrap()
        }
    };

    assert_eq!(rate_on("USD", today()).await, Some(dec!(1)));
    assert_eq!(rate_on("JPY", today()).await, Some(dec!(0.0069)));
    assert_eq!(rate_on("JPY", days_ago(7)).await, Some(dec!(0.0068)));
    assert_eq!(rate_on("JPY", days_ago(30)).await, Some(dec!(0.0068)));
    assert_eq!(rate_on("KRW", today()).await, None);
}

#[tokio::test]
async fn currencies_without_rate_names_the_currencies_with_no_stored_rate_on_any_date() {
    let db = empty_rates().await;
    create(&db, "JPY", "USD", days_ago(400), dec!(0.009)).await;

    let missing = fx::currencies_without_rate(
        &db,
        &[Some("USD"), Some("JPY"), Some("KRW"), Some("KRW"), None],
        "USD",
    )
    .await
    .unwrap();

    assert_eq!(missing, vec!["KRW".to_string()]);
}

#[tokio::test]
async fn stale_rate_dates_names_currencies_whose_newest_rate_is_older_than_the_lookback() {
    let db = empty_rates().await;
    create(&db, "JPY", "USD", days_ago(30), dec!(0.0067)).await;
    create(
        &db,
        "CAD",
        "USD",
        days_ago(NEAREST_RATE_LOOKBACK_DAYS),
        dec!(0.73),
    )
    .await;
    create(&db, "CAD", "USD", days_ago(40), dec!(0.71)).await;

    let stale = fx::stale_rate_dates(&db, &["USD", "JPY", "CAD", "KRW"], "USD", today())
        .await
        .unwrap();

    // CAD is current, KRW has no rate at all, USD needs none.
    assert_eq!(stale, HashMap::from([("JPY".to_string(), days_ago(30))]));
}

#[tokio::test]
async fn stale_rate_dates_ignores_rates_dated_after_as_of() {
    let db = empty_rates().await;
    create(&db, "JPY", "USD", days_ago(30), dec!(0.0067)).await;
    create(&db, "JPY", "USD", today() + Duration::days(3), dec!(0.0068)).await;
    create(&db, "CHF", "USD", today() + Duration::days(3), dec!(1.1)).await;

    let stale = fx::stale_rate_dates(&db, &["JPY", "CHF"], "USD", today())
        .await
        .unwrap();

    assert_eq!(stale, HashMap::from([("JPY".to_string(), days_ago(30))]));
}

#[test]
fn rejects_rates_that_cannot_convert_an_amount() {
    assert!(!fx::valid_rate(dec!(0)));
    assert!(!fx::valid_rate(dec!(-1.2)));
    assert!(fx::valid_rate(dec!(0.0000001)));
}

#[tokio::test]
async fn database_rejects_a_zero_rate_written_without_validations() {
    let db = empty_rates().await;

    let result = sqlx::query(
        "INSERT INTO exchange_rates (from_currency, to_currency, date, rate, created_at, updated_at)
         VALUES ('CHF', 'CNY', $1, 0, now(), now())",
    )
    .bind(today())
    .execute(&*db)
    .await;

    let error = result.unwrap_err();
    assert_eq!(
        error
            .as_database_error()
            .and_then(|e| e.constraint().map(str::to_string)),
        Some("chk_exchange_rates_rate_positive".to_string())
    );
}

#[tokio::test]
async fn the_database_refuses_a_second_rate_for_the_same_pair_and_day() {
    let db = empty_rates().await;
    create(&db, "CHF", "CNY", today(), dec!(8.1)).await;

    let result = sqlx::query(
        "INSERT INTO exchange_rates (from_currency, to_currency, date, rate, created_at, updated_at)
         VALUES ('CHF', 'CNY', $1, 8.2, now(), now())",
    )
    .bind(today())
    .execute(&*db)
    .await;

    assert!(result.is_err());
}

#[tokio::test]
async fn updated_at_version_changes_when_a_rate_is_stored_within_the_same_second_as_the_previous_one()
 {
    let db = empty_rates().await;
    let set_updated_at = |from: &'static str, at: &'static str| {
        let db = &db;
        async move {
            sqlx::query(
                "UPDATE exchange_rates SET updated_at = $2::timestamp WHERE from_currency = $1",
            )
            .bind(from)
            .bind(at)
            .execute(&**db)
            .await
            .unwrap();
        }
    };
    create(&db, "KRW", "USD", today(), dec!(0.00075)).await;
    set_updated_at("KRW", "2026-11-16 10:00:00.1").await;
    let before = fx::updated_at_version(&db, None).await.unwrap();

    create(&db, "JPY", "USD", today(), dec!(0.0065)).await;
    set_updated_at("JPY", "2026-11-16 10:00:00.6").await;

    assert_ne!(before, fx::updated_at_version(&db, None).await.unwrap());
}

#[tokio::test]
async fn updated_at_version_on_a_scope_is_that_scopes_newest_update() {
    let db = empty_rates().await;
    create(&db, "KRW", "EUR", today(), dec!(0.00065)).await;
    sqlx::query("UPDATE exchange_rates SET updated_at = '2026-11-16 10:00:00.25'")
        .execute(&*db)
        .await
        .unwrap();
    create(&db, "KRW", "GBP", today(), dec!(0.00055)).await;

    let version = fx::updated_at_version(&db, Some("EUR")).await.unwrap();

    assert_eq!(version, Some(1_794_823_200.25));
}

#[tokio::test]
async fn updated_at_version_is_none_without_rates() {
    let db = empty_rates().await;

    assert_eq!(fx::updated_at_version(&db, None).await.unwrap(), None);
}
