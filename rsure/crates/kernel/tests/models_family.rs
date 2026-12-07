//! Port of the parts of `test/models/family_test.rb` that are about the family row itself.

use chrono::{NaiveDate, TimeZone, Utc};
use kernel::models::*;
use kernel::test_support::{self, TestDb, identify};

async fn fixture_db() -> TestDb {
    let db = test_support::test_db().await;
    let now = NaiveDate::from_ymd_opt(2026, 12, 7)
        .unwrap()
        .and_hms_opt(10, 30, 0)
        .unwrap();
    test_support::fixtures_at(&db, now).await.unwrap();
    db
}

async fn dylan(db: &TestDb) -> Family {
    Family::find(db, identify("dylan_family"))
        .await
        .unwrap()
        .unwrap()
}

async fn set_column_timezone(db: &TestDb, value: Option<&str>) {
    sqlx::query("UPDATE families SET timezone = $1 WHERE id = $2")
        .bind(value)
        .bind(identify("dylan_family"))
        .execute(&**db)
        .await
        .unwrap();
}

fn utc(y: i32, mo: u32, d: u32, h: u32) -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(y, mo, d, h, 0, 0).unwrap()
}

#[tokio::test]
async fn local_date_is_the_date_in_the_familys_zone() {
    let db = fixture_db().await;
    let id = identify("dylan_family");

    Family::set_timezone(&db, id, "Australia/Sydney")
        .await
        .unwrap();
    assert_eq!(
        dylan(&db).await.local_date(utc(2026, 1, 15, 19)),
        NaiveDate::from_ymd_opt(2026, 1, 16).unwrap()
    );

    Family::set_timezone(&db, id, "America/New_York")
        .await
        .unwrap();
    assert_eq!(
        dylan(&db).await.local_date(utc(2026, 1, 16, 3)),
        NaiveDate::from_ymd_opt(2026, 1, 15).unwrap()
    );
}

#[tokio::test]
async fn local_date_falls_back_to_the_apps_zone_for_a_blank_or_unknown_zone() {
    let db = fixture_db().await;
    let evening_utc = utc(2026, 1, 15, 19);
    let expected = NaiveDate::from_ymd_opt(2026, 1, 15).unwrap();

    set_column_timezone(&db, None).await;
    assert_eq!(dylan(&db).await.local_date(evening_utc), expected);

    set_column_timezone(&db, Some("Mars/Olympus_Mons")).await;
    assert_eq!(dylan(&db).await.local_date(evening_utc), expected);
}

#[tokio::test]
async fn rejects_a_timezone_active_support_doesnt_recognize() {
    let db = fixture_db().await;

    let result = Family::set_timezone(&db, identify("dylan_family"), "Invalid/Timezone").await;

    assert_eq!(result, Err(TimeZoneError::Invalid));
    assert_eq!(dylan(&db).await.timezone, None);
}

#[tokio::test]
async fn accepts_a_timezone_identifier_the_form_the_settings_dropdown_actually_submits() {
    let db = fixture_db().await;

    Family::set_timezone(&db, identify("dylan_family"), "America/New_York")
        .await
        .unwrap();

    assert_eq!(
        dylan(&db).await.timezone.as_deref(),
        Some("America/New_York")
    );
}

#[tokio::test]
async fn allows_a_blank_timezone_and_stores_an_empty_one_as_nil() {
    let db = fixture_db().await;
    let id = identify("dylan_family");
    Family::set_timezone(&db, id, "America/New_York")
        .await
        .unwrap();

    Family::set_timezone(&db, id, "").await.unwrap();

    assert_eq!(dylan(&db).await.timezone, None);
}

#[tokio::test]
async fn stores_a_rails_zone_name_as_its_iana_identifier() {
    let db = fixture_db().await;

    Family::set_timezone(
        &db,
        identify("dylan_family"),
        " Pacific Time (US & Canada) ",
    )
    .await
    .unwrap();

    assert_eq!(
        dylan(&db).await.timezone.as_deref(),
        Some("America/Los_Angeles")
    );
}

#[tokio::test]
async fn resolved_time_zone_returns_the_familys_zone() {
    let db = fixture_db().await;
    set_column_timezone(&db, Some("America/New_York")).await;

    assert_eq!(
        dylan(&db).await.resolved_time_zone().name(),
        "America/New_York"
    );
}

#[tokio::test]
async fn resolved_time_zone_falls_back_to_the_app_default_for_a_blank_or_invalid_zone() {
    let db = fixture_db().await;

    set_column_timezone(&db, None).await;
    assert_eq!(dylan(&db).await.resolved_time_zone().name(), "UTC");

    set_column_timezone(&db, Some("Invalid/Timezone")).await;
    assert_eq!(dylan(&db).await.resolved_time_zone().name(), "UTC");
}

async fn set_preview_features(db: &TestDb, user_label: &str, value: &str) {
    sqlx::query(
        "UPDATE users SET preferences = preferences || jsonb_build_object('preview_features_enabled', $1::text::jsonb) WHERE id = $2",
    )
    .bind(value)
    .bind(identify(user_label))
    .execute(&**db)
    .await
    .unwrap();
}

#[tokio::test]
async fn preview_features_enabled_is_true_when_any_member_has_opted_in() {
    let db = fixture_db().await;
    let id = identify("dylan_family");
    set_preview_features(&db, "family_admin", "false").await;
    set_preview_features(&db, "family_member", "false").await;
    assert!(!Family::preview_features_enabled(&db, id).await.unwrap());

    set_preview_features(&db, "family_admin", "true").await;

    assert!(Family::preview_features_enabled(&db, id).await.unwrap());
    assert_eq!(Family::with_preview_features(&db).await.unwrap(), vec![id]);
}

#[tokio::test]
async fn with_preview_features_ignores_truthy_non_boolean_values() {
    let db = fixture_db().await;
    let id = identify("dylan_family");
    set_preview_features(&db, "family_admin", "\"yes\"").await;

    assert!(!Family::preview_features_enabled(&db, id).await.unwrap());
    assert!(Family::with_preview_features(&db).await.unwrap().is_empty());
}

async fn account_for_empty_family(db: &TestDb) -> uuid::Uuid {
    let id = uuid::Uuid::new_v4();
    sqlx::query(
        "INSERT INTO accounts (id, family_id, name, balance, currency, created_at, updated_at) \
         VALUES ($1, $2, 'Checking', 0, 'USD', now(), now())",
    )
    .bind(id)
    .bind(identify("empty"))
    .execute(&**db)
    .await
    .unwrap();
    id
}

async fn entry(db: &TestDb, account: uuid::Uuid, date: (i32, u32, u32), kind: &str) {
    sqlx::query(
        "INSERT INTO entries (account_id, name, date, amount, currency, entryable_type, entryable_id, created_at, updated_at) \
         VALUES ($1, 'e', $2, 1, 'USD', $3, gen_random_uuid(), now(), now())",
    )
    .bind(account)
    .bind(NaiveDate::from_ymd_opt(date.0, date.1, date.2).unwrap())
    .bind(kind)
    .execute(&**db)
    .await
    .unwrap();
}

#[tokio::test]
async fn earliest_activity_date_ignores_valuations_using_earliest_transaction_or_trade_entry() {
    let db = fixture_db().await;
    let id = identify("empty");
    let account = account_for_empty_family(&db).await;
    entry(&db, account, (2000, 1, 15), "Valuation").await;
    entry(&db, account, (2025, 3, 10), "Transaction").await;

    assert_eq!(
        Family::earliest_activity_date(&db, id).await.unwrap(),
        NaiveDate::from_ymd_opt(2025, 3, 10)
    );

    entry(&db, account, (2020, 6, 15), "Trade").await;

    assert_eq!(
        Family::earliest_activity_date(&db, id).await.unwrap(),
        NaiveDate::from_ymd_opt(2020, 6, 15)
    );
}

#[tokio::test]
async fn oldest_entry_date_counts_every_entry_type_and_falls_back_to_today() {
    let db = fixture_db().await;
    let id = identify("empty");
    let today = NaiveDate::from_ymd_opt(2026, 12, 7).unwrap();
    let account = account_for_empty_family(&db).await;

    assert_eq!(
        Family::oldest_entry_date(&db, id, today).await.unwrap(),
        today
    );

    entry(&db, account, (2025, 3, 10), "Transaction").await;
    entry(&db, account, (2000, 1, 15), "Valuation").await;

    assert_eq!(
        Family::oldest_entry_date(&db, id, today).await.unwrap(),
        NaiveDate::from_ymd_opt(2000, 1, 15).unwrap()
    );
}

#[tokio::test]
async fn earliest_activity_date_returns_nil_when_family_has_no_transaction_or_trade_entries() {
    let db = fixture_db().await;
    let account = account_for_empty_family(&db).await;
    entry(&db, account, (2000, 1, 15), "Valuation").await;

    assert_eq!(
        Family::earliest_activity_date(&db, identify("empty"))
            .await
            .unwrap(),
        None
    );
}
