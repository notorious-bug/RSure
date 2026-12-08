//! Entry service: balance updates (valuations). Ports Sure's `Valuation` entries and the entry
//! validation that allows one valuation per account and date (`validates :date, uniqueness:
//! { scope: [:account_id, :entryable_type] }, if: -> { valuation? }`).

use std::str::FromStr;

use chrono::NaiveDate;
use feat_entries::service::{self, NewValuation};
use kernel::AppState;
use kernel::test_support::{self, TestDb, identify};
use rust_decimal::Decimal;

fn date() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, 5).unwrap()
}

async fn fixture_db() -> TestDb {
    let db = test_support::test_db().await;
    test_support::fixtures(&db).await.unwrap();
    db
}

fn state(db: &TestDb) -> AppState {
    test_support::app_state(db)
}

fn valuation(amount: &str) -> NewValuation {
    NewValuation {
        account_id: identify("depository"),
        date: date(),
        amount: Decimal::from_str(amount).unwrap(),
        currency: "USD".to_string(),
    }
}

#[tokio::test]
async fn create_valuation_stores_the_balance_as_a_reconciliation_entry() {
    let db = fixture_db().await;
    let state = state(&db);

    let id = service::create_valuation(&state, identify("dylan_family"), valuation("4995"))
        .await
        .unwrap();

    let (amount, entryable_type, entryable_id): (Decimal, String, uuid::Uuid) =
        sqlx::query_as("SELECT amount, entryable_type, entryable_id FROM entries WHERE id = $1")
            .bind(id)
            .fetch_one(&*db)
            .await
            .unwrap();
    assert_eq!(amount, Decimal::from_str("4995").unwrap());
    assert_eq!(entryable_type, "Valuation");
    let kind: String = sqlx::query_scalar("SELECT kind FROM valuations WHERE id = $1")
        .bind(entryable_id)
        .fetch_one(&*db)
        .await
        .unwrap();
    assert_eq!(kind, "reconciliation");
}

#[tokio::test]
async fn create_valuation_names_a_depository_reconciliation_as_sure_does() {
    let db = fixture_db().await;
    let state = state(&db);

    let id = service::create_valuation(&state, identify("dylan_family"), valuation("4995"))
        .await
        .unwrap();

    // Valuation::Name.new("reconciliation", "Depository").to_s
    let name: String = sqlx::query_scalar("SELECT name FROM entries WHERE id = $1")
        .bind(id)
        .fetch_one(&*db)
        .await
        .unwrap();
    assert_eq!(name, "Manual balance update");
}

#[tokio::test]
async fn create_valuation_is_not_marked_user_modified_and_locks_nothing() {
    // Sure's Account::ReconciliationManager saves the valuation with a plain save!, with no
    // lock_saved_attributes! or mark_user_modified!, so a balance update is not user modified.
    let db = fixture_db().await;
    let state = state(&db);

    let id = service::create_valuation(&state, identify("dylan_family"), valuation("4995"))
        .await
        .unwrap();

    let (user_modified, locks): (bool, serde_json::Value) =
        sqlx::query_as("SELECT user_modified, locked_attributes FROM entries WHERE id = $1")
            .bind(id)
            .fetch_one(&*db)
            .await
            .unwrap();
    assert!(!user_modified);
    assert_eq!(locks, serde_json::json!({}));
}

#[tokio::test]
async fn create_valuation_refuses_a_second_valuation_on_the_same_date() {
    let db = fixture_db().await;
    let state = state(&db);
    service::create_valuation(&state, identify("dylan_family"), valuation("4995"))
        .await
        .unwrap();

    let result =
        service::create_valuation(&state, identify("dylan_family"), valuation("5000")).await;

    assert!(result.is_err());
}

#[tokio::test]
async fn create_valuation_refuses_an_account_of_another_family() {
    let db = fixture_db().await;
    let state = state(&db);

    let result = service::create_valuation(&state, identify("empty"), valuation("4995")).await;

    assert!(result.is_err());
}
