//! `test_support::fixtures`: Sure's fixtures with Rails' semantics.
//! Expected values were computed with Ruby 3.4 and Rails 8.1.4.1 (`Digest::UUID.uuid_v5` in the
//! OID namespace, which is what `ActiveRecord::FixtureSet.identify(label, :uuid)` returns, and
//! ActiveSupport's date arithmetic).

use chrono::NaiveDate;
use kernel::test_support::{self, TestDb};
use uuid::Uuid;

fn at(y: i32, m: u32, d: u32) -> chrono::NaiveDateTime {
    NaiveDate::from_ymd_opt(y, m, d)
        .unwrap()
        .and_hms_opt(10, 30, 0)
        .unwrap()
}

async fn loaded(now: chrono::NaiveDateTime) -> TestDb {
    let db = test_support::test_db().await;
    test_support::fixtures_at(&db, now).await.unwrap();
    db
}

async fn scalar<T>(db: &TestDb, sql: &'static str) -> T
where
    T: for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres> + Send + Unpin,
{
    sqlx::query_scalar(sql).fetch_one(&**db).await.unwrap()
}

#[test]
fn identify_matches_rails_for_uuid_primary_keys() {
    assert_eq!(
        test_support::identify("depository").to_string(),
        "720db67d-edd7-5941-9160-d7f03e14fdac"
    );
    assert_eq!(
        test_support::identify("family_admin").to_string(),
        "e9de5199-45cd-5b37-9e49-6ee5cd75a55b"
    );
}

#[tokio::test]
async fn accounts_depository_has_the_uuid_rails_computes() {
    let db = loaded(at(2026, 12, 7)).await;

    let id: Uuid = scalar(
        &db,
        "SELECT id FROM accounts WHERE name = 'Checking Account'",
    )
    .await;

    assert_eq!(id.to_string(), "720db67d-edd7-5941-9160-d7f03e14fdac");
}

#[tokio::test]
async fn label_references_become_foreign_keys() {
    let db = loaded(at(2026, 12, 7)).await;

    let (family, owner, accountable): (Uuid, Uuid, Uuid) = sqlx::query_as(
        "SELECT family_id, owner_id, accountable_id FROM accounts WHERE name = 'Checking Account'",
    )
    .fetch_one(&*db)
    .await
    .unwrap();

    assert_eq!(family.to_string(), "0b631e3a-088a-52b3-a227-d61eba1c12fd");
    assert_eq!(owner.to_string(), "e9de5199-45cd-5b37-9e49-6ee5cd75a55b");
    assert_eq!(
        accountable.to_string(),
        "aa67c98c-d81f-5a9c-b0bc-26caa0051aea"
    );
}

#[tokio::test]
async fn polymorphic_type_columns_are_kept_as_written() {
    let db = loaded(at(2026, 12, 7)).await;

    let kind: String = scalar(
        &db,
        "SELECT entryable_type FROM entries WHERE name = 'Payment to credit card account'",
    )
    .await;
    let entryable: Uuid = scalar(
        &db,
        "SELECT entryable_id FROM entries WHERE name = 'Payment to credit card account'",
    )
    .await;

    assert_eq!(kind, "Transaction");
    assert_eq!(
        entryable.to_string(),
        "861ad33b-5174-50aa-b7a3-762bdbfafb70"
    );
}

#[tokio::test]
async fn explicit_ids_win_over_the_label() {
    let db = loaded(at(2026, 12, 7)).await;

    let id: Uuid = scalar(
        &db,
        "SELECT id FROM properties WHERE subtype = 'Single Family Home'",
    )
    .await;

    assert_eq!(id.to_string(), "c506b873-dd1b-4136-8564-02367303946a");
}

#[tokio::test]
async fn fixtures_in_a_subfolder_load_into_the_prefixed_table() {
    let db = loaded(at(2026, 12, 7)).await;

    let prices: i64 = scalar(&db, "SELECT count(*) FROM security_prices").await;

    assert_eq!(prices, 2);
}

#[tokio::test]
async fn blank_values_are_null_and_generated_columns_are_computed() {
    let db = loaded(at(2026, 12, 7)).await;

    let digest: Option<String> = scalar(
        &db,
        "SELECT password_digest FROM users WHERE email = 'sso-user@example.com'",
    )
    .await;
    let classification: String = scalar(
        &db,
        "SELECT classification FROM accounts WHERE name = 'Credit Card'",
    )
    .await;

    assert_eq!(digest, None);
    assert_eq!(classification, "liability");
}

#[tokio::test]
async fn every_in_scope_fixture_file_is_loaded() {
    let db = loaded(at(2026, 12, 7)).await;

    assert_eq!(
        scalar::<i64>(&db, "SELECT count(*) FROM accounts").await,
        10
    );
    assert_eq!(scalar::<i64>(&db, "SELECT count(*) FROM users").await, 10);
    assert_eq!(scalar::<i64>(&db, "SELECT count(*) FROM entries").await, 5);
    assert_eq!(
        scalar::<i64>(&db, "SELECT count(*) FROM categories").await,
        4
    );
    assert_eq!(
        scalar::<i64>(&db, "SELECT count(*) FROM exchange_rates").await,
        2
    );
}

#[tokio::test]
async fn loading_twice_replaces_rather_than_duplicates() {
    let db = loaded(at(2026, 12, 7)).await;

    test_support::fixtures_at(&db, at(2026, 12, 7))
        .await
        .unwrap();

    assert_eq!(
        scalar::<i64>(&db, "SELECT count(*) FROM accounts").await,
        10
    );
}

#[tokio::test]
async fn date_expressions_are_evaluated_against_the_injected_today() {
    let db = loaded(at(2026, 3, 31)).await;

    let fmt = |sql: &'static str| scalar::<String>(&db, sql);
    // 1.day.ago.to_date
    assert_eq!(
        fmt("SELECT date::text FROM entries WHERE name = 'Starbucks'").await,
        "2026-03-30"
    );
    // Date.current.beginning_of_month and end_of_month
    assert_eq!(
        fmt("SELECT start_date::text FROM budgets").await,
        "2026-03-01"
    );
    assert_eq!(
        fmt("SELECT end_date::text FROM budgets").await,
        "2026-03-31"
    );
    // N.months.ago clamps to the end of a shorter month
    assert_eq!(
        fmt(
            "SELECT last_occurrence_date::text FROM recurring_transactions WHERE status = 'active'"
        )
        .await,
        "2026-02-28"
    );
    assert_eq!(
        fmt("SELECT last_occurrence_date::text FROM recurring_transactions WHERE status = 'inactive'").await,
        "2025-12-31"
    );
    // 4.years.from_now.to_date and 5.days.from_now.to_date
    assert_eq!(
        fmt("SELECT expiration_date::text FROM credit_cards").await,
        "2030-03-31"
    );
    assert_eq!(
        fmt("SELECT next_expected_date::text FROM recurring_transactions WHERE status = 'active'")
            .await,
        "2026-04-05"
    );
    // 10.years.ago.to_date
    assert_eq!(fmt("SELECT first_provider_rate_on::text FROM exchange_rate_pairs WHERE from_currency = 'EUR'").await, "2016-03-31");
}

#[tokio::test]
async fn timestamps_are_filled_with_the_load_time_unless_the_fixture_sets_them() {
    let db = loaded(at(2026, 3, 31)).await;

    let defaulted: String = scalar(
        &db,
        "SELECT to_char(created_at, 'YYYY-MM-DD HH24:MI:SS') FROM families WHERE name = 'Family'",
    )
    .await;
    // created_at: <%= 90.days.ago %>
    let explicit: String = scalar(
        &db,
        "SELECT to_char(created_at, 'YYYY-MM-DD HH24:MI:SS') FROM families WHERE name = 'Inactive Trial Family'",
    )
    .await;

    assert_eq!(defaulted, "2026-03-31 10:30:00");
    assert_eq!(explicit, "2025-12-31 10:30:00");
}
